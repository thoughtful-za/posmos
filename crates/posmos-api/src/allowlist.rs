use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

use async_trait::async_trait;
use ipnet::IpNet;

use crate::ip::{cidr_is_absurdly_wide, range_around};
use crate::models::{
    AllowListSnapshot, StoredAllowList, StoredHostResolution, ALLOW_LIST_CHECK_INTERVAL_SECS,
    ALLOW_LIST_MAX_BYTES,
};
use crate::store::StoreError;

#[derive(Debug, Clone)]
pub struct DnsAnswer {
    pub addresses: Vec<IpAddr>,
    pub ttl_secs: u64,
}

#[derive(Debug, Clone)]
pub enum ListFetch {
    NotModified,
    Body {
        bytes: Vec<u8>,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

#[async_trait]
pub trait ListFetcher: Send + Sync {
    async fn fetch(
        &self,
        url: &str,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<ListFetch, StoreError>;
}

#[async_trait]
pub trait DnsLookup: Send + Sync {
    async fn lookup(&self, hostname: &str) -> Result<DnsAnswer, StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowEntry {
    Ip(IpAddr),
    Cidr(IpNet),
    Host(String),
    HostPrefix { hostname: String, prefix: u8 },
}

pub fn parse_allow_entry(raw: &str) -> Option<AllowEntry> {
    let text = raw.trim();
    if text.is_empty() || text.len() > 253 {
        return None;
    }
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Some(AllowEntry::Ip(ip));
    }
    if let Ok(net) = text.parse::<IpNet>() {
        if cidr_is_absurdly_wide(&net) {
            return None;
        }
        return Some(AllowEntry::Cidr(net.trunc()));
    }
    if let Some((host, prefix)) = text.rsplit_once('/') {
        if host.parse::<IpAddr>().is_ok() {
            return None;
        }
        let prefix: u8 = prefix.parse().ok()?;
        if !hostname_ok(host) {
            return None;
        }
        if host.contains(':') {
            return None;
        }
        // Prefix width is checked after resolution against the address family.
        if prefix > 128 {
            return None;
        }
        return Some(AllowEntry::HostPrefix {
            hostname: host.to_ascii_lowercase(),
            prefix,
        });
    }
    if hostname_ok(text) {
        return Some(AllowEntry::Host(text.to_ascii_lowercase()));
    }
    None
}

fn hostname_ok(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && host.contains('.')
}

pub fn parse_allow_list_body(bytes: &[u8]) -> Option<Vec<String>> {
    let mut stream = serde_json::Deserializer::from_slice(bytes).into_iter::<serde_json::Value>();
    let value = stream.next()?.ok()?;
    let rest = std::str::from_utf8(bytes.get(stream.byte_offset()..)?).ok()?;
    let rest = rest.trim();
    if !(rest.is_empty() || rest == ";") {
        return None;
    }
    let items = value.as_array()?;
    let mut out = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            continue;
        };
        if parse_allow_entry(text).is_some() {
            out.push(text.trim().to_string());
        }
    }
    Some(out)
}

pub fn compile_cidrs(entries: &[String], hosts: &[StoredHostResolution]) -> Vec<String> {
    let host_map: HashMap<&str, &StoredHostResolution> =
        hosts.iter().map(|h| (h.hostname.as_str(), h)).collect();
    let mut cidrs = Vec::new();
    for raw in entries {
        match parse_allow_entry(raw) {
            Some(AllowEntry::Ip(ip)) => {
                let prefix = if ip.is_ipv4() { 32 } else { 128 };
                if let Some(net) = range_around(ip, prefix) {
                    cidrs.push(net.to_string());
                }
            }
            Some(AllowEntry::Cidr(net)) => cidrs.push(net.to_string()),
            Some(AllowEntry::Host(name)) => {
                if let Some(resolved) = host_map.get(name.as_str()) {
                    for addr in &resolved.addresses {
                        if let Ok(ip) = addr.parse::<IpAddr>() {
                            let prefix = if ip.is_ipv4() { 32 } else { 128 };
                            if let Some(net) = range_around(ip, prefix) {
                                cidrs.push(net.to_string());
                            }
                        }
                    }
                }
            }
            Some(AllowEntry::HostPrefix { hostname, prefix }) => {
                if let Some(resolved) = host_map.get(hostname.as_str()) {
                    for addr in &resolved.addresses {
                        if let Ok(ip) = addr.parse::<IpAddr>() {
                            let max = if ip.is_ipv4() { 32 } else { 128 };
                            if prefix > max {
                                continue;
                            }
                            if let Some(net) = range_around(ip, prefix) {
                                if !cidr_is_absurdly_wide(&net) {
                                    cidrs.push(net.to_string());
                                }
                            }
                        }
                    }
                }
            }
            None => {}
        }
    }
    cidrs.sort();
    cidrs.dedup();
    cidrs
}

pub fn ip_allowed(snapshot: &AllowListSnapshot, ip: IpAddr) -> bool {
    if !snapshot.usable {
        return false;
    }
    snapshot.compiled_cidrs.iter().any(|raw| {
        raw.parse::<IpNet>()
            .map(|net| net.contains(&ip))
            .unwrap_or(false)
    })
}

pub fn snapshot_fresh(snapshot: &AllowListSnapshot, now: i64, max_age: u64) -> bool {
    snapshot.usable && now.saturating_sub(snapshot.updated_at) <= max_age as i64
}

pub async fn refresh_allow_list<F, D>(
    urls: &[String],
    previous: &AllowListSnapshot,
    fetcher: &F,
    dns: &D,
    now: i64,
    max_age_secs: u64,
    ttl_floor_secs: u64,
) -> AllowListSnapshot
where
    F: ListFetcher,
    D: DnsLookup,
{
    let mut lists = Vec::new();
    let prev_lists: HashMap<&str, &StoredAllowList> =
        previous.lists.iter().map(|l| (l.url.as_str(), l)).collect();

    for url in urls {
        if !url.starts_with("https://") {
            continue;
        }
        let prev = prev_lists.get(url.as_str()).copied();
        let due = prev
            .map(|p| now.saturating_sub(p.checked_at) >= ALLOW_LIST_CHECK_INTERVAL_SECS as i64)
            .unwrap_or(true);
        if !due {
            if let Some(p) = prev {
                lists.push(p.clone());
            }
            continue;
        }
        match fetcher
            .fetch(
                url,
                prev.and_then(|p| p.etag.as_deref()),
                prev.and_then(|p| p.last_modified.as_deref()),
            )
            .await
        {
            Ok(ListFetch::NotModified) => {
                if let Some(p) = prev {
                    let mut kept = p.clone();
                    kept.checked_at = now;
                    kept.fetched_at = now;
                    lists.push(kept);
                }
            }
            Ok(ListFetch::Body {
                bytes,
                etag,
                last_modified,
            }) => {
                if bytes.len() > ALLOW_LIST_MAX_BYTES {
                    tracing::warn!("allow list download failed: body too large");
                    if let Some(kept) = keep_list_if_fresh(prev, now, max_age_secs) {
                        lists.push(kept);
                    }
                    continue;
                }
                match parse_allow_list_body(&bytes) {
                    Some(entries) => lists.push(StoredAllowList {
                        url: url.clone(),
                        etag,
                        last_modified,
                        entries,
                        checked_at: now,
                        fetched_at: now,
                    }),
                    None => {
                        tracing::warn!("allow list download failed: body not understood");
                        if let Some(kept) = keep_list_if_fresh(prev, now, max_age_secs) {
                            lists.push(kept);
                        }
                    }
                }
            }
            Err(_) => {
                tracing::warn!("allow list download failed");
                if let Some(kept) = keep_list_if_fresh(prev, now, max_age_secs) {
                    lists.push(kept);
                }
            }
        }
    }

    let mut needed_hosts = HashSet::new();
    for list in &lists {
        for entry in &list.entries {
            match parse_allow_entry(entry) {
                Some(AllowEntry::Host(name)) => {
                    needed_hosts.insert(name);
                }
                Some(AllowEntry::HostPrefix { hostname, .. }) => {
                    needed_hosts.insert(hostname);
                }
                _ => {}
            }
        }
    }

    let prev_hosts: HashMap<&str, &StoredHostResolution> = previous
        .hosts
        .iter()
        .map(|h| (h.hostname.as_str(), h))
        .collect();
    let mut hosts = Vec::new();
    for name in needed_hosts {
        let prev = prev_hosts.get(name.as_str()).copied();
        let unexpired = prev.map(|h| now < h.expires_at).unwrap_or(false);
        if unexpired {
            hosts.push(prev.unwrap().clone());
            continue;
        }
        match dns.lookup(&name).await {
            Ok(answer) if !answer.addresses.is_empty() => {
                let ttl = answer.ttl_secs.max(ttl_floor_secs);
                hosts.push(StoredHostResolution {
                    hostname: name,
                    addresses: answer.addresses.iter().map(|a| a.to_string()).collect(),
                    ttl_secs: ttl,
                    resolved_at: now,
                    expires_at: now + ttl as i64,
                });
            }
            _ => {
                if let Some(p) = prev {
                    if now.saturating_sub(p.resolved_at) <= max_age_secs as i64 {
                        hosts.push(p.clone());
                    }
                }
            }
        }
    }

    let entries: Vec<String> = lists.iter().flat_map(|l| l.entries.clone()).collect();
    let compiled = compile_cidrs(&entries, &hosts);
    let usable = !lists.is_empty();
    AllowListSnapshot {
        compiled_cidrs: compiled,
        lists,
        hosts,
        updated_at: now,
        usable,
    }
}

fn keep_list_if_fresh(
    prev: Option<&StoredAllowList>,
    now: i64,
    max_age_secs: u64,
) -> Option<StoredAllowList> {
    let prev = prev?;
    if now.saturating_sub(prev.fetched_at) <= max_age_secs as i64 {
        let mut kept = prev.clone();
        kept.checked_at = now;
        Some(kept)
    } else {
        None
    }
}

/// Sent with every allow-list download. Some hosts refuse requests that carry no User-Agent.
pub const ALLOW_LIST_USER_AGENT: &str = "posmos/1";

#[derive(Debug, Default, Clone, Copy)]
pub struct HttpListFetcher;

impl HttpListFetcher {
    pub fn new() -> Result<Self, StoreError> {
        Ok(Self)
    }
}

pub fn list_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .user_agent(ALLOW_LIST_USER_AGENT)
}

/// Builds the download request, including conditional headers, without sending it.
pub fn build_list_request(
    client: &reqwest::Client,
    url: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<reqwest::Request, StoreError> {
    let mut req = client
        .get(url)
        .header(reqwest::header::USER_AGENT, ALLOW_LIST_USER_AGENT);
    if let Some(tag) = etag {
        req = req.header("If-None-Match", tag);
    }
    if let Some(lm) = last_modified {
        req = req.header("If-Modified-Since", lm);
    }
    req.build().map_err(|_| StoreError::Backend)
}

#[async_trait]
impl ListFetcher for HttpListFetcher {
    async fn fetch(
        &self,
        url: &str,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<ListFetch, StoreError> {
        if !url.starts_with("https://") {
            return Err(StoreError::Backend);
        }
        let parsed = url::Url::parse(url).map_err(|_| StoreError::Backend)?;
        let host = parsed.host_str().ok_or(StoreError::Backend)?.to_string();
        let mut addrs = Vec::new();
        let lookup = tokio::net::lookup_host((host.as_str(), 443))
            .await
            .map_err(|_| StoreError::Backend)?;
        for addr in lookup {
            addrs.push(addr.ip());
        }
        if addrs.is_empty() || !addrs.iter().copied().all(crate::ip::is_public_ip) {
            return Err(StoreError::Backend);
        }
        let client = list_client_builder()
            .resolve(&host, std::net::SocketAddr::new(addrs[0], 443))
            .build()
            .map_err(|_| StoreError::Backend)?;
        let request = build_list_request(&client, url, etag, last_modified)?;
        let mut response = client
            .execute(request)
            .await
            .map_err(|_| StoreError::Backend)?;
        if response.status().as_u16() == 304 {
            return Ok(ListFetch::NotModified);
        }
        if !response.status().is_success() {
            return Err(StoreError::Backend);
        }
        let etag = response
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let last_modified = response
            .headers()
            .get("last-modified")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| StoreError::Backend)? {
            if bytes.len() + chunk.len() > ALLOW_LIST_MAX_BYTES {
                return Err(StoreError::Backend);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(ListFetch::Body {
            bytes,
            etag,
            last_modified,
        })
    }
}

pub struct HickoryDnsLookup {
    resolver: hickory_resolver::TokioResolver,
}

impl HickoryDnsLookup {
    pub fn new() -> Result<Self, StoreError> {
        let resolver = hickory_resolver::TokioResolver::builder_tokio()
            .map_err(|_| StoreError::Backend)?
            .build();
        Ok(Self { resolver })
    }
}

#[async_trait]
impl DnsLookup for HickoryDnsLookup {
    async fn lookup(&self, hostname: &str) -> Result<DnsAnswer, StoreError> {
        let mut addresses = Vec::new();
        let mut ttl = u64::MAX;

        if let Ok(lookup) = self
            .resolver
            .lookup(hostname, hickory_resolver::proto::rr::RecordType::A)
            .await
        {
            for record in lookup.record_iter() {
                ttl = ttl.min(u64::from(record.ttl()));
                if let Some(ip) = record.data().as_a() {
                    addresses.push(IpAddr::V4(ip.0));
                }
            }
        }
        if let Ok(lookup) = self
            .resolver
            .lookup(hostname, hickory_resolver::proto::rr::RecordType::AAAA)
            .await
        {
            for record in lookup.record_iter() {
                ttl = ttl.min(u64::from(record.ttl()));
                if let Some(ip) = record.data().as_aaaa() {
                    addresses.push(IpAddr::V6(ip.0));
                }
            }
        }
        // Follow CNAME TTLs when present so the lowest TTL in the chain wins.
        if let Ok(lookup) = self
            .resolver
            .lookup(hostname, hickory_resolver::proto::rr::RecordType::CNAME)
            .await
        {
            for record in lookup.record_iter() {
                ttl = ttl.min(u64::from(record.ttl()));
            }
        }

        if addresses.is_empty() {
            return Err(StoreError::Backend);
        }
        if ttl == u64::MAX {
            ttl = 0;
        }
        Ok(DnsAnswer {
            addresses,
            ttl_secs: ttl,
        })
    }
}

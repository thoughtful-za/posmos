use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use async_trait::async_trait;
use posmos_api::allowlist::{
    ip_allowed, parse_allow_entry, parse_allow_list_body, refresh_allow_list, AllowEntry,
    DnsAnswer, DnsLookup, ListFetch, ListFetcher,
};
use posmos_api::models::AllowListSnapshot;
use posmos_api::store::StoreError;

struct FakeFetch {
    responses: Mutex<HashMap<String, ListFetch>>,
    calls: Mutex<u32>,
}

#[async_trait]
impl ListFetcher for FakeFetch {
    async fn fetch(
        &self,
        url: &str,
        _etag: Option<&str>,
        _last_modified: Option<&str>,
    ) -> Result<ListFetch, StoreError> {
        *self.calls.lock().unwrap() += 1;
        self.responses
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or(StoreError::Backend)
    }
}

struct FakeDns {
    answers: Mutex<HashMap<String, Result<DnsAnswer, ()>>>,
    calls: Mutex<HashMap<String, u32>>,
}

#[async_trait]
impl DnsLookup for FakeDns {
    async fn lookup(&self, hostname: &str) -> Result<DnsAnswer, StoreError> {
        *self
            .calls
            .lock()
            .unwrap()
            .entry(hostname.to_string())
            .or_insert(0) += 1;
        match self.answers.lock().unwrap().get(hostname) {
            Some(Ok(answer)) => Ok(answer.clone()),
            _ => Err(StoreError::Backend),
        }
    }
}

#[test]
fn trailing_semicolon_after_array_is_accepted() {
    let parsed = parse_allow_list_body(b"[\"203.0.113.10\"];\n").unwrap();
    assert_eq!(parsed, vec!["203.0.113.10".to_string()]);
    let spaced = parse_allow_list_body(b"[\"198.51.100.20\"] ; \n").unwrap();
    assert_eq!(spaced, vec!["198.51.100.20".to_string()]);
}

#[test]
fn extra_text_after_array_is_malformed() {
    assert!(parse_allow_list_body(b"[\"203.0.113.10\"]; extra").is_none());
    assert!(parse_allow_list_body(b"[\"203.0.113.10\"];;").is_none());
}

#[test]
fn every_allow_list_entry_form_parses() {
    assert!(matches!(
        parse_allow_entry("203.0.113.10"),
        Some(AllowEntry::Ip(_))
    ));
    assert!(matches!(
        parse_allow_entry("203.0.113.0/24"),
        Some(AllowEntry::Cidr(_))
    ));
    assert!(matches!(
        parse_allow_entry("office.example.invalid"),
        Some(AllowEntry::Host(_))
    ));
    assert!(matches!(
        parse_allow_entry("office.example.invalid/24"),
        Some(AllowEntry::HostPrefix { .. })
    ));
    assert!(matches!(
        parse_allow_entry("2001:db8::1"),
        Some(AllowEntry::Ip(_))
    ));
    assert!(parse_allow_entry("0.0.0.0/0").is_none());
}

#[tokio::test]
async fn ttl_floor_and_expiry_control_dns_refresh() {
    let url = "https://allowlists.example.invalid/a.json".to_string();
    let fetcher = FakeFetch {
        responses: Mutex::new(HashMap::from([(
            url.clone(),
            ListFetch::Body {
                bytes: br#"["office.example.invalid"]"#.to_vec(),
                etag: Some("\"v1\"".into()),
                last_modified: None,
            },
        )])),
        calls: Mutex::new(0),
    };
    let dns = FakeDns {
        answers: Mutex::new(HashMap::from([(
            "office.example.invalid".into(),
            Ok(DnsAnswer {
                addresses: vec!["203.0.113.10".parse::<IpAddr>().unwrap()],
                ttl_secs: 5,
            }),
        )])),
        calls: Mutex::new(HashMap::new()),
    };
    let first = refresh_allow_list(
        std::slice::from_ref(&url),
        &AllowListSnapshot::default(),
        &fetcher,
        &dns,
        1_000,
        3600,
        30,
    )
    .await;
    assert!(ip_allowed(&first, "203.0.113.10".parse().unwrap()));
    assert_eq!(dns.calls.lock().unwrap()["office.example.invalid"], 1);

    let second = refresh_allow_list(
        std::slice::from_ref(&url),
        &first,
        &fetcher,
        &dns,
        1_010,
        3600,
        30,
    )
    .await;
    assert_eq!(dns.calls.lock().unwrap()["office.example.invalid"], 1);
    assert!(ip_allowed(&second, "203.0.113.10".parse().unwrap()));

    let third = refresh_allow_list(&[url], &second, &fetcher, &dns, 1_031, 3600, 30).await;
    assert_eq!(dns.calls.lock().unwrap()["office.example.invalid"], 2);
    assert!(ip_allowed(&third, "203.0.113.10".parse().unwrap()));
}

#[tokio::test]
async fn dns_failure_keeps_last_good_address() {
    let url = "https://allowlists.example.invalid/a.json".to_string();
    let fetcher = FakeFetch {
        responses: Mutex::new(HashMap::from([(
            url.clone(),
            ListFetch::Body {
                bytes: br#"["office.example.invalid"]"#.to_vec(),
                etag: Some("\"v1\"".into()),
                last_modified: None,
            },
        )])),
        calls: Mutex::new(0),
    };
    let dns = FakeDns {
        answers: Mutex::new(HashMap::from([(
            "office.example.invalid".into(),
            Ok(DnsAnswer {
                addresses: vec!["203.0.113.10".parse::<IpAddr>().unwrap()],
                ttl_secs: 30,
            }),
        )])),
        calls: Mutex::new(HashMap::new()),
    };
    let first = refresh_allow_list(
        std::slice::from_ref(&url),
        &AllowListSnapshot::default(),
        &fetcher,
        &dns,
        1_000,
        3600,
        30,
    )
    .await;
    dns.answers
        .lock()
        .unwrap()
        .insert("office.example.invalid".into(), Err(()));
    let kept = refresh_allow_list(&[url], &first, &fetcher, &dns, 1_040, 3600, 30).await;
    assert!(ip_allowed(&kept, "203.0.113.10".parse().unwrap()));
}

#[tokio::test]
async fn malformed_list_keeps_last_good_copy() {
    let url = "https://allowlists.example.invalid/a.json".to_string();
    let fetcher = FakeFetch {
        responses: Mutex::new(HashMap::from([(
            url.clone(),
            ListFetch::Body {
                bytes: br#"["203.0.113.10"]"#.to_vec(),
                etag: Some("\"v1\"".into()),
                last_modified: None,
            },
        )])),
        calls: Mutex::new(0),
    };
    let dns = FakeDns {
        answers: Mutex::new(HashMap::new()),
        calls: Mutex::new(HashMap::new()),
    };
    let first = refresh_allow_list(
        std::slice::from_ref(&url),
        &AllowListSnapshot::default(),
        &fetcher,
        &dns,
        1_000,
        3600,
        30,
    )
    .await;
    fetcher.responses.lock().unwrap().insert(
        url.clone(),
        ListFetch::Body {
            bytes: b"not-json".to_vec(),
            etag: Some("\"v2\"".into()),
            last_modified: None,
        },
    );
    let kept = refresh_allow_list(&[url], &first, &fetcher, &dns, 1_400, 3600, 30).await;
    assert!(ip_allowed(&kept, "203.0.113.10".parse().unwrap()));
}

#[tokio::test]
async fn trailing_semicolon_replaces_list_and_extra_text_keeps_it() {
    let url = "https://allowlists.example.invalid/a.json".to_string();
    let fetcher = FakeFetch {
        responses: Mutex::new(HashMap::from([(
            url.clone(),
            ListFetch::Body {
                bytes: b"[\"203.0.113.10\"];\n".to_vec(),
                etag: Some("\"v1\"".into()),
                last_modified: None,
            },
        )])),
        calls: Mutex::new(0),
    };
    let dns = FakeDns {
        answers: Mutex::new(HashMap::new()),
        calls: Mutex::new(HashMap::new()),
    };
    let first = refresh_allow_list(
        std::slice::from_ref(&url),
        &AllowListSnapshot::default(),
        &fetcher,
        &dns,
        1_000,
        3600,
        30,
    )
    .await;
    assert!(ip_allowed(&first, "203.0.113.10".parse().unwrap()));
    fetcher.responses.lock().unwrap().insert(
        url.clone(),
        ListFetch::Body {
            bytes: b"[\"198.51.100.20\"]; extra".to_vec(),
            etag: Some("\"v2\"".into()),
            last_modified: None,
        },
    );
    let kept = refresh_allow_list(&[url], &first, &fetcher, &dns, 1_400, 3600, 30).await;
    assert!(ip_allowed(&kept, "203.0.113.10".parse().unwrap()));
    assert!(!ip_allowed(&kept, "198.51.100.20".parse().unwrap()));
}

#[tokio::test]
async fn not_modified_keeps_list_and_changed_etag_replaces_it() {
    let url = "https://allowlists.example.invalid/a.json".to_string();
    let fetcher = FakeFetch {
        responses: Mutex::new(HashMap::from([(
            url.clone(),
            ListFetch::Body {
                bytes: br#"["203.0.113.10"]"#.to_vec(),
                etag: Some("\"v1\"".into()),
                last_modified: Some("Wed, 21 Oct 2026 07:28:00 GMT".into()),
            },
        )])),
        calls: Mutex::new(0),
    };
    let dns = FakeDns {
        answers: Mutex::new(HashMap::new()),
        calls: Mutex::new(HashMap::new()),
    };
    let first = refresh_allow_list(
        std::slice::from_ref(&url),
        &AllowListSnapshot::default(),
        &fetcher,
        &dns,
        1_000,
        3600,
        30,
    )
    .await;
    fetcher
        .responses
        .lock()
        .unwrap()
        .insert(url.clone(), ListFetch::NotModified);
    let kept = refresh_allow_list(
        std::slice::from_ref(&url),
        &first,
        &fetcher,
        &dns,
        1_400,
        3600,
        30,
    )
    .await;
    assert!(ip_allowed(&kept, "203.0.113.10".parse().unwrap()));
    assert_eq!(kept.lists[0].etag.as_deref(), Some("\"v1\""));

    fetcher.responses.lock().unwrap().insert(
        url.clone(),
        ListFetch::Body {
            bytes: br#"["203.0.113.20"]"#.to_vec(),
            etag: Some("\"v2\"".into()),
            last_modified: None,
        },
    );
    let replaced = refresh_allow_list(&[url], &kept, &fetcher, &dns, 1_800, 3600, 30).await;
    assert!(!ip_allowed(&replaced, "203.0.113.10".parse().unwrap()));
    assert!(ip_allowed(&replaced, "203.0.113.20".parse().unwrap()));
}

#[test]
fn list_download_request_carries_user_agent() {
    let client = posmos_api::allowlist::list_client_builder()
        .build()
        .unwrap();
    let request = posmos_api::allowlist::build_list_request(
        &client,
        "https://lists.example.com/allow.json",
        Some("\"v1\""),
        None,
    )
    .unwrap();
    let agent = request
        .headers()
        .get(reqwest::header::USER_AGENT)
        .and_then(|v| v.to_str().ok());
    assert_eq!(agent, Some("posmos/1"));
    assert_eq!(
        request
            .headers()
            .get(reqwest::header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok()),
        Some("\"v1\"")
    );
}

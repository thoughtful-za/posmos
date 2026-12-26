use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use hmac::{Hmac, Mac};
use ipnet::IpNet;
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Normalise a client address for counting. IPv6 uses the /64 prefix.
pub fn client_network_key(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return mapped.to_string();
            }
            let mut octets = v6.octets();
            for b in octets.iter_mut().skip(8) {
                *b = 0;
            }
            Ipv6Addr::from(octets).to_string() + "/64"
        }
    }
}

pub fn parse_client_ip(raw: &str) -> Option<IpAddr> {
    raw.parse().ok()
}

/// Parse CloudFront-Viewer-Address: `<ipv4>:<port>`, `<ipv6>:<port>`,
/// `[<ipv6>]:<port>`, or a bare IP. Invalid values return `None`.
pub fn parse_cloudfront_viewer_address(raw: &str) -> Option<IpAddr> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(rest) = raw.strip_prefix('[') {
        let (ip, after) = rest.split_once(']')?;
        if after.is_empty() {
            return ip.parse().ok();
        }
        let port = after.strip_prefix(':')?;
        parse_port(port)?;
        return ip.parse().ok();
    }
    // Strip a trailing port before parsing the whole value. An unbracketed
    // IPv6 address with a port is itself a valid IPv6 literal if parsed whole.
    if let Some((host, port)) = raw.rsplit_once(':') {
        if parse_port(port).is_some() {
            if let Ok(ip) = host.parse::<IpAddr>() {
                return Some(ip);
            }
        }
    }
    raw.parse().ok()
}

fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn header_value<'a>(
    headers: &'a std::collections::HashMap<String, String>,
    name: &str,
) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Trim `POSMOS_ORIGIN_VERIFY_SECRET`. Unset or blank means origin verify is off.
pub fn origin_verify_secret(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

pub fn load_origin_verify_secret() -> Option<String> {
    origin_verify_secret(std::env::var("POSMOS_ORIGIN_VERIFY_SECRET").ok().as_deref())
}

fn origin_verify_matches(
    headers: &std::collections::HashMap<String, String>,
    secret: Option<&str>,
) -> bool {
    let Some(secret) = origin_verify_secret(secret) else {
        return false;
    };
    let Some(presented) = header_value(headers, "x-origin-verify") else {
        return false;
    };
    presented.as_bytes().ct_eq(secret.as_bytes()).into()
}

/// Client IP for `/check` blocking and allow lists.
/// Trust `CloudFront-Viewer-Address` only when origin verify is configured
/// and `X-Origin-Verify` matches. Otherwise use API Gateway `sourceIp`.
/// `X-Forwarded-For` is ignored because it can be forged.
pub fn check_client_ip(
    headers: &std::collections::HashMap<String, String>,
    source_ip: Option<&str>,
    origin_verify_secret: Option<&str>,
) -> Option<IpAddr> {
    if origin_verify_matches(headers, origin_verify_secret) {
        if let Some(raw) = header_value(headers, "cloudfront-viewer-address") {
            if let Some(ip) = parse_cloudfront_viewer_address(raw) {
                return Some(ip);
            }
        }
    }
    source_ip.and_then(parse_client_ip)
}

pub fn keyed_client_hash(secret: &str, ip: IpAddr) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(client_network_key(ip).as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_v4(mapped);
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local())
        }
    }
}

fn is_public_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    if v4.is_loopback()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_private()
        || v4.is_link_local()
    {
        return false;
    }
    // Carrier-grade NAT, documentation, and reserved blocks.
    if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
        return false;
    }
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return false;
    }
    if o[0] == 192 && o[1] == 0 && o[2] == 2 {
        return false;
    }
    if o[0] == 198 && o[1] == 51 && o[2] == 100 {
        return false;
    }
    if o[0] == 203 && o[1] == 0 && o[2] == 113 {
        return false;
    }
    if o[0] >= 240 {
        return false;
    }
    true
}

pub fn cidr_is_absurdly_wide(net: &IpNet) -> bool {
    match net {
        IpNet::V4(v4) => v4.prefix_len() < 8,
        IpNet::V6(v6) => v6.prefix_len() < 32,
    }
}

pub fn range_around(ip: IpAddr, prefix: u8) -> Option<IpNet> {
    IpNet::new(ip, prefix).ok().map(|n| n.trunc())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_slash_64_collapses_host_bits() {
        let a: IpAddr = "2001:db8:abcd:12:1::1".parse().unwrap();
        let b: IpAddr = "2001:db8:abcd:12:ffff::9".parse().unwrap();
        assert_eq!(client_network_key(a), client_network_key(b));
        let c: IpAddr = "2001:db8:abcd:13::1".parse().unwrap();
        assert_ne!(client_network_key(a), client_network_key(c));
    }

    #[test]
    fn private_and_link_local_are_not_public() {
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("10.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.1".parse().unwrap()));
        assert!(!is_public_ip("169.254.1.1".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(!is_public_ip("fe80::1".parse().unwrap()));
        assert!(is_public_ip("1.1.1.1".parse().unwrap()));
    }

    #[test]
    fn cloudfront_viewer_address_parses_ipv4_and_ipv6() {
        assert_eq!(
            parse_cloudfront_viewer_address("203.0.113.10:46532"),
            Some("203.0.113.10".parse().unwrap())
        );
        assert_eq!(
            parse_cloudfront_viewer_address("2001:db8:abcd:12::1:46532"),
            Some("2001:db8:abcd:12::1".parse().unwrap())
        );
        assert_eq!(
            parse_cloudfront_viewer_address("[2001:db8:abcd:12::1]:46532"),
            Some("2001:db8:abcd:12::1".parse().unwrap())
        );
        assert_eq!(
            parse_cloudfront_viewer_address("203.0.113.10"),
            Some("203.0.113.10".parse().unwrap())
        );
        assert_eq!(
            parse_cloudfront_viewer_address("2001:db8:abcd:12::1"),
            Some("2001:db8:abcd:12::1".parse().unwrap())
        );
        assert!(parse_cloudfront_viewer_address("").is_none());
        assert!(parse_cloudfront_viewer_address("not-an-ip:80").is_none());
        assert!(parse_cloudfront_viewer_address("203.0.113.10:").is_none());
        assert!(parse_cloudfront_viewer_address("[2001:db8::1").is_none());
        assert!(parse_cloudfront_viewer_address("203.0.113.10:99999").is_none());
    }

    #[test]
    fn check_client_ip_ignores_spoofed_cloudfront_header_without_origin_verify() {
        let mut headers = std::collections::HashMap::new();
        headers.insert(
            "CloudFront-Viewer-Address".into(),
            "203.0.113.10:46532".into(),
        );
        headers.insert("x-forwarded-for".into(), "198.51.100.20".into());
        headers.insert(
            "X-Origin-Verify".into(),
            "demo-origin-verify-not-for-prod".into(),
        );
        assert_eq!(
            check_client_ip(&headers, Some("198.51.100.10"), None),
            Some("198.51.100.10".parse().unwrap())
        );
        assert_eq!(
            check_client_ip(&headers, Some("198.51.100.10"), Some("   ")),
            Some("198.51.100.10".parse().unwrap())
        );
    }

    #[test]
    fn check_client_ip_ignores_cloudfront_header_when_origin_verify_fails() {
        let mut headers = std::collections::HashMap::new();
        headers.insert(
            "cloudfront-viewer-address".into(),
            "203.0.113.10:46532".into(),
        );
        assert_eq!(
            check_client_ip(
                &headers,
                Some("198.51.100.10"),
                Some("demo-origin-verify-not-for-prod")
            ),
            Some("198.51.100.10".parse().unwrap())
        );
        headers.insert("x-origin-verify".into(), "wrong-origin-verify".into());
        assert_eq!(
            check_client_ip(
                &headers,
                Some("198.51.100.10"),
                Some("demo-origin-verify-not-for-prod")
            ),
            Some("198.51.100.10".parse().unwrap())
        );
    }

    #[test]
    fn check_client_ip_uses_verified_cloudfront_viewer_address() {
        let secret = "demo-origin-verify-not-for-prod";
        let mut ipv4 = std::collections::HashMap::new();
        ipv4.insert(
            "CloudFront-Viewer-Address".into(),
            "203.0.113.10:46532".into(),
        );
        ipv4.insert("X-Origin-Verify".into(), secret.into());
        ipv4.insert("x-forwarded-for".into(), "198.51.100.20".into());
        assert_eq!(
            check_client_ip(&ipv4, Some("198.51.100.10"), Some(secret)),
            Some("203.0.113.10".parse().unwrap())
        );

        let mut ipv6 = std::collections::HashMap::new();
        ipv6.insert(
            "cloudfront-viewer-address".into(),
            "[2001:db8:abcd:12::1]:46532".into(),
        );
        ipv6.insert("x-origin-verify".into(), secret.into());
        assert_eq!(
            check_client_ip(&ipv6, Some("198.51.100.10"), Some(secret)),
            Some("2001:db8:abcd:12::1".parse().unwrap())
        );

        ipv4.insert("CloudFront-Viewer-Address".into(), "not-an-ip".into());
        assert_eq!(
            check_client_ip(&ipv4, Some("198.51.100.10"), Some(secret)),
            Some("198.51.100.10".parse().unwrap())
        );
        assert_eq!(
            check_client_ip(
                &std::collections::HashMap::new(),
                Some("198.51.100.10"),
                Some(secret)
            ),
            Some("198.51.100.10".parse().unwrap())
        );
    }
}

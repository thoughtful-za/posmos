use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::models::{ClientMode, ClientRecord};

type HmacSha256 = Hmac<Sha256>;

const MAX_SKEW_SECS: i64 = 300;
const DUMMY_HMAC_SECRET: &str = "posmos-dummy-hmac-not-a-client-secret";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailure {
    Missing,
    Invalid,
    Stale,
}

pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

pub struct SignedHeaders<'a> {
    pub authorization: Option<&'a str>,
    pub timestamp: Option<&'a str>,
    pub signature: Option<&'a str>,
}

/// Identify the client from the bearer token and verify the request HMAC.
/// Every stored token hash is compared, and a dummy HMAC is always computed,
/// so a missing token and a bad signature take the same path.
pub fn verify_client_request(
    clients: &[ClientRecord],
    method: &str,
    path: &str,
    body: &[u8],
    headers: SignedHeaders<'_>,
    now_unix: i64,
) -> Result<ClientRecord, AuthFailure> {
    let token = headers
        .authorization
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(AuthFailure::Missing)?;
    let presented = sha256_hex(token);

    let mut matched: Option<ClientRecord> = None;
    for client in clients {
        let hashes_equal = presented
            .as_bytes()
            .ct_eq(client.token_sha256_hex.as_bytes())
            .unwrap_u8()
            == 1;
        if hashes_equal {
            matched = Some(client.clone());
        }
    }

    let ts = headers.timestamp.ok_or(AuthFailure::Missing)?;
    let ts_val: i64 = ts.parse().map_err(|_| AuthFailure::Invalid)?;
    if (now_unix - ts_val).abs() > MAX_SKEW_SECS {
        return Err(AuthFailure::Stale);
    }

    let sig = headers.signature.ok_or(AuthFailure::Missing)?;
    let secret = matched
        .as_ref()
        .map(|c| c.hmac_secret.as_str())
        .unwrap_or(DUMMY_HMAC_SECRET);
    let expected = sign_request(secret, ts, method, path, body);
    let dummy = sign_request(DUMMY_HMAC_SECRET, ts, method, path, body);
    let sig_ok = expected.as_bytes().ct_eq(sig.as_bytes()).unwrap_u8() == 1;
    let _dummy_ok = dummy.as_bytes().ct_eq(sig.as_bytes()).unwrap_u8() == 1;

    let Some(client) = matched else {
        return Err(AuthFailure::Invalid);
    };
    if !sig_ok || !client.enabled {
        return Err(AuthFailure::Invalid);
    }
    if !client.legacy && (client.mode != ClientMode::Vendor || client.vendor_id.is_none()) {
        return Err(AuthFailure::Invalid);
    }
    Ok(client)
}

pub fn sign_request(
    secret: &str,
    timestamp: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(timestamp.as_bytes());
    mac.update(b"\n");
    mac.update(method.as_bytes());
    mac.update(b"\n");
    mac.update(path.as_bytes());
    mac.update(b"\n");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

pub fn parse_client_mode(raw: Option<&str>, legacy: bool) -> Option<ClientMode> {
    if legacy {
        return Some(ClientMode::Open);
    }
    match raw {
        Some("open") => Some(ClientMode::Open),
        Some("vendor") => Some(ClientMode::Vendor),
        _ => None,
    }
}

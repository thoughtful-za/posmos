use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::models::AuthMaterial;

type HmacSha256 = Hmac<Sha256>;

const MAX_SKEW_SECS: i64 = 300;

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

pub fn verify_request(
    material: &AuthMaterial,
    method: &str,
    path: &str,
    body: &[u8],
    headers: SignedHeaders<'_>,
    now_unix: i64,
) -> Result<(), AuthFailure> {
    let token = headers
        .authorization
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(AuthFailure::Missing)?;
    let presented = sha256_hex(token);
    if presented
        .as_bytes()
        .ct_eq(material.token_sha256_hex.as_bytes())
        .unwrap_u8()
        != 1
    {
        return Err(AuthFailure::Invalid);
    }

    let ts = headers.timestamp.ok_or(AuthFailure::Missing)?;
    let ts_val: i64 = ts.parse().map_err(|_| AuthFailure::Invalid)?;
    if (now_unix - ts_val).abs() > MAX_SKEW_SECS {
        return Err(AuthFailure::Stale);
    }

    let sig = headers.signature.ok_or(AuthFailure::Missing)?;
    let expected = sign_request(&material.hmac_secret, ts, method, path, body);
    if expected.as_bytes().ct_eq(sig.as_bytes()).unwrap_u8() != 1 {
        return Err(AuthFailure::Invalid);
    }
    Ok(())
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

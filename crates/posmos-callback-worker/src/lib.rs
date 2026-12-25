use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use posmos_api::ip::is_public_ip;
use posmos_api::models::{DeliveryRecord, DeliveryState, ScanRecord, DELIVERY_RETRY_WINDOW_SECS};

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallbackMessage {
    pub internal_id: String,
    pub method_id: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqsEvent {
    #[serde(rename = "Records")]
    pub records: Vec<SqsRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqsRecord {
    #[serde(rename = "messageId")]
    pub message_id: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqsBatchResponse {
    #[serde(rename = "batchItemFailures")]
    pub batch_item_failures: Vec<BatchItemFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemFailure {
    #[serde(rename = "itemIdentifier")]
    pub item_identifier: String,
}

pub fn sign_webhook(secret: &str, body: &[u8]) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

pub fn delivery_succeeded(status: u16) -> bool {
    status == 200 || status == 409
}

pub fn webhook_payload(scan: &ScanRecord, status: &str) -> Result<Vec<u8>, serde_json::Error> {
    let mut value = serde_json::json!({
        "payment_id": scan.internal_id,
        "amount_cents": scan.amount_cents,
        "currency": scan.currency,
        "terminal_id": scan.terminal_id,
        "scanned_at": scan.scanned_at,
        "status": status,
    });
    value["event_seq"] = serde_json::Value::from(scan.event_seq);
    if status == "confirmed" {
        if let Some(at) = &scan.confirmed_at {
            value["confirmed_at"] = serde_json::Value::String(at.clone());
        }
    }
    if status == "failed" {
        if let Some(reason) = &scan.failure_reason {
            value["failure_reason"] = serde_json::Value::String(reason.clone());
        }
        if scan.failure_reason.as_deref() == Some("amount_mismatch") {
            if let Some(amount) = scan.settled_amount_cents {
                value["settled_amount_cents"] = serde_json::Value::from(amount);
            }
        }
        if scan.failure_reason.as_deref() == Some("duplicate") {
            if let Some(original) = &scan.duplicate_of {
                value["duplicate_of"] = serde_json::Value::String(original.clone());
            }
        }
    }
    serde_json::to_vec(&value)
}

/// Skip a queued callback that a newer payment event has overtaken.
/// The receiver can still end on the current state from the later callback
/// or from an authenticated scan read. In-flight messages may still arrive
/// out of order, so receivers order events by `event_seq`.
pub fn callback_overtaken(scan: &ScanRecord, queued_seq: u64) -> bool {
    queued_seq != 0 && queued_seq < scan.event_seq
}

pub fn parse_delivery_status(raw: &str) -> (String, String, u64) {
    let mut parts = raw.split('#');
    let status = parts.next().unwrap_or(raw).to_string();
    let reason = parts.next().unwrap_or("-").to_string();
    let seq = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, reason, seq)
}

pub fn https_webhook_ok(url: &str) -> bool {
    url.starts_with("https://") && !url.contains('@') && url.len() < 2048
}

pub fn webhook_host(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    parsed.host_str().map(|h| h.to_string())
}

pub fn resolved_ips_are_public(addrs: &[std::net::IpAddr]) -> bool {
    !addrs.is_empty() && addrs.iter().copied().all(is_public_ip)
}

pub fn next_backoff_secs(attempts: u32) -> i64 {
    let shift = attempts.min(8);
    (30i64.saturating_mul(1i64 << shift)).min(900)
}

pub fn retry_window_exhausted(record: &DeliveryRecord, now: i64) -> bool {
    match record.first_attempt_at {
        Some(first) => now.saturating_sub(first) >= DELIVERY_RETRY_WINDOW_SECS,
        None => false,
    }
}

pub fn should_skip_send(record: &DeliveryRecord) -> bool {
    record.state == DeliveryState::Delivered || record.state == DeliveryState::Failed
}

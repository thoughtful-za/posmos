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

pub const CALLBACK_HTTP_TIMEOUT_SECS: u64 = 20;
pub const CALLBACK_LEASE_SECS: i64 = 45;
pub const CALLBACK_LAMBDA_TIMEOUT_SECS: u64 = 30;
pub const CALLBACK_BATCH_SIZE: u32 = 1;
pub const CALLBACK_VISIBILITY_TIMEOUT_SECS: u64 = 60;

pub fn webhook_payload(scan: &ScanRecord, status: &str) -> Result<Vec<u8>, String> {
    let Some(paid_at) = posmos_api::models::paid_at_from_receipt(&scan.date_time) else {
        return Err("unparseable receipt time".into());
    };
    let mut value = serde_json::json!({
        "payment_id": scan.internal_id,
        "amount_cents": scan.amount_cents,
        "currency": scan.currency,
        "terminal_id": scan.terminal_id,
        "paid_at": paid_at,
        "scanned_at": scan.scanned_at,
        "status": status,
    });
    value["event_seq"] = serde_json::Value::from(scan.event_seq);
    if let Some(terminal_user) = scan
        .terminal_user
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        value["terminal_user"] = serde_json::Value::String(terminal_user.to_string());
    }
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
    serde_json::to_vec(&value).map_err(|err| err.to_string())
}

/// Old queue bodies carried receipt fields and no delivery key.
pub fn is_legacy_queue_message(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    value.get("internal_id").is_some()
        && value.get("method_id").is_none()
        && value.get("status").is_none()
}

/// Skip an older queued status only when this same method already has a newer
/// delivery for the same payment. A method that wants only loaded still
/// receives loaded after the payment is confirmed.
pub fn callback_overtaken(
    deliveries: &[DeliveryRecord],
    method_id: &str,
    queued_status: &str,
    queued_seq: u64,
) -> bool {
    if queued_seq == 0 {
        return false;
    }
    deliveries.iter().any(|record| {
        if record.method_id != method_id {
            return false;
        }
        let (_status, _reason, seq) = parse_delivery_status(&record.status);
        seq > queued_seq && record.status != queued_status
    })
}

pub fn delivery_not_due(record: &DeliveryRecord, now_unix: i64) -> bool {
    record.next_attempt_at > now_unix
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

/// Hide `duplicate_of` unless both terminals belong to the receiving vendor.
pub fn hide_foreign_duplicate(scan: &mut ScanRecord, visible: bool) {
    if scan.failure_reason.as_deref() == Some("duplicate") && !visible {
        scan.duplicate_of = None;
    }
}

pub fn should_skip_send(record: &DeliveryRecord) -> bool {
    matches!(
        record.state,
        DeliveryState::Delivered
            | DeliveryState::Failed
            | DeliveryState::Skipped
            | DeliveryState::Review
    )
}

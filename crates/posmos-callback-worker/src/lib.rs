use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallbackMessage {
    pub internal_id: String,
    pub amount_cents: i64,
    pub currency: String,
    pub terminal_id: String,
    pub scanned_at: String,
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

#[derive(Debug, Clone)]
pub struct TerminalCallback {
    pub webhook_url: String,
    pub webhook_secret: String,
}

pub fn sign_webhook(secret: &str, body: &[u8]) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// HTTP 200 and explicit duplicate statuses complete the delivery.
pub fn delivery_succeeded(status: u16) -> bool {
    status == 200 || status == 409
}

pub fn webhook_payload(msg: &CallbackMessage) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&serde_json::json!({
        "internal_id": msg.internal_id,
        "amount_cents": msg.amount_cents,
        "currency": msg.currency,
        "terminal_id": msg.terminal_id,
        "scanned_at": msg.scanned_at,
    }))
}

pub fn https_webhook_ok(url: &str) -> bool {
    url.starts_with("https://") && !url.contains('@') && url.len() < 2048
}

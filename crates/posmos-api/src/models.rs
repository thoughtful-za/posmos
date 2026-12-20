use serde::{Deserialize, Serialize};

pub const MAX_BODY_BYTES: usize = 8 * 1024;
pub const VIDEO_CONTENT_TYPE: &str = "video/mp4";
pub const PHOTO_CONTENT_TYPE: &str = "image/jpeg";
pub const DEFAULT_VIDEO_MAX_BYTES: u64 = 25 * 1024 * 1024;
pub const DEFAULT_PHOTO_MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const PRESIGN_TTL_SECS: u64 = 900;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfigResponse {
    pub video_upload_enabled: bool,
    pub fault_report_enabled: bool,
    pub max_receipt_age_hours: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanRequest {
    pub date_time: String,
    pub terminal_id: String,
    pub uti: String,
    pub rrn: String,
    pub auth_code: String,
    pub response_code: String,
    pub total_amount_cents: i64,
    pub masked_pan_last4: Option<String>,
    pub tsn: Option<String>,
    pub dedup_key: String,
    pub profile_id: Option<String>,
    pub video_content_type: Option<String>,
    pub video_content_length: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub enum ScanOutcome {
    Done,
    Duplicate,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresignedPut {
    pub url: String,
    pub method: String,
    pub content_type: String,
    pub content_length: u64,
    pub max_bytes: u64,
    pub object_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResponse {
    pub outcome: ScanOutcome,
    pub internal_id: Option<String>,
    pub video_upload: Option<PresignedPut>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaultRequest {
    pub terminal_id: Option<String>,
    pub reason: Option<String>,
    pub video_content_type: Option<String>,
    pub video_content_length: Option<u64>,
    pub photo_content_type: Option<String>,
    pub photo_content_length: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaultResponse {
    pub fault_id: String,
    pub video_upload: PresignedPut,
    pub photo_upload: PresignedPut,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct RuntimeFlags {
    pub video_upload_enabled: bool,
    pub fault_report_enabled: bool,
    pub max_receipt_age_hours: u32,
    pub video_max_bytes: u64,
    pub photo_max_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct AuthMaterial {
    pub token_sha256_hex: String,
    pub hmac_secret: String,
}

#[derive(Debug, Clone)]
pub struct TerminalRecord {
    pub terminal_id: String,
    pub enabled: bool,
    pub webhook_url: String,
    pub webhook_secret: String,
    pub currency: String,
}

#[derive(Debug, Clone)]
pub struct ScanRecord {
    pub dedup_key: String,
    pub internal_id: String,
    pub terminal_id: String,
    pub amount_cents: i64,
    pub currency: String,
    pub scanned_at: String,
    pub outcome: ScanOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallbackMessage {
    pub internal_id: String,
    pub amount_cents: i64,
    pub currency: String,
    pub terminal_id: String,
    pub scanned_at: String,
}

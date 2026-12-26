use serde::{Deserialize, Serialize};

pub const MAX_BODY_BYTES: usize = 8 * 1024;
pub const VIDEO_CONTENT_TYPE: &str = "video/mp4";
pub const PHOTO_CONTENT_TYPE: &str = "image/jpeg";
pub const DEFAULT_VIDEO_MAX_BYTES: u64 = 25 * 1024 * 1024;
pub const DEFAULT_PHOTO_MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const PRESIGN_TTL_SECS: u64 = 900;

pub const DEFAULT_CHECK_MISS_LIMIT: u32 = 10;
pub const DEFAULT_CHECK_MISS_WINDOW_SECS: u64 = 600;
pub const DEFAULT_CHECK_BLOCK_SECS: u64 = 600;
pub const DEFAULT_ALLOW_LIST_MAX_AGE_SECS: u64 = 3600;
pub const DEFAULT_DNS_TTL_FLOOR_SECS: u64 = 30;
pub const ALLOW_LIST_CHECK_INTERVAL_SECS: u64 = 300;
pub const ALLOW_LIST_MAX_BYTES: usize = 64 * 1024;
pub const DELIVERY_RETRY_WINDOW_SECS: i64 = 24 * 60 * 60;
/// How long a queued delivery stays hidden from the sweep if the message is lost.
pub const DELIVERY_QUEUE_HOLD_SECS: i64 = 60;
/// DynamoDB transactions may contain at most 100 items.
pub const DYNAMO_TRANSACT_LIMIT: usize = 100;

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
    /// Same UUID v4 value as `internal_id`. Preferred public name.
    pub payment_id: Option<String>,
    /// Older name kept so published SDKs keep working.
    pub internal_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_status: Option<String>,
    pub confirmed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settled_amount_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
    pub video_upload: Option<PresignedPut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ScanResponse {
    pub fn from_scan(
        outcome: ScanOutcome,
        scan: &ScanRecord,
        video_upload: Option<PresignedPut>,
    ) -> Self {
        Self::from_scan_for_vendor(outcome, scan, video_upload, true)
    }

    pub fn from_scan_for_vendor(
        outcome: ScanOutcome,
        scan: &ScanRecord,
        video_upload: Option<PresignedPut>,
        show_duplicate_of: bool,
    ) -> Self {
        let failed = scan.check_status == CheckStatus::Failed;
        Self {
            outcome,
            payment_id: Some(scan.internal_id.clone()),
            internal_id: Some(scan.internal_id.clone()),
            payment_status: Some(scan.public_status().to_string()),
            confirmed_at: scan.confirmed_at.clone(),
            failure_reason: if failed {
                scan.failure_reason.clone()
            } else {
                None
            },
            settled_amount_cents: if failed
                && scan.failure_reason.as_deref() == Some("amount_mismatch")
            {
                scan.settled_amount_cents
            } else {
                None
            },
            event_seq: Some(scan.event_seq),
            duplicate_of: if failed
                && show_duplicate_of
                && scan.failure_reason.as_deref() == Some("duplicate")
            {
                scan.duplicate_of.clone()
            } else {
                None
            },
            video_upload,
            reason: None,
        }
    }

    pub fn rejected(reason: Option<&str>) -> Self {
        Self {
            outcome: ScanOutcome::Rejected,
            payment_id: None,
            internal_id: None,
            payment_status: None,
            confirmed_at: None,
            failure_reason: None,
            settled_amount_cents: None,
            event_seq: None,
            duplicate_of: None,
            video_upload: None,
            reason: reason.map(|s| s.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientMode {
    Open,
    Vendor,
}

#[derive(Debug, Clone)]
pub struct ClientRecord {
    pub client_id: String,
    pub token_sha256_hex: String,
    pub hmac_secret: String,
    pub enabled: bool,
    pub mode: ClientMode,
    pub vendor_id: Option<String>,
    /// True for the legacy AUTH/CLIENT record used by published apps.
    pub legacy: bool,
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
    /// When true, format-matching receipts from terminals without a
    /// terminal record are accepted and stored (collection mode).
    /// Defaults to false when the attribute is absent.
    pub allow_unknown_terminals: bool,
    pub check_miss_limit: u32,
    pub check_miss_window_secs: u64,
    pub check_block_secs: u64,
    pub allow_list_max_age_secs: u64,
    pub dns_ttl_floor_secs: u64,
    pub allow_list_urls: Vec<String>,
    pub match_rrn_max_edits: u32,
    pub match_auth_max_edits: u32,
    pub match_time_window_secs: i64,
    pub match_min_score: u32,
    pub match_nearby_days: i64,
    pub settlement_overdue_hours: i64,
    pub uti_max_edits: u32,
}

impl RuntimeFlags {
    pub fn defaults_for_tests() -> Self {
        Self {
            video_upload_enabled: true,
            fault_report_enabled: true,
            max_receipt_age_hours: 24,
            video_max_bytes: 25 * 1024 * 1024,
            photo_max_bytes: 8 * 1024 * 1024,
            allow_unknown_terminals: false,
            check_miss_limit: DEFAULT_CHECK_MISS_LIMIT,
            check_miss_window_secs: DEFAULT_CHECK_MISS_WINDOW_SECS,
            check_block_secs: DEFAULT_CHECK_BLOCK_SECS,
            allow_list_max_age_secs: DEFAULT_ALLOW_LIST_MAX_AGE_SECS,
            dns_ttl_floor_secs: DEFAULT_DNS_TTL_FLOOR_SECS,
            allow_list_urls: Vec::new(),
            match_rrn_max_edits: 2,
            match_auth_max_edits: 1,
            match_time_window_secs: 15 * 60,
            match_min_score: 4,
            match_nearby_days: 2,
            settlement_overdue_hours: 48,
            // A UUID has 32 hex digits. Two edits absorbs a short OCR slip
            // and is far below the distance between two genuine sale ids.
            uti_max_edits: 2,
        }
    }

    pub fn match_config(&self) -> crate::reconcile::MatchConfig {
        crate::reconcile::MatchConfig {
            rrn_max_edits: self.match_rrn_max_edits,
            auth_max_edits: self.match_auth_max_edits,
            time_window_secs: self.match_time_window_secs,
            min_score: self.match_min_score,
            nearby_days: self.match_nearby_days,
            uti_max_edits: self.uti_max_edits,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthMaterial {
    pub token_sha256_hex: String,
    pub hmac_secret: String,
    /// Keyed hash secret for /check client identifiers. Never logged.
    pub check_ip_hmac_secret: String,
}

#[derive(Debug, Clone)]
pub struct TerminalRecord {
    pub terminal_id: String,
    pub enabled: bool,
    pub vendor_id: Option<String>,
    pub currency: String,
    /// Optional operator label for the person or till using this terminal.
    /// Absent or empty DynamoDB attributes deserialize as `None`.
    pub terminal_user: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VendorRecord {
    pub vendor_id: String,
    pub display_name: String,
    pub enabled: bool,
    pub max_receipt_age_hours: Option<u32>,
    /// When true, a receipt stays valid through 23:59:59 SAST on the
    /// calendar day that is `max_receipt_age_hours` after the slip time.
    /// Absent DynamoDB attributes deserialize as false.
    pub receipt_age_until_end_of_day: bool,
    pub callback_url: Option<String>,
    pub callback_secret: Option<String>,
    pub callback_statuses: Vec<PaymentStatus>,
}

impl VendorRecord {
    pub fn callback_config_ok(&self) -> bool {
        match (&self.callback_url, &self.callback_secret) {
            (None, _) => true,
            (Some(url), Some(secret)) => {
                !secret.is_empty() && url.starts_with("https://") && !url.contains('@')
            }
            (Some(_), None) => false,
        }
    }

    pub fn wants_status(&self, status: PaymentStatus) -> bool {
        if self.callback_statuses.is_empty() {
            return true;
        }
        self.callback_statuses.contains(&status)
    }
}

#[derive(Debug, Clone)]
pub struct VendorKey {
    pub vendor_id: String,
    pub key_id: String,
    pub token_sha256_hex: String,
    pub hmac_secret: String,
    pub enabled: bool,
}

/// Kept as an alias so scan records can keep a stable stored attribute.
pub type GroupRecord = VendorRecord;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MethodKind {
    Webhook,
    Other(String),
}

impl MethodKind {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "webhook" => Self::Webhook,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Webhook => "webhook",
            Self::Other(v) => v.as_str(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DeliveryMethod {
    pub method_id: String,
    pub kind: MethodKind,
    pub enabled: bool,
    pub webhook_url: String,
    pub webhook_secret: String,
    /// Statuses this method wants. Empty means loaded, confirmed and failed.
    pub statuses: Vec<PaymentStatus>,
}

impl DeliveryMethod {
    pub fn wants(&self, status: PaymentStatus) -> bool {
        if self.statuses.is_empty() {
            return true;
        }
        self.statuses.contains(&status)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentStatus {
    Loaded,
    Confirmed,
    Failed,
}

impl PaymentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loaded => "loaded",
            Self::Confirmed => "confirmed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "loaded" => Some(Self::Loaded),
            "confirmed" => Some(Self::Confirmed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Loaded,
    Confirmed,
    Failed,
    Rejected,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loaded => "loaded",
            Self::Confirmed => "confirmed",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "rejected" => Self::Rejected,
            "confirmed" => Self::Confirmed,
            "failed" => Self::Failed,
            // Existing scans stored before this change count as loaded.
            _ => Self::Loaded,
        }
    }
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
    /// Parsed receipt fields kept for later reconciliation against
    /// settlement reports.
    pub date_time: String,
    pub uti: String,
    pub rrn: String,
    pub auth_code: String,
    pub response_code: String,
    pub masked_pan_last4: Option<String>,
    pub tsn: Option<String>,
    pub profile_id: String,
    /// Planned S3 key for the scan video when a video upload was offered.
    pub video_object_key: Option<String>,
    /// False when the terminal had no terminal record (unknown terminal).
    pub terminal_known: bool,
    pub check_status: CheckStatus,
    pub vendor_id: Option<String>,
    /// Copied from the terminal record when the scan is saved. Existing
    /// scans without this attribute resolve it from the terminal on `/check`.
    pub terminal_user: Option<String>,
    pub confirmed_at: Option<String>,
    /// False for scans saved before callbacks were introduced, and for
    /// save-only scans. Confirming those must not enqueue callbacks.
    pub callbacks_eligible: bool,
    pub failure_reason: Option<String>,
    pub settled_amount_cents: Option<i64>,
    pub event_seq: u64,
    /// Internal only. Public status stays loaded while this is true.
    pub review: bool,
    pub receipt_day: String,
    pub matched_row_id: Option<String>,
    pub tolerant_match: bool,
    pub scanned_rrn: String,
    pub scanned_auth_code: String,
    pub settlement_rrn: Option<String>,
    /// Payment that holds the settlement row. Always the confirmed original.
    pub duplicate_of: Option<String>,
    /// Later conflicting reading kept for matching or review.
    pub later_reading_json: Option<String>,
}

impl ScanRecord {
    pub fn public_status(&self) -> &'static str {
        if self.review && self.check_status == CheckStatus::Loaded {
            "loaded"
        } else {
            self.check_status.as_str()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallbackMessage {
    pub internal_id: String,
    pub method_id: String,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettlementDirection {
    Credit,
    Debit,
}

impl SettlementDirection {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "credit" => Some(Self::Credit),
            "debit" => Some(Self::Debit),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Credit => "credit",
            Self::Debit => "debit",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettlementRow {
    pub source_row_id: String,
    pub terminal_id: String,
    pub rrn: String,
    pub amount_cents: i64,
    pub direction: String,
    pub transaction_time: String,
    pub settlement_date: String,
    #[serde(default)]
    pub auth_code: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SettlementDay {
    pub day: String,
    pub complete: bool,
    pub expected_count: u32,
    pub expected_total_cents: i64,
    pub overdue_logged: bool,
}

impl SettlementDay {
    pub fn consistent(&self, stored_count: u32, stored_total: i64) -> bool {
        self.complete
            && stored_count == self.expected_count
            && stored_total == self.expected_total_cents
    }
}

#[derive(Debug, Clone)]
pub struct SettlementRecord {
    pub row: SettlementRow,
    pub matched_internal_id: Option<String>,
    pub mismatch_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MismatchRecord {
    pub internal_id: String,
    pub source_row_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryState {
    Pending,
    Delivered,
    Failed,
    Skipped,
    Review,
}

impl DeliveryState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Delivered => "delivered",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Review => "review",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "delivered" => Self::Delivered,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            "review" => Self::Review,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DeliveryRecord {
    pub internal_id: String,
    pub method_id: String,
    pub status: String,
    pub method_kind: String,
    pub dedup_key: String,
    pub vendor_id: String,
    pub state: DeliveryState,
    pub attempts: u32,
    pub last_http_status: Option<u16>,
    pub last_attempt_at: Option<String>,
    pub delivered_at: Option<String>,
    pub external_ref: Option<String>,
    pub next_attempt_at: i64,
    pub first_attempt_at: Option<i64>,
    pub created_at: i64,
    pub lease_until: i64,
    pub queued: bool,
    /// Unix time after which a queued delivery is treated as lost and swept again.
    pub queued_until: i64,
}

impl DeliveryRecord {
    pub fn queue_hold_active(&self, now_unix: i64) -> bool {
        self.queued_until > now_unix
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResponse {
    pub payment_id: String,
    pub status: String,
    pub amount: String,
    pub currency: String,
    pub terminal_id: String,
    /// Vendor `display_name` when set, otherwise `vendor_id`. `null` when the
    /// scan has no vendor.
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_user: Option<String>,
    pub paid_at: String,
    pub scanned_at: String,
    pub confirmed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    pub event_seq: u64,
    pub delivery: String,
}

#[derive(Debug, Clone)]
pub struct CheckLimitRecord {
    pub miss_count: u32,
    pub window_start: i64,
    pub blocked_until: i64,
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AllowListSnapshot {
    pub compiled_cidrs: Vec<String>,
    pub lists: Vec<StoredAllowList>,
    pub hosts: Vec<StoredHostResolution>,
    pub updated_at: i64,
    pub usable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAllowList {
    pub url: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub entries: Vec<String>,
    pub checked_at: i64,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredHostResolution {
    pub hostname: String,
    pub addresses: Vec<String>,
    pub ttl_secs: u64,
    pub resolved_at: i64,
    pub expires_at: i64,
}

/// Slip date and time as RFC 3339 with the South African offset.
pub fn paid_at_from_receipt(date_time: &str) -> Option<String> {
    chrono::NaiveDateTime::parse_from_str(date_time, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .map(|dt| format!("{}+02:00", dt.format("%Y-%m-%dT%H:%M:%S")))
}

pub fn receipt_time_parseable(date_time: &str) -> bool {
    paid_at_from_receipt(date_time).is_some()
}

/// Trim whitespace and treat an empty value as absent.
pub fn optional_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

/// Public `/check` vendor label: non-empty `display_name`, otherwise `vendor_id`.
pub fn public_vendor_label(display_name: &str, vendor_id: &str) -> String {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        vendor_id.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn amount_from_cents(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

pub fn summarise_delivery(states: &[DeliveryState]) -> &'static str {
    if states.is_empty() {
        return "not_required";
    }
    if states.contains(&DeliveryState::Pending) {
        return "pending";
    }
    if states.contains(&DeliveryState::Failed) || states.contains(&DeliveryState::Review) {
        return "failed";
    }
    if states.iter().all(|s| *s == DeliveryState::Skipped) {
        return "pending";
    }
    "delivered"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_vendor_label_prefers_display_name() {
        assert_eq!(
            public_vendor_label("vendor-a.example.invalid", "vendor-demo-a"),
            "vendor-a.example.invalid"
        );
        assert_eq!(
            public_vendor_label("  Demo Vendor A  ", "vendor-demo-a"),
            "Demo Vendor A"
        );
        assert_eq!(public_vendor_label("", "vendor-demo-a"), "vendor-demo-a");
        assert_eq!(public_vendor_label("   ", "vendor-demo-a"), "vendor-demo-a");
    }

    #[test]
    fn optional_trimmed_treats_blank_as_none() {
        assert_eq!(optional_trimmed(None), None);
        assert_eq!(optional_trimmed(Some("")), None);
        assert_eq!(optional_trimmed(Some("  ")), None);
        assert_eq!(
            optional_trimmed(Some(" till-demo-1 ")).as_deref(),
            Some("till-demo-1")
        );
    }
}

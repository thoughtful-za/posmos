use std::collections::HashMap;
use std::sync::Arc;

use chrono::TimeZone;
use posmos_api::auth::sign_request;
use posmos_api::handler::{ApiRequest, ApiState};
use posmos_api::memory::MemoryBackend;
use posmos_core::parse_receipt;
use serde_json::Value;

const TOKEN: &str = "demo-client-token";
const HMAC: &str = "demo-hmac-secret-not-for-prod";

fn synthetic_receipt() -> String {
    // Fixed so the dedup hash does not change with the time of day.
    "\
POSMOS DEMO MERCHANT
TERMINAL ID: TERM-DEMO-001
DATE: 23/12/2026 TIME: 12:00:00
CARD: 000000******1234
UTI: 12345678-9012-4aaa-8000-000000000001
RRN: 123456789012
AUTH CODE: A1B2C3
RESPONSE CODE: 00
TSN: 000042
TOTAL: 125.50
APPROVED
"
    .to_string()
}

#[allow(clippy::type_complexity)]
fn state() -> (
    Arc<MemoryBackend>,
    ApiState<
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
    >,
) {
    let mut backend = MemoryBackend::demo();
    // The fixture receipt is fixed, so the age window must not depend on today.
    backend.flags.max_receipt_age_hours = 24 * 365 * 40;
    let backend = Arc::new(backend);
    let api = ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend.clone(),
        origin_verify_secret: None,
    };
    (backend, api)
}

fn signed(method: &str, path: &str, body: &[u8]) -> ApiRequest {
    let ts = chrono::Utc::now().timestamp().to_string();
    let sig = sign_request(HMAC, &ts, method, path, body);
    let mut headers = HashMap::new();
    headers.insert("authorization".into(), format!("Bearer {TOKEN}"));
    headers.insert("x-posmos-timestamp".into(), ts);
    headers.insert("x-posmos-signature".into(), sig);
    ApiRequest {
        method: method.into(),
        path: path.into(),
        headers,
        body: body.to_vec(),
        now_unix: chrono::Utc::now().timestamp(),
        source_ip: Some("203.0.113.10".into()),
    }
}

fn scan_body() -> Vec<u8> {
    let receipt = parse_receipt(&synthetic_receipt()).unwrap();
    serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "masked_pan_last4": receipt.masked_pan_last4,
        "tsn": receipt.tsn,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
        "video_content_type": "video/mp4",
        "video_content_length": 1024
    }))
    .unwrap()
}

#[tokio::test]
async fn rejects_missing_auth() {
    let (_b, api) = state();
    let resp = api
        .handle(ApiRequest {
            method: "GET".into(),
            path: "/v1/config".into(),
            headers: HashMap::new(),
            body: vec![],
            now_unix: chrono::Utc::now().timestamp(),
            source_ip: Some("203.0.113.10".into()),
        })
        .await;
    assert_eq!(resp.status, 401);
}

#[tokio::test]
async fn config_never_exposes_secrets_or_terminals() {
    let (_b, api) = state();
    let resp = api.handle(signed("GET", "/v1/config", b"")).await;
    assert_eq!(resp.status, 200);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["video_upload_enabled"], true);
    assert_eq!(v["fault_report_enabled"], true);
    assert!(v.get("webhook_url").is_none());
    assert!(v.get("hmac_secret").is_none());
    assert!(v.get("terminals").is_none());
    let raw = String::from_utf8(resp.body).unwrap();
    assert!(!raw.contains("TERM-DEMO-001"));
    assert!(!raw.contains("demo-hmac"));
}

#[tokio::test]
async fn scan_done_then_duplicate() {
    let (backend, api) = state();
    let body = scan_body();
    let first = api.handle(signed("POST", "/v1/scans", &body)).await;
    assert_eq!(first.status, 200);
    let v: Value = serde_json::from_slice(&first.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    assert!(v["internal_id"].as_str().unwrap().len() > 8);
    assert_eq!(v["payment_id"], v["internal_id"]);
    assert_eq!(v["payment_status"], "loaded");
    assert!(v["confirmed_at"].is_null());
    assert!(v["video_upload"]["url"]
        .as_str()
        .unwrap()
        .contains("media.example.invalid"));
    assert_eq!(backend.callback_count(), 1);

    let second = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v2: Value = serde_json::from_slice(&second.body).unwrap();
    assert_eq!(v2["outcome"], "Duplicate");
    assert_eq!(v2["internal_id"], v["internal_id"]);
    assert_eq!(backend.callback_count(), 1);
}

#[tokio::test]
async fn unknown_terminal_is_rejected() {
    let (_b, api) = state();
    let mut payload: Value = serde_json::from_slice(&scan_body()).unwrap();
    payload["terminal_id"] = Value::String("TERM-UNKNOWN-999".into());
    // dedup key no longer matches; validator rejects
    let body = serde_json::to_vec(&payload).unwrap();
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
}

#[tokio::test]
async fn unmasked_pan_is_rejected_without_echo() {
    let (_b, api) = state();
    let body = br#"{"terminal_id":"TERM-DEMO-001","uti":"0000000000001234"}"#;
    let resp = api.handle(signed("POST", "/v1/scans", body)).await;
    assert_eq!(resp.status, 400);
    let raw = String::from_utf8(resp.body).unwrap();
    assert!(!raw.contains("0000000000001234"));
}

#[tokio::test]
async fn faults_require_backend_flag_and_return_two_uploads() {
    let (_b, api) = state();
    let body = serde_json::to_vec(&serde_json::json!({
        "terminal_id": "TERM-DEMO-001",
        "reason": "ocr_failed",
        "video_content_type": "video/mp4",
        "video_content_length": 2048,
        "photo_content_type": "image/jpeg",
        "photo_content_length": 1024
    }))
    .unwrap();
    let resp = api.handle(signed("POST", "/v1/faults", &body)).await;
    assert_eq!(resp.status, 200);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(v["video_upload"]["url"].as_str().is_some());
    assert!(v["photo_upload"]["url"].as_str().is_some());
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let (_b, api) = state();
    let body = vec![b'a'; 9000];
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    assert_eq!(resp.status, 413);
}

fn unknown_terminal_body(terminal_id: &str) -> Vec<u8> {
    let text = synthetic_receipt().replace("TERM-DEMO-001", terminal_id);
    let receipt = parse_receipt(&text).unwrap();
    assert_eq!(receipt.terminal_id, terminal_id);
    serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "masked_pan_last4": receipt.masked_pan_last4,
        "tsn": receipt.tsn,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
        "video_content_type": "video/mp4",
        "video_content_length": 1024
    }))
    .unwrap()
}

fn demo_backend() -> MemoryBackend {
    let mut backend = MemoryBackend::demo();
    backend.flags.max_receipt_age_hours = 24 * 365 * 40;
    backend
}

#[allow(clippy::type_complexity)]
fn open_state() -> (
    Arc<MemoryBackend>,
    ApiState<
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
    >,
) {
    let mut backend = demo_backend();
    backend.flags.allow_unknown_terminals = true;
    let backend = Arc::new(backend);
    let api = ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend.clone(),
        origin_verify_secret: None,
    };
    (backend, api)
}

#[tokio::test]
async fn unknown_terminal_with_valid_dedup_is_rejected_by_default() {
    let (backend, api) = state();
    let body = unknown_terminal_body("99999999");
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
    assert_eq!(backend.callback_count(), 0);
}

#[tokio::test]
async fn unknown_terminal_accepted_when_flag_enabled_without_webhook() {
    let (backend, api) = open_state();
    let body = unknown_terminal_body("99999999");
    let payload: Value = serde_json::from_slice(&body).unwrap();
    let dedup = payload["dedup_key"].as_str().unwrap().to_string();

    let first = api.handle(signed("POST", "/v1/scans", &body)).await;
    assert_eq!(first.status, 200);
    let v: Value = serde_json::from_slice(&first.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    assert!(v["video_upload"]["url"].as_str().is_some());
    assert_eq!(backend.callback_count(), 0);

    let stored = backend.stored_scan(&dedup).expect("scan stored");
    assert_eq!(stored.terminal_id, "99999999");
    assert!(!stored.terminal_known);
    assert_eq!(stored.currency, "ZAR");
    assert_eq!(stored.auth_code, payload["auth_code"].as_str().unwrap());
    assert_eq!(stored.rrn, payload["rrn"].as_str().unwrap());
    assert_eq!(stored.date_time, payload["date_time"].as_str().unwrap());
    assert_eq!(
        stored.video_object_key.as_deref(),
        Some(format!("scans/{}/video.mp4", stored.internal_id).as_str())
    );

    let second = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v2: Value = serde_json::from_slice(&second.body).unwrap();
    assert_eq!(v2["outcome"], "Duplicate");
    assert_eq!(v2["internal_id"], v["internal_id"]);
    assert_eq!(backend.callback_count(), 0);
}

#[tokio::test]
async fn unknown_terminal_invalid_format_still_rejected_when_flag_enabled() {
    let (_b, api) = open_state();
    let mut payload: Value = serde_json::from_slice(&unknown_terminal_body("99999999")).unwrap();
    payload["response_code"] = Value::String("05".into());
    let body = serde_json::to_vec(&payload).unwrap();
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
}

#[tokio::test]
async fn disabled_terminal_rejected_even_when_flag_enabled() {
    let mut backend = demo_backend();
    backend.flags.allow_unknown_terminals = true;
    backend.terminals.get_mut("TERM-DEMO-001").unwrap().enabled = false;
    let backend = Arc::new(backend);
    let api = ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend.clone(),
        origin_verify_secret: None,
    };
    let body = scan_body();
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
}

#[tokio::test]
async fn known_terminal_without_webhook_is_stored_without_callback() {
    let backend = demo_backend();
    backend
        .vendors
        .lock()
        .unwrap()
        .get_mut("vendor-demo-a")
        .unwrap()
        .callback_url = None;
    let backend = Arc::new(backend);
    let api = ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend.clone(),
        origin_verify_secret: None,
    };
    let body = scan_body();
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    assert_eq!(backend.callback_count(), 0);
}

#[tokio::test]
async fn known_terminal_still_dispatches_callback_when_flag_enabled() {
    let (backend, api) = open_state();
    let body = scan_body();
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    assert_eq!(backend.callback_count(), 1);
}

#[tokio::test]
async fn card_number_in_any_field_is_rejected() {
    let (_b, api) = state();
    let receipt = parse_receipt(&synthetic_receipt()).unwrap();
    let base = serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
    });
    for (field, value) in [
        ("rrn", serde_json::json!("4000000000000002")),
        ("note", serde_json::json!("4000000000000002")),
        ("total_amount_cents", serde_json::json!(4000000000000002i64)),
    ] {
        let mut payload = base.clone();
        payload[field] = value;
        let body = serde_json::to_vec(&payload).unwrap();
        let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
        assert_eq!(resp.status, 400, "{field}");
    }
    let fault = serde_json::to_vec(&serde_json::json!({
        "terminal_id": "TERM-DEMO-001",
        "reason": "CARD4000000000000002",
        "video_content_type": "video/mp4",
        "video_content_length": 2048,
        "photo_content_type": "image/jpeg",
        "photo_content_length": 1024
    }))
    .unwrap();
    let resp = api.handle(signed("POST", "/v1/faults", &fault)).await;
    assert_eq!(resp.status, 400);
    let bad = api.handle(signed("POST", "/v1/scans", b"not-json")).await;
    assert_eq!(bad.status, 400);
}

#[tokio::test]
async fn fixed_receipt_hash_with_a_long_digit_run_is_accepted() {
    let (_b, api) = state();
    let text = synthetic_receipt().replace("123456789012", "000000100067");
    let receipt = parse_receipt(&text).unwrap();
    let body = serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "masked_pan_last4": receipt.masked_pan_last4,
        "tsn": receipt.tsn,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
        "video_content_type": "video/mp4",
        "video_content_length": 1024
    }))
    .unwrap();
    let payload: Value = serde_json::from_slice(&body).unwrap();
    let key = payload["dedup_key"].as_str().unwrap();
    assert!(
        key.as_bytes()
            .windows(13)
            .any(|window| window.iter().all(u8::is_ascii_digit)),
        "fixture hash must contain a 13-digit run"
    );
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    assert_eq!(resp.status, 200);
}

fn check_req(path: &str, ip: &str) -> ApiRequest {
    ApiRequest {
        method: "GET".into(),
        path: path.into(),
        headers: HashMap::new(),
        body: vec![],
        now_unix: 1_800_000_000,
        source_ip: Some(ip.into()),
    }
}

fn cache_control(resp: &posmos_api::handler::ApiResponse) -> &str {
    resp.headers
        .iter()
        .find(|(name, _)| name == "cache-control")
        .map(|(_, value)| value.as_str())
        .expect("cache-control")
}

#[tokio::test]
async fn check_returns_allow_listed_fields_only() {
    let (_b, api) = state();
    let scan = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    let id = created["payment_id"].as_str().unwrap();
    let resp = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    assert_eq!(resp.status, 200);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "amount",
            "confirmed_at",
            "currency",
            "delivery",
            "event_seq",
            "paid_at",
            "payment_id",
            "scanned_at",
            "status",
            "terminal_id",
            "vendor"
        ]
    );
    assert_eq!(v["status"], "loaded");
    assert_eq!(cache_control(&resp), "public, max-age=60");
    assert_eq!(v["amount"], "125.50");
    assert_eq!(v["vendor"], "Demo Vendor A");
    assert!(v.get("terminal_user").is_none());
    assert!(v.get("internal_id").is_none());
    assert!(v.get("rrn").is_none());
    assert!(v.get("settled_amount_cents").is_none());
    assert!(v.get("duplicate_of").is_none());
    assert!(resp.headers.iter().any(|(k, _)| k == "x-robots-tag"));
}

#[tokio::test]
async fn tenth_check_miss_blocks_and_success_does_not_reset() {
    let (_b, api) = state();
    let scan = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    let id = created["payment_id"].as_str().unwrap().to_string();
    for i in 0..9 {
        let path = if i % 2 == 0 {
            "/check/not-a-uuid".to_string()
        } else {
            "/check/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".to_string()
        };
        let resp = api.handle(check_req(&path, "198.51.100.20")).await;
        assert_eq!(resp.status, 404, "miss {i}");
    }
    let ok = api
        .handle(check_req(&format!("/check/{id}"), "198.51.100.20"))
        .await;
    assert_eq!(ok.status, 200);
    let tenth = api
        .handle(check_req("/check/not-a-uuid", "198.51.100.20"))
        .await;
    assert_eq!(tenth.status, 404);
    let blocked = api
        .handle(check_req(&format!("/check/{id}"), "198.51.100.20"))
        .await;
    assert_eq!(blocked.status, 429);
    assert!(blocked.headers.iter().any(|(k, _)| k == "retry-after"));
}

#[tokio::test]
async fn misread_uti_repeat_returns_original_payment_id() {
    let (_b, api) = state();
    let first = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&first.body).unwrap();
    let original = created["payment_id"].as_str().unwrap().to_string();
    let receipt = parse_receipt(&synthetic_receipt()).unwrap();
    let mut misread = receipt.clone();
    misread.uti = "12345678-9012-4aaa-8000-000000000007".into();
    misread.dedup_key = posmos_core::compute_dedup_key(&misread);
    let body = serde_json::to_vec(&serde_json::json!({
        "date_time": misread.date_time,
        "terminal_id": misread.terminal_id,
        "uti": misread.uti,
        "rrn": misread.rrn,
        "auth_code": misread.auth_code,
        "response_code": misread.response_code,
        "total_amount_cents": misread.total_amount_cents,
        "masked_pan_last4": misread.masked_pan_last4,
        "tsn": misread.tsn,
        "dedup_key": misread.dedup_key,
        "profile_id": misread.profile_id,
    }))
    .unwrap();
    let second = api.handle(signed("POST", "/v1/scans", &body)).await;
    let again: Value = serde_json::from_slice(&second.body).unwrap();
    assert_eq!(again["outcome"], "Duplicate");
    assert_eq!(again["payment_id"], original);
}

fn receipt_body(rrn: &str) -> (Vec<u8>, String) {
    let text = synthetic_receipt().replace("123456789012", rrn);
    let receipt = parse_receipt(&text).unwrap();
    let body = serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "masked_pan_last4": receipt.masked_pan_last4,
        "tsn": receipt.tsn,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
    }))
    .unwrap();
    (body, receipt.dedup_key)
}

#[tokio::test]
async fn scan_response_includes_duplicate_of_for_same_vendor() {
    let (backend, api) = state();
    let first = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&first.body).unwrap();
    let original = created["payment_id"].as_str().unwrap().to_string();
    let (body, dedup) = receipt_body("123456789013");
    let receipt =
        parse_receipt(&synthetic_receipt().replace("123456789012", "123456789013")).unwrap();
    let mut dup = backend.stored_scan_by_id(&original).unwrap();
    dup.dedup_key = dedup;
    dup.internal_id = "bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    dup.rrn = receipt.rrn;
    dup.check_status = posmos_api::models::CheckStatus::Failed;
    dup.failure_reason = Some("duplicate".into());
    dup.duplicate_of = Some(original.clone());
    dup.event_seq = 2;
    backend.insert_legacy_scan(dup);
    let again = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&again.body).unwrap();
    assert_eq!(v["payment_id"], "bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee");
    assert_eq!(v["duplicate_of"], original);
    assert_eq!(v["failure_reason"], "duplicate");
}

#[tokio::test]
async fn other_vendor_scan_omits_duplicate_of() {
    let mut backend = demo_backend();
    backend.vendor_keys.insert(
        "vendor-demo-b".into(),
        vec![posmos_api::models::VendorKey {
            vendor_id: "vendor-demo-b".into(),
            key_id: "key-b".into(),
            token_sha256_hex: posmos_api::auth::sha256_hex("vendor-b-token"),
            hmac_secret: "vendor-b-hmac-not-for-prod".into(),
            enabled: true,
        }],
    );
    backend.vendors.lock().unwrap().insert(
        "vendor-demo-b".into(),
        posmos_api::models::VendorRecord {
            vendor_id: "vendor-demo-b".into(),
            display_name: "Demo Vendor B".into(),
            enabled: true,
            max_receipt_age_hours: None,
            receipt_age_until_end_of_day: false,
            callback_url: None,
            callback_secret: None,
            callback_statuses: vec![],
        },
    );
    backend.terminals.insert(
        "TERM-DEMO-002".into(),
        posmos_api::models::TerminalRecord {
            terminal_id: "TERM-DEMO-002".into(),
            enabled: true,
            vendor_id: Some("vendor-demo-b".into()),
            currency: "XXX".into(),
            terminal_user: None,
        },
    );
    let backend = Arc::new(backend);
    let api = ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend.clone(),
        origin_verify_secret: None,
    };
    let first = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let original = serde_json::from_slice::<Value>(&first.body).unwrap()["payment_id"]
        .as_str()
        .unwrap()
        .to_string();
    let text = synthetic_receipt()
        .replace("TERM-DEMO-001", "TERM-DEMO-002")
        .replace("123456789012", "123456789013");
    let receipt = parse_receipt(&text).unwrap();
    let mut dup = backend.stored_scan_by_id(&original).unwrap();
    dup.dedup_key = receipt.dedup_key.clone();
    dup.internal_id = "cccccccc-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    dup.terminal_id = receipt.terminal_id.clone();
    dup.rrn = receipt.rrn.clone();
    dup.vendor_id = Some("vendor-demo-b".into());
    dup.check_status = posmos_api::models::CheckStatus::Failed;
    dup.failure_reason = Some("duplicate".into());
    dup.duplicate_of = Some(original);
    backend.insert_legacy_scan(dup);
    let body = serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
    }))
    .unwrap();
    let ts = chrono::Utc::now().timestamp().to_string();
    let sig = sign_request(
        "vendor-b-hmac-not-for-prod",
        &ts,
        "POST",
        "/v1/scans",
        &body,
    );
    let mut headers = HashMap::new();
    headers.insert("authorization".into(), "Bearer vendor-b-token".into());
    headers.insert("x-posmos-timestamp".into(), ts);
    headers.insert("x-posmos-signature".into(), sig);
    let resp = api
        .handle(ApiRequest {
            method: "POST".into(),
            path: "/v1/scans".into(),
            headers,
            body,
            now_unix: chrono::Utc::now().timestamp(),
            source_ip: None,
        })
        .await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Duplicate");
    assert!(v.get("duplicate_of").is_none());
}

#[tokio::test]
async fn vendor_key_cannot_submit_another_vendors_terminal() {
    let mut backend = demo_backend();
    backend.vendor_keys.insert(
        "vendor-demo-a".into(),
        vec![posmos_api::models::VendorKey {
            vendor_id: "vendor-demo-a".into(),
            key_id: "key-1".into(),
            token_sha256_hex: posmos_api::auth::sha256_hex("vendor-a-token"),
            hmac_secret: "vendor-a-hmac-not-for-prod".into(),
            enabled: true,
        }],
    );
    backend.vendors.lock().unwrap().insert(
        "vendor-demo-b".into(),
        posmos_api::models::VendorRecord {
            vendor_id: "vendor-demo-b".into(),
            display_name: "Demo Vendor B".into(),
            enabled: true,
            max_receipt_age_hours: None,
            receipt_age_until_end_of_day: false,
            callback_url: None,
            callback_secret: None,
            callback_statuses: vec![],
        },
    );
    backend.terminals.insert(
        "TERM-DEMO-002".into(),
        posmos_api::models::TerminalRecord {
            terminal_id: "TERM-DEMO-002".into(),
            enabled: true,
            vendor_id: Some("vendor-demo-b".into()),
            currency: "XXX".into(),
            terminal_user: None,
        },
    );
    let backend = Arc::new(backend);
    let api = ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend.clone(),
        origin_verify_secret: None,
    };
    let body = unknown_terminal_body("TERM-DEMO-002");
    let ts = chrono::Utc::now().timestamp().to_string();
    let sig = sign_request(
        "vendor-a-hmac-not-for-prod",
        &ts,
        "POST",
        "/v1/scans",
        &body,
    );
    let mut headers = HashMap::new();
    headers.insert("authorization".into(), "Bearer vendor-a-token".into());
    headers.insert("x-posmos-timestamp".into(), ts);
    headers.insert("x-posmos-signature".into(), sig);
    let resp = api
        .handle(ApiRequest {
            method: "POST".into(),
            path: "/v1/scans".into(),
            headers,
            body,
            now_unix: chrono::Utc::now().timestamp(),
            source_ip: None,
        })
        .await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
    assert_eq!(v["reason"], "terminal_not_allowed");
    assert!(v["payment_id"].is_null());
    assert_eq!(backend.scan_count(), 0);
}

#[tokio::test]
async fn queue_failure_keeps_pending_delivery() {
    let (backend, api) = state();
    *backend.fail_enqueue.lock().unwrap() = true;
    let body = scan_body();
    let payload: Value = serde_json::from_slice(&body).unwrap();
    let dedup = payload["dedup_key"].as_str().unwrap().to_string();
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    let stored = backend.stored_scan(&dedup).unwrap();
    let delivery = backend
        .delivery(&stored.internal_id, "callback", "loaded#-#1")
        .expect("pending delivery stored");
    assert_eq!(delivery.state, posmos_api::models::DeliveryState::Pending);
    *backend.fail_enqueue.lock().unwrap() = false;
    let second = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v2: Value = serde_json::from_slice(&second.body).unwrap();
    assert_eq!(v2["outcome"], "Duplicate");
    assert!(backend.callback_count() >= 1);
}

fn vendor_key(
    vendor_id: &str,
    key_id: &str,
    token: &str,
    hmac: &str,
    enabled: bool,
) -> posmos_api::models::VendorKey {
    posmos_api::models::VendorKey {
        vendor_id: vendor_id.into(),
        key_id: key_id.into(),
        token_sha256_hex: posmos_api::auth::sha256_hex(token),
        hmac_secret: hmac.into(),
        enabled,
    }
}

fn signed_as(token: &str, hmac: &str, method: &str, path: &str, body: &[u8]) -> ApiRequest {
    let ts = chrono::Utc::now().timestamp().to_string();
    let sig = sign_request(hmac, &ts, method, path, body);
    let mut headers = HashMap::new();
    headers.insert("authorization".into(), format!("Bearer {token}"));
    headers.insert("x-posmos-timestamp".into(), ts);
    headers.insert("x-posmos-signature".into(), sig);
    ApiRequest {
        method: method.into(),
        path: path.into(),
        headers,
        body: body.to_vec(),
        now_unix: chrono::Utc::now().timestamp(),
        source_ip: Some("203.0.113.10".into()),
    }
}

fn api_for(
    backend: Arc<MemoryBackend>,
) -> ApiState<
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
> {
    ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend,
        origin_verify_secret: None,
    }
}

#[tokio::test]
async fn two_vendor_keys_work_and_a_disabled_key_does_not() {
    let mut backend = demo_backend();
    backend.vendor_keys.insert(
        "vendor-demo-a".into(),
        vec![
            vendor_key(
                "vendor-demo-a",
                "key-1",
                "vendor-a-token-1",
                "vendor-a-hmac-1",
                true,
            ),
            vendor_key(
                "vendor-demo-a",
                "key-2",
                "vendor-a-token-2",
                "vendor-a-hmac-2",
                true,
            ),
        ],
    );
    let backend = Arc::new(backend);
    let api = api_for(backend.clone());
    let first = api
        .handle(signed_as(
            "vendor-a-token-1",
            "vendor-a-hmac-1",
            "POST",
            "/v1/scans",
            &scan_body(),
        ))
        .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&first.body).unwrap()["outcome"],
        "Done"
    );
    let second = api
        .handle(signed_as(
            "vendor-a-token-2",
            "vendor-a-hmac-2",
            "GET",
            "/v1/config",
            b"",
        ))
        .await;
    assert_eq!(second.status, 200);
    let mut disabled = demo_backend();
    disabled.vendor_keys.insert(
        "vendor-demo-a".into(),
        vec![vendor_key(
            "vendor-demo-a",
            "key-1",
            "vendor-a-token-1",
            "vendor-a-hmac-1",
            false,
        )],
    );
    let disabled = Arc::new(disabled);
    let api = api_for(disabled);
    let denied = api
        .handle(signed_as(
            "vendor-a-token-1",
            "vendor-a-hmac-1",
            "GET",
            "/v1/config",
            b"",
        ))
        .await;
    assert_eq!(denied.status, 401);
}

#[tokio::test]
async fn disabled_vendor_cannot_submit_and_open_client_saves_only() {
    let mut backend = demo_backend();
    backend
        .vendors
        .lock()
        .unwrap()
        .get_mut("vendor-demo-a")
        .unwrap()
        .enabled = false;
    backend.vendor_keys.insert(
        "vendor-demo-a".into(),
        vec![vendor_key(
            "vendor-demo-a",
            "key-1",
            "vendor-a-token-1",
            "vendor-a-hmac-1",
            true,
        )],
    );
    let backend = Arc::new(backend);
    let api = api_for(backend.clone());
    let denied = api
        .handle(signed_as(
            "vendor-a-token-1",
            "vendor-a-hmac-1",
            "POST",
            "/v1/scans",
            &scan_body(),
        ))
        .await;
    assert_eq!(denied.status, 401);
    assert_eq!(backend.scan_count(), 0);

    let saved = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let v: Value = serde_json::from_slice(&saved.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    assert_eq!(backend.callback_count(), 0);
    let id = v["payment_id"].as_str().unwrap();
    let check = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    let body: Value = serde_json::from_slice(&check.body).unwrap();
    assert_eq!(body["delivery"], "not_required");
}

#[tokio::test]
async fn missing_callback_url_is_not_required_and_later_url_skips_old_scans() {
    let backend = demo_backend();
    backend
        .vendors
        .lock()
        .unwrap()
        .get_mut("vendor-demo-a")
        .unwrap()
        .callback_url = None;
    let backend = Arc::new(backend);
    let api = api_for(backend.clone());
    let first = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&first.body).unwrap();
    assert_eq!(created["outcome"], "Done");
    assert_eq!(backend.callback_count(), 0);
    let id = created["payment_id"].as_str().unwrap().to_string();
    let check = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&check.body).unwrap()["delivery"],
        "not_required"
    );
    backend
        .vendors
        .lock()
        .unwrap()
        .get_mut("vendor-demo-a")
        .unwrap()
        .callback_url = Some("https://callbacks.example.invalid/posmos".into());
    let text = synthetic_receipt()
        .replace("123456789012", "123456789099")
        .replace(
            "12345678-9012-4aaa-8000-000000000001",
            "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
        );
    let receipt = parse_receipt(&text).unwrap();
    let body = serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
    }))
    .unwrap();
    let second = api.handle(signed("POST", "/v1/scans", &body)).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&second.body).unwrap()["outcome"],
        "Done"
    );
    assert_eq!(backend.callback_count(), 1);
    let old = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&old.body).unwrap()["delivery"],
        "not_required"
    );
}

#[tokio::test]
async fn invalid_callback_config_still_saves_the_scan() {
    let backend = demo_backend();
    backend
        .vendors
        .lock()
        .unwrap()
        .get_mut("vendor-demo-a")
        .unwrap()
        .callback_url = Some("http://callbacks.example.invalid/posmos".into());
    let backend = Arc::new(backend);
    let api = api_for(backend.clone());
    let resp = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    assert_eq!(backend.scan_count(), 1);
    assert_eq!(backend.callback_count(), 0);
}

#[tokio::test]
async fn vendor_can_choose_callback_statuses() {
    let backend = demo_backend();
    backend
        .vendors
        .lock()
        .unwrap()
        .get_mut("vendor-demo-a")
        .unwrap()
        .callback_statuses = vec![posmos_api::models::PaymentStatus::Confirmed];
    let backend = Arc::new(backend);
    let api = api_for(backend.clone());
    let resp = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&resp.body).unwrap()["outcome"],
        "Done"
    );
    assert_eq!(backend.callback_count(), 0);
}

#[tokio::test]
async fn duplicate_of_confirmed_payment_returns_confirmed_status() {
    let (backend, api) = state();
    let first = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&first.body).unwrap();
    let id = created["payment_id"].as_str().unwrap().to_string();
    let stored = backend.stored_scan_by_id(&id).unwrap();
    posmos_api::settlement::ingest_rows(
        backend.as_ref(),
        backend.as_ref(),
        backend.as_ref(),
        backend.as_ref(),
        backend.as_ref(),
        backend.as_ref(),
        vec![posmos_api::models::SettlementRow {
            source_row_id: "row-demo-1".into(),
            terminal_id: stored.terminal_id.clone(),
            rrn: stored.rrn.clone(),
            amount_cents: stored.amount_cents,
            direction: "credit".into(),
            transaction_time: stored.date_time.clone(),
            settlement_date: stored.receipt_day.clone(),
            auth_code: Some(stored.auth_code.clone()),
        }],
    )
    .await
    .unwrap();
    let again = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let v: Value = serde_json::from_slice(&again.body).unwrap();
    assert_eq!(v["outcome"], "Duplicate");
    assert_eq!(v["payment_id"], id);
    assert_eq!(v["internal_id"], id);
    assert_eq!(v["payment_status"], "confirmed");
    assert!(v["confirmed_at"].as_str().is_some());
}

#[tokio::test]
async fn too_old_receipt_has_its_own_reason() {
    let mut backend = MemoryBackend::demo();
    backend.flags.max_receipt_age_hours = 1;
    let backend = Arc::new(backend);
    let api = api_for(backend);
    let resp = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
    assert_eq!(v["reason"], "receipt_too_old");
    assert!(v["payment_id"].is_null());
}

#[tokio::test]
async fn check_not_found_bodies_match_and_limit_store_failure_is_503() {
    let (backend, api) = state();
    let malformed = api
        .handle(check_req("/check/not-a-uuid", "198.51.100.30"))
        .await;
    let missing = api
        .handle(check_req(
            "/check/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "198.51.100.31",
        ))
        .await;
    assert_eq!(malformed.status, 404);
    assert_eq!(missing.status, 404);
    assert_eq!(malformed.body, missing.body);
    *backend.fail_limits.lock().unwrap() = true;
    let unavailable = api
        .handle(check_req(
            "/check/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "198.51.100.32",
        ))
        .await;
    assert_eq!(unavailable.status, 503);
    let scan = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    assert_eq!(scan.status, 200);
}

#[tokio::test]
async fn other_vendor_same_slip_does_not_reveal_payment_id() {
    let mut backend = demo_backend();
    backend.vendor_keys.insert(
        "vendor-demo-b".into(),
        vec![vendor_key(
            "vendor-demo-b",
            "key-b",
            "vendor-b-token",
            "vendor-b-hmac-not-for-prod",
            true,
        )],
    );
    backend.vendors.lock().unwrap().insert(
        "vendor-demo-b".into(),
        posmos_api::models::VendorRecord {
            vendor_id: "vendor-demo-b".into(),
            display_name: "Demo Vendor B".into(),
            enabled: true,
            max_receipt_age_hours: None,
            receipt_age_until_end_of_day: false,
            callback_url: None,
            callback_secret: None,
            callback_statuses: vec![],
        },
    );
    backend.terminals.insert(
        "TERM-DEMO-002".into(),
        posmos_api::models::TerminalRecord {
            terminal_id: "TERM-DEMO-002".into(),
            enabled: true,
            vendor_id: Some("vendor-demo-b".into()),
            currency: "XXX".into(),
            terminal_user: None,
        },
    );
    let backend = Arc::new(backend);
    let api = api_for(backend.clone());
    let first = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&first.body).unwrap()["outcome"],
        "Done"
    );
    let text = synthetic_receipt().replace("TERM-DEMO-001", "TERM-DEMO-002");
    let receipt = parse_receipt(&text).unwrap();
    let body = serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
    }))
    .unwrap();
    let resp = api
        .handle(signed_as(
            "vendor-b-token",
            "vendor-b-hmac-not-for-prod",
            "POST",
            "/v1/scans",
            &body,
        ))
        .await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
    assert_eq!(v["reason"], "terminal_not_allowed");
    assert!(v["payment_id"].is_null());
    assert_eq!(backend.scan_count(), 1);
}

#[tokio::test]
async fn rejected_scan_is_not_a_payment_on_check() {
    let (backend, api) = state();
    let mut scan = posmos_api::models::ScanRecord {
        dedup_key: "dedup-rejected".into(),
        internal_id: "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into(),
        terminal_id: "TERM-DEMO-001".into(),
        amount_cents: 12550,
        currency: "XXX".into(),
        scanned_at: "2026-12-21T00:01:02Z".into(),
        outcome: posmos_api::models::ScanOutcome::Rejected,
        date_time: "2026-12-20T23:59:01".into(),
        uti: "12345678-9012-4aaa-8000-000000000001".into(),
        rrn: "123456789012".into(),
        auth_code: "A1B2C3".into(),
        response_code: "00".into(),
        masked_pan_last4: None,
        tsn: None,
        profile_id: "emv-thermal-v1".into(),
        video_object_key: None,
        terminal_known: true,
        check_status: posmos_api::models::CheckStatus::Rejected,
        vendor_id: Some("vendor-demo-a".into()),
        terminal_user: None,
        confirmed_at: None,
        callbacks_eligible: false,
        failure_reason: None,
        settled_amount_cents: None,
        event_seq: 1,
        review: false,
        receipt_day: "2026-12-20".into(),
        matched_row_id: None,
        tolerant_match: false,
        scanned_rrn: "123456789012".into(),
        scanned_auth_code: "A1B2C3".into(),
        settlement_rrn: None,
        duplicate_of: None,
        later_reading_json: None,
    };
    backend.insert_legacy_scan(scan.clone());
    let resp = api
        .handle(check_req(
            "/check/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "198.51.100.40",
        ))
        .await;
    assert_eq!(resp.status, 404);
    scan.internal_id = "bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
}

#[tokio::test]
async fn check_ignores_forged_forwarding_headers() {
    let (_b, api) = state();
    let mut req = check_req("/check/not-a-uuid", "198.51.100.50");
    req.headers
        .insert("x-forwarded-for".into(), "203.0.113.99".into());
    let resp = api.handle(req).await;
    assert_eq!(resp.status, 404);
}

#[tokio::test]
async fn existing_open_client_still_submits() {
    let (_b, api) = state();
    let resp = api.handle(signed("GET", "/v1/config", b"")).await;
    assert_eq!(resp.status, 200);
    let scan = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&scan.body).unwrap()["outcome"],
        "Done"
    );
}

fn sast_unix(date_time: &str) -> i64 {
    let naive = chrono::NaiveDateTime::parse_from_str(date_time, "%Y-%m-%dT%H:%M:%S").unwrap();
    let offset = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
    offset.from_local_datetime(&naive).unwrap().timestamp()
}

fn signed_at(method: &str, path: &str, body: &[u8], now_unix: i64) -> ApiRequest {
    let ts = now_unix.to_string();
    let sig = sign_request(HMAC, &ts, method, path, body);
    let mut headers = HashMap::new();
    headers.insert("authorization".into(), format!("Bearer {TOKEN}"));
    headers.insert("x-posmos-timestamp".into(), ts);
    headers.insert("x-posmos-signature".into(), sig);
    ApiRequest {
        method: method.into(),
        path: path.into(),
        headers,
        body: body.to_vec(),
        now_unix,
        source_ip: Some("203.0.113.10".into()),
    }
}

fn scan_body_at(date_time: &str, rrn: &str) -> Vec<u8> {
    let mut receipt = parse_receipt(&synthetic_receipt()).unwrap();
    receipt.date_time = date_time.to_string();
    receipt.rrn = rrn.to_string();
    receipt.dedup_key = posmos_core::compute_dedup_key(&receipt);
    serde_json::to_vec(&serde_json::json!({
        "date_time": receipt.date_time,
        "terminal_id": receipt.terminal_id,
        "uti": receipt.uti,
        "rrn": receipt.rrn,
        "auth_code": receipt.auth_code,
        "response_code": receipt.response_code,
        "total_amount_cents": receipt.total_amount_cents,
        "masked_pan_last4": receipt.masked_pan_last4,
        "tsn": receipt.tsn,
        "dedup_key": receipt.dedup_key,
        "profile_id": receipt.profile_id,
        "video_content_type": "video/mp4",
        "video_content_length": 1024
    }))
    .unwrap()
}

fn backend_with_age(hours: u32, until_end_of_day: bool) -> MemoryBackend {
    let mut backend = demo_backend();
    backend.flags.max_receipt_age_hours = 1;
    let mut vendors = backend.vendors.lock().unwrap();
    let vendor = vendors.get_mut("vendor-demo-a").unwrap();
    vendor.max_receipt_age_hours = Some(hours);
    vendor.receipt_age_until_end_of_day = until_end_of_day;
    drop(vendors);
    backend
}

async fn scan_outcome_at(
    hours: u32,
    until_end_of_day: bool,
    receipt_time: &str,
    now: &str,
    rrn: &str,
) -> Value {
    let backend = Arc::new(backend_with_age(hours, until_end_of_day));
    let api = api_for(backend);
    let body = scan_body_at(receipt_time, rrn);
    let resp = api
        .handle(signed_at("POST", "/v1/scans", &body, sast_unix(now)))
        .await;
    serde_json::from_slice(&resp.body).unwrap()
}

#[tokio::test]
async fn end_of_day_accepts_monday_receipts_until_thursday_midnight() {
    for (receipt, rrn) in [
        ("2026-11-02T00:00:00", "123456789101"),
        ("2026-11-02T09:00:00", "123456789102"),
        ("2026-11-02T23:55:00", "123456789103"),
    ] {
        let accepted = scan_outcome_at(72, true, receipt, "2026-11-05T23:59:59", rrn).await;
        assert_eq!(accepted["outcome"], "Done", "{receipt}");
        let rejected_rrn = match rrn {
            "123456789101" => "123456789201",
            "123456789102" => "123456789202",
            _ => "123456789203",
        };
        let rejected =
            scan_outcome_at(72, true, receipt, "2026-11-06T00:00:00", rejected_rrn).await;
        assert_eq!(rejected["outcome"], "Rejected", "{receipt}");
        assert_eq!(rejected["reason"], "receipt_too_old", "{receipt}");
    }
}

#[tokio::test]
async fn end_of_day_still_rejects_receipts_more_than_two_hours_ahead() {
    let rejected = scan_outcome_at(
        72,
        true,
        "2026-11-02T15:00:01",
        "2026-11-02T12:00:00",
        "123456789104",
    )
    .await;
    assert_eq!(rejected["outcome"], "Rejected");
    assert_eq!(rejected["reason"], "receipt_too_old");
}

#[tokio::test]
async fn flat_hour_window_rejects_before_end_of_day_when_flag_is_off() {
    let still_valid = scan_outcome_at(
        72,
        false,
        "2026-11-02T09:00:00",
        "2026-11-05T09:30:00",
        "123456789105",
    )
    .await;
    assert_eq!(still_valid["outcome"], "Done");

    let expired = scan_outcome_at(
        72,
        false,
        "2026-11-02T09:00:00",
        "2026-11-05T10:00:00",
        "123456789106",
    )
    .await;
    assert_eq!(expired["outcome"], "Rejected");
    assert_eq!(expired["reason"], "receipt_too_old");

    let thursday_night = scan_outcome_at(
        72,
        false,
        "2026-11-02T09:00:00",
        "2026-11-05T23:59:59",
        "123456789107",
    )
    .await;
    assert_eq!(thursday_night["outcome"], "Rejected");
    assert_eq!(thursday_night["reason"], "receipt_too_old");
}

fn loaded_legacy_scan(payment_id: &str) -> posmos_api::models::ScanRecord {
    posmos_api::models::ScanRecord {
        dedup_key: format!("dedup-{payment_id}"),
        internal_id: payment_id.into(),
        terminal_id: "TERM-DEMO-001".into(),
        amount_cents: 12550,
        currency: "XXX".into(),
        scanned_at: "2026-12-21T00:01:02Z".into(),
        outcome: posmos_api::models::ScanOutcome::Done,
        date_time: "2026-12-20T23:59:01".into(),
        uti: "12345678-9012-4aaa-8000-000000000001".into(),
        rrn: "123456789012".into(),
        auth_code: "A1B2C3".into(),
        response_code: "00".into(),
        masked_pan_last4: None,
        tsn: None,
        profile_id: "emv-thermal-v1".into(),
        video_object_key: None,
        terminal_known: true,
        check_status: posmos_api::models::CheckStatus::Loaded,
        vendor_id: Some("vendor-demo-a".into()),
        terminal_user: None,
        confirmed_at: None,
        callbacks_eligible: false,
        failure_reason: None,
        settled_amount_cents: None,
        event_seq: 1,
        review: false,
        receipt_day: "2026-12-20".into(),
        matched_row_id: None,
        tolerant_match: false,
        scanned_rrn: "123456789012".into(),
        scanned_auth_code: "A1B2C3".into(),
        settlement_rrn: None,
        duplicate_of: None,
        later_reading_json: None,
    }
}

#[tokio::test]
async fn check_returns_vendor_display_name_and_terminal_user_when_set() {
    let mut backend = demo_backend();
    backend
        .terminals
        .get_mut("TERM-DEMO-001")
        .unwrap()
        .terminal_user = Some("till-demo-1".into());
    let backend = Arc::new(backend);
    let api = api_for(backend.clone());
    let scan = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    let id = created["payment_id"].as_str().unwrap();
    let stored = backend.stored_scan_by_id(id).unwrap();
    assert_eq!(stored.terminal_user.as_deref(), Some("till-demo-1"));
    let resp = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    assert_eq!(resp.status, 200);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["vendor"], "Demo Vendor A");
    assert_eq!(v["terminal_user"], "till-demo-1");
    assert!(v.get("rrn").is_none());
    assert!(v.get("auth_code").is_none());
    assert!(v.get("uti").is_none());
    assert!(v.get("video_object_key").is_none());
}

#[tokio::test]
async fn check_falls_back_to_vendor_id_when_display_name_is_empty() {
    let backend = demo_backend();
    backend
        .vendors
        .lock()
        .unwrap()
        .get_mut("vendor-demo-a")
        .unwrap()
        .display_name = "   ".into();
    let backend = Arc::new(backend);
    let api = api_for(backend);
    let scan = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    let id = created["payment_id"].as_str().unwrap();
    let resp = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["vendor"], "vendor-demo-a");
    assert!(v.get("terminal_user").is_none());
}

#[tokio::test]
async fn check_resolves_vendor_and_terminal_user_for_legacy_scan() {
    let mut backend = demo_backend();
    backend
        .terminals
        .get_mut("TERM-DEMO-001")
        .unwrap()
        .terminal_user = Some("till-demo-1".into());
    let mut scan = loaded_legacy_scan("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee");
    scan.vendor_id = None;
    scan.terminal_user = None;
    backend.insert_legacy_scan(scan);
    let backend = Arc::new(backend);
    let api = api_for(backend);
    let resp = api
        .handle(check_req(
            "/check/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "203.0.113.10",
        ))
        .await;
    assert_eq!(resp.status, 200);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["vendor"], "Demo Vendor A");
    assert_eq!(v["terminal_user"], "till-demo-1");
}

#[tokio::test]
async fn check_returns_null_vendor_when_scan_has_no_vendor() {
    let mut backend = demo_backend();
    backend.flags.allow_unknown_terminals = true;
    let backend = Arc::new(backend);
    let api = api_for(backend);
    let scan = api
        .handle(signed(
            "POST",
            "/v1/scans",
            &unknown_terminal_body("TERM-DEMO-099"),
        ))
        .await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    assert_eq!(created["outcome"], "Done");
    let id = created["payment_id"].as_str().unwrap();
    let resp = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    assert_eq!(resp.status, 200);
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(v["vendor"].is_null());
    assert!(v.get("terminal_user").is_none());
}

#[tokio::test]
async fn check_cache_control_depends_on_status_and_errors() {
    let (backend, api) = state();
    let scan = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    let id = created["payment_id"].as_str().unwrap().to_string();
    let loaded = api
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    assert_eq!(loaded.status, 200);
    assert_eq!(cache_control(&loaded), "public, max-age=60");

    let mut confirmed = loaded_legacy_scan("bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee");
    confirmed.check_status = posmos_api::models::CheckStatus::Confirmed;
    confirmed.confirmed_at = Some("2026-12-21T00:01:02Z".into());
    backend.insert_legacy_scan(confirmed);
    let confirmed_resp = api
        .handle(check_req(
            "/check/bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "203.0.113.11",
        ))
        .await;
    assert_eq!(confirmed_resp.status, 200);
    assert_eq!(cache_control(&confirmed_resp), "public, max-age=3600");

    let mut failed = loaded_legacy_scan("cccccccc-bbbb-4ccc-8ddd-eeeeeeeeeeee");
    failed.check_status = posmos_api::models::CheckStatus::Failed;
    failed.failure_reason = Some("not_in_settlement".into());
    backend.insert_legacy_scan(failed);
    let failed_resp = api
        .handle(check_req(
            "/check/cccccccc-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "203.0.113.12",
        ))
        .await;
    assert_eq!(failed_resp.status, 200);
    assert_eq!(cache_control(&failed_resp), "public, max-age=3600");

    let missing = api
        .handle(check_req("/check/not-a-uuid", "198.51.100.60"))
        .await;
    assert_eq!(missing.status, 404);
    assert_eq!(cache_control(&missing), "no-store");

    for _ in 0..10 {
        let miss = api
            .handle(check_req("/check/not-a-uuid", "198.51.100.61"))
            .await;
        assert_eq!(miss.status, 404);
        assert_eq!(cache_control(&miss), "no-store");
    }
    let blocked = api
        .handle(check_req(&format!("/check/{id}"), "198.51.100.61"))
        .await;
    assert_eq!(blocked.status, 429);
    assert_eq!(cache_control(&blocked), "no-store");

    let scan_resp = api.handle(signed("POST", "/v1/scans", &scan_body())).await;
    assert!(scan_resp
        .headers
        .iter()
        .all(|(name, _)| name != "cache-control"));
}

const ORIGIN_VERIFY: &str = "demo-origin-verify-not-for-prod";

#[allow(clippy::type_complexity)]
fn state_with_origin_verify() -> (
    Arc<MemoryBackend>,
    ApiState<
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
    >,
) {
    let (backend, mut api) = state();
    api.origin_verify_secret = Some(ORIGIN_VERIFY.into());
    (backend, api)
}

fn check_req_cloudfront(path: &str, source_ip: &str, viewer: &str) -> ApiRequest {
    let mut req = check_req(path, source_ip);
    req.headers
        .insert("cloudfront-viewer-address".into(), viewer.into());
    req
}

fn check_req_verified_cloudfront(path: &str, source_ip: &str, viewer: &str) -> ApiRequest {
    let mut req = check_req_cloudfront(path, source_ip, viewer);
    req.headers
        .insert("x-origin-verify".into(), ORIGIN_VERIFY.into());
    req
}

#[tokio::test]
async fn check_cloudfront_viewer_address_keys_ipv4_404_blocking() {
    let (_b, api) = state_with_origin_verify();
    let edge = "198.51.100.10";
    for i in 0..10 {
        let resp = api
            .handle(check_req_verified_cloudfront(
                "/check/not-a-uuid",
                edge,
                "203.0.113.10:46532",
            ))
            .await;
        assert_eq!(resp.status, 404, "miss {i}");
    }
    let blocked = api
        .handle(check_req_verified_cloudfront(
            "/check/not-a-uuid",
            edge,
            "203.0.113.10:46532",
        ))
        .await;
    assert_eq!(blocked.status, 429);
    let other_viewer = api
        .handle(check_req_verified_cloudfront(
            "/check/not-a-uuid",
            edge,
            "203.0.113.20:46532",
        ))
        .await;
    assert_eq!(other_viewer.status, 404);
}

#[tokio::test]
async fn check_cloudfront_viewer_address_keys_ipv6_404_blocking() {
    let (_b, api) = state_with_origin_verify();
    let edge = "198.51.100.10";
    for i in 0..10 {
        let resp = api
            .handle(check_req_verified_cloudfront(
                "/check/not-a-uuid",
                edge,
                "[2001:db8:abcd:12::1]:46532",
            ))
            .await;
        assert_eq!(resp.status, 404, "miss {i}");
    }
    let blocked = api
        .handle(check_req_verified_cloudfront(
            "/check/not-a-uuid",
            edge,
            "2001:db8:abcd:12::1:46532",
        ))
        .await;
    assert_eq!(blocked.status, 429);
    let other_viewer = api
        .handle(check_req_verified_cloudfront(
            "/check/not-a-uuid",
            edge,
            "[2001:db8:abcd:13::1]:46532",
        ))
        .await;
    assert_eq!(other_viewer.status, 404);
}

#[tokio::test]
async fn spoofed_cloudfront_header_without_secret_uses_source_ip() {
    let (_b, api) = state();
    let edge = "198.51.100.10";
    for i in 0..10 {
        let mut req = check_req_cloudfront("/check/not-a-uuid", edge, "203.0.113.10:46532");
        req.headers
            .insert("x-origin-verify".into(), ORIGIN_VERIFY.into());
        let resp = api.handle(req).await;
        assert_eq!(resp.status, 404, "miss {i}");
    }
    let blocked = api.handle(check_req("/check/not-a-uuid", edge)).await;
    assert_eq!(blocked.status, 429);
}

#[tokio::test]
async fn spoofed_cloudfront_header_with_bad_origin_verify_uses_source_ip() {
    let (_b, api) = state_with_origin_verify();
    let edge = "198.51.100.10";
    for i in 0..10 {
        let missing = api
            .handle(check_req_cloudfront(
                "/check/not-a-uuid",
                edge,
                "203.0.113.10:46532",
            ))
            .await;
        assert_eq!(missing.status, 404, "miss {i}");
    }
    let mut wrong = check_req_cloudfront("/check/not-a-uuid", edge, "203.0.113.20:46532");
    wrong
        .headers
        .insert("x-origin-verify".into(), "wrong-origin-verify".into());
    let blocked = api.handle(wrong).await;
    assert_eq!(blocked.status, 429);
}

fn allow_list_snapshot(cidrs: &[&str]) -> posmos_api::models::AllowListSnapshot {
    posmos_api::models::AllowListSnapshot {
        compiled_cidrs: cidrs.iter().map(|cidr| (*cidr).to_string()).collect(),
        lists: Vec::new(),
        hosts: Vec::new(),
        updated_at: 1_800_000_000,
        usable: true,
    }
}

#[tokio::test]
async fn check_cloudfront_viewer_address_honours_allow_list() {
    let (backend, api) = state_with_origin_verify();
    *backend.allow_list.lock().unwrap() =
        allow_list_snapshot(&["203.0.113.10/32", "2001:db8::10/128"]);
    let edge = "198.51.100.10";
    for _ in 0..11 {
        let ipv4 = api
            .handle(check_req_verified_cloudfront(
                "/check/not-a-uuid",
                edge,
                "203.0.113.10:46532",
            ))
            .await;
        assert_eq!(ipv4.status, 404);
        let ipv6 = api
            .handle(check_req_verified_cloudfront(
                "/check/not-a-uuid",
                edge,
                "[2001:db8::10]:46532",
            ))
            .await;
        assert_eq!(ipv6.status, 404);
    }
    let blocked_edge = api.handle(check_req("/check/not-a-uuid", edge)).await;
    assert_eq!(blocked_edge.status, 404);
    for _ in 0..9 {
        let miss = api.handle(check_req("/check/not-a-uuid", edge)).await;
        assert_eq!(miss.status, 404);
    }
    let blocked = api.handle(check_req("/check/not-a-uuid", edge)).await;
    assert_eq!(blocked.status, 429);
}

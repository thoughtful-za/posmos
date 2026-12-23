use std::collections::HashMap;
use std::sync::Arc;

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

fn state() -> (
    Arc<MemoryBackend>,
    ApiState<MemoryBackend, MemoryBackend, MemoryBackend, MemoryBackend, MemoryBackend>,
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

fn open_state() -> (
    Arc<MemoryBackend>,
    ApiState<MemoryBackend, MemoryBackend, MemoryBackend, MemoryBackend, MemoryBackend>,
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
    };
    let body = scan_body();
    let resp = api.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
}

#[tokio::test]
async fn known_terminal_without_webhook_is_stored_without_callback() {
    let mut backend = demo_backend();
    backend
        .terminals
        .get_mut("TERM-DEMO-001")
        .unwrap()
        .webhook_url = String::new();
    let backend = Arc::new(backend);
    let api = ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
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

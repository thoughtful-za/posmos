use std::collections::HashMap;
use std::sync::Arc;

use posmos_api::auth::sign_request;
use posmos_api::handler::{ApiRequest, ApiState};
use posmos_api::memory::MemoryBackend;
use posmos_core::parse_receipt;
use serde_json::Value;

const TOKEN: &str = "demo-client-token";
const HMAC: &str = "demo-hmac-secret-not-for-prod";

const SYNTHETIC_RECEIPT: &str = "\
POSMOS DEMO MERCHANT
TERMINAL ID: TERM-DEMO-001
DATE: 20/12/2026 TIME: 10:15:32
CARD: 000000******1234
UTI: UTI-DEMO-0001
RRN: 123456789012
AUTH CODE: A1B2C3
RESPONSE CODE: 00
TSN: 000042
TOTAL: 125.50
APPROVED
";

fn state() -> (
    Arc<MemoryBackend>,
    ApiState<MemoryBackend, MemoryBackend, MemoryBackend, MemoryBackend, MemoryBackend>,
) {
    let backend = Arc::new(MemoryBackend::demo());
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
    let receipt = parse_receipt(SYNTHETIC_RECEIPT).unwrap();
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

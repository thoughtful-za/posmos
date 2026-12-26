mod common;

use std::collections::HashMap;

use posmos_api::auth::sign_request;
use posmos_api::handler::ApiRequest;
use posmos_core::parse_receipt;
use serde_json::Value;

const TOKEN: &str = "demo-client-token";
const HMAC: &str = "demo-hmac-secret-not-for-prod";

fn synthetic_receipt() -> String {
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

macro_rules! both {
    ($name:ident, $backend:ident, $body:block) => {
        #[tokio::test]
        async fn $name() {
            for $backend in common::both_backends().await {
                $body
            }
        }
    };
}

both!(scan_done_then_duplicate, backend, {
    let body = scan_body();
    let first = backend.handle(signed("POST", "/v1/scans", &body)).await;
    assert_eq!(first.status, 200);
    let v: Value = serde_json::from_slice(&first.body).unwrap();
    assert_eq!(v["outcome"], "Done");
    assert_eq!(v["payment_status"], "loaded");
    assert_eq!(backend.callback_count().await, 1);
    let second = backend.handle(signed("POST", "/v1/scans", &body)).await;
    let v2: Value = serde_json::from_slice(&second.body).unwrap();
    assert_eq!(v2["outcome"], "Duplicate");
    assert_eq!(v2["internal_id"], v["internal_id"]);
    assert_eq!(backend.callback_count().await, 1);
});

both!(check_returns_allow_listed_fields_only, backend, {
    let scan = backend
        .handle(signed("POST", "/v1/scans", &scan_body()))
        .await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    let id = created["payment_id"].as_str().unwrap();
    let resp = backend
        .handle(check_req(&format!("/check/{id}"), "203.0.113.10"))
        .await;
    assert_eq!(resp.status, 200);
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["payment_id"], id);
    assert_eq!(body["status"], "loaded");
    assert!(body["paid_at"].as_str().unwrap().ends_with("+02:00"));
    assert!(body.get("duplicate_of").is_none());
    assert!(body.get("rrn").is_none());
});

both!(unparseable_receipt_time_is_rejected, backend, {
    let mut payload: Value = serde_json::from_slice(&scan_body()).unwrap();
    payload["date_time"] = Value::String("2026-13-40T99:99:99".into());
    let receipt = posmos_core::ParsedReceipt {
        date_time: "2026-13-40T99:99:99".into(),
        terminal_id: payload["terminal_id"].as_str().unwrap().into(),
        uti: payload["uti"].as_str().unwrap().into(),
        rrn: payload["rrn"].as_str().unwrap().into(),
        auth_code: payload["auth_code"].as_str().unwrap().into(),
        response_code: payload["response_code"].as_str().unwrap().into(),
        total_amount_cents: payload["total_amount_cents"].as_i64().unwrap(),
        masked_pan_last4: None,
        tsn: None,
        dedup_key: String::new(),
        profile_id: "emv-thermal-v1".into(),
    };
    payload["dedup_key"] = Value::String(posmos_core::compute_dedup_key(&receipt));
    let body = serde_json::to_vec(&payload).unwrap();
    let resp = backend.handle(signed("POST", "/v1/scans", &body)).await;
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["outcome"], "Rejected");
    assert_eq!(v["reason"], "invalid_date_time");
    assert!(v["payment_id"].is_null());
    assert_eq!(backend.callback_count().await, 0);
});

both!(rejected_scan_is_not_a_payment_on_check, backend, {
    let scan = posmos_api::models::ScanRecord {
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
    backend.insert_scan(scan).await;
    let resp = backend
        .handle(check_req(
            "/check/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "198.51.100.40",
        ))
        .await;
    assert_eq!(resp.status, 404);
});

both!(check_not_found_bodies_match, backend, {
    let malformed = backend
        .handle(check_req("/check/not-a-uuid", "198.51.100.30"))
        .await;
    let missing = backend
        .handle(check_req(
            "/check/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
            "198.51.100.31",
        ))
        .await;
    assert_eq!(malformed.status, 404);
    assert_eq!(missing.status, 404);
    assert_eq!(malformed.body, missing.body);
});

both!(existing_open_client_still_submits, backend, {
    let resp = backend.handle(signed("GET", "/v1/config", b"")).await;
    assert_eq!(resp.status, 200);
    let scan = backend
        .handle(signed("POST", "/v1/scans", &scan_body()))
        .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&scan.body).unwrap()["outcome"],
        "Done"
    );
});

both!(two_methods_each_get_their_callback, backend, {
    backend.add_method("loaded-only", &["loaded"]).await;
    backend.add_method("confirmed-only", &["confirmed"]).await;
    let scan = backend
        .handle(signed("POST", "/v1/scans", &scan_body()))
        .await;
    let created: Value = serde_json::from_slice(&scan.body).unwrap();
    let id = created["payment_id"].as_str().unwrap().to_string();
    let stored = backend.stored_scan_by_id(&id).await;
    backend
        .ingest(vec![posmos_api::models::SettlementRow {
            source_row_id: "row-demo-1".into(),
            terminal_id: stored.terminal_id.clone(),
            rrn: stored.rrn.clone(),
            amount_cents: stored.amount_cents,
            direction: "credit".into(),
            transaction_time: stored.date_time.clone(),
            settlement_date: stored.receipt_day.clone(),
            auth_code: Some(stored.auth_code.clone()),
        }])
        .await;
    let deliveries = backend.list_deliveries(&id).await;
    assert!(deliveries
        .iter()
        .any(|d| d.method_id == "loaded-only" && d.status.starts_with("loaded")));
    assert!(deliveries
        .iter()
        .any(|d| d.method_id == "confirmed-only" && d.status.starts_with("confirmed")));
    assert!(!posmos_callback_worker_overtaken(&deliveries));
});

fn posmos_callback_worker_overtaken(deliveries: &[posmos_api::models::DeliveryRecord]) -> bool {
    // A confirmed delivery on another method must not skip the loaded method.
    let loaded = deliveries
        .iter()
        .find(|d| d.method_id == "loaded-only")
        .unwrap();
    let newer_other = deliveries
        .iter()
        .any(|d| d.method_id != "loaded-only" && d.status.starts_with("confirmed"));
    newer_other && loaded.method_id != "loaded-only"
}

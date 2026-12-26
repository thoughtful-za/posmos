use posmos_api::models::{CheckStatus, ScanOutcome, ScanRecord};
use posmos_callback_worker::{
    delivery_succeeded, https_webhook_ok, resolved_ips_are_public, sign_webhook, webhook_payload,
};

fn scan() -> ScanRecord {
    ScanRecord {
        dedup_key: "abc".into(),
        internal_id: "11111111-2222-4333-8444-555555555555".into(),
        terminal_id: "TERM-DEMO-001".into(),
        amount_cents: 12550,
        currency: "XXX".into(),
        scanned_at: "2026-12-20T10:15:32Z".into(),
        outcome: ScanOutcome::Done,
        date_time: "2026-12-20T10:15:32".into(),
        uti: "12345678-9012-4aaa-8000-000000000001".into(),
        rrn: "123456789012".into(),
        auth_code: "A1B2C3".into(),
        response_code: "00".into(),
        masked_pan_last4: None,
        tsn: None,
        profile_id: "emv-thermal-v1".into(),
        video_object_key: None,
        terminal_known: true,
        check_status: CheckStatus::Loaded,
        vendor_id: Some("vendor-demo-a".into()),
        terminal_user: None,
        confirmed_at: None,
        callbacks_eligible: true,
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

#[test]
fn success_statuses() {
    assert!(delivery_succeeded(200));
    assert!(delivery_succeeded(409));
    assert!(!delivery_succeeded(500));
    assert!(!delivery_succeeded(404));
}

#[test]
fn webhook_url_must_be_https() {
    assert!(https_webhook_ok("https://callbacks.example.invalid/posmos"));
    assert!(!https_webhook_ok("http://callbacks.example.invalid/posmos"));
}

#[test]
fn loaded_payload_uses_payment_id_only() {
    let body = webhook_payload(&scan(), "loaded").unwrap();
    let text = String::from_utf8(body.clone()).unwrap();
    assert!(text.contains("payment_id"));
    assert!(!text.contains("internal_id"));
    assert!(text.contains("\"status\":\"loaded\"") || text.contains("\"status\": \"loaded\""));
    assert!(text.contains("paid_at"));
    assert!(text.contains("2026-12-20T10:15:32+02:00"));
    assert!(!text.contains("pan"));
    let sig = sign_webhook("demo-callback-secret-not-for-prod", &body);
    assert!(sig.starts_with("sha256="));
    assert_eq!(sig.len(), "sha256=".len() + 64);
}

#[test]
fn confirmed_payload_includes_confirmed_at() {
    let mut record = scan();
    record.check_status = CheckStatus::Confirmed;
    record.confirmed_at = Some("2026-12-21T10:15:32Z".into());
    let body = webhook_payload(&record, "confirmed").unwrap();
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("confirmed_at"));
    assert!(text.contains("payment_id"));
    assert!(text.contains("event_seq"));
}

#[test]
fn failed_payload_includes_reason_and_settled_amount() {
    let mut record = scan();
    record.check_status = CheckStatus::Failed;
    record.failure_reason = Some("amount_mismatch".into());
    record.settled_amount_cents = Some(100);
    record.event_seq = 2;
    let body = webhook_payload(&record, "failed").unwrap();
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("amount_mismatch"));
    assert!(text.contains("settled_amount_cents"));
    assert!(text.contains("event_seq"));
}

#[test]
fn duplicate_callback_includes_duplicate_of() {
    let mut record = scan();
    record.check_status = CheckStatus::Failed;
    record.failure_reason = Some("duplicate".into());
    record.duplicate_of = Some("2f67e198-6734-4764-886a-0ef81c3f7bdc".into());
    let text = String::from_utf8(webhook_payload(&record, "failed").unwrap()).unwrap();
    assert!(text.contains("duplicate_of"));
    assert!(text.contains("2f67e198-6734-4764-886a-0ef81c3f7bdc"));
}

#[test]
fn out_of_order_events_can_be_sorted_by_seq() {
    let mut events = [(3u64, "confirmed"), (1, "loaded"), (2, "failed")];
    events.sort_by_key(|e| e.0);
    assert_eq!(events.last().unwrap().1, "confirmed");
}

#[test]
fn private_addresses_are_refused() {
    assert!(!resolved_ips_are_public(&["127.0.0.1".parse().unwrap()]));
    assert!(!resolved_ips_are_public(&["10.0.0.8".parse().unwrap()]));
    assert!(!resolved_ips_are_public(&["169.254.1.1".parse().unwrap()]));
    assert!(resolved_ips_are_public(&["1.1.1.1".parse().unwrap()]));
}

#[test]
fn overtaken_callback_is_skipped() {
    let newer = posmos_api::models::DeliveryRecord {
        internal_id: "11111111-2222-4333-8444-555555555555".into(),
        method_id: "callback".into(),
        status: "confirmed#-#3".into(),
        method_kind: "webhook".into(),
        dedup_key: "abc".into(),
        vendor_id: "vendor-demo-a".into(),
        state: posmos_api::models::DeliveryState::Pending,
        attempts: 0,
        last_http_status: None,
        last_attempt_at: None,
        delivered_at: None,
        external_ref: None,
        next_attempt_at: 0,
        first_attempt_at: None,
        created_at: 0,
        lease_until: 0,
        queued: false,
        queued_until: 0,
    };
    assert!(posmos_callback_worker::callback_overtaken(
        std::slice::from_ref(&newer),
        "callback",
        "loaded#-#1",
        1
    ));
    assert!(!posmos_callback_worker::callback_overtaken(
        &[],
        "callback",
        "loaded#-#1",
        1
    ));
    let other_method = posmos_api::models::DeliveryRecord {
        method_id: "other".into(),
        ..newer.clone()
    };
    assert!(!posmos_callback_worker::callback_overtaken(
        std::slice::from_ref(&other_method),
        "callback",
        "loaded#-#1",
        1
    ));
}

#[test]
fn callback_includes_paid_at_across_midnight() {
    let mut record = scan();
    record.date_time = "2026-12-20T23:59:01".into();
    record.scanned_at = "2026-12-21T00:01:02Z".into();
    let text = String::from_utf8(webhook_payload(&record, "loaded").unwrap()).unwrap();
    assert!(text.contains("2026-12-20T23:59:01+02:00"));
    assert!(text.contains("2026-12-21T00:01:02Z"));
}

#[test]
fn callback_omits_terminal_user_when_absent() {
    let text = String::from_utf8(webhook_payload(&scan(), "loaded").unwrap()).unwrap();
    assert!(!text.contains("terminal_user"));
}

#[test]
fn callback_includes_terminal_user_when_set() {
    let mut record = scan();
    record.terminal_user = Some("till-demo-1".into());
    let body = webhook_payload(&record, "loaded").unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["terminal_user"], "till-demo-1");
    assert_eq!(value["terminal_id"], "TERM-DEMO-001");
}

#[test]
fn callback_timeout_lease_and_visibility_fit() {
    assert_eq!(posmos_callback_worker::CALLBACK_HTTP_TIMEOUT_SECS, 20);
    const {
        assert!(
            posmos_callback_worker::CALLBACK_LEASE_SECS as u64
                > posmos_callback_worker::CALLBACK_HTTP_TIMEOUT_SECS
        );
        assert!(
            posmos_callback_worker::CALLBACK_LAMBDA_TIMEOUT_SECS
                > posmos_callback_worker::CALLBACK_HTTP_TIMEOUT_SECS
        );
        assert!(
            posmos_callback_worker::CALLBACK_VISIBILITY_TIMEOUT_SECS
                > posmos_callback_worker::CALLBACK_LAMBDA_TIMEOUT_SECS
        );
    }
    assert_eq!(posmos_callback_worker::CALLBACK_BATCH_SIZE, 1);
    assert!(posmos_callback_worker::is_legacy_queue_message(
        "{\"internal_id\":\"11111111-2222-4333-8444-555555555555\",\"amount_cents\":12550,\"currency\":\"XXX\",\"terminal_id\":\"TERM-DEMO-001\",\"scanned_at\":\"2026-12-20T10:15:32Z\"}"
    ));
}

#[tokio::test]
async fn local_receiver_loaded_fails_while_confirmed_succeeds() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let seen = received.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let seen = seen.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                seen.lock().await.push(body.clone());
                let status = if body.contains("\"status\":\"loaded\"") {
                    "HTTP/1.1 500 ERR\r\ncontent-length: 0\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n"
                };
                let _ = socket.write_all(status.as_bytes()).await;
            });
        }
    });
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .unwrap();
    let loaded = webhook_payload(&scan(), "loaded").unwrap();
    let loaded_resp = client
        .post(format!("http://{addr}/hook"))
        .body(loaded)
        .send()
        .await
        .unwrap();
    assert_eq!(loaded_resp.status().as_u16(), 500);
    let mut confirmed = scan();
    confirmed.check_status = CheckStatus::Confirmed;
    confirmed.confirmed_at = Some("2026-12-21T10:15:32Z".into());
    confirmed.event_seq = 2;
    let confirmed_body = webhook_payload(&confirmed, "confirmed").unwrap();
    let confirmed_resp = client
        .post(format!("http://{addr}/hook"))
        .body(confirmed_body)
        .send()
        .await
        .unwrap();
    assert_eq!(confirmed_resp.status().as_u16(), 200);
    let bodies = received.lock().await;
    assert!(bodies.iter().any(|b| b.contains("\"status\":\"loaded\"")));
    assert!(bodies
        .iter()
        .any(|b| b.contains("\"status\":\"confirmed\"")));
}

#[tokio::test]
async fn local_receiver_never_sees_another_vendors_duplicate_of() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let seen = received.clone();
    tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = vec![0u8; 4096];
        let n = socket.read(&mut buf).await.unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        *seen.lock().await = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        let _ = socket
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
            .await;
    });
    let mut record = scan();
    record.check_status = CheckStatus::Failed;
    record.failure_reason = Some("duplicate".into());
    record.duplicate_of = Some("2f67e198-6734-4764-886a-0ef81c3f7bdc".into());
    posmos_callback_worker::hide_foreign_duplicate(&mut record, false);
    let body = webhook_payload(&record, "failed").unwrap();
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/hook"))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sent = received.lock().await.clone();
    assert!(!sent.contains("2f67e198-6734-4764-886a-0ef81c3f7bdc"));
    assert!(!sent.contains("duplicate_of"));
}

#[test]
fn retry_window_is_twenty_four_hours() {
    let mut record = posmos_api::models::DeliveryRecord {
        internal_id: "11111111-2222-4333-8444-555555555555".into(),
        method_id: "callback".into(),
        status: "loaded#-#1".into(),
        method_kind: "webhook".into(),
        dedup_key: "abc".into(),
        vendor_id: "vendor-demo-a".into(),
        state: posmos_api::models::DeliveryState::Pending,
        attempts: 3,
        last_http_status: Some(500),
        last_attempt_at: None,
        delivered_at: None,
        external_ref: None,
        next_attempt_at: 0,
        first_attempt_at: Some(1_000),
        created_at: 1_000,
        lease_until: 0,
        queued: false,
        queued_until: 0,
    };
    assert!(!posmos_callback_worker::retry_window_exhausted(
        &record,
        1_000 + 24 * 60 * 60 - 1
    ));
    assert!(posmos_callback_worker::retry_window_exhausted(
        &record,
        1_000 + 24 * 60 * 60
    ));
    record.first_attempt_at = None;
    assert!(!posmos_callback_worker::retry_window_exhausted(
        &record, 9_999_999
    ));
}

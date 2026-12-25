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
    };
    assert!(posmos_callback_worker::callback_overtaken(
        std::slice::from_ref(&newer),
        "vendor-demo-a",
        "loaded#-#1",
        1
    ));
    assert!(!posmos_callback_worker::callback_overtaken(
        &[],
        "vendor-demo-a",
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

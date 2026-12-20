use posmos_callback_worker::{
    delivery_succeeded, https_webhook_ok, sign_webhook, webhook_payload, CallbackMessage,
};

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
fn signed_payload_contains_no_pan_fields() {
    let msg = CallbackMessage {
        internal_id: "11111111-2222-3333-4444-555555555555".into(),
        amount_cents: 12550,
        currency: "XXX".into(),
        terminal_id: "TERM-DEMO-001".into(),
        scanned_at: "2026-12-20T10:15:32Z".into(),
    };
    let body = webhook_payload(&msg).unwrap();
    let text = String::from_utf8(body.clone()).unwrap();
    assert!(text.contains("internal_id"));
    assert!(!text.contains("pan"));
    let sig = sign_webhook("demo-webhook-secret-not-for-prod", &body);
    assert!(sig.starts_with("sha256="));
}

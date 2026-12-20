use posmos_core::{
    contains_unmasked_pan, parse_receipt, redact_ocr_text, GuidanceArrow, HudEngine, ScanFrameInput,
};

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

fn frame(ocr: &str) -> ScanFrameInput {
    ScanFrameInput {
        ocr_text: ocr.to_string(),
        mean_luminance: 0.6,
        receipt_left: 0.25,
        receipt_top: 0.20,
        receipt_right: 0.75,
        receipt_bottom: 0.85,
        curl_score: 0.05,
        sharpness: 0.8,
    }
}

#[test]
fn parses_synthetic_emv_receipt() {
    let receipt = parse_receipt(SYNTHETIC_RECEIPT).expect("parse");
    assert_eq!(receipt.terminal_id, "TERM-DEMO-001");
    assert_eq!(receipt.uti, "UTI-DEMO-0001");
    assert_eq!(receipt.rrn, "123456789012");
    assert_eq!(receipt.auth_code, "A1B2C3");
    assert_eq!(receipt.response_code, "00");
    assert_eq!(receipt.total_amount_cents, 12550);
    assert_eq!(receipt.masked_pan_last4.as_deref(), Some("1234"));
    assert_eq!(receipt.tsn.as_deref(), Some("000042"));
    assert_eq!(receipt.date_time, "2026-12-20T10:15:32");
    assert_eq!(receipt.dedup_key.len(), 64);
}

#[test]
fn dedup_key_is_deterministic() {
    let a = parse_receipt(SYNTHETIC_RECEIPT).unwrap();
    let b = parse_receipt(SYNTHETIC_RECEIPT).unwrap();
    assert_eq!(a.dedup_key, b.dedup_key);

    let altered = SYNTHETIC_RECEIPT.replace("125.50", "125.51");
    let c = parse_receipt(&altered).unwrap();
    assert_ne!(a.dedup_key, c.dedup_key);
}

#[test]
fn redacts_full_pan_and_never_returns_it() {
    let raw = SYNTHETIC_RECEIPT.replace("000000******1234", "0000000000001234");
    assert!(contains_unmasked_pan(&raw));
    let redacted = redact_ocr_text(raw.clone());
    assert!(!contains_unmasked_pan(&redacted));
    assert!(!redacted.contains("0000000000001234"));
    let receipt = parse_receipt(&raw).expect("parse after redact");
    assert_eq!(receipt.masked_pan_last4.as_deref(), Some("1234"));
    let dumped = format!("{receipt:?}");
    assert!(!dumped.contains("0000000000001234"));
}

#[test]
fn redacts_pan_with_dashes_and_spaces() {
    let raw = SYNTHETIC_RECEIPT.replace("000000******1234", "0000-0000-0000-1234");
    let receipt = parse_receipt(&raw).unwrap();
    assert_eq!(receipt.masked_pan_last4.as_deref(), Some("1234"));
}

#[test]
fn rejects_malformed_and_declined() {
    assert!(parse_receipt("").is_err());
    assert!(parse_receipt("hello world").is_err());
    assert!(parse_receipt(&"X".repeat(20_000)).is_err());
    let declined = SYNTHETIC_RECEIPT.replace("RESPONSE CODE: 00", "RESPONSE CODE: 05");
    assert!(parse_receipt(&declined).is_err());
}

#[test]
fn partial_ocr_does_not_lock() {
    let engine = HudEngine::new();
    let partial = "TERMINAL ID: TERM-DEMO-001\nTOTAL: 125.50\n";
    let state = engine.process_frame(frame(partial)).unwrap();
    assert!(!state.receipt_locked);
    assert!(state.lock_percent < 100);
    assert_eq!(state.prompt, "Point at till receipt");
}

#[test]
fn first_lock_hides_prompt_and_full_lock_reaches_100() {
    let engine = HudEngine::new();
    let first = engine.process_frame(frame(SYNTHETIC_RECEIPT)).unwrap();
    // First frame starts stability counters but does not lock yet.
    assert_eq!(first.prompt, "Point at till receipt");

    let second = engine.process_frame(frame(SYNTHETIC_RECEIPT)).unwrap();
    assert!(second.field_locks.terminal_id);
    assert!(second.prompt.is_empty());
    assert_eq!(second.lock_percent, 100);
    assert!(second.receipt_locked);
    assert_eq!(second.guidance, GuidanceArrow::Locked);
    assert!(second.parsed_receipt.is_some());
}

#[test]
fn curled_slip_asks_to_flatten() {
    let engine = HudEngine::new();
    let mut input = frame("TERMINAL ID: TERM-DEMO-001");
    input.curl_score = 0.9;
    let state = engine.process_frame(input).unwrap();
    assert_eq!(state.guidance, GuidanceArrow::Flatten);
}

#[test]
fn small_receipt_asks_to_move_closer() {
    let engine = HudEngine::new();
    let mut input = frame("");
    input.receipt_left = 0.45;
    input.receipt_right = 0.55;
    input.receipt_top = 0.45;
    input.receipt_bottom = 0.55;
    let state = engine.process_frame(input).unwrap();
    assert_eq!(state.guidance, GuidanceArrow::Closer);
}

#[test]
fn off_center_receipt_points_directionally() {
    let engine = HudEngine::new();
    let mut input = frame("hello");
    input.receipt_left = 0.02;
    input.receipt_right = 0.40;
    input.receipt_top = 0.20;
    input.receipt_bottom = 0.85;
    let state = engine.process_frame(input).unwrap();
    assert_eq!(state.guidance, GuidanceArrow::Left);
}

#[test]
fn torch_is_automatic_from_luminance() {
    let engine = HudEngine::new();
    let mut dark = frame("");
    dark.mean_luminance = 0.1;
    let dark_state = engine.process_frame(dark).unwrap();
    assert!(dark_state.torch_recommended);

    let mut bright = frame("");
    bright.mean_luminance = 0.8;
    let bright_state = engine.process_frame(bright).unwrap();
    assert!(!bright_state.torch_recommended);
}

#[test]
fn rejects_nul_bytes() {
    let mut raw = SYNTHETIC_RECEIPT.to_string();
    raw.push('\0');
    assert!(parse_receipt(&raw).is_err());
}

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
    // Agreement is required across frames before a field locks.
    assert_eq!(first.prompt, "Point at till receipt");
    let second = engine.process_frame(frame(SYNTHETIC_RECEIPT)).unwrap();
    assert!(!second.receipt_locked);

    let third = engine.process_frame(frame(SYNTHETIC_RECEIPT)).unwrap();
    assert!(third.field_locks.terminal_id);
    assert!(third.prompt.is_empty());
    assert_eq!(third.lock_percent, 100);
    assert!(third.receipt_locked);
    assert_eq!(third.guidance, GuidanceArrow::Locked);
    assert!(third.parsed_receipt.is_some());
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

const CARD_SLIP: &str = "\
EXAMPLE PTY LTD
18-12-2026            23:32:10
Terminal:          12345678
UTI:
11b5b3d2-7c4f-4aed-9461-
95b14c5dac36
RRN:           04AbCd001005
Auth Code:           123456
Response Code:           00
Total:             R 300.00
";

#[test]
fn joins_wrapped_uti_and_preserves_case() {
    let receipt = parse_receipt(CARD_SLIP).expect("wrapped uti");
    assert_eq!(receipt.uti, "11b5b3d2-7c4f-4aed-9461-95b14c5dac36");
    assert_eq!(receipt.rrn, "04AbCd001005");
    assert_eq!(receipt.terminal_id, "12345678");
    assert_eq!(receipt.response_code, "00");
    assert_eq!(receipt.total_amount_cents, 30000);
}

#[test]
fn accepts_full_uti_on_one_line() {
    let text = CARD_SLIP.replace(
        "11b5b3d2-7c4f-4aed-9461-\n95b14c5dac36",
        "11b5b3d2-7c4f-4aed-9461-95b14c5dac36",
    );
    let receipt = parse_receipt(&text).expect("full uti");
    assert_eq!(receipt.uti, "11b5b3d2-7c4f-4aed-9461-95b14c5dac36");
}

#[test]
fn rejects_truncated_uti() {
    let text = CARD_SLIP.replace("95b14c5dac36\n", "");
    assert!(parse_receipt(&text).is_err());
}

#[test]
fn reads_response_code_ocr_letter_o() {
    let text = CARD_SLIP.replace("Response Code:           00", "Response Code:           OO");
    let receipt = parse_receipt(&text).expect("oo");
    assert_eq!(receipt.response_code, "00");
}

#[test]
fn reads_labels_then_values() {
    let text = "\
18-12-2026 23:32:10
Terminal:
UTI:
RRN:
Auth Code:
Response Code:
Total:
12345678
11b5b3d2-7c4f-4aed-9461-95b14c5dac36
04AbCd001005
123456
00
R 300.00
";
    let receipt = parse_receipt(text).expect("column order");
    assert_eq!(receipt.terminal_id, "12345678");
    assert_eq!(receipt.uti, "11b5b3d2-7c4f-4aed-9461-95b14c5dac36");
    assert_eq!(receipt.rrn, "04AbCd001005");
    assert_eq!(receipt.auth_code, "123456");
}

#[test]
fn reads_value_before_label() {
    let text = "\
18-12-2026 23:32:10
12345678
Terminal:
11b5b3d2-7c4f-4aed-9461-95b14c5dac36
UTI:
04AbCd001005
RRN:
123456
Auth Code:
00
Response Code:
R 300.00
Total:
";
    let receipt =
        parse_receipt(text).unwrap_or_else(|err| panic!("value before label: {err:?} text parse"));
    assert_eq!(receipt.rrn, "04AbCd001005");
    assert_eq!(receipt.terminal_id, "12345678");
    assert_eq!(receipt.auth_code, "123456");
}

fn lock(engine: &HudEngine, ocr: &str) -> posmos_core::ScanFrameState {
    let mut state = engine.process_frame(frame(ocr)).unwrap();
    for _ in 0..2 {
        state = engine.process_frame(frame(ocr)).unwrap();
    }
    state
}

#[test]
fn missed_frame_keeps_confirmed_locks() {
    let engine = HudEngine::new();
    let locked = lock(&engine, CARD_SLIP);
    assert!(locked.receipt_locked);
    let missed = engine.process_frame(frame("Terminal: 12345678")).unwrap();
    assert!(missed.field_locks.rrn, "rrn lock dropped");
    assert!(missed.field_locks.uti, "uti lock dropped");
    assert!(
        missed.receipt_locked,
        "receipt unlocked after one partial frame locks={:?} parsed={}",
        missed.field_locks,
        missed.parsed_receipt.is_some()
    );
}

#[test]
fn second_receipt_does_not_reuse_the_first() {
    let engine = HudEngine::new();
    assert!(lock(&engine, CARD_SLIP).receipt_locked);
    let other = CARD_SLIP
        .replace("04AbCd001005", "04AbCd001006")
        .replace("95b14c5dac36", "95b14c5dac37");
    let first = engine.process_frame(frame(&other)).unwrap();
    assert!(!first.receipt_locked);
    let second = lock(&engine, &other);
    assert!(second.receipt_locked);
    assert_eq!(second.parsed_receipt.unwrap().rrn, "04AbCd001006");
}

#[test]
fn declined_receipt_does_not_lock_for_submit() {
    let engine = HudEngine::new();
    let declined = CARD_SLIP.replace("Response Code:           00", "Response Code:           05");
    let state = lock(&engine, &declined);
    assert!(!state.receipt_locked);
    assert!(state.parsed_receipt.is_none());
}

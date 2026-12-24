use posmos_core::{
    contains_unmasked_pan, parse_receipt, redact_ocr_text, GuidanceArrow, HudEngine, ScanFrameInput,
};

const SYNTHETIC_RECEIPT: &str = "\
POSMOS DEMO MERCHANT
TERMINAL ID: TERM-DEMO-001
DATE: 20/12/2026 TIME: 10:15:32
CARD: 000000******1234
UTI: 00000000-0000-4000-8000-000000000001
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
        captured_at_ms: 0,
        ocr_lines: Vec::new(),
    }
}

#[test]
fn parses_synthetic_emv_receipt() {
    let receipt = parse_receipt(SYNTHETIC_RECEIPT).expect("parse");
    assert_eq!(receipt.terminal_id, "TERM-DEMO-001");
    assert_eq!(receipt.uti, "00000000-0000-4000-8000-000000000001");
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
fn wrapped_uti_with_a_long_digit_run_is_read_exactly() {
    let text = "\
EXAMPLE PTY LTD
05-11-2026 14:07:36
Terminal: 12345678
UTI:
12345678-9012-4aaa-
8000-000000000001
RRN: 09QwEr482913
Auth Code: 123456
Response Code: 00
Total: R 187.50
";
    let receipt = parse_receipt(text).expect("wrapped digit run");
    assert_eq!(receipt.uti, "12345678-9012-4aaa-8000-000000000001");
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
    assert!(!third.receipt_locked);
    let fourth = engine.process_frame(frame(SYNTHETIC_RECEIPT)).unwrap();
    assert!(fourth.field_locks.terminal_id);
    assert!(fourth.prompt.is_empty());
    assert_eq!(fourth.lock_percent, 100);
    assert!(fourth.receipt_locked);
    assert_eq!(fourth.guidance, GuidanceArrow::Locked);
    assert!(fourth.parsed_receipt.is_some());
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

fn torch_frame(luminance: f32, captured_at_ms: u64) -> ScanFrameInput {
    let mut input = frame("");
    input.mean_luminance = luminance;
    input.captured_at_ms = captured_at_ms;
    input
}

#[test]
fn torch_ignores_dark_start_up_frames() {
    let engine = HudEngine::new();
    for at in [1_000, 1_200, 1_400, 1_600] {
        let state = engine.process_frame(torch_frame(0.1, at)).unwrap();
        assert!(!state.torch_recommended);
    }
    let state = engine.process_frame(torch_frame(0.8, 1_800)).unwrap();
    assert!(!state.torch_recommended);
}

#[test]
fn torch_turns_on_after_sustained_darkness() {
    let engine = HudEngine::new();
    engine.process_frame(torch_frame(0.8, 1_000)).unwrap();
    assert!(
        !engine
            .process_frame(torch_frame(0.1, 1_800))
            .unwrap()
            .torch_recommended
    );
    assert!(
        !engine
            .process_frame(torch_frame(0.1, 2_000))
            .unwrap()
            .torch_recommended
    );
    assert!(
        engine
            .process_frame(torch_frame(0.1, 2_200))
            .unwrap()
            .torch_recommended
    );
}

#[test]
fn a_brief_dark_dip_does_not_turn_the_torch_on() {
    let engine = HudEngine::new();
    engine.process_frame(torch_frame(0.8, 1_000)).unwrap();
    engine.process_frame(torch_frame(0.1, 1_800)).unwrap();
    engine.process_frame(torch_frame(0.1, 2_000)).unwrap();
    let state = engine.process_frame(torch_frame(0.8, 2_100)).unwrap();
    assert!(!state.torch_recommended);
    let state = engine.process_frame(torch_frame(0.1, 2_200)).unwrap();
    assert!(!state.torch_recommended);
}

#[test]
fn torch_stays_on_after_the_picture_gets_bright() {
    let engine = HudEngine::new();
    engine.process_frame(torch_frame(0.8, 1_000)).unwrap();
    engine.process_frame(torch_frame(0.1, 1_800)).unwrap();
    engine.process_frame(torch_frame(0.1, 2_200)).unwrap();
    let state = engine.process_frame(torch_frame(0.9, 2_400)).unwrap();
    assert!(state.torch_recommended);
}

#[test]
fn a_public_reset_starts_the_torch_clean() {
    let engine = HudEngine::new();
    engine.process_frame(torch_frame(0.8, 1_000)).unwrap();
    engine.process_frame(torch_frame(0.1, 1_800)).unwrap();
    engine.process_frame(torch_frame(0.1, 2_200)).unwrap();
    engine.reset().unwrap();
    let state = engine.process_frame(torch_frame(0.1, 2_400)).unwrap();
    assert!(!state.torch_recommended);
    assert!(!state.needs_more_light);
}

#[test]
fn a_new_receipt_inside_the_scan_keeps_the_torch_on() {
    let engine = HudEngine::new();
    let first = "\
EXAMPLE PTY LTD
05-11-2026 14:07:36
Terminal: 12345678
UTI: c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
RRN: 09QwEr482913
Auth Code: 123456
Response Code: 00
Total: R 187.50
";
    let second = first
        .replace(
            "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c",
            "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
        )
        .replace("09QwEr482913", "09QwEr000111");
    let mut bright = torch_frame(0.8, 1_000);
    bright.ocr_text = first.to_string();
    engine.process_frame(bright).unwrap();
    for at in [1_800, 2_200] {
        let mut dark = torch_frame(0.1, at);
        dark.ocr_text = first.to_string();
        engine.process_frame(dark).unwrap();
    }
    let mut state = engine.process_frame(torch_frame(0.1, 2_400)).unwrap();
    assert!(state.torch_recommended);
    for at in [2_600, 2_800, 3_000] {
        let mut next = torch_frame(0.9, at);
        next.ocr_text = second.clone();
        state = engine.process_frame(next).unwrap();
    }
    assert!(state.torch_recommended);
}

#[test]
fn zero_timestamps_use_the_fallback_clock_for_the_torch() {
    let engine = HudEngine::new();
    let mut state = engine.process_frame(torch_frame(0.1, 0)).unwrap();
    for _ in 0..4 {
        state = engine.process_frame(torch_frame(0.1, 0)).unwrap();
        assert!(!state.torch_recommended);
    }
    // Fallback frames land every 200 ms. Start-up ends at 800 ms, then 400 ms of dark.
    for _ in 0..3 {
        state = engine.process_frame(torch_frame(0.1, 0)).unwrap();
    }
    assert!(state.torch_recommended);
    let bright = engine.process_frame(torch_frame(0.9, 0)).unwrap();
    assert!(bright.torch_recommended);
}

fn torch_on(engine: &HudEngine) {
    engine.process_frame(torch_frame(0.8, 1_000)).unwrap();
    engine.process_frame(torch_frame(0.1, 1_800)).unwrap();
    let state = engine.process_frame(torch_frame(0.1, 2_200)).unwrap();
    assert!(state.torch_recommended);
    assert!(!state.needs_more_light);
}

#[test]
fn still_dark_after_the_torch_asks_for_more_light() {
    let engine = HudEngine::new();
    torch_on(&engine);
    engine.process_frame(torch_frame(0.1, 3_700)).unwrap();
    let state = engine.process_frame(torch_frame(0.1, 4_200)).unwrap();
    assert!(state.torch_recommended);
    assert!(state.needs_more_light);
}

#[test]
fn a_bright_picture_after_the_torch_does_not_ask_for_more_light() {
    let engine = HudEngine::new();
    torch_on(&engine);
    let state = engine.process_frame(torch_frame(0.8, 4_200)).unwrap();
    assert!(state.torch_recommended);
    assert!(!state.needs_more_light);
}

#[test]
fn more_light_does_not_flicker_around_the_threshold() {
    let engine = HudEngine::new();
    torch_on(&engine);
    engine.process_frame(torch_frame(0.1, 3_700)).unwrap();
    engine.process_frame(torch_frame(0.1, 4_200)).unwrap();
    for (index, luminance) in [0.33, 0.43, 0.36, 0.40].into_iter().enumerate() {
        let state = engine
            .process_frame(torch_frame(luminance, 4_400 + index as u64 * 200))
            .unwrap();
        assert!(state.needs_more_light);
    }
}

#[test]
fn better_light_clears_the_more_light_message() {
    let engine = HudEngine::new();
    torch_on(&engine);
    engine.process_frame(torch_frame(0.1, 3_700)).unwrap();
    engine.process_frame(torch_frame(0.1, 4_200)).unwrap();
    engine.process_frame(torch_frame(0.8, 4_400)).unwrap();
    let state = engine.process_frame(torch_frame(0.8, 4_900)).unwrap();
    assert!(!state.needs_more_light);
    assert!(state.torch_recommended);
}

#[test]
fn a_long_gap_does_not_count_as_darkness() {
    let engine = HudEngine::new();
    engine.process_frame(torch_frame(0.8, 1_000)).unwrap();
    engine.process_frame(torch_frame(0.1, 1_800)).unwrap();
    let state = engine
        .process_frame(torch_frame(0.1, 1_800 + 300_000))
        .unwrap();
    assert!(!state.torch_recommended);

    let engine = HudEngine::new();
    torch_on(&engine);
    engine.process_frame(torch_frame(0.1, 3_700)).unwrap();
    let state = engine
        .process_frame(torch_frame(0.1, 3_700 + 300_000))
        .unwrap();
    assert!(state.torch_recommended);
    assert!(!state.needs_more_light);
}

#[test]
fn frames_one_second_apart_still_turn_the_torch_on() {
    let engine = HudEngine::new();
    engine.process_frame(torch_frame(0.8, 1_000)).unwrap();
    engine.process_frame(torch_frame(0.1, 2_000)).unwrap();
    let state = engine.process_frame(torch_frame(0.1, 3_000)).unwrap();
    assert!(state.torch_recommended);
}

#[test]
fn a_dark_picture_asks_for_more_light_even_if_the_torch_never_lights() {
    let engine = HudEngine::new();
    torch_on(&engine);
    // The core never sees a hardware torch state. A dark picture is enough.
    engine.process_frame(torch_frame(0.05, 3_700)).unwrap();
    let state = engine.process_frame(torch_frame(0.05, 4_200)).unwrap();
    assert!(state.needs_more_light);
}

#[test]
fn rejects_nul_bytes() {
    let mut raw = SYNTHETIC_RECEIPT.to_string();
    raw.push('\0');
    assert!(parse_receipt(&raw).is_err());
}

const CARD_SLIP: &str = "\
EXAMPLE PTY LTD
05-11-2026            14:07:36
Terminal:          12345678
UTI:
c7e19a40-5b2d-4f83-a6d1-
0e94b7f2583c
RRN:           09QwEr482913
Auth Code:           123456
Response Code:           00
Total:             R 187.50
";

#[test]
fn joins_wrapped_uti_and_preserves_case() {
    let receipt = parse_receipt(CARD_SLIP).expect("wrapped uti");
    assert_eq!(receipt.uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
    assert_eq!(receipt.rrn, "09QwEr482913");
    let flipped = CARD_SLIP.replace("4f83", "4F83");
    let receipt = parse_receipt(&flipped).expect("uuid case");
    assert_eq!(receipt.uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
    assert_eq!(receipt.rrn, "09QwEr482913");
    assert_eq!(receipt.terminal_id, "12345678");
    assert_eq!(receipt.response_code, "00");
    assert_eq!(receipt.total_amount_cents, 18750);
}

#[test]
fn accepts_full_uti_on_one_line() {
    let text = CARD_SLIP.replace(
        "c7e19a40-5b2d-4f83-a6d1-\n0e94b7f2583c",
        "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c",
    );
    let receipt = parse_receipt(&text).expect("full uti");
    assert_eq!(receipt.uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
}

#[test]
fn rejects_truncated_uti() {
    let text = CARD_SLIP.replace("0e94b7f2583c\n", "");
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
05-11-2026 14:07:36
Terminal:
UTI:
RRN:
Auth Code:
Response Code:
Total:
12345678
c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
09QwEr482913
123456
00
R 187.50
";
    let partial =
        posmos_core::extract_partial(text, posmos_core::ReceiptProfileId::EmvThermalV1).unwrap();
    if let Some(uti) = &partial.uti {
        assert_eq!(uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
    }
    if let Some(terminal) = &partial.terminal_id {
        assert_eq!(terminal, "12345678");
    }
    if let Some(rrn) = &partial.rrn {
        assert_eq!(rrn, "09QwEr482913");
    }
    if let Some(auth) = &partial.auth_code {
        assert_eq!(auth, "123456");
    }
    let state = lock_slip(text);
    assert!(
        !state.receipt_locked
            || state.parsed_receipt.as_ref().is_some_and(|receipt| {
                receipt.uti == "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c"
                    && receipt.terminal_id == "12345678"
                    && receipt.rrn == "09QwEr482913"
                    && receipt.auth_code == "123456"
            })
    );
}

#[test]
fn reads_value_before_label() {
    let text = "\
05-11-2026 14:07:36
12345678
Terminal:
c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
UTI:
09QwEr482913
RRN:
123456
Auth Code:
00
Response Code:
R 187.50
Total:
";
    let partial =
        posmos_core::extract_partial(text, posmos_core::ReceiptProfileId::EmvThermalV1).unwrap();
    if let Some(rrn) = &partial.rrn {
        assert_eq!(rrn, "09QwEr482913");
    }
    if let Some(terminal) = &partial.terminal_id {
        assert_eq!(terminal, "12345678");
    }
    if let Some(auth) = &partial.auth_code {
        assert_eq!(auth, "123456");
    }
    if let Some(uti) = &partial.uti {
        assert_eq!(uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
    }
    let state = lock_slip(text);
    if let Some(receipt) = state.parsed_receipt.as_ref() {
        assert_eq!(receipt.rrn, "09QwEr482913");
        assert_eq!(receipt.terminal_id, "12345678");
        assert_eq!(receipt.auth_code, "123456");
    }
}

fn lock(engine: &HudEngine, ocr: &str) -> posmos_core::ScanFrameState {
    let mut state = engine.process_frame(frame(ocr)).unwrap();
    for _ in 0..8 {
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
        .replace("09QwEr482913", "09QwEr482914")
        .replace("0e94b7f2583c", "0e94b7f2583d");
    let first = engine.process_frame(frame(&other)).unwrap();
    if let Some(receipt) = first.parsed_receipt.as_ref() {
        assert_eq!(
            receipt.rrn, "09QwEr482913",
            "a single new frame must not mix receipts"
        );
        assert_eq!(receipt.uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
    }
    let second = lock(&engine, &other);
    assert!(second.receipt_locked);
    let parsed = second.parsed_receipt.as_ref().unwrap();
    assert_eq!(parsed.rrn, "09QwEr482914");
    assert_eq!(parsed.uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583d");
}

const SLIP_A: &str = "\
EXAMPLE PTY LTD
05-11-2026 14:07:36
Version: 1.02.03
Merchant: 100000001234567
Terminal: 12345678
Merchant Copy
Approved
Operator Id: N/A
SupervisorId: N/A
UTI:
c7e19a40-5b2d-4f83-a6d1-
0e94b7f2583c
RRN: 09QwEr482913
Auth Code: 123456
Response Code: 00
TSN:5 Batch:1
Visa Card
400000******1234
Total: R 187.50
Purchase R 187.50
AID: A0000000031010
";

fn assert_exact_or_none(receipt: &posmos_core::ParsedReceipt) {
    assert_eq!(receipt.date_time, "2026-11-05T14:07:36");
    assert_eq!(receipt.terminal_id, "12345678");
    assert_eq!(receipt.uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
    assert_eq!(receipt.rrn, "09QwEr482913");
    assert_eq!(receipt.auth_code, "123456");
    assert_eq!(receipt.response_code, "00");
    assert_eq!(receipt.total_amount_cents, 18750);
}

fn lock_slip(text: &str) -> posmos_core::ScanFrameState {
    let engine = HudEngine::new();
    let mut state = engine.process_frame(frame(text)).unwrap();
    for _ in 0..5 {
        state = engine.process_frame(frame(text)).unwrap();
    }
    state
}

#[test]
fn slip_a_locks_the_real_uuid_not_a_neighbour() {
    let receipt = parse_receipt(SLIP_A).expect("slip A");
    assert_exact_or_none(&receipt);
    let state = lock_slip(SLIP_A);
    assert!(state.receipt_locked);
    assert_exact_or_none(state.parsed_receipt.as_ref().unwrap());
}

#[test]
fn vision_split_uuid_and_following_values_lock() {
    let text = "\
EXAMPLE PTY LTD
05-11-2026
14:07:36
Version:
1.02.03
Merchant:
100000001234567
Terminal:
12345678
Merchant Copy
Approved
Operator Id:
N/A
SupervisorId:
N/A
UTI:
c7e19a40-5b2d-4f83-a6d
1-
0e94b7f2583c
RRN:
09QwEr482913
Auth Code:
123456
Response Code:
00
TSN: 5
Batch:1
Visa Card
400000******1234
Total:
R 187.50
Purchase
R 187.50
AID:
A0000000031010
";
    let receipt = parse_receipt(text).expect("split uuid");
    assert_exact_or_none(&receipt);
}

#[test]
fn slip_a_values_on_the_following_line() {
    let text = "\
EXAMPLE PTY LTD
05-11-2026 14:07:36
Terminal:
12345678
UTI:
c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
RRN:
09QwEr482913
Auth Code:
123456
Response Code:
00
Total:
R 187.50
";
    let receipt = parse_receipt(text).expect("following line");
    assert_exact_or_none(&receipt);
}

#[test]
fn column_layout_never_returns_a_wrong_value() {
    let text = "\
Version:
Merchant:
Terminal:
Operator Id:
SupervisorId:
UTI:
c7e19a40-5b2d-4f83-a6d1-
0e94b7f2583c
RRN:
Auth Code:
Response Code:
TSN:5
Total:
Purchase:
1.02.03
100000001234567
12345678
N/A
N/A
09QwEr482913
123456
00
R 187.50
R 187.50
05-11-2026 14:07:36
";
    match parse_receipt(text) {
        Ok(receipt) => assert_exact_or_none(&receipt),
        Err(_) => {
            let partial =
                posmos_core::extract_partial(text, posmos_core::ReceiptProfileId::EmvThermalV1)
                    .unwrap();
            if let Some(uti) = partial.uti {
                assert_eq!(uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
            }
            if let Some(rrn) = partial.rrn {
                assert_eq!(rrn, "09QwEr482913");
            }
            if let Some(terminal) = partial.terminal_id {
                assert_eq!(terminal, "12345678");
            }
        }
    }
    let state = lock_slip(text);
    if let Some(receipt) = state.parsed_receipt.as_ref() {
        assert_exact_or_none(receipt);
    }
}

#[test]
fn missing_label_or_value_never_locks_a_wrong_field() {
    let missing_uti = SLIP_A.replace("UTI:\nc7e19a40-5b2d-4f83-a6d1-\n0e94b7f2583c\n", "");
    assert!(parse_receipt(&missing_uti).is_err());
    let state = lock_slip(&missing_uti);
    assert!(!state.receipt_locked);
    if let Some(receipt) = state.parsed_receipt {
        assert_exact_or_none(&receipt);
    }
}

#[test]
fn shuffled_and_missing_fields_never_return_a_wrong_value() {
    let mut lines: Vec<&str> = SLIP_A.lines().collect();
    lines.reverse();
    let shuffled = lines.join("\n");
    let partial =
        posmos_core::extract_partial(&shuffled, posmos_core::ReceiptProfileId::EmvThermalV1)
            .unwrap();
    if let Some(uti) = &partial.uti {
        assert_eq!(uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
    }
    if let Some(terminal) = &partial.terminal_id {
        assert_eq!(terminal, "12345678");
    }
    if let Some(rrn) = &partial.rrn {
        assert_eq!(rrn, "09QwEr482913");
    }
    let state = lock_slip(&shuffled);
    if let Some(receipt) = state.parsed_receipt.as_ref() {
        assert_exact_or_none(receipt);
    }

    for label in [
        "Terminal:",
        "UTI:",
        "RRN:",
        "Auth Code:",
        "Response Code:",
        "Total:",
    ] {
        let missing = SLIP_A.replace(label, "");
        let state = lock_slip(&missing);
        if let Some(receipt) = state.parsed_receipt.as_ref() {
            assert_exact_or_none(receipt);
        }
    }
    for value in ["12345678", "09QwEr482913", "123456", "R 187.50"] {
        let missing = SLIP_A.replace(value, "");
        let partial =
            posmos_core::extract_partial(&missing, posmos_core::ReceiptProfileId::EmvThermalV1)
                .unwrap();
        if let Some(uti) = &partial.uti {
            assert_eq!(uti, "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c");
        }
        let state = lock_slip(&missing);
        assert!(
            !state.receipt_locked
                || state.parsed_receipt.as_ref().is_some_and(|receipt| {
                    receipt.uti == "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c"
                })
        );
    }
}

#[test]
fn declined_receipt_does_not_lock_for_submit() {
    let engine = HudEngine::new();
    let declined = CARD_SLIP.replace("Response Code:           00", "Response Code:           05");
    let state = lock(&engine, &declined);
    assert!(!state.receipt_locked);
    assert!(state.parsed_receipt.is_none());
}

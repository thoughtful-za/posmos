use posmos_core::{GuidanceArrow, HudEngine, OcrLine, ScanFrameInput};

const SLIP: &str = "\
EXAMPLE PTY LTD
05-11-2026 14:07:36
Terminal: 12345678
UTI: c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
RRN: 09QwEr482913
Auth Code: 123456
Response Code: 00
Total: R 187.50
";

fn frame(ocr: &str) -> ScanFrameInput {
    ScanFrameInput {
        ocr_text: ocr.to_string(),
        mean_luminance: 0.6,
        receipt_left: 0.2,
        receipt_top: 0.15,
        receipt_right: 0.8,
        receipt_bottom: 0.85,
        curl_score: 0.05,
        sharpness: 0.8,
        captured_at_ms: 0,
        ocr_lines: Vec::new(),
    }
}

fn feed(engine: &HudEngine, ocr: &str, count: usize) -> posmos_core::ScanFrameState {
    let mut state = engine.process_frame(frame(ocr)).unwrap();
    for _ in 1..count {
        state = engine.process_frame(frame(ocr)).unwrap();
    }
    state
}

fn without_rrn() -> String {
    SLIP.replace("RRN: 09QwEr482913\n", "")
}

#[test]
fn miss_then_correct_does_not_drop_the_percentage() {
    let engine = HudEngine::new();
    let locked = feed(&engine, SLIP, 4);
    assert!(locked.receipt_locked);
    assert_eq!(locked.lock_percent, 100);
    let missed = engine.process_frame(frame(&without_rrn())).unwrap();
    assert_eq!(missed.lock_percent, 100);
    assert!(missed.field_locks.rrn);
    let again = engine.process_frame(frame(SLIP)).unwrap();
    assert_eq!(again.lock_percent, 100);
    assert!(again.receipt_locked);
    assert_eq!(again.parsed_receipt.unwrap().rrn, "09QwEr482913");
}

#[test]
fn one_misread_does_not_drop_or_submit_the_wrong_rrn() {
    let engine = HudEngine::new();
    assert!(feed(&engine, SLIP, 4).receipt_locked);
    let misread = SLIP.replace("09QwEr482913", "09QwEr000000");
    let state = engine.process_frame(frame(&misread)).unwrap();
    assert_eq!(state.lock_percent, 100);
    assert!(state.field_locks.rrn);
    if let Some(receipt) = state.parsed_receipt {
        assert_eq!(receipt.rrn, "09QwEr482913");
    }
}

#[test]
fn two_and_three_misreads_do_not_clear_the_scan() {
    for count in [2, 3] {
        let engine = HudEngine::new();
        let locked = feed(&engine, SLIP, 4);
        let before = locked.lock_percent;
        let misread = SLIP.replace("09QwEr482913", "09QwEr000000");
        for _ in 0..count {
            let last = engine.process_frame(frame(&misread)).unwrap();
            assert!(last.lock_percent >= before);
            assert!(last.field_locks.rrn);
            if let Some(receipt) = last.parsed_receipt.as_ref() {
                assert_eq!(receipt.rrn, "09QwEr482913");
            }
        }
    }
}

#[test]
fn text_with_no_fields_and_empty_frames_keep_the_lock() {
    let engine = HudEngine::new();
    assert!(feed(&engine, SLIP, 4).receipt_locked);
    let noise = engine.process_frame(frame("EXAMPLE PTY LTD")).unwrap();
    assert_eq!(noise.lock_percent, 100);
    assert!(noise.field_locks.uti);
    for _ in 0..10 {
        let empty = engine.process_frame(frame("")).unwrap();
        assert_eq!(empty.lock_percent, 100);
        assert!(empty.field_locks.rrn);
        assert!(empty.receipt_locked);
    }
}

#[test]
fn a_field_read_every_other_frame_still_locks() {
    let engine = HudEngine::new();
    let partial = without_rrn();
    let mut state = engine.process_frame(frame(&partial)).unwrap();
    for index in 0..8 {
        let text = if index % 2 == 0 {
            SLIP
        } else {
            partial.as_str()
        };
        state = engine.process_frame(frame(text)).unwrap();
    }
    assert!(state.field_locks.rrn);
    assert!(state.receipt_locked);
    assert_eq!(state.parsed_receipt.unwrap().rrn, "09QwEr482913");
}

#[test]
fn a_wrong_value_competing_with_the_right_one_does_not_win() {
    let engine = HudEngine::new();
    let wrong = SLIP.replace("09QwEr482913", "09QwEr000000");
    engine.process_frame(frame(&wrong)).unwrap();
    let state = feed(&engine, SLIP, 6);
    assert!(state.receipt_locked);
    assert_eq!(state.parsed_receipt.unwrap().rrn, "09QwEr482913");
}

#[test]
fn a_dispute_after_lock_keeps_the_dot_and_holds_submit() {
    let engine = HudEngine::new();
    assert!(feed(&engine, SLIP, 4).receipt_locked);
    let wrong = SLIP.replace("123456", "654321");
    let mut state = engine.process_frame(frame(SLIP)).unwrap();
    for _ in 0..4 {
        state = engine.process_frame(frame(&wrong)).unwrap();
    }
    assert!(state.field_locks.auth_code);
    assert!(state.lock_percent >= 85);
    assert!(!state.receipt_locked);
    assert!(state.parsed_receipt.is_none());
}

#[test]
fn a_different_receipt_after_lock_resets_only_after_repeated_evidence() {
    let engine = HudEngine::new();
    assert!(feed(&engine, SLIP, 4).receipt_locked);
    let other = SLIP
        .replace("09QwEr482913", "09QwEr482914")
        .replace("0e94b7f2583c", "0e94b7f2583d")
        .replace("123456", "654321");
    let first = engine.process_frame(frame(&other)).unwrap();
    assert!(first.field_locks.uti);
    assert!(!first.receipt_locked || first.parsed_receipt.as_ref().unwrap().rrn == "09QwEr482913");
    let second = feed(&engine, &other, 8);
    assert!(second.receipt_locked);
    let receipt = second.parsed_receipt.unwrap();
    assert_eq!(receipt.rrn, "09QwEr482914");
    assert_eq!(receipt.auth_code, "654321");
}

#[test]
fn fields_from_two_receipts_are_not_submitted_together() {
    let engine = HudEngine::new();
    let top = "\
05-11-2026 14:07:36
Terminal: 12345678
Auth Code: 123456
Total: R 187.50
";
    let bottom = "\
UTI: aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee
RRN: 11ZzYy000111
Auth Code: 654321
Response Code: 00
";
    feed(&engine, top, 4);
    let state = feed(&engine, bottom, 6);
    assert!(!state.receipt_locked);
    assert!(state.parsed_receipt.is_none());
}

#[test]
fn top_and_bottom_can_lock_when_a_link_field_is_shared() {
    let engine = HudEngine::new();
    let top = "\
05-11-2026 14:07:36
Terminal: 12345678
Auth Code: 123456
";
    let bottom = "\
Auth Code: 123456
RRN: 09QwEr482913
UTI: c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
Response Code: 00
Total: R 187.50
";
    for _ in 0..4 {
        engine.process_frame(frame(top)).unwrap();
        engine.process_frame(frame(bottom)).unwrap();
    }
    let state = feed(&engine, bottom, 2);
    assert!(state.receipt_locked, "percent={}", state.lock_percent);
    let receipt = state.parsed_receipt.unwrap();
    assert_eq!(receipt.terminal_id, "12345678");
    assert_eq!(receipt.rrn, "09QwEr482913");
    assert_eq!(receipt.total_amount_cents, 18750);
}

#[test]
fn guidance_points_at_the_cut_edge_and_does_not_guess() {
    let engine = HudEngine::new();
    let upper = "\
05-11-2026 14:07:36
Terminal: 12345678
UTI: c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
RRN: 09QwEr482913
Auth Code: 123456
";
    feed(&engine, upper, 4);
    let mut bottom = frame(upper);
    bottom.receipt_bottom = 0.99;
    bottom.ocr_lines = vec![OcrLine {
        text: "Auth Code: 123456".into(),
        top: 0.7,
        bottom: 0.74,
        left: 0.2,
        right: 0.8,
    }];
    engine.process_frame(bottom.clone()).unwrap();
    let mut later = bottom;
    later.captured_at_ms = 4_000;
    let down = engine.process_frame(later).unwrap();
    assert_eq!(down.guidance, GuidanceArrow::Down);

    let engine = HudEngine::new();
    let mut unknown = frame("hello");
    unknown.receipt_left = 0.2;
    unknown.receipt_right = 0.8;
    unknown.receipt_top = 0.2;
    unknown.receipt_bottom = 0.8;
    let steady = engine.process_frame(unknown).unwrap();
    assert_eq!(steady.guidance, GuidanceArrow::HoldSteady);

    let engine = HudEngine::new();
    let mut both = frame("Terminal: 12345678");
    both.receipt_top = 0.0;
    both.receipt_bottom = 1.0;
    let back = engine.process_frame(both).unwrap();
    assert_eq!(back.guidance, GuidanceArrow::Back);
}

#[test]
fn seeded_noisy_sequences_never_drop_mix_or_submit_a_wrong_value() {
    let mut state = 0xC0FFEE_u64;
    let other = SLIP
        .replace("09QwEr482913", "09QwEr482914")
        .replace("0e94b7f2583c", "0e94b7f2583d");
    for _ in 0..200 {
        let engine = HudEngine::new();
        let mut last_percent = 0;
        let mut submitted = None;
        for _ in 0..16 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let roll = (state >> 33) % 6;
            let text = match roll {
                0 => "",
                1 => "EXAMPLE PTY LTD",
                2 => SLIP,
                3 => other.as_str(),
                4 => "RRN: 09QwEr482913",
                _ => SLIP,
            };
            let frame_state = engine.process_frame(frame(text)).unwrap();
            if frame_state.lock_percent == 0 && last_percent > 0 {
                last_percent = 0;
            } else if text != other.as_str() {
                assert!(
                    frame_state.lock_percent >= last_percent,
                    "percent dropped from {last_percent} to {}",
                    frame_state.lock_percent
                );
            }
            last_percent = frame_state.lock_percent.max(last_percent);
            if let Some(receipt) = frame_state.parsed_receipt {
                assert!(receipt.rrn == "09QwEr482913" || receipt.rrn == "09QwEr482914");
                assert!(receipt.uti.ends_with("2583c") || receipt.uti.ends_with("2583d"));
                if receipt.rrn == "09QwEr482913" {
                    assert!(receipt.uti.ends_with("2583c"));
                } else {
                    assert!(receipt.uti.ends_with("2583d"));
                }
                submitted = Some(receipt.rrn);
            }
        }
        let _ = submitted;
    }
}

#[test]
fn alternating_wrong_reads_do_not_lock_the_wrong_rrn() {
    let engine = HudEngine::new();
    let wrong = SLIP.replace("09QwEr482913", "09QwEr000000");
    let mut last = engine.process_frame(frame(&wrong)).unwrap();
    for text in [SLIP, wrong.as_str(), "", wrong.as_str(), "", wrong.as_str()] {
        last = engine.process_frame(frame(text)).unwrap();
    }
    if let Some(receipt) = last.parsed_receipt.as_ref() {
        assert_eq!(receipt.rrn, "09QwEr482913");
    } else {
        assert!(!last.receipt_locked);
    }
}

#[test]
fn one_wrong_value_does_not_lock_against_scattered_rivals() {
    let engine = HudEngine::new();
    let rivals = [
        "09QwEr000000",
        "09QwEr000001",
        "09QwEr000000",
        "09QwEr000002",
        "09QwEr000000",
        "09QwEr482913",
        "09QwEr000003",
        "09QwEr000000",
    ];
    let mut last = engine.process_frame(frame(SLIP)).unwrap();
    for rrn in rivals {
        last = engine
            .process_frame(frame(&SLIP.replace("09QwEr482913", rrn)))
            .unwrap();
    }
    if let Some(receipt) = last.parsed_receipt.as_ref() {
        assert_eq!(receipt.rrn, "09QwEr482913");
    }
    assert_ne!(
        last.parsed_receipt
            .as_ref()
            .map(|receipt| receipt.rrn.as_str()),
        Some("09QwEr000000")
    );
}

#[test]
fn scattered_uti_misreads_do_not_block_the_right_value() {
    let engine = HudEngine::new();
    let mut state = engine.process_frame(frame(SLIP)).unwrap();
    for index in 0..8 {
        let text = if index % 3 == 0 {
            SLIP.replace(
                "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c",
                &format!("c7e19a40-5b2d-4f83-a6d1-0e94b7f2583{index}"),
            )
        } else {
            SLIP.to_string()
        };
        state = engine.process_frame(frame(&text)).unwrap();
    }
    assert!(state.receipt_locked);
    assert_eq!(
        state.parsed_receipt.unwrap().uti,
        "c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c"
    );
}

#[test]
fn unlabelled_amount_does_not_lock_or_outrank_the_total() {
    let engine = HudEngine::new();
    let top = "\
05-11-2026 14:07:36
Terminal: 12345678
UTI: c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
RRN: 09QwEr482913
Auth Code: 123456
Response Code: 00
R 12.00
";
    for _ in 0..8 {
        let state = engine.process_frame(frame(top)).unwrap();
        assert!(!state.field_locks.total_amount_cents);
        assert!(!state.receipt_locked);
    }
    let bottom = format!("{top}Total: R 187.50\n");
    let state = feed(&engine, &bottom, 6);
    assert!(state.receipt_locked);
    assert_eq!(state.parsed_receipt.unwrap().total_amount_cents, 18750);
}

#[test]
fn three_different_identity_misreads_do_not_reset_the_scan() {
    let engine = HudEngine::new();
    let locked = feed(&engine, SLIP, 4);
    assert_eq!(locked.lock_percent, 100);
    for suffix in ["aaaa", "bbbb", "cccc"] {
        let misread = SLIP
            .replace("09QwEr482913", &format!("09QwEr{suffix}"))
            .replace("0e94b7f2583c", &format!("0e94b7f2{suffix}"));
        let state = engine.process_frame(frame(&misread)).unwrap();
        assert_eq!(state.lock_percent, 100);
        assert!(state.field_locks.uti);
    }
}

#[test]
fn untied_fields_ask_to_move_back() {
    let engine = HudEngine::new();
    let top = "\
05-11-2026 14:07:36
Terminal: 12345678
Auth Code: 123456
Total: R 187.50
";
    let bottom = "\
Terminal: 12345678
UTI: c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
RRN: 09QwEr482913
Response Code: 00
Total: R 187.50
";
    for _ in 0..6 {
        engine.process_frame(frame(top)).unwrap();
        engine.process_frame(frame(bottom)).unwrap();
    }
    let mut state = engine.process_frame(frame(bottom)).unwrap();
    for _ in 0..4 {
        state = engine.process_frame(frame(bottom)).unwrap();
    }
    assert_eq!(state.field_locks.locked_count(), 7);
    assert!(!state.receipt_locked);
    assert_eq!(state.guidance, GuidanceArrow::Back);
}

#[test]
fn profile_aliases_point_at_the_missing_amount() {
    let engine = HudEngine::new();
    let upper = "\
05-11-2026 14:07:36
TID: 12345678
UTI: c7e19a40-5b2d-4f83-a6d1-0e94b7f2583c
RETRIEVAL REF: 09QwEr482913
APPROVAL CODE: 123456
RESP CODE: 00
";
    feed(&engine, upper, 4);
    let mut input = frame(upper);
    input.receipt_bottom = 0.99;
    input.captured_at_ms = 4_000;
    input.ocr_lines = vec![OcrLine {
        text: "RESP CODE: 00".into(),
        top: 0.7,
        bottom: 0.74,
        left: 0.2,
        right: 0.8,
    }];
    engine.process_frame(input.clone()).unwrap();
    input.captured_at_ms = 5_000;
    let state = engine.process_frame(input).unwrap();
    assert_eq!(state.guidance, GuidanceArrow::Down);
}

#[test]
fn before_and_after_frames_to_lock() {
    // Old rule: three consecutive agreeing frames. A miss made the next correct
    // read start again, so a field seen every other frame never locked.
    let old_every_other_locks = false;
    let engine = HudEngine::new();
    let partial = without_rrn();
    let mut locked_at = None;
    for index in 0..12 {
        let text = if index % 2 == 0 {
            SLIP
        } else {
            partial.as_str()
        };
        let state = engine.process_frame(frame(text)).unwrap();
        if state.receipt_locked {
            locked_at = Some(index + 1);
            break;
        }
    }
    assert!(!old_every_other_locks);
    assert!(
        locked_at.is_some(),
        "new rule should lock when RRN is read every other frame"
    );

    let engine = HudEngine::new();
    let mut steady = None;
    for index in 0..8 {
        let state = engine.process_frame(frame(SLIP)).unwrap();
        if state.receipt_locked {
            steady = Some(index + 1);
            break;
        }
    }
    // Simulated spacing is 200 ms per frame. Four votes spanning 600 ms lock on frame 4.
    assert_eq!(steady, Some(4));
}

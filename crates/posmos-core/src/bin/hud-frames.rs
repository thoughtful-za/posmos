use std::io::{self, Read};

use posmos_core::{HudEngine, ScanFrameInput, ScanFrameState};

fn frame(text: &str) -> ScanFrameInput {
    ScanFrameInput {
        ocr_text: text.to_string(),
        mean_luminance: 0.5,
        receipt_left: 0.2,
        receipt_top: 0.15,
        receipt_right: 0.8,
        receipt_bottom: 0.85,
        curl_score: 0.1,
        sharpness: 0.8,
        captured_at_ms: 0,
        ocr_lines: Vec::new(),
    }
}

fn print_state(state: &ScanFrameState) {
    if let Some(receipt) = &state.parsed_receipt {
        println!(
            "locked=true time={} terminal={} uti={} rrn={} auth={} response={} amount={}",
            receipt.date_time,
            receipt.terminal_id,
            receipt.uti,
            receipt.rrn,
            receipt.auth_code,
            receipt.response_code,
            receipt.total_amount_cents
        );
    } else {
        println!("locked=false percent={}", state.lock_percent);
    }
}

fn main() {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).expect("stdin");
    let engine = HudEngine::new();
    let focus = std::env::args().any(|arg| arg == "--focus");
    let mut state = None;
    if focus {
        let (blurred, sharp) = text
            .split_once("\n---POSMOS-FRAME---\n")
            .expect("focus input needs blurred and sharp text");
        for _ in 0..4 {
            state = Some(engine.process_frame(frame(blurred)).expect("frame"));
        }
        for _ in 0..6 {
            state = Some(engine.process_frame(frame(sharp)).expect("frame"));
        }
    } else {
        for _ in 0..6 {
            state = Some(engine.process_frame(frame(&text)).expect("frame"));
        }
    }
    print_state(&state.expect("state"));
}

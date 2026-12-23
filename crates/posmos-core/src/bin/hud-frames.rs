use std::io::{self, Read};

use posmos_core::{HudEngine, ScanFrameInput};

fn main() {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).expect("stdin");
    let engine = HudEngine::new();
    let mut state = None;
    for _ in 0..6 {
        let input = ScanFrameInput {
            ocr_text: text.clone(),
            mean_luminance: 0.5,
            receipt_left: 0.2,
            receipt_top: 0.15,
            receipt_right: 0.8,
            receipt_bottom: 0.85,
            curl_score: 0.1,
            sharpness: 0.8,
        };
        state = Some(engine.process_frame(input).expect("frame"));
    }
    let state = state.expect("state");
    if let Some(receipt) = state.parsed_receipt {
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

use std::io::{self, Read};

use posmos_core::parse_receipt;

fn main() {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).expect("stdin");
    match parse_receipt(&text) {
        Ok(receipt) => {
            println!(
                "time={} terminal={} uti={} rrn={} auth={} response={} amount={}",
                receipt.date_time,
                receipt.terminal_id,
                receipt.uti,
                receipt.rrn,
                receipt.auth_code,
                receipt.response_code,
                receipt.total_amount_cents
            );
        }
        Err(err) => {
            eprintln!("parse failed: {err:?}");
            std::process::exit(1);
        }
    }
}

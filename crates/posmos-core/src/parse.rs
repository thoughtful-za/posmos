use crate::error::PosmosError;
use crate::pan::{
    contains_unmasked_pan, last4_to_string, redact_pans_in_place, scan_pan, MAX_OCR_BYTES,
};
use crate::profile::{profile_for, ReceiptProfile, ReceiptProfileId};
use crate::receipt::{ParsedReceipt, PartialReceipt};
use crate::validate::{compute_dedup_key, validate_partial};

/// Parse OCR text with the default generic EMV thermal profile.
pub fn parse_receipt(ocr_text: &str) -> Result<ParsedReceipt, PosmosError> {
    parse_receipt_with_profile(ocr_text, ReceiptProfileId::EmvThermalV1)
}

/// Parse OCR text with an explicit bank-agnostic profile.
pub fn parse_receipt_with_profile(
    ocr_text: &str,
    profile_id: ReceiptProfileId,
) -> Result<ParsedReceipt, PosmosError> {
    let partial = extract_partial(ocr_text, profile_id)?;
    let validated = validate_partial(&partial)?;
    Ok(validated)
}

/// Extract whatever fields are visible. Used by the live HUD.
pub fn extract_partial(
    ocr_text: &str,
    profile_id: ReceiptProfileId,
) -> Result<PartialReceipt, PosmosError> {
    if ocr_text.len() > MAX_OCR_BYTES {
        return Err(PosmosError::InputTooLarge);
    }
    if ocr_text.as_bytes().contains(&0) {
        return Err(PosmosError::MalformedInput);
    }

    let mut sanitized = ocr_text.to_string();
    let pan_scan = redact_pans_in_place(&mut sanitized);
    if contains_unmasked_pan(&sanitized) {
        sanitized.clear();
        return Err(PosmosError::UnmaskedPan);
    }

    let profile = profile_for(profile_id);
    let normalized = normalize_ocr(&sanitized);
    sanitized.clear();

    let mut partial = PartialReceipt {
        date_time: extract_datetime(&normalized, profile),
        terminal_id: extract_token(&normalized, profile.terminal_labels, TokenKind::Terminal),
        uti: extract_token(&normalized, profile.uti_labels, TokenKind::Uti),
        rrn: extract_token(&normalized, profile.rrn_labels, TokenKind::Rrn),
        auth_code: extract_token(&normalized, profile.auth_labels, TokenKind::Auth),
        response_code: extract_response_code(&normalized, profile),
        total_amount_cents: extract_amount_cents(&normalized, profile),
        masked_pan_last4: extract_masked_last4(&normalized, profile, pan_scan.last4),
        tsn: extract_token(&normalized, profile.tsn_labels, TokenKind::Tsn),
    };

    // Never keep a last-4 that still looks like a longer PAN fragment.
    if let Some(last4) = &partial.masked_pan_last4 {
        if last4.len() != 4 || !last4.bytes().all(|b| b.is_ascii_digit()) {
            partial.masked_pan_last4 = None;
        }
    }

    Ok(partial)
}

pub fn normalize_ocr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_space = true;
    for ch in input.chars() {
        let mapped = match ch {
            '\u{00A0}' | '\t' | '\r' => ' ',
            c if c.is_ascii_lowercase() => c.to_ascii_uppercase(),
            c => c,
        };
        if mapped == '\n' {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            last_space = true;
            continue;
        }
        if mapped.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        out.push(mapped);
        last_space = false;
    }
    out
}

fn extract_datetime(text: &str, profile: &ReceiptProfile) -> Option<String> {
    if let Some(raw) = find_label_value(text, profile.datetime_labels) {
        if let Some(dt) = parse_datetime_fragment(&raw) {
            return Some(dt);
        }
    }

    let date = find_label_value(text, profile.date_labels)
        .and_then(|v| parse_date_fragment(&v))
        .or_else(|| find_any_date(text));
    let time = find_label_value(text, profile.time_labels)
        .and_then(|v| parse_time_fragment(&v))
        .or_else(|| find_any_time(text));

    match (date, time) {
        (Some(d), Some(t)) => Some(format!("{d}T{t}")),
        (Some(d), None) => Some(format!("{d}T00:00:00")),
        _ => None,
    }
}

fn extract_response_code(text: &str, profile: &ReceiptProfile) -> Option<String> {
    if let Some(raw) = find_label_value(text, profile.response_labels) {
        if let Some(code) = first_response_code(&raw) {
            return Some(code);
        }
    }
    // Common thermal layout: "00 APPROVED" on its own line.
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(code) = first_response_code(trimmed) {
            if trimmed.contains("APPROVED") || trimmed.contains("DECLINED") || trimmed.len() <= 4 {
                return Some(code);
            }
        }
    }
    None
}

fn extract_amount_cents(text: &str, profile: &ReceiptProfile) -> Option<i64> {
    // Prefer the last TOTAL/AMOUNT occurrence so item lines do not win.
    let mut found = None;
    for label in profile.amount_labels {
        let mut search_from = 0;
        while let Some(rel) = text[search_from..].find(label) {
            let idx = search_from + rel;
            if label_boundary_ok(text, idx, label.len()) {
                let after = &text[idx + label.len()..];
                if let Some(cents) = parse_amount_cents(after) {
                    found = Some(cents);
                }
            }
            search_from = idx + label.len();
        }
    }
    found.or_else(|| parse_amount_cents(text.lines().last().unwrap_or("")))
}

fn extract_masked_last4(
    text: &str,
    profile: &ReceiptProfile,
    scanned_last4: Option<[u8; 4]>,
) -> Option<String> {
    if let Some(raw) = find_label_value(text, profile.pan_labels) {
        let scan = scan_pan(&raw);
        if let Some(last4) = scan.last4 {
            return Some(last4_to_string(last4));
        }
        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 4 {
            return Some(digits);
        }
    }
    scanned_last4.map(last4_to_string)
}

#[derive(Clone, Copy)]
enum TokenKind {
    Terminal,
    Uti,
    Rrn,
    Auth,
    Tsn,
}

fn extract_token(text: &str, labels: &[&str], kind: TokenKind) -> Option<String> {
    let raw = find_label_value(text, labels)?;
    let token = first_token(&raw)?;
    if token_valid(&token, kind) {
        Some(token)
    } else {
        None
    }
}

fn token_valid(token: &str, kind: TokenKind) -> bool {
    match kind {
        TokenKind::Terminal => {
            (4..=32).contains(&token.len())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }
        TokenKind::Uti => {
            (4..=32).contains(&token.len())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }
        TokenKind::Rrn => {
            (6..=16).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
        }
        TokenKind::Auth => {
            (4..=12).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
        }
        TokenKind::Tsn => {
            (1..=12).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
        }
    }
}

fn find_label_value(text: &str, labels: &[&str]) -> Option<String> {
    for label in labels {
        let mut search_from = 0;
        while let Some(rel) = text[search_from..].find(label) {
            let idx = search_from + rel;
            if label_boundary_ok(text, idx, label.len()) {
                let after = text[idx + label.len()..].trim_start_matches([' ', ':', '#', '-', '=']);
                let line = after.split('\n').next().unwrap_or("").trim();
                if !line.is_empty() {
                    return Some(line.to_string());
                }
                // Value may sit on the following line.
                if let Some(next) = after.split('\n').nth(1) {
                    let next = next.trim();
                    if !next.is_empty() {
                        return Some(next.to_string());
                    }
                }
            }
            search_from = idx + label.len();
        }
    }
    None
}

fn label_boundary_ok(text: &str, idx: usize, label_len: usize) -> bool {
    let before_ok = idx == 0 || !text.as_bytes()[idx - 1].is_ascii_alphanumeric();
    let after_idx = idx + label_len;
    let after_ok = after_idx >= text.len() || !text.as_bytes()[after_idx].is_ascii_alphanumeric();
    before_ok && after_ok
}

fn first_token(raw: &str) -> Option<String> {
    let token: String = raw
        .chars()
        .skip_while(|c| !c.is_ascii_alphanumeric())
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn first_response_code(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after_ok = i + 2 >= bytes.len() || !bytes[i + 2].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return Some(raw[i..i + 2].to_string());
            }
        }
        i += 1;
    }
    None
}

pub fn parse_amount_cents(raw: &str) -> Option<i64> {
    let mut seen_digit = false;
    let mut number = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_digit() {
            number.push(ch);
            seen_digit = true;
        } else if (ch == '.' || ch == ',') && seen_digit {
            number.push('.');
        } else if seen_digit && (ch.is_whitespace() || ch == '-' || ch.is_ascii_alphabetic()) {
            if !number.is_empty() {
                break;
            }
        } else if seen_digit {
            break;
        }
    }
    if number.is_empty() {
        return None;
    }
    let (major, minor) = if let Some((a, b)) = number.split_once('.') {
        let mut frac = b.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
        if frac.len() == 1 {
            frac.push('0');
        }
        if frac.len() > 2 {
            frac.truncate(2);
        }
        while frac.len() < 2 {
            frac.push('0');
        }
        (a, frac)
    } else if number.len() > 2 {
        // Bare integer amounts on receipts are major units when no separator is present
        // only if the value is small; otherwise treat as already cents when length > 6.
        (number.as_str(), "00".to_string())
    } else {
        (number.as_str(), "00".to_string())
    };

    let major_val: i64 = major.parse().ok()?;
    let minor_val: i64 = minor.parse().ok()?;
    major_val.checked_mul(100)?.checked_add(minor_val)
}

fn parse_datetime_fragment(raw: &str) -> Option<String> {
    let date = parse_date_fragment(raw)?;
    let time = parse_time_fragment(raw).unwrap_or_else(|| "00:00:00".to_string());
    Some(format!("{date}T{time}"))
}

fn parse_date_fragment(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    // YYYY-MM-DD or YYYY/MM/DD
    if let Some(d) = scan_ymd(bytes) {
        return Some(d);
    }
    // DD/MM/YYYY or DD-MM-YYYY
    scan_dmy(bytes)
}

fn parse_time_fragment(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2] == b':'
            && bytes[i + 3].is_ascii_digit()
            && bytes[i + 4].is_ascii_digit()
        {
            let hh = &raw[i..i + 2];
            let mm = &raw[i + 3..i + 5];
            let ss = if i + 7 < bytes.len()
                && bytes[i + 5] == b':'
                && bytes[i + 6].is_ascii_digit()
                && bytes[i + 7].is_ascii_digit()
            {
                &raw[i + 6..i + 8]
            } else {
                "00"
            };
            if valid_hms(hh, mm, ss) {
                return Some(format!("{hh}:{mm}:{ss}"));
            }
        }
        i += 1;
    }
    None
}

fn find_any_date(text: &str) -> Option<String> {
    parse_date_fragment(text)
}

fn find_any_time(text: &str) -> Option<String> {
    parse_time_fragment(text)
}

fn scan_ymd(bytes: &[u8]) -> Option<String> {
    let mut i = 0;
    while i + 9 < bytes.len() {
        if bytes[i..i + 4].iter().all(u8::is_ascii_digit)
            && matches!(bytes[i + 4], b'-' | b'/')
            && bytes[i + 5].is_ascii_digit()
            && bytes[i + 6].is_ascii_digit()
            && matches!(bytes[i + 7], b'-' | b'/')
            && bytes[i + 8].is_ascii_digit()
            && bytes[i + 9].is_ascii_digit()
        {
            let y = std::str::from_utf8(&bytes[i..i + 4]).ok()?;
            let m = std::str::from_utf8(&bytes[i + 5..i + 7]).ok()?;
            let d = std::str::from_utf8(&bytes[i + 8..i + 10]).ok()?;
            if valid_ymd(y, m, d) {
                return Some(format!("{y}-{m}-{d}"));
            }
        }
        i += 1;
    }
    None
}

fn scan_dmy(bytes: &[u8]) -> Option<String> {
    let mut i = 0;
    while i + 9 < bytes.len() {
        if bytes[i].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
            && matches!(bytes[i + 2], b'-' | b'/')
            && bytes[i + 3].is_ascii_digit()
            && bytes[i + 4].is_ascii_digit()
            && matches!(bytes[i + 5], b'-' | b'/')
            && bytes[i + 6..i + 10].iter().all(u8::is_ascii_digit)
        {
            let d = std::str::from_utf8(&bytes[i..i + 2]).ok()?;
            let m = std::str::from_utf8(&bytes[i + 3..i + 5]).ok()?;
            let y = std::str::from_utf8(&bytes[i + 6..i + 10]).ok()?;
            if valid_ymd(y, m, d) {
                return Some(format!("{y}-{m}-{d}"));
            }
        }
        i += 1;
    }
    None
}

fn valid_ymd(y: &str, m: &str, d: &str) -> bool {
    let year: i32 = y.parse().unwrap_or(0);
    let month: u32 = m.parse().unwrap_or(0);
    let day: u32 = d.parse().unwrap_or(0);
    (2000..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn valid_hms(h: &str, m: &str, s: &str) -> bool {
    let hh: u32 = h.parse().unwrap_or(99);
    let mm: u32 = m.parse().unwrap_or(99);
    let ss: u32 = s.parse().unwrap_or(99);
    hh < 24 && mm < 60 && ss < 60
}

/// Build a fully validated receipt from a complete partial extraction.
pub fn finalize_receipt(
    partial: &PartialReceipt,
    profile_id: ReceiptProfileId,
) -> Result<ParsedReceipt, PosmosError> {
    if !partial.is_complete() {
        return Err(PosmosError::IncompleteReceipt);
    }
    let response_code = partial.response_code.clone().unwrap();
    if response_code != "00" {
        return Err(PosmosError::NotApproved);
    }
    let receipt = ParsedReceipt {
        date_time: partial.date_time.clone().unwrap(),
        terminal_id: partial.terminal_id.clone().unwrap(),
        uti: partial.uti.clone().unwrap(),
        rrn: partial.rrn.clone().unwrap(),
        auth_code: partial.auth_code.clone().unwrap(),
        response_code,
        total_amount_cents: partial.total_amount_cents.unwrap(),
        masked_pan_last4: partial.masked_pan_last4.clone(),
        tsn: partial.tsn.clone(),
        dedup_key: String::new(),
        profile_id: profile_id.as_str().to_string(),
    };
    if receipt.total_amount_cents <= 0 {
        return Err(PosmosError::MalformedInput);
    }
    let mut receipt = receipt;
    receipt.dedup_key = compute_dedup_key(&receipt);
    Ok(receipt)
}

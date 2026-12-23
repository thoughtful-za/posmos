use crate::error::PosmosError;
use crate::pan::{contains_unmasked_pan_in_ocr, last4_to_string, scan_pan, MAX_OCR_BYTES};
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
    let pan_scan = crate::pan::redact_ocr_pans_in_place(&mut sanitized);
    if contains_unmasked_pan_in_ocr(&sanitized) {
        sanitized.clear();
        return Err(PosmosError::UnmaskedPan);
    }

    let profile = profile_for(profile_id);
    let normalized = normalize_ocr(&sanitized);
    sanitized.clear();

    let mut partial = PartialReceipt {
        date_time: extract_datetime(&normalized, profile),
        terminal_id: extract_token(&normalized, profile.terminal_labels, TokenKind::Terminal),
        uti: extract_uti(&normalized, profile.uti_labels),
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
        // Keep the original case. UTI and RRN are matched to bank reports later.
        let mapped = match ch {
            '\u{00A0}' | '\t' | '\r' => ' ',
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
    for raw in label_candidates(text, profile.response_labels) {
        if let Some(code) = first_response_code(&raw) {
            return Some(code);
        }
    }
    // Common thermal layout: "00 APPROVED" on its own line.
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(code) = first_response_code(trimmed) {
            let upper = trimmed.to_ascii_uppercase();
            if upper.contains("APPROVED") || upper.contains("DECLINED") || trimmed.len() <= 4 {
                return Some(code);
            }
        }
    }
    None
}

fn extract_amount_cents(text: &str, profile: &ReceiptProfile) -> Option<i64> {
    // Prefer the last TOTAL/AMOUNT occurrence so item lines do not win.
    let mut found = None;
    let upper = text.to_ascii_uppercase();
    for label in profile.amount_labels {
        let mut search_from = 0;
        while let Some(rel) = upper[search_from..].find(label) {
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
    found
        .or_else(|| {
            find_label_value(text, profile.amount_labels).and_then(|raw| parse_amount_cents(&raw))
        })
        .or_else(|| {
            let last = text
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("");
            let upper = last.to_ascii_uppercase();
            if upper.contains("TOTAL") || upper.contains("AMOUNT") || last.contains('R') {
                parse_amount_cents(last)
            } else {
                None
            }
        })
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
    Rrn,
    Auth,
    Tsn,
}

fn extract_token(text: &str, labels: &[&str], kind: TokenKind) -> Option<String> {
    let lines: Vec<String> = text.lines().map(|line| line.trim().to_string()).collect();
    let uti = if matches!(kind, TokenKind::Rrn) {
        extract_uti(text, &["UTI"])
    } else {
        None
    };
    let shaped = |raw: &str| -> Option<String> {
        let token = first_token(raw)?;
        if !token_valid(&token, kind) {
            return None;
        }
        if let Some(uti) = &uti {
            let uti = uti.to_ascii_lowercase();
            let token = token.to_ascii_lowercase();
            if uti.contains(&token) || token.contains(&uti) {
                return None;
            }
        }
        Some(token)
    };
    let mut found = Vec::new();
    for label in labels {
        for (index, line) in lines.iter().enumerate() {
            let Some(after) = strip_label_prefix(line, label) else {
                continue;
            };
            let inline = after.trim_start_matches([' ', ':', '#', '=', '-']).trim();
            let chosen = if !inline.is_empty() {
                shaped(inline)
            } else {
                let prev = index
                    .checked_sub(1)
                    .and_then(|i| lines.get(i))
                    .and_then(|line| shaped(line));
                let next = lines.get(index + 1).and_then(|line| shaped(line));
                match (prev, next) {
                    (Some(prev), None) => Some(prev),
                    (None, Some(next)) => Some(next),
                    (Some(prev), Some(next)) if prev == next => Some(prev),
                    (Some(prev), Some(next)) => {
                        let next_then_label = lines
                            .get(index + 2)
                            .is_none_or(|line| line_starts_with_label(line));
                        let prev_after_label =
                            index >= 2 && line_starts_with_label(&lines[index - 2]);
                        if next_then_label && !prev_after_label {
                            Some(next)
                        } else if prev_after_label && !next_then_label {
                            Some(prev)
                        } else {
                            match layout_prefers_next(&lines)
                                .or_else(|| neighbour_prefers_next(&lines))
                            {
                                Some(true) => Some(next),
                                Some(false) => Some(prev),
                                None => None,
                            }
                        }
                    }
                    (None, None) => None,
                }
            };
            if let Some(token) = chosen {
                if !found.iter().any(|seen| seen == &token) {
                    found.push(token);
                }
            }
        }
    }
    if found.len() == 1 {
        found.pop()
    } else {
        None
    }
}

fn extract_uti(text: &str, labels: &[&str]) -> Option<String> {
    let mut found = Vec::new();
    for raw in label_candidates(text, labels) {
        if let Some(uuid) = uuid_in(&raw) {
            if !found
                .iter()
                .any(|seen: &String| seen.eq_ignore_ascii_case(&uuid))
            {
                found.push(uuid);
            }
        }
    }
    for uuid in uuids_in_text(text) {
        if !found
            .iter()
            .any(|seen: &String| seen.eq_ignore_ascii_case(&uuid))
        {
            found.push(uuid);
        }
    }
    if found.len() == 1 {
        // UUID hex case is not significant. Store the canonical lowercase form.
        found.pop().map(|uuid| uuid.to_ascii_lowercase())
    } else {
        None
    }
}

/// Label, value, label is the usual printed order. Value, label, value is the reverse.
fn layout_prefers_next(lines: &[String]) -> Option<bool> {
    let mut label_value_label = 0;
    let mut value_label_value = 0;
    for index in 0..lines.len().saturating_sub(2) {
        let first_label = line_starts_with_label(&lines[index]);
        let second_label = line_starts_with_label(&lines[index + 1]);
        let third_label = line_starts_with_label(&lines[index + 2]);
        if first_label && !second_label && third_label {
            label_value_label += 1;
        }
        if !first_label && second_label && !third_label {
            value_label_value += 1;
        }
    }
    if label_value_label > value_label_value {
        Some(true)
    } else if value_label_value > label_value_label {
        Some(false)
    } else {
        None
    }
}

/// When both neighbours fit a field, use the order proven by a field that had only one fit.
fn neighbour_prefers_next(lines: &[String]) -> Option<bool> {
    let kinds = [
        (&["TERMINAL ID", "TERMINAL"][..], TokenKind::Terminal),
        (&["RRN"][..], TokenKind::Rrn),
        (&["AUTH CODE"][..], TokenKind::Auth),
    ];
    let mut next_wins = 0;
    let mut prev_wins = 0;
    for (labels, kind) in kinds {
        for (index, line) in lines.iter().enumerate() {
            let alone = labels.iter().any(|label| {
                strip_label_prefix(line, label).is_some_and(|after| {
                    after
                        .trim_start_matches([' ', ':', '#', '=', '-'])
                        .trim()
                        .is_empty()
                })
            });
            if !alone {
                continue;
            }
            let prev_fits = index
                .checked_sub(1)
                .and_then(|i| lines.get(i))
                .and_then(|value| first_token(value))
                .is_some_and(|token| token_valid(&token, kind));
            let next_fits = lines
                .get(index + 1)
                .and_then(|value| first_token(value))
                .is_some_and(|token| token_valid(&token, kind));
            match (prev_fits, next_fits) {
                (false, true) => next_wins += 1,
                (true, false) => prev_wins += 1,
                _ => {}
            }
        }
    }
    if next_wins > prev_wins {
        Some(true)
    } else if prev_wins > next_wins {
        Some(false)
    } else {
        None
    }
}

fn token_valid(token: &str, kind: TokenKind) -> bool {
    if banned_value(token) {
        return false;
    }
    match kind {
        TokenKind::Terminal => {
            (4..=32).contains(&token.len())
                && token.bytes().any(|b| b.is_ascii_digit())
                && !looks_like_date(token)
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }
        TokenKind::Rrn => {
            (6..=16).contains(&token.len())
                && token.bytes().any(|b| b.is_ascii_digit())
                && token.bytes().all(|b| b.is_ascii_alphanumeric())
        }
        TokenKind::Auth => {
            (4..=8).contains(&token.len())
                && token.bytes().any(|b| b.is_ascii_digit())
                && token.bytes().all(|b| b.is_ascii_alphanumeric())
        }
        TokenKind::Tsn => {
            (1..=12).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
        }
    }
}

fn looks_like_date(token: &str) -> bool {
    let parts: Vec<&str> = token.split(['-', '/']).collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| part.bytes().all(|b| b.is_ascii_digit()))
}

fn banned_value(token: &str) -> bool {
    matches!(
        token.to_ascii_uppercase().as_str(),
        "SUPERVISORID" | "SUPERVISOR" | "OPERATOR" | "N/A" | "NA" | "APPROVED" | "DECLINED"
    )
}

fn find_label_value(text: &str, labels: &[&str]) -> Option<String> {
    label_candidates(text, labels).into_iter().next()
}

fn label_candidates(text: &str, labels: &[&str]) -> Vec<String> {
    let lines: Vec<String> = text.lines().map(|line| line.trim().to_string()).collect();
    let mut inline = Vec::new();
    let mut next_values = Vec::new();
    let mut prev_values = Vec::new();
    let mut next_votes = 0;
    let mut prev_votes = 0;
    for (index, line) in lines.iter().enumerate() {
        if !line_starts_with_label(line) {
            continue;
        }
        let alone = labels_leave_line_empty(line);
        if !alone {
            continue;
        }
        if lines
            .get(index + 1)
            .is_some_and(|next| !next.is_empty() && !line_starts_with_label(next))
        {
            next_votes += 1;
        }
        if index > 0 && !lines[index - 1].is_empty() && !line_starts_with_label(&lines[index - 1]) {
            prev_votes += 1;
        }
    }
    for label in labels {
        for (index, line) in lines.iter().enumerate() {
            let Some(after) = strip_label_prefix(line, label) else {
                continue;
            };
            let value = after.trim_start_matches([' ', ':', '#', '=', '-']).trim();
            if !value.is_empty() && !banned_value(value) {
                inline.push(with_continuations(&lines, index, value));
                continue;
            }
            if let Some(next) = lines.get(index + 1) {
                if !next.is_empty() && !line_starts_with_label(next) && !banned_value(next) {
                    next_values.push(with_continuations(&lines, index + 1, next));
                }
            }
            if index > 0 {
                let prev = &lines[index - 1];
                if !prev.is_empty() && !line_starts_with_label(prev) && !banned_value(prev) {
                    prev_values.push(prev.clone());
                }
            }
        }
    }
    if !inline.is_empty() {
        inline
    } else if next_votes > prev_votes {
        next_values
    } else if prev_votes > next_votes {
        prev_values
    } else {
        // Both neighbours are plausible. Keep only values that appear on one side.
        next_values
            .into_iter()
            .filter(|value| prev_values.iter().any(|prev| prev == value))
            .collect()
    }
}

fn labels_leave_line_empty(line: &str) -> bool {
    const LABELS: &[&str] = &[
        "TERMINAL ID",
        "TERMINAL",
        "UTI",
        "RRN",
        "AUTH CODE",
        "RESPONSE CODE",
        "TOTAL",
    ];
    for label in LABELS {
        if let Some(after) = strip_label_prefix(line, label) {
            return after
                .trim_start_matches([' ', ':', '#', '=', '-'])
                .trim()
                .is_empty();
        }
    }
    false
}

fn uuid_shaped(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let hyphen = matches!(index, 8 | 13 | 18 | 23);
        if hyphen {
            if *byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn uuid_in(raw: &str) -> Option<String> {
    let joined = raw.replace([' ', '\n'], "");
    let token = first_token(&joined)?;
    if uuid_shaped(&token) {
        Some(token)
    } else {
        None
    }
}

fn uuid_fragment_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && trimmed.bytes().any(|b| b.is_ascii_hexdigit())
}

fn uuids_in_text(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut joined = String::new();
    let mut index = 0;
    while index < lines.len() {
        if uuid_fragment_line(lines[index]) {
            let mut combined = lines[index].to_string();
            let mut cursor = index + 1;
            while cursor < lines.len() && uuid_fragment_line(lines[cursor]) && combined.len() < 36 {
                combined.push_str(lines[cursor]);
                cursor += 1;
            }
            if uuid_shaped(&combined) {
                if !joined.is_empty() {
                    joined.push('\n');
                }
                joined.push_str(&combined);
                index = cursor;
                continue;
            }
        }
        if !joined.is_empty() {
            joined.push('\n');
        }
        joined.push_str(lines[index]);
        index += 1;
    }
    let mut found = Vec::new();
    let bytes = joined.as_bytes();
    let mut index = 0;
    while index + 36 <= bytes.len() {
        if let Ok(slice) = std::str::from_utf8(&bytes[index..index + 36]) {
            if uuid_shaped(slice) {
                let before_ok = index == 0 || !bytes[index - 1].is_ascii_hexdigit();
                let after_ok = index + 36 == bytes.len() || !bytes[index + 36].is_ascii_hexdigit();
                if before_ok
                    && after_ok
                    && !found
                        .iter()
                        .any(|seen: &String| seen.eq_ignore_ascii_case(slice))
                {
                    found.push(slice.to_string());
                }
            }
        }
        index += 1;
    }
    found
}

fn with_continuations(lines: &[String], index: usize, first: &str) -> String {
    let mut value = first.to_string();
    let mut cursor = index + 1;
    while value.ends_with('-') {
        let Some(next) = lines.get(cursor) else { break };
        if next.is_empty() || line_starts_with_label(next) {
            break;
        }
        value.push_str(next.trim());
        cursor += 1;
    }
    value
}

fn strip_label_prefix<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    let upper = line.to_ascii_uppercase();
    let label_upper = label.to_ascii_uppercase();
    let idx = upper.find(&label_upper)?;
    if !label_boundary_ok(line, idx, label.len()) {
        return None;
    }
    // Labels are ASCII, so the byte offset matches the original line.
    Some(&line[idx + label.len()..])
}

fn line_starts_with_label(line: &str) -> bool {
    const LABELS: &[&str] = &[
        "UNIQUE TRANSACTION ID",
        "RETRIEVAL REFERENCE NO",
        "RESPONSE CODE",
        "AUTH CODE",
        "TERMINAL ID",
        "TERMINAL",
        "MERCHANT",
        "SUPERVISORID",
        "SUPERVISOR ID",
        "OPERATOR ID",
        "OPERATOR",
        "VERSION",
        "APP VERSION",
        "PURCHASE",
        "BATCH",
        "AID",
        "APPLICATION",
        "TVR",
        "TSI",
        "CVM",
        "MERCHANT COPY",
        "CUSTOMER COPY",
        "SIGNATURE",
        "APPROVED",
        "DECLINED",
        "VISA CARD",
        "UTI",
        "RRN",
        "TSN",
        "TOTAL",
    ];
    let upper = line.trim().to_ascii_uppercase();
    LABELS
        .iter()
        .any(|label| upper.starts_with(label) && label_boundary_ok(line.trim(), 0, label.len()))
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
    let mapped: String = raw
        .chars()
        .map(|ch| if ch == 'O' || ch == 'o' { '0' } else { ch })
        .collect();
    let bytes = mapped.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after_ok = i + 2 >= bytes.len() || !bytes[i + 2].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return Some(mapped[i..i + 2].to_string());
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
        let ch = if (ch == 'O' || ch == 'o') && seen_digit {
            '0'
        } else {
            ch
        };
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

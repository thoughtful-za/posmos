use zeroize::Zeroize;

/// Maximum OCR payload accepted by the parser (bytes).
pub const MAX_OCR_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanScan {
    pub found_unmasked: bool,
    pub last4: Option<[u8; 4]>,
}

/// Scan `input` for 13–19 digit card sequences.
///
/// Unmasked sequences are never returned. When a sequence is present, only the
/// last four digits are retained. Mask characters (`*`, `X`, `x`, `#`) mark a
/// sequence as already masked.
pub fn scan_pan(input: &str) -> PanScan {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut found_unmasked = false;
    let mut last4 = None;

    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() && !is_pan_mask(bytes[i]) {
            i += 1;
            continue;
        }

        let start = i;
        let mut digits = 0usize;
        let mut masks = 0usize;
        let mut last_digits = [0u8; 4];
        let mut last_digit_count = 0usize;

        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                last_digits[last_digit_count % 4] = b;
                last_digit_count += 1;
                digits += 1;
                i += 1;
            } else if is_pan_mask(b) {
                masks += 1;
                i += 1;
            } else if is_pan_separator(b) && i + 1 < bytes.len() && is_pan_body(bytes[i + 1]) {
                i += 1;
            } else {
                break;
            }
        }

        let span_len = i - start;
        if (13..=19).contains(&digits) || (masks > 0 && digits + masks >= 12 && span_len >= 12) {
            if last_digit_count >= 4 {
                last4 = Some([
                    last_digits[(last_digit_count - 4) % 4],
                    last_digits[(last_digit_count - 3) % 4],
                    last_digits[(last_digit_count - 2) % 4],
                    last_digits[(last_digit_count - 1) % 4],
                ]);
            }
            if masks == 0 && (13..=19).contains(&digits) {
                found_unmasked = true;
            }
        }
    }

    PanScan {
        found_unmasked,
        last4,
    }
}

/// Redact unmasked 13–19 digit sequences in `buf` in place.
///
/// Digits are overwritten with `*`, keeping only the last four digits of each
/// sequence. Returns whether any unmasked PAN was found.
pub fn redact_pans_in_place(buf: &mut String) -> PanScan {
    let scan = scan_pan(buf);
    if !scan.found_unmasked {
        return scan;
    }

    // Work on bytes: OCR payloads are treated as UTF-8, but PAN bodies are ASCII.
    let mut bytes = buf.as_bytes().to_vec();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut digit_positions = Vec::with_capacity(19);
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                digit_positions.push(i);
                i += 1;
            } else if is_pan_separator(b) && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 1;
            } else {
                break;
            }
        }
        if (13..=19).contains(&digit_positions.len()) {
            let keep_from = digit_positions.len() - 4;
            for (n, pos) in digit_positions.iter().enumerate() {
                if n < keep_from {
                    bytes[*pos] = b'*';
                }
            }
        }
        if i == start {
            i += 1;
        }
    }

    let redacted = String::from_utf8(bytes).unwrap_or_default();
    buf.zeroize();
    *buf = redacted;
    scan
}

/// Returns true if `input` still contains an unmasked 13–19 digit sequence.
pub fn contains_unmasked_pan(input: &str) -> bool {
    scan_pan(input).found_unmasked
}

/// OCR may contain a UUID transaction id. Exempt only that shape, and only when
/// the token is not made entirely of decimal digits.
pub fn contains_unmasked_pan_in_ocr(input: &str) -> bool {
    scan_pan(&mask_ocr_uuids(input)).found_unmasked
}

pub fn redact_ocr_pans_in_place(buf: &mut String) -> PanScan {
    let masked = mask_ocr_uuids(buf);
    let scan = scan_pan(&masked);
    if !scan.found_unmasked {
        return scan;
    }
    let exempt = masked.as_bytes();
    let mut bytes = buf.as_bytes().to_vec();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() || exempt[i] == b'x' {
            i += 1;
            continue;
        }
        let start = i;
        let mut digit_positions = Vec::with_capacity(19);
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() && exempt[i] != b'x' {
                digit_positions.push(i);
                i += 1;
            } else if is_pan_separator(b) && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 1;
            } else {
                break;
            }
        }
        if (13..=19).contains(&digit_positions.len()) {
            let keep_from = digit_positions.len() - 4;
            for (n, pos) in digit_positions.iter().enumerate() {
                if n < keep_from {
                    bytes[*pos] = b'*';
                }
            }
        }
        if i == start {
            i += 1;
        }
    }
    let redacted = String::from_utf8(bytes).unwrap_or_default();
    buf.zeroize();
    *buf = redacted;
    scan
}

/// A UUID field may be exempt only when the whole value has the 8-4-4-4-12 shape.
pub fn uuid_field_exempt(value: &str) -> bool {
    uuid_shaped_token(value)
}

/// A dedup key may be exempt only when it is exactly 64 lowercase hex characters.
pub fn dedup_key_exempt(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn uuid_shaped_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

fn whole_token(bytes: &[u8], start: usize, end: usize) -> bool {
    let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
    let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
    before_ok && after_ok
}

fn has_hex_letter(value: &str) -> bool {
    value
        .bytes()
        .any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F'))
}

fn mask_range(bytes: &mut [u8], start: usize, end: usize) {
    for byte in &mut bytes[start..end] {
        if *byte != b'\n' {
            *byte = b'x';
        }
    }
}

/// Replace exempt UUID tokens with `x`, including a UTI wrapped after a hyphen.
fn mask_ocr_uuids(input: &str) -> String {
    let mut bytes = input.as_bytes().to_vec();
    let original = input.as_bytes();
    let mut i = 0;
    while i + 36 <= original.len() {
        if let Ok(slice) = std::str::from_utf8(&original[i..i + 36]) {
            if uuid_shaped_token(slice) && has_hex_letter(slice) && whole_token(original, i, i + 36)
            {
                mask_range(&mut bytes, i, i + 36);
                i += 36;
                continue;
            }
        }
        i += 1;
    }
    // Wrapped UTI: a hyphenated prefix at the end of a line, completed by the next line.
    let text = input;
    let mut offset = 0;
    let lines: Vec<&str> = text.split('\n').collect();
    for pair in lines.windows(2) {
        let first = pair[0];
        let second = pair[1];
        let prefix = first.trim_end();
        let suffix = second.trim_start();
        let prefix_start = offset + (first.len() - first.trim_start().len());
        let lead = first.len() - prefix.len();
        let _ = lead;
        if let Some(token) = prefix.split_whitespace().last() {
            if token.ends_with('-') {
                let token_start = prefix_start + prefix.len() - token.len();
                let next = suffix.split_whitespace().next().unwrap_or("");
                let combined = format!("{token}{next}");
                if uuid_shaped_token(&combined) && has_hex_letter(&combined) {
                    let next_start =
                        offset + first.len() + 1 + (second.len() - second.trim_start().len());
                    mask_range(&mut bytes, token_start, token_start + token.len());
                    mask_range(&mut bytes, next_start, next_start + next.len());
                }
            }
        }
        offset += first.len() + 1;
    }
    String::from_utf8(bytes).unwrap_or_else(|_| input.to_string())
}

fn is_pan_mask(b: u8) -> bool {
    matches!(b, b'*' | b'X' | b'x' | b'#')
}

fn is_pan_separator(b: u8) -> bool {
    matches!(b, b' ' | b'-')
}

fn is_pan_body(b: u8) -> bool {
    b.is_ascii_digit() || is_pan_mask(b)
}

/// Format last-4 digits as a 4-character ASCII string.
pub fn last4_to_string(last4: [u8; 4]) -> String {
    String::from_utf8_lossy(&last4).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_unmasked_pan_with_spaces() {
        let scan = scan_pan("CARD 0000 00 0000 0000 1234");
        assert!(scan.found_unmasked);
        assert_eq!(scan.last4, Some(*b"1234"));
    }

    #[test]
    fn masked_pan_is_not_unmasked() {
        let scan = scan_pan("CARD 000000******1234");
        assert!(!scan.found_unmasked);
        assert_eq!(scan.last4, Some(*b"1234"));
    }

    #[test]
    fn card_numbers_touching_letters_are_still_flagged() {
        for raw in [
            "CARD4000000000000002",
            "4000000000000002D2912",
            "PAN:4000000000000002A",
            "card4000000000000002",
            "4000 0000 0000 0002",
            "4000-0000-0000-0002",
        ] {
            assert!(contains_unmasked_pan(raw), "{raw}");
            let redacted = crate::redact_ocr_text(raw.to_string());
            assert!(!redacted.contains("4000000000000002"), "{redacted}");
        }
    }

    #[test]
    fn uuid_with_a_long_digit_run_is_exempt_only_in_ocr() {
        let uuid = "12345678-9012-4aaa-8000-000000000001";
        assert!(contains_unmasked_pan(uuid));
        assert!(!contains_unmasked_pan_in_ocr(&format!("UTI: {uuid}")));
        let wrapped = "UTI:\n12345678-9012-4aaa-\n8000-000000000001\nRRN: 04AbCd001005";
        assert!(!contains_unmasked_pan_in_ocr(wrapped));
        let all_digits = "12345678-1234-4234-8234-123456789012";
        assert_eq!(
            contains_unmasked_pan_in_ocr(all_digits),
            contains_unmasked_pan(all_digits)
        );
    }

    #[test]
    fn seeded_uuid_and_key_pairs_are_not_false_rejections() {
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut saw_strict_hit = false;
        for _ in 0..20_000 {
            let uuid = random_uuid(&mut state);
            let key = random_key(&mut state);
            if contains_unmasked_pan(&key) || contains_unmasked_pan(&uuid) {
                saw_strict_hit = true;
            }
            assert!(uuid_field_exempt(&uuid));
            assert!(dedup_key_exempt(&key));
            if uuid.bytes().any(|b| matches!(b, b'a'..=b'f')) {
                assert!(!contains_unmasked_pan_in_ocr(&uuid));
            }
        }
        assert!(
            saw_strict_hit,
            "the sample never hit a strict false positive"
        );
    }

    fn random_uuid(state: &mut u64) -> String {
        let mut hex = String::new();
        for _ in 0..32 {
            *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            hex.push(char::from_digit(((*state >> 33) as u32) % 16, 16).unwrap());
        }
        format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    }

    fn random_key(state: &mut u64) -> String {
        let mut hex = String::new();
        for _ in 0..64 {
            *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            hex.push(char::from_digit(((*state >> 33) as u32) % 16, 16).unwrap());
        }
        hex
    }

    #[test]
    fn redacts_in_place_and_keeps_last4() {
        let mut text = String::from("PAN: 0000000000001234 AUTH");
        let scan = redact_pans_in_place(&mut text);
        assert!(scan.found_unmasked);
        assert!(!contains_unmasked_pan(&text));
        assert!(text.contains("1234"));
        assert!(!text.contains("0000000000001234"));
    }
}

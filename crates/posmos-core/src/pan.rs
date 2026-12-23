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
        // A decimal run inside a hex digest is not a card number.
        let hex_neighbor = (start > 0 && is_hex_letter(bytes[start - 1]))
            || (i < bytes.len() && is_hex_letter(bytes[i]));
        if !hex_neighbor
            && ((13..=19).contains(&digits)
                || (masks > 0 && digits + masks >= 12 && span_len >= 12))
        {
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
        let hex_neighbor = (start > 0 && is_hex_letter(bytes[start - 1]))
            || (i < bytes.len() && is_hex_letter(bytes[i]));
        if !hex_neighbor && (13..=19).contains(&digit_positions.len()) {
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

fn is_pan_mask(b: u8) -> bool {
    matches!(b, b'*' | b'X' | b'x' | b'#')
}

fn is_pan_separator(b: u8) -> bool {
    matches!(b, b' ' | b'-')
}

fn is_hex_letter(b: u8) -> bool {
    matches!(b, b'a'..=b'f' | b'A'..=b'F')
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
    fn hex_digest_is_not_a_card_number() {
        let scan = scan_pan("6b49872db18441b58b9c2565606449473d1410b57ea0fe0ac2764a3c50ac1f9d");
        assert!(!scan.found_unmasked);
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

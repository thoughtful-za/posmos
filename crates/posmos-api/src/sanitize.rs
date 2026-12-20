use posmos_core::contains_unmasked_pan;

/// Reject payloads that still contain an unmasked PAN. Never logs the input.
pub fn reject_if_pan_present(raw: &str) -> bool {
    contains_unmasked_pan(raw)
}

pub fn looks_like_terminal_id(id: &str) -> bool {
    (4..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

use posmos_core::{contains_unmasked_pan, dedup_key_exempt, uuid_field_exempt};
use serde_json::Value;

/// Reject a body that is not JSON, or that contains a card number.
/// The top-level `uti` may be a UUID, and the top-level `dedup_key` may be a
/// 64-character lowercase hex digest. Every other string and number is checked.
/// The body is never logged.
pub fn reject_if_pan_present(raw: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return true;
    };
    value_contains_pan(&value, true)
}

fn value_contains_pan(value: &Value, top_level: bool) -> bool {
    match value {
        Value::String(text) => contains_unmasked_pan(text),
        Value::Number(number) => contains_unmasked_pan(&number.to_string()),
        Value::Array(items) => items.iter().any(|item| value_contains_pan(item, false)),
        Value::Object(map) => map.iter().any(|(key, item)| {
            if top_level && key == "uti" {
                return match item {
                    Value::String(text) if uuid_field_exempt(text) => false,
                    _ => value_contains_pan(item, false),
                };
            }
            if top_level && key == "dedup_key" {
                return match item {
                    Value::String(text) if dedup_key_exempt(text) => false,
                    _ => value_contains_pan(item, false),
                };
            }
            value_contains_pan(item, false)
        }),
        Value::Null | Value::Bool(_) => false,
    }
}

pub fn looks_like_terminal_id(id: &str) -> bool {
    (4..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

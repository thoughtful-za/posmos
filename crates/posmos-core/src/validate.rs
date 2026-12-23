use sha2::{Digest, Sha256};

use crate::error::PosmosError;
use crate::pan::{contains_unmasked_pan, dedup_key_exempt, uuid_field_exempt};
use crate::parse::finalize_receipt;
use crate::profile::ReceiptProfileId;
use crate::receipt::{ParsedReceipt, PartialReceipt};

/// Validate a partial extraction and produce a complete receipt.
pub fn validate_partial(partial: &PartialReceipt) -> Result<ParsedReceipt, PosmosError> {
    reject_if_pan_leaked(partial)?;
    finalize_receipt(partial, ReceiptProfileId::EmvThermalV1)
}

/// Re-validate a receipt submitted by a client or reconstructed by the API.
pub fn validate_receipt(receipt: &ParsedReceipt) -> Result<(), PosmosError> {
    if contains_unmasked_pan(&receipt.date_time)
        || contains_unmasked_pan(&receipt.terminal_id)
        || (!uuid_field_exempt(&receipt.uti) && contains_unmasked_pan(&receipt.uti))
        || contains_unmasked_pan(&receipt.rrn)
        || contains_unmasked_pan(&receipt.auth_code)
        || contains_unmasked_pan(&receipt.response_code)
        || receipt
            .masked_pan_last4
            .as_deref()
            .is_some_and(contains_unmasked_pan)
        || receipt.tsn.as_deref().is_some_and(contains_unmasked_pan)
        || (!dedup_key_exempt(&receipt.dedup_key) && contains_unmasked_pan(&receipt.dedup_key))
    {
        return Err(PosmosError::UnmaskedPan);
    }

    if receipt.response_code != "00" {
        return Err(PosmosError::NotApproved);
    }
    if receipt.total_amount_cents <= 0 || receipt.total_amount_cents > 10_000_000_000 {
        return Err(PosmosError::MalformedInput);
    }
    if receipt.date_time.len() < 19 || !receipt.date_time.contains('T') {
        return Err(PosmosError::MalformedInput);
    }
    if receipt.terminal_id.len() < 4 || receipt.uti.len() < 4 || receipt.rrn.len() < 6 {
        return Err(PosmosError::IncompleteReceipt);
    }
    if receipt.auth_code.len() < 4 {
        return Err(PosmosError::IncompleteReceipt);
    }
    if let Some(last4) = &receipt.masked_pan_last4 {
        if last4.len() != 4 || !last4.bytes().all(|b| b.is_ascii_digit()) {
            return Err(PosmosError::MalformedInput);
        }
    }

    let expected = compute_dedup_key(receipt);
    if receipt.dedup_key != expected {
        return Err(PosmosError::MalformedInput);
    }
    Ok(())
}

/// Deterministic SHA-256 idempotency key. Independent of optional fields.
pub fn compute_dedup_key(receipt: &ParsedReceipt) -> String {
    let canonical = format!(
        "v1|{}|{}|{}|{}|{}|{}",
        receipt.terminal_id.trim(),
        receipt.uti.trim(),
        receipt.rrn.trim(),
        receipt.auth_code.trim(),
        receipt.total_amount_cents,
        receipt.date_time.trim()
    );
    let digest = Sha256::digest(canonical.as_bytes());
    hex::encode(digest)
}

fn reject_if_pan_leaked(partial: &PartialReceipt) -> Result<(), PosmosError> {
    let fields = [
        partial.date_time.as_deref(),
        partial.terminal_id.as_deref(),
        partial.rrn.as_deref(),
        partial.auth_code.as_deref(),
        partial.response_code.as_deref(),
        partial.masked_pan_last4.as_deref(),
        partial.tsn.as_deref(),
    ];
    for field in fields.into_iter().flatten() {
        if contains_unmasked_pan(field) {
            return Err(PosmosError::UnmaskedPan);
        }
    }
    if let Some(uti) = partial.uti.as_deref() {
        let exempt =
            uuid_field_exempt(uti) && uti.bytes().any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F'));
        if !exempt && contains_unmasked_pan(uti) {
            return Err(PosmosError::UnmaskedPan);
        }
    }
    Ok(())
}

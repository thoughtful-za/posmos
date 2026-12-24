//! Posmos core: thermal receipt parsing, PAN redaction, and live HUD guidance.
//!
//! Runtime allow-lists (terminals, banks, webhook URLs) are **not** compiled into
//! this crate. They live exclusively in private backend configuration.

uniffi::setup_scaffolding!();

mod error;
mod hud;
mod pan;
mod parse;
mod profile;
mod receipt;
mod validate;

pub use error::PosmosError;
pub use hud::{FieldLocks, GuidanceArrow, HudEngine, OcrLine, ScanFrameInput, ScanFrameState};
pub use pan::{
    contains_unmasked_pan, contains_unmasked_pan_in_ocr, dedup_key_exempt, redact_pans_in_place,
    scan_pan, uuid_field_exempt, MAX_OCR_BYTES,
};
pub use parse::{extract_partial, parse_receipt, parse_receipt_with_profile};
pub use profile::{profile_for, ReceiptProfile, ReceiptProfileId};
pub use receipt::{ParsedReceipt, PartialReceipt};
pub use validate::{compute_dedup_key, validate_partial, validate_receipt};

/// Parse OCR text using a profile identifier string (`emv-thermal-v1`).
#[uniffi::export]
pub fn parse_receipt_ffi(
    ocr_text: String,
    profile_id: String,
) -> Result<ParsedReceipt, PosmosError> {
    let profile = ReceiptProfileId::parse_id(&profile_id).ok_or(PosmosError::UnsupportedProfile)?;
    parse_receipt_with_profile(&ocr_text, profile)
}

/// Redact unmasked PANs and return the sanitised text plus last-4 if present.
#[uniffi::export]
pub fn redact_ocr_text(ocr_text: String) -> String {
    let mut buf = ocr_text;
    let _ = pan::redact_ocr_pans_in_place(&mut buf);
    buf
}

/// Compute the deterministic dedup key for an already parsed receipt.
#[uniffi::export]
pub fn dedup_key_for(receipt: ParsedReceipt) -> Result<String, PosmosError> {
    validate_receipt(&receipt)?;
    Ok(compute_dedup_key(&receipt))
}

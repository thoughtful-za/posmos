use thiserror::Error;

/// Errors returned by parsing, validation, and HUD operations.
#[derive(Debug, Error, uniffi::Error)]
pub enum PosmosError {
    #[error("malformed input")]
    MalformedInput,
    #[error("receipt is incomplete")]
    IncompleteReceipt,
    #[error("receipt was not approved")]
    NotApproved,
    #[error("unmasked card number rejected")]
    UnmaskedPan,
    #[error("unsupported receipt profile")]
    UnsupportedProfile,
    #[error("input exceeds size limit")]
    InputTooLarge,
    #[error("internal error")]
    Internal,
}

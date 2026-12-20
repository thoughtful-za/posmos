/// Bank-agnostic receipt profile identifier.
///
/// New terminal formats can be added here without changing the public scan API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReceiptProfileId {
    /// Generic EMV thermal card-receipt layout used by most POS printers.
    EmvThermalV1,
}

impl ReceiptProfileId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EmvThermalV1 => "emv-thermal-v1",
        }
    }

    pub fn parse_id(id: &str) -> Option<Self> {
        match id.trim() {
            "emv-thermal-v1" | "EMV_THERMAL_V1" | "" => Some(Self::EmvThermalV1),
            _ => None,
        }
    }
}

/// Field labels recognised by a receipt profile.
#[derive(Debug, Clone, Copy)]
pub struct ReceiptProfile {
    pub id: ReceiptProfileId,
    pub date_labels: &'static [&'static str],
    pub time_labels: &'static [&'static str],
    pub datetime_labels: &'static [&'static str],
    pub terminal_labels: &'static [&'static str],
    pub uti_labels: &'static [&'static str],
    pub rrn_labels: &'static [&'static str],
    pub auth_labels: &'static [&'static str],
    pub response_labels: &'static [&'static str],
    pub amount_labels: &'static [&'static str],
    pub pan_labels: &'static [&'static str],
    pub tsn_labels: &'static [&'static str],
}

/// Generic EMV thermal card-receipt profile.
pub const EMV_THERMAL_V1: ReceiptProfile = ReceiptProfile {
    id: ReceiptProfileId::EmvThermalV1,
    date_labels: &["TRANS DATE", "TRAN DATE", "DATE"],
    time_labels: &["TRANS TIME", "TRAN TIME", "TIME"],
    datetime_labels: &["DATE/TIME", "DATETIME", "DATE TIME"],
    terminal_labels: &["TERMINAL ID", "TERM ID", "TERMINAL", "TERM", "TID"],
    uti_labels: &["UNIQUE TRANSACTION ID", "UNIQUE TRAN ID", "UTI"],
    rrn_labels: &[
        "RETRIEVAL REFERENCE NO",
        "RETRIEVAL REF NO",
        "RETRIEVAL REF",
        "RRN",
    ],
    auth_labels: &["APPROVAL CODE", "AUTH CODE", "APP CODE", "AUTH"],
    response_labels: &["RESPONSE CODE", "RESP CODE", "RESPONSE", "RESP", "RC"],
    amount_labels: &["TOTAL AMOUNT", "PURCHASE", "AMOUNT", "TOTAL"],
    pan_labels: &["CARD NUMBER", "CARD NO", "ACCOUNT", "CARD", "PAN"],
    tsn_labels: &["TRAN SEQ", "SEQ NO", "TSN", "TRAN NO"],
};

pub fn profile_for(id: ReceiptProfileId) -> &'static ReceiptProfile {
    match id {
        ReceiptProfileId::EmvThermalV1 => &EMV_THERMAL_V1,
    }
}

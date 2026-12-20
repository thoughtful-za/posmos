/// Parsed and validated receipt fields. Never contains a full PAN.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ParsedReceipt {
    pub date_time: String,
    pub terminal_id: String,
    pub uti: String,
    pub rrn: String,
    pub auth_code: String,
    pub response_code: String,
    pub total_amount_cents: i64,
    pub masked_pan_last4: Option<String>,
    pub tsn: Option<String>,
    pub dedup_key: String,
    pub profile_id: String,
}

/// Partial extraction used by the live HUD before every field is locked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialReceipt {
    pub date_time: Option<String>,
    pub terminal_id: Option<String>,
    pub uti: Option<String>,
    pub rrn: Option<String>,
    pub auth_code: Option<String>,
    pub response_code: Option<String>,
    pub total_amount_cents: Option<i64>,
    pub masked_pan_last4: Option<String>,
    pub tsn: Option<String>,
}

impl PartialReceipt {
    pub fn locked_count(&self) -> u8 {
        [
            self.date_time.is_some(),
            self.terminal_id.is_some(),
            self.uti.is_some(),
            self.rrn.is_some(),
            self.auth_code.is_some(),
            self.response_code.is_some(),
            self.total_amount_cents.is_some(),
        ]
        .into_iter()
        .filter(|v| *v)
        .count() as u8
    }

    pub fn is_complete(&self) -> bool {
        self.locked_count() == 7
    }
}

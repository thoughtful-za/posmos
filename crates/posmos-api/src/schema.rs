//! DynamoDB table and index definitions shared by docs and tests.

pub const CONFIG_TABLE: &str = "posmos-config-demo";
pub const SCANS_TABLE: &str = "posmos-scans-demo";
pub const FAULTS_TABLE: &str = "posmos-faults-demo";
pub const DELIVERIES_TABLE: &str = "posmos-deliveries-demo";
pub const SETTLEMENT_TABLE: &str = "posmos-settlement-demo";
pub const CHECK_LIMITS_TABLE: &str = "posmos-check-limits-demo";

#[derive(Debug, Clone, Copy)]
pub struct KeySchema {
    pub name: &'static str,
    pub hash: &'static str,
    pub range: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub struct IndexSchema {
    pub name: &'static str,
    pub hash: &'static str,
    pub range: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub struct TableSchema {
    pub name: &'static str,
    pub key: KeySchema,
    pub indexes: &'static [IndexSchema],
    pub ttl_attribute: Option<&'static str>,
}

pub const TABLES: &[TableSchema] = &[
    TableSchema {
        name: CONFIG_TABLE,
        key: KeySchema {
            name: CONFIG_TABLE,
            hash: "pk",
            range: Some("sk"),
        },
        indexes: &[],
        ttl_attribute: None,
    },
    TableSchema {
        name: SCANS_TABLE,
        key: KeySchema {
            name: SCANS_TABLE,
            hash: "dedup_key",
            range: None,
        },
        indexes: &[
            IndexSchema {
                name: "internal_id-index",
                hash: "internal_id",
                range: None,
            },
            IndexSchema {
                name: "terminal_rrn-index",
                hash: "terminal_id",
                range: Some("rrn"),
            },
            IndexSchema {
                name: "receipt_day-index",
                hash: "receipt_day",
                range: None,
            },
            IndexSchema {
                name: "uti-index",
                hash: "uti",
                range: None,
            },
        ],
        ttl_attribute: None,
    },
    TableSchema {
        name: FAULTS_TABLE,
        key: KeySchema {
            name: FAULTS_TABLE,
            hash: "fault_id",
            range: None,
        },
        indexes: &[],
        ttl_attribute: None,
    },
    TableSchema {
        name: DELIVERIES_TABLE,
        key: KeySchema {
            name: DELIVERIES_TABLE,
            hash: "internal_id",
            range: Some("method_status"),
        },
        indexes: &[IndexSchema {
            name: "due-index",
            hash: "state",
            range: Some("next_attempt_at"),
        }],
        ttl_attribute: None,
    },
    TableSchema {
        name: SETTLEMENT_TABLE,
        key: KeySchema {
            name: SETTLEMENT_TABLE,
            hash: "source_row_id",
            range: None,
        },
        indexes: &[
            IndexSchema {
                name: "terminal_rrn-index",
                hash: "terminal_id",
                range: Some("rrn"),
            },
            IndexSchema {
                name: "settlement_day-index",
                hash: "settlement_date",
                range: None,
            },
            IndexSchema {
                name: "day-record-index",
                hash: "day_bucket",
                range: Some("day"),
            },
        ],
        ttl_attribute: None,
    },
    TableSchema {
        name: CHECK_LIMITS_TABLE,
        key: KeySchema {
            name: CHECK_LIMITS_TABLE,
            hash: "client_key",
            range: None,
        },
        indexes: &[],
        ttl_attribute: Some("ttl"),
    },
];

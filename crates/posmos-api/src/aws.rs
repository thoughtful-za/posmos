use std::collections::HashMap;
use std::time::Duration;

use chrono::Utc;

use async_trait::async_trait;
use aws_sdk_dynamodb::types::AttributeValue;
use aws_sdk_dynamodb::Client as DynamoClient;
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::Client as S3Client;
use aws_sdk_sqs::Client as SqsClient;

use crate::models::{
    AllowListSnapshot, AuthMaterial, CallbackMessage, CheckLimitRecord, CheckStatus, ClientMode,
    ClientRecord, DeliveryMethod, DeliveryRecord, DeliveryState, MethodKind, MismatchRecord,
    PaymentStatus, PresignedPut, RuntimeFlags, ScanOutcome, ScanRecord, SettlementRecord,
    SettlementRow, TerminalRecord, VendorKey, VendorRecord, DEFAULT_ALLOW_LIST_MAX_AGE_SECS,
    DEFAULT_CHECK_BLOCK_SECS, DEFAULT_CHECK_MISS_LIMIT, DEFAULT_CHECK_MISS_WINDOW_SECS,
    DEFAULT_DNS_TTL_FLOOR_SECS, PRESIGN_TTL_SECS,
};
use crate::store::{
    AtomicStore, CallbackQueue, ConfigStore, DeliveryStore, FaultStore, LimitStore, MediaStore,
    ScanInsert, ScanStore, SettlementInsert, SettlementStore, StoreError,
};

pub struct AwsConfigStore {
    client: DynamoClient,
    table: String,
}

impl AwsConfigStore {
    pub fn new(client: DynamoClient, table: String) -> Self {
        Self { client, table }
    }
}

#[async_trait]
impl ConfigStore for AwsConfigStore {
    async fn flags(&self) -> Result<RuntimeFlags, StoreError> {
        let item = get_item(&self.client, &self.table, "GLOBAL", "FLAGS").await?;
        Ok(RuntimeFlags {
            video_upload_enabled: bool_attr(&item, "video_upload_enabled").unwrap_or(false),
            fault_report_enabled: bool_attr(&item, "fault_report_enabled").unwrap_or(false),
            max_receipt_age_hours: num_attr(&item, "max_receipt_age_hours").unwrap_or(24) as u32,
            video_max_bytes: num_attr(&item, "video_max_bytes").unwrap_or(25 * 1024 * 1024) as u64,
            photo_max_bytes: num_attr(&item, "photo_max_bytes").unwrap_or(8 * 1024 * 1024) as u64,
            allow_unknown_terminals: bool_attr(&item, "allow_unknown_terminals").unwrap_or(false),
            check_miss_limit: num_attr(&item, "check_miss_limit")
                .unwrap_or(DEFAULT_CHECK_MISS_LIMIT as i64) as u32,
            check_miss_window_secs: num_attr(&item, "check_miss_window_secs")
                .unwrap_or(DEFAULT_CHECK_MISS_WINDOW_SECS as i64)
                as u64,
            check_block_secs: num_attr(&item, "check_block_secs")
                .unwrap_or(DEFAULT_CHECK_BLOCK_SECS as i64) as u64,
            allow_list_max_age_secs: num_attr(&item, "allow_list_max_age_secs")
                .unwrap_or(DEFAULT_ALLOW_LIST_MAX_AGE_SECS as i64)
                as u64,
            dns_ttl_floor_secs: num_attr(&item, "dns_ttl_floor_secs")
                .unwrap_or(DEFAULT_DNS_TTL_FLOOR_SECS as i64)
                as u64,
            allow_list_urls: string_list_attr(&item, "allow_list_urls"),
            match_rrn_max_edits: num_attr(&item, "match_rrn_max_edits").unwrap_or(2) as u32,
            match_auth_max_edits: num_attr(&item, "match_auth_max_edits").unwrap_or(1) as u32,
            match_time_window_secs: num_attr(&item, "match_time_window_secs").unwrap_or(900),
            match_min_score: num_attr(&item, "match_min_score").unwrap_or(4) as u32,
            match_nearby_days: num_attr(&item, "match_nearby_days").unwrap_or(2),
            settlement_overdue_hours: num_attr(&item, "settlement_overdue_hours").unwrap_or(48),
            uti_max_edits: num_attr(&item, "uti_max_edits").unwrap_or(2) as u32,
        })
    }

    async fn auth_material(&self) -> Result<AuthMaterial, StoreError> {
        let client = get_item(&self.client, &self.table, "AUTH", "CLIENT").await?;
        let check = get_item(&self.client, &self.table, "AUTH", "CHECK")
            .await
            .unwrap_or_default();
        Ok(AuthMaterial {
            token_sha256_hex: str_attr(&client, "token_sha256").ok_or(StoreError::Backend)?,
            hmac_secret: str_attr(&client, "hmac_secret").ok_or(StoreError::Backend)?,
            check_ip_hmac_secret: str_attr(&check, "check_ip_hmac_secret").unwrap_or_default(),
        })
    }

    async fn clients(&self) -> Result<Vec<ClientRecord>, StoreError> {
        let mut clients = Vec::new();
        if let Ok(item) = get_item(&self.client, &self.table, "AUTH", "CLIENT").await {
            clients.push(ClientRecord {
                client_id: "legacy".into(),
                token_sha256_hex: str_attr(&item, "token_sha256").ok_or(StoreError::Backend)?,
                hmac_secret: str_attr(&item, "hmac_secret").ok_or(StoreError::Backend)?,
                enabled: bool_attr(&item, "enabled").unwrap_or(true),
                mode: ClientMode::Open,
                vendor_id: None,
                legacy: true,
            });
        }
        let keys = query_prefix(&self.client, &self.table, "AUTH", "VENDORKEY#").await?;
        for item in keys {
            let vendor_id = str_attr(&item, "vendor_id").unwrap_or_default();
            let key_id = str_attr(&item, "key_id").unwrap_or_default();
            clients.push(ClientRecord {
                client_id: format!("{vendor_id}:{key_id}"),
                token_sha256_hex: str_attr(&item, "token_sha256").unwrap_or_default(),
                hmac_secret: str_attr(&item, "hmac_secret").unwrap_or_default(),
                enabled: bool_attr(&item, "enabled").unwrap_or(false),
                mode: ClientMode::Vendor,
                vendor_id: Some(vendor_id),
                legacy: false,
            });
        }
        Ok(clients)
    }

    async fn terminal(&self, terminal_id: &str) -> Result<TerminalRecord, StoreError> {
        let item = get_item(
            &self.client,
            &self.table,
            &format!("TERMINAL#{terminal_id}"),
            "META",
        )
        .await?;
        Ok(terminal_from_item(terminal_id, &item))
    }

    async fn vendor(&self, vendor_id: &str) -> Result<VendorRecord, StoreError> {
        let item = get_item(
            &self.client,
            &self.table,
            &format!("VENDOR#{vendor_id}"),
            "META",
        )
        .await?;
        Ok(vendor_from_item(vendor_id, &item))
    }

    async fn vendor_keys(&self, vendor_id: &str) -> Result<Vec<VendorKey>, StoreError> {
        let items = query_prefix(
            &self.client,
            &self.table,
            &format!("VENDOR#{vendor_id}"),
            "KEY#",
        )
        .await?;
        Ok(items
            .into_iter()
            .map(|item| VendorKey {
                vendor_id: vendor_id.to_string(),
                key_id: str_attr(&item, "key_id").unwrap_or_default(),
                token_sha256_hex: str_attr(&item, "token_sha256").unwrap_or_default(),
                hmac_secret: str_attr(&item, "hmac_secret").unwrap_or_default(),
                enabled: bool_attr(&item, "enabled").unwrap_or(false),
            })
            .collect())
    }

    async fn methods(&self, vendor_id: &str) -> Result<Vec<DeliveryMethod>, StoreError> {
        let vendor = self.vendor(vendor_id).await?;
        let mut methods = Vec::new();
        if vendor.callback_config_ok() {
            if let (Some(url), Some(secret)) =
                (vendor.callback_url.clone(), vendor.callback_secret.clone())
            {
                methods.push(DeliveryMethod {
                    method_id: "callback".into(),
                    kind: MethodKind::Webhook,
                    enabled: true,
                    webhook_url: url,
                    webhook_secret: secret,
                    statuses: vendor.callback_statuses.clone(),
                });
            }
        }
        let extra = query_prefix(
            &self.client,
            &self.table,
            &format!("VENDOR#{vendor_id}"),
            "METHOD#",
        )
        .await
        .unwrap_or_default();
        for item in extra {
            methods.push(DeliveryMethod {
                method_id: str_attr(&item, "method_id").unwrap_or_default(),
                kind: MethodKind::parse(&str_attr(&item, "type").unwrap_or_default()),
                enabled: bool_attr(&item, "enabled").unwrap_or(false),
                webhook_url: str_attr(&item, "webhook_url").unwrap_or_default(),
                webhook_secret: str_attr(&item, "webhook_secret").unwrap_or_default(),
                statuses: string_list_attr(&item, "statuses")
                    .into_iter()
                    .filter_map(|s| PaymentStatus::parse(&s))
                    .collect(),
            });
        }
        Ok(methods)
    }

    async fn allow_list_snapshot(&self) -> Result<AllowListSnapshot, StoreError> {
        match get_item(&self.client, &self.table, "GLOBAL", "ALLOWLIST").await {
            Ok(item) => {
                let raw = str_attr(&item, "snapshot_json").unwrap_or_else(|| "{}".into());
                serde_json::from_str(&raw).map_err(|_| StoreError::Backend)
            }
            Err(StoreError::NotFound) => Ok(AllowListSnapshot::default()),
            Err(err) => Err(err),
        }
    }

    async fn save_allow_list_snapshot(
        &self,
        snapshot: &AllowListSnapshot,
    ) -> Result<(), StoreError> {
        let raw = serde_json::to_string(snapshot).map_err(|_| StoreError::Backend)?;
        self.client
            .put_item()
            .table_name(&self.table)
            .item("pk", AttributeValue::S("GLOBAL".into()))
            .item("sk", AttributeValue::S("ALLOWLIST".into()))
            .item("snapshot_json", AttributeValue::S(raw))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(())
    }
}

fn terminal_from_item(terminal_id: &str, item: &HashMap<String, AttributeValue>) -> TerminalRecord {
    TerminalRecord {
        terminal_id: terminal_id.to_string(),
        enabled: bool_attr(item, "enabled").unwrap_or(false),
        vendor_id: str_attr(item, "vendor_id").filter(|s| !s.is_empty()),
        currency: str_attr(item, "currency").unwrap_or_else(|| "XXX".to_string()),
        terminal_user: crate::models::optional_trimmed(str_attr(item, "terminal_user").as_deref()),
    }
}

fn vendor_from_item(vendor_id: &str, item: &HashMap<String, AttributeValue>) -> VendorRecord {
    VendorRecord {
        vendor_id: vendor_id.to_string(),
        display_name: str_attr(item, "display_name").unwrap_or_default(),
        enabled: bool_attr(item, "enabled").unwrap_or(false),
        max_receipt_age_hours: num_attr(item, "max_receipt_age_hours").map(|n| n as u32),
        receipt_age_until_end_of_day: bool_attr(item, "receipt_age_until_end_of_day")
            .unwrap_or(false),
        callback_url: str_attr(item, "callback_url").filter(|s| !s.is_empty()),
        callback_secret: str_attr(item, "callback_secret").filter(|s| !s.is_empty()),
        callback_statuses: string_list_attr(item, "callback_statuses")
            .into_iter()
            .filter_map(|s| PaymentStatus::parse(&s))
            .collect(),
    }
}

pub struct AwsScanStore {
    client: DynamoClient,
    table: String,
}

impl AwsScanStore {
    pub fn new(client: DynamoClient, table: String) -> Self {
        Self { client, table }
    }
}

#[async_trait]
impl ScanStore for AwsScanStore {
    async fn put_if_absent(&self, record: ScanRecord) -> Result<ScanInsert, StoreError> {
        let mut put = self
            .client
            .put_item()
            .table_name(&self.table)
            .item("dedup_key", AttributeValue::S(record.dedup_key.clone()))
            .item("internal_id", AttributeValue::S(record.internal_id.clone()))
            .item("terminal_id", AttributeValue::S(record.terminal_id.clone()))
            .item(
                "amount_cents",
                AttributeValue::N(record.amount_cents.to_string()),
            )
            .item("currency", AttributeValue::S(record.currency.clone()))
            .item("scanned_at", AttributeValue::S(record.scanned_at.clone()))
            .item(
                "outcome",
                AttributeValue::S(match record.outcome {
                    ScanOutcome::Rejected => "Rejected".into(),
                    _ => "Done".into(),
                }),
            )
            .item("date_time", AttributeValue::S(record.date_time.clone()))
            .item("uti", AttributeValue::S(record.uti.clone()))
            .item("rrn", AttributeValue::S(record.rrn.clone()))
            .item("auth_code", AttributeValue::S(record.auth_code.clone()))
            .item(
                "response_code",
                AttributeValue::S(record.response_code.clone()),
            )
            .item("profile_id", AttributeValue::S(record.profile_id.clone()))
            .item(
                "terminal_known",
                AttributeValue::Bool(record.terminal_known),
            )
            .item(
                "check_status",
                AttributeValue::S(record.check_status.as_str().into()),
            )
            .item(
                "callbacks_eligible",
                AttributeValue::Bool(record.callbacks_eligible),
            )
            .item("event_seq", AttributeValue::N(record.event_seq.to_string()))
            .item("receipt_day", AttributeValue::S(record.receipt_day.clone()))
            .item("scanned_rrn", AttributeValue::S(record.scanned_rrn.clone()))
            .item(
                "scanned_auth_code",
                AttributeValue::S(record.scanned_auth_code.clone()),
            )
            .item("review", AttributeValue::Bool(record.review));
        if let Some(last4) = &record.masked_pan_last4 {
            put = put.item("masked_pan_last4", AttributeValue::S(last4.clone()));
        }
        if let Some(tsn) = &record.tsn {
            put = put.item("tsn", AttributeValue::S(tsn.clone()));
        }
        if let Some(key) = &record.video_object_key {
            put = put.item("video_object_key", AttributeValue::S(key.clone()));
        }
        if let Some(vendor_id) = &record.vendor_id {
            put = put.item("vendor_id", AttributeValue::S(vendor_id.clone()));
        }
        if let Some(terminal_user) = &record.terminal_user {
            put = put.item("terminal_user", AttributeValue::S(terminal_user.clone()));
        }
        let result = put
            .condition_expression("attribute_not_exists(dedup_key)")
            .send()
            .await;
        match result {
            Ok(_) => Ok(ScanInsert::Created(record)),
            Err(err) => {
                let service = err.into_service_error();
                if service.is_conditional_check_failed_exception() {
                    Ok(ScanInsert::Duplicate(
                        self.get_by_dedup(&record.dedup_key).await?,
                    ))
                } else {
                    Err(StoreError::Backend)
                }
            }
        }
    }

    async fn get_by_dedup(&self, dedup_key: &str) -> Result<ScanRecord, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("dedup_key", AttributeValue::S(dedup_key.to_string()))
            .consistent_read(true)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let item = out.item.ok_or(StoreError::NotFound)?;
        scan_from_item(&item)
    }

    async fn get_by_internal_id(&self, internal_id: &str) -> Result<ScanRecord, StoreError> {
        let items = query_index_all(
            &self.client,
            &self.table,
            "internal_id-index",
            "internal_id = :id",
            vec![(":id", AttributeValue::S(internal_id.to_string()))],
        )
        .await?;
        let item = items.into_iter().next().ok_or(StoreError::NotFound)?;
        let dedup = str_attr(&item, "dedup_key").ok_or(StoreError::Backend)?;
        self.get_by_dedup(&dedup).await
    }

    async fn promote_rejected(&self, record: ScanRecord) -> Result<ScanRecord, StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key("dedup_key", AttributeValue::S(record.dedup_key.clone()))
            .update_expression(
                "SET check_status = :loaded, outcome = :done, callbacks_eligible = :elig, vendor_id = :vendor, currency = :currency, terminal_user = :tuser",
            )
            .condition_expression("check_status = :rejected")
            .expression_attribute_values(":loaded", AttributeValue::S("loaded".into()))
            .expression_attribute_values(":done", AttributeValue::S("Done".into()))
            .expression_attribute_values(":elig", AttributeValue::Bool(record.callbacks_eligible))
            .expression_attribute_values(
                ":vendor",
                AttributeValue::S(record.vendor_id.clone().unwrap_or_default()),
            )
            .expression_attribute_values(":currency", AttributeValue::S(record.currency.clone()))
            .expression_attribute_values(
                ":tuser",
                AttributeValue::S(record.terminal_user.clone().unwrap_or_default()),
            )
            .expression_attribute_values(":rejected", AttributeValue::S("rejected".into()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        self.get_by_dedup(&record.dedup_key).await
    }

    async fn list_by_terminal_rrn(
        &self,
        terminal_id: &str,
        rrn: &str,
    ) -> Result<Vec<ScanRecord>, StoreError> {
        let items = query_index_all(
            &self.client,
            &self.table,
            "terminal_rrn-index",
            "terminal_id = :t AND rrn = :r",
            vec![
                (":t", AttributeValue::S(terminal_id.to_string())),
                (":r", AttributeValue::S(rrn.to_string())),
            ],
        )
        .await?;
        scans_from_index_items(self, items).await
    }

    async fn list_by_day(&self, day: &str) -> Result<Vec<ScanRecord>, StoreError> {
        let items = query_index_all(
            &self.client,
            &self.table,
            "receipt_day-index",
            "receipt_day = :d",
            vec![(":d", AttributeValue::S(day.to_string()))],
        )
        .await?;
        scans_from_index_items(self, items).await
    }

    async fn list_reviews(&self) -> Result<Vec<ScanRecord>, StoreError> {
        let mut items = Vec::new();
        let mut start = None;
        loop {
            let out = self
                .client
                .scan()
                .table_name(&self.table)
                .filter_expression("review = :r")
                .expression_attribute_values(":r", AttributeValue::Bool(true))
                .set_exclusive_start_key(start)
                .send()
                .await
                .map_err(|_| StoreError::Backend)?;
            items.extend(out.items.unwrap_or_default());
            start = out.last_evaluated_key;
            if start.is_none() {
                break;
            }
        }
        scans_from_index_items(self, items).await
    }

    async fn list_by_uti(&self, uti: &str) -> Result<Vec<ScanRecord>, StoreError> {
        let items = query_index_all(
            &self.client,
            &self.table,
            "uti-index",
            "uti = :u",
            vec![(":u", AttributeValue::S(uti.to_string()))],
        )
        .await?;
        scans_from_index_items(self, items).await
    }

    async fn save_scan(&self, record: &ScanRecord, expected_seq: u64) -> Result<(), StoreError> {
        let mut update = String::from(
            "SET check_status = :status, event_seq = :seq, review = :review, tolerant_match = :tol, callbacks_eligible = :elig",
        );
        let mut req = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("dedup_key", AttributeValue::S(record.dedup_key.clone()))
            .expression_attribute_values(
                ":status",
                AttributeValue::S(record.check_status.as_str().into()),
            )
            .expression_attribute_values(":seq", AttributeValue::N(record.event_seq.to_string()))
            .expression_attribute_values(":review", AttributeValue::Bool(record.review))
            .expression_attribute_values(":tol", AttributeValue::Bool(record.tolerant_match))
            .expression_attribute_values(":elig", AttributeValue::Bool(record.callbacks_eligible))
            .expression_attribute_values(":expected", AttributeValue::N(expected_seq.to_string()))
            .expression_attribute_values(":confirmed", AttributeValue::S("confirmed".into()))
            .expression_attribute_values(":one", AttributeValue::N("1".into()));
        if let Some(at) = &record.confirmed_at {
            update.push_str(", confirmed_at = :at");
            req = req.expression_attribute_values(":at", AttributeValue::S(at.clone()));
        }
        if let Some(reason) = &record.failure_reason {
            update.push_str(", failure_reason = :reason");
            req = req.expression_attribute_values(":reason", AttributeValue::S(reason.clone()));
        }
        if let Some(amount) = record.settled_amount_cents {
            update.push_str(", settled_amount_cents = :settled");
            req =
                req.expression_attribute_values(":settled", AttributeValue::N(amount.to_string()));
        }
        if let Some(row) = &record.matched_row_id {
            update.push_str(", matched_row_id = :row");
            req = req.expression_attribute_values(":row", AttributeValue::S(row.clone()));
        }
        if let Some(rrn) = &record.settlement_rrn {
            update.push_str(", settlement_rrn = :srrn");
            req = req.expression_attribute_values(":srrn", AttributeValue::S(rrn.clone()));
        }
        if let Some(dup) = &record.duplicate_of {
            update.push_str(", duplicate_of = :dup");
            req = req.expression_attribute_values(":dup", AttributeValue::S(dup.clone()));
        }
        if let Some(later) = &record.later_reading_json {
            update.push_str(", later_reading_json = :later");
            req = req.expression_attribute_values(":later", AttributeValue::S(later.clone()));
        }
        let mut remove = Vec::new();
        if record.failure_reason.is_none() {
            remove.push("failure_reason");
        }
        if record.settled_amount_cents.is_none() {
            remove.push("settled_amount_cents");
        }
        if record.duplicate_of.is_none() {
            remove.push("duplicate_of");
        }
        if !remove.is_empty() {
            update.push_str(" REMOVE ");
            update.push_str(&remove.join(", "));
        }
        let result = req
            .update_expression(update)
            .condition_expression(
                "(attribute_not_exists(event_seq) AND :expected = :one OR event_seq = :expected) AND (attribute_not_exists(check_status) OR check_status <> :confirmed OR :status = :confirmed)",
            )
            .send()
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(err) => {
                if err
                    .into_service_error()
                    .is_conditional_check_failed_exception()
                {
                    Err(StoreError::Conflict)
                } else {
                    Err(StoreError::Backend)
                }
            }
        }
    }

    async fn confirm_loaded(
        &self,
        dedup_key: &str,
        confirmed_at: &str,
    ) -> Result<ScanRecord, StoreError> {
        let result = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("dedup_key", AttributeValue::S(dedup_key.to_string()))
            .update_expression("SET check_status = :confirmed, confirmed_at = :at")
            .condition_expression(
                "attribute_not_exists(check_status) OR check_status = :loaded OR check_status = :accepted",
            )
            .expression_attribute_values(":confirmed", AttributeValue::S("confirmed".into()))
            .expression_attribute_values(":at", AttributeValue::S(confirmed_at.to_string()))
            .expression_attribute_values(":loaded", AttributeValue::S("loaded".into()))
            .expression_attribute_values(":accepted", AttributeValue::S("accepted".into()))
            .send()
            .await;
        match result {
            Ok(_) => self.get_by_dedup(dedup_key).await,
            Err(_) => {
                let current = self.get_by_dedup(dedup_key).await?;
                if current.check_status == CheckStatus::Confirmed {
                    Ok(current)
                } else {
                    Err(StoreError::Conflict)
                }
            }
        }
    }
}

async fn scans_from_index_items(
    store: &AwsScanStore,
    items: Vec<HashMap<String, AttributeValue>>,
) -> Result<Vec<ScanRecord>, StoreError> {
    let mut scans = Vec::new();
    for item in items {
        if let Some(dedup) = str_attr(&item, "dedup_key") {
            scans.push(store.get_by_dedup(&dedup).await?);
        }
    }
    Ok(scans)
}

fn scan_from_item(item: &HashMap<String, AttributeValue>) -> Result<ScanRecord, StoreError> {
    Ok(ScanRecord {
        dedup_key: str_attr(item, "dedup_key").ok_or(StoreError::Backend)?,
        internal_id: str_attr(item, "internal_id").ok_or(StoreError::Backend)?,
        terminal_id: str_attr(item, "terminal_id").unwrap_or_default(),
        amount_cents: num_attr(item, "amount_cents").unwrap_or(0),
        currency: str_attr(item, "currency").unwrap_or_else(|| "XXX".into()),
        scanned_at: str_attr(item, "scanned_at").unwrap_or_default(),
        outcome: ScanOutcome::Done,
        date_time: str_attr(item, "date_time").unwrap_or_default(),
        uti: str_attr(item, "uti").unwrap_or_default(),
        rrn: str_attr(item, "rrn").unwrap_or_default(),
        auth_code: str_attr(item, "auth_code").unwrap_or_default(),
        response_code: str_attr(item, "response_code").unwrap_or_default(),
        masked_pan_last4: str_attr(item, "masked_pan_last4"),
        tsn: str_attr(item, "tsn"),
        profile_id: str_attr(item, "profile_id").unwrap_or_default(),
        video_object_key: str_attr(item, "video_object_key"),
        terminal_known: item
            .get("terminal_known")
            .and_then(|v| v.as_bool().ok().copied())
            .unwrap_or(true),
        check_status: CheckStatus::parse(&str_attr(item, "check_status").unwrap_or_default()),
        vendor_id: str_attr(item, "vendor_id").filter(|s| !s.is_empty()),
        terminal_user: crate::models::optional_trimmed(str_attr(item, "terminal_user").as_deref()),
        confirmed_at: str_attr(item, "confirmed_at"),
        callbacks_eligible: bool_attr(item, "callbacks_eligible").unwrap_or(false),
        failure_reason: str_attr(item, "failure_reason"),
        settled_amount_cents: num_attr(item, "settled_amount_cents"),
        event_seq: num_attr(item, "event_seq").unwrap_or(1) as u64,
        review: bool_attr(item, "review").unwrap_or(false),
        receipt_day: str_attr(item, "receipt_day").unwrap_or_else(|| {
            str_attr(item, "date_time")
                .unwrap_or_default()
                .chars()
                .take(10)
                .collect()
        }),
        matched_row_id: str_attr(item, "matched_row_id"),
        tolerant_match: bool_attr(item, "tolerant_match").unwrap_or(false),
        scanned_rrn: str_attr(item, "scanned_rrn")
            .or_else(|| str_attr(item, "rrn"))
            .unwrap_or_default(),
        scanned_auth_code: str_attr(item, "scanned_auth_code")
            .or_else(|| str_attr(item, "auth_code"))
            .unwrap_or_default(),
        settlement_rrn: str_attr(item, "settlement_rrn"),
        duplicate_of: str_attr(item, "duplicate_of"),
        later_reading_json: str_attr(item, "later_reading_json"),
    })
}

pub struct AwsSettlementStore {
    client: DynamoClient,
    table: String,
}

impl AwsSettlementStore {
    pub fn new(client: DynamoClient, table: String) -> Self {
        Self { client, table }
    }
}

#[async_trait]
impl SettlementStore for AwsSettlementStore {
    async fn put_if_absent(&self, row: SettlementRow) -> Result<SettlementInsert, StoreError> {
        let mut put = self
            .client
            .put_item()
            .table_name(&self.table)
            .item(
                "source_row_id",
                AttributeValue::S(row.source_row_id.clone()),
            )
            .item("terminal_id", AttributeValue::S(row.terminal_id.clone()))
            .item("rrn", AttributeValue::S(row.rrn.clone()))
            .item(
                "amount_cents",
                AttributeValue::N(row.amount_cents.to_string()),
            )
            .item("direction", AttributeValue::S(row.direction.clone()))
            .item(
                "transaction_time",
                AttributeValue::S(row.transaction_time.clone()),
            )
            .item(
                "settlement_date",
                AttributeValue::S(row.settlement_date.clone()),
            );
        if let Some(auth) = &row.auth_code {
            put = put.item("auth_code", AttributeValue::S(auth.clone()));
        }
        let result = put
            .condition_expression("attribute_not_exists(source_row_id)")
            .send()
            .await;
        match result {
            Ok(_) => Ok(SettlementInsert::Created(SettlementRecord {
                row,
                matched_internal_id: None,
                mismatch_reason: None,
            })),
            Err(err) => {
                if err
                    .into_service_error()
                    .is_conditional_check_failed_exception()
                {
                    let existing = self
                        .client
                        .get_item()
                        .table_name(&self.table)
                        .key(
                            "source_row_id",
                            AttributeValue::S(row.source_row_id.clone()),
                        )
                        .send()
                        .await
                        .map_err(|_| StoreError::Backend)?;
                    let item = existing.item.ok_or(StoreError::Backend)?;
                    Ok(SettlementInsert::Duplicate(settlement_from_item(&item)?))
                } else {
                    Err(StoreError::Backend)
                }
            }
        }
    }

    async fn list_by_terminal_rrn(
        &self,
        terminal_id: &str,
        rrn: &str,
    ) -> Result<Vec<SettlementRecord>, StoreError> {
        let items = query_index_all(
            &self.client,
            &self.table,
            "terminal_rrn-index",
            "terminal_id = :t AND rrn = :r",
            vec![
                (":t", AttributeValue::S(terminal_id.to_string())),
                (":r", AttributeValue::S(rrn.to_string())),
            ],
        )
        .await?;
        settlements_from_index_items(self, items).await
    }

    async fn mark_matched(&self, source_row_id: &str, internal_id: &str) -> Result<(), StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key(
                "source_row_id",
                AttributeValue::S(source_row_id.to_string()),
            )
            .update_expression("SET matched_internal_id = :id")
            .expression_attribute_values(":id", AttributeValue::S(internal_id.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(())
    }

    async fn mark_mismatch(
        &self,
        source_row_id: &str,
        internal_id: &str,
        reason: &str,
    ) -> Result<(), StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key(
                "source_row_id",
                AttributeValue::S(source_row_id.to_string()),
            )
            .update_expression("SET mismatch_reason = :r, mismatch_internal_id = :id")
            .expression_attribute_values(":r", AttributeValue::S(reason.to_string()))
            .expression_attribute_values(":id", AttributeValue::S(internal_id.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(())
    }

    async fn record_mismatch(&self, mismatch: MismatchRecord) -> Result<(), StoreError> {
        self.mark_mismatch(
            &mismatch.source_row_id,
            &mismatch.internal_id,
            &mismatch.reason,
        )
        .await
    }

    async fn list_by_day(&self, day: &str) -> Result<Vec<SettlementRecord>, StoreError> {
        let items = query_index_all(
            &self.client,
            &self.table,
            "settlement_day-index",
            "settlement_date = :d",
            vec![(":d", AttributeValue::S(day.to_string()))],
        )
        .await?;
        let items: Vec<_> = items
            .into_iter()
            .filter(|item| {
                str_attr(item, "source_row_id")
                    .map(|id| !id.starts_with("DAY#"))
                    .unwrap_or(true)
            })
            .collect();
        settlements_from_index_items(self, items).await
    }

    async fn get_row(&self, source_row_id: &str) -> Result<SettlementRecord, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key(
                "source_row_id",
                AttributeValue::S(source_row_id.to_string()),
            )
            .consistent_read(true)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        settlement_from_item(&out.item.ok_or(StoreError::NotFound)?)
    }

    async fn claim_row(&self, source_row_id: &str, internal_id: &str) -> Result<bool, StoreError> {
        let result = self
            .client
            .update_item()
            .table_name(&self.table)
            .key(
                "source_row_id",
                AttributeValue::S(source_row_id.to_string()),
            )
            .update_expression("SET matched_internal_id = :id")
            .condition_expression(
                "attribute_exists(source_row_id) AND (attribute_not_exists(matched_internal_id) OR matched_internal_id = :id)",
            )
            .expression_attribute_values(":id", AttributeValue::S(internal_id.to_string()))
            .send()
            .await;
        match result {
            Ok(_) => Ok(true),
            Err(err) => {
                if err
                    .into_service_error()
                    .is_conditional_check_failed_exception()
                {
                    Ok(false)
                } else {
                    Err(StoreError::Backend)
                }
            }
        }
    }

    async fn get_day(&self, day: &str) -> Result<Option<crate::models::SettlementDay>, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("source_row_id", AttributeValue::S(format!("DAY#{day}")))
            .consistent_read(true)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(out.item.map(|item| crate::models::SettlementDay {
            day: day.to_string(),
            complete: bool_attr(&item, "complete").unwrap_or(false),
            expected_count: num_attr(&item, "expected_count").unwrap_or(0) as u32,
            expected_total_cents: num_attr(&item, "expected_total_cents").unwrap_or(0),
            overdue_logged: bool_attr(&item, "overdue_logged").unwrap_or(false),
        }))
    }

    async fn save_day(&self, day: &crate::models::SettlementDay) -> Result<(), StoreError> {
        self.client
            .put_item()
            .table_name(&self.table)
            .item(
                "source_row_id",
                AttributeValue::S(format!("DAY#{}", day.day)),
            )
            .item("complete", AttributeValue::Bool(day.complete))
            .item(
                "expected_count",
                AttributeValue::N(day.expected_count.to_string()),
            )
            .item(
                "expected_total_cents",
                AttributeValue::N(day.expected_total_cents.to_string()),
            )
            .item("overdue_logged", AttributeValue::Bool(day.overdue_logged))
            .item("day_bucket", AttributeValue::S("DAY".into()))
            .item("day", AttributeValue::S(day.day.clone()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(())
    }

    async fn list_days(&self) -> Result<Vec<crate::models::SettlementDay>, StoreError> {
        let mut days = Vec::new();
        let mut start = None;
        loop {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .index_name("day-record-index")
                .key_condition_expression("day_bucket = :b")
                .expression_attribute_values(":b", AttributeValue::S("DAY".into()))
                .set_exclusive_start_key(start)
                .send()
                .await
                .map_err(|_| StoreError::Backend)?;
            for item in out.items.unwrap_or_default() {
                let day = str_attr(&item, "day").unwrap_or_else(|| {
                    str_attr(&item, "source_row_id")
                        .unwrap_or_default()
                        .trim_start_matches("DAY#")
                        .to_string()
                });
                days.push(crate::models::SettlementDay {
                    day,
                    complete: bool_attr(&item, "complete").unwrap_or(false),
                    expected_count: num_attr(&item, "expected_count").unwrap_or(0) as u32,
                    expected_total_cents: num_attr(&item, "expected_total_cents").unwrap_or(0),
                    overdue_logged: bool_attr(&item, "overdue_logged").unwrap_or(false),
                });
            }
            start = out.last_evaluated_key;
            if start.is_none() {
                break;
            }
        }
        Ok(days)
    }
}

async fn settlements_from_index_items(
    store: &AwsSettlementStore,
    items: Vec<HashMap<String, AttributeValue>>,
) -> Result<Vec<SettlementRecord>, StoreError> {
    let mut rows = Vec::new();
    for item in items {
        if let Some(id) = str_attr(&item, "source_row_id") {
            if id.starts_with("DAY#") {
                continue;
            }
            rows.push(store.get_row(&id).await?);
        }
    }
    Ok(rows)
}

fn settlement_from_item(
    item: &HashMap<String, AttributeValue>,
) -> Result<SettlementRecord, StoreError> {
    Ok(SettlementRecord {
        row: SettlementRow {
            source_row_id: str_attr(item, "source_row_id").ok_or(StoreError::Backend)?,
            terminal_id: str_attr(item, "terminal_id").unwrap_or_default(),
            rrn: str_attr(item, "rrn").unwrap_or_default(),
            amount_cents: num_attr(item, "amount_cents").unwrap_or(0),
            direction: str_attr(item, "direction").unwrap_or_default(),
            transaction_time: str_attr(item, "transaction_time").unwrap_or_default(),
            settlement_date: str_attr(item, "settlement_date").unwrap_or_default(),
            auth_code: str_attr(item, "auth_code"),
        },
        matched_internal_id: str_attr(item, "matched_internal_id"),
        mismatch_reason: str_attr(item, "mismatch_reason"),
    })
}

pub struct AwsDeliveryStore {
    client: DynamoClient,
    table: String,
}

impl AwsDeliveryStore {
    pub fn new(client: DynamoClient, table: String) -> Self {
        Self { client, table }
    }
}

fn delivery_sk(method_id: &str, status: &str) -> String {
    format!("{method_id}#{status}")
}

#[async_trait]
impl DeliveryStore for AwsDeliveryStore {
    async fn put_pending(&self, records: &[DeliveryRecord]) -> Result<(), StoreError> {
        for record in records {
            let result = self
                .client
                .put_item()
                .table_name(&self.table)
                .item("internal_id", AttributeValue::S(record.internal_id.clone()))
                .item(
                    "method_status",
                    AttributeValue::S(delivery_sk(&record.method_id, &record.status)),
                )
                .item("method_id", AttributeValue::S(record.method_id.clone()))
                .item("status", AttributeValue::S(record.status.clone()))
                .item("method_kind", AttributeValue::S(record.method_kind.clone()))
                .item("dedup_key", AttributeValue::S(record.dedup_key.clone()))
                .item("vendor_id", AttributeValue::S(record.vendor_id.clone()))
                .item("state", AttributeValue::S(record.state.as_str().into()))
                .item("attempts", AttributeValue::N(record.attempts.to_string()))
                .item(
                    "next_attempt_at",
                    AttributeValue::N(record.next_attempt_at.to_string()),
                )
                .item(
                    "created_at",
                    AttributeValue::N(record.created_at.to_string()),
                )
                .item("lease_until", AttributeValue::N("0".into()))
                .item("queued", AttributeValue::Bool(false))
                .item("queued_until", AttributeValue::N("0".into()))
                .condition_expression("attribute_not_exists(internal_id)")
                .send()
                .await;
            match result {
                Ok(_) => {}
                Err(err) => {
                    if !err
                        .into_service_error()
                        .is_conditional_check_failed_exception()
                    {
                        return Err(StoreError::Backend);
                    }
                }
            }
        }
        Ok(())
    }

    async fn list_for_scan(&self, internal_id: &str) -> Result<Vec<DeliveryRecord>, StoreError> {
        let mut items = Vec::new();
        let mut start = None;
        loop {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("internal_id = :id")
                .expression_attribute_values(":id", AttributeValue::S(internal_id.to_string()))
                .set_exclusive_start_key(start)
                .send()
                .await
                .map_err(|_| StoreError::Backend)?;
            items.extend(out.items.unwrap_or_default());
            start = out.last_evaluated_key;
            if start.is_none() {
                break;
            }
        }
        items.iter().map(delivery_from_item).collect()
    }

    async fn get(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
    ) -> Result<DeliveryRecord, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("internal_id", AttributeValue::S(internal_id.to_string()))
            .key(
                "method_status",
                AttributeValue::S(delivery_sk(method_id, status)),
            )
            .consistent_read(true)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        delivery_from_item(&out.item.ok_or(StoreError::NotFound)?)
    }

    async fn mark_queued(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
    ) -> Result<(), StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key("internal_id", AttributeValue::S(internal_id.to_string()))
            .key(
                "method_status",
                AttributeValue::S(delivery_sk(method_id, status)),
            )
            .update_expression("SET queued = :q, queued_until = :until")
            .expression_attribute_values(":q", AttributeValue::Bool(true))
            .expression_attribute_values(
                ":until",
                AttributeValue::N(
                    (Utc::now().timestamp() + crate::models::DELIVERY_QUEUE_HOLD_SECS).to_string(),
                ),
            )
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(())
    }

    async fn save(&self, record: &DeliveryRecord) -> Result<(), StoreError> {
        let mut req = self
            .client
            .put_item()
            .table_name(&self.table)
            .item("internal_id", AttributeValue::S(record.internal_id.clone()))
            .item(
                "method_status",
                AttributeValue::S(delivery_sk(&record.method_id, &record.status)),
            )
            .item("method_id", AttributeValue::S(record.method_id.clone()))
            .item("status", AttributeValue::S(record.status.clone()))
            .item("method_kind", AttributeValue::S(record.method_kind.clone()))
            .item("dedup_key", AttributeValue::S(record.dedup_key.clone()))
            .item("vendor_id", AttributeValue::S(record.vendor_id.clone()))
            .item("state", AttributeValue::S(record.state.as_str().into()))
            .item("attempts", AttributeValue::N(record.attempts.to_string()))
            .item(
                "next_attempt_at",
                AttributeValue::N(record.next_attempt_at.to_string()),
            )
            .item(
                "created_at",
                AttributeValue::N(record.created_at.to_string()),
            )
            .item(
                "lease_until",
                AttributeValue::N(record.lease_until.to_string()),
            )
            .item("queued", AttributeValue::Bool(record.queued))
            .item(
                "queued_until",
                AttributeValue::N(record.queued_until.to_string()),
            );
        if let Some(code) = record.last_http_status {
            req = req.item("last_http_status", AttributeValue::N(code.to_string()));
        }
        if let Some(at) = &record.last_attempt_at {
            req = req.item("last_attempt_at", AttributeValue::S(at.clone()));
        }
        if let Some(at) = &record.delivered_at {
            req = req.item("delivered_at", AttributeValue::S(at.clone()));
        }
        if let Some(ext) = &record.external_ref {
            req = req.item("external_ref", AttributeValue::S(ext.clone()));
        }
        if let Some(first) = record.first_attempt_at {
            req = req.item("first_attempt_at", AttributeValue::N(first.to_string()));
        }
        req.send().await.map_err(|_| StoreError::Backend)?;
        Ok(())
    }

    async fn list_due(&self, now_unix: i64) -> Result<Vec<DeliveryRecord>, StoreError> {
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("due-index")
            .key_condition_expression("#st = :pending AND next_attempt_at <= :now")
            .expression_attribute_names("#st", "state")
            .expression_attribute_values(":pending", AttributeValue::S("pending".into()))
            .expression_attribute_values(":now", AttributeValue::N(now_unix.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let mut records: Vec<DeliveryRecord> = out
            .items
            .unwrap_or_default()
            .iter()
            .map(delivery_from_item)
            .collect::<Result<_, _>>()?;
        let mut start = out.last_evaluated_key;
        while let Some(key) = start {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .index_name("due-index")
                .key_condition_expression("#st = :pending AND next_attempt_at <= :now")
                .expression_attribute_names("#st", "state")
                .expression_attribute_values(":pending", AttributeValue::S("pending".into()))
                .expression_attribute_values(":now", AttributeValue::N(now_unix.to_string()))
                .set_exclusive_start_key(Some(key))
                .send()
                .await
                .map_err(|_| StoreError::Backend)?;
            for item in page.items.unwrap_or_default() {
                records.push(delivery_from_item(&item)?);
            }
            start = page.last_evaluated_key;
        }
        Ok(records
            .into_iter()
            .filter(|d| d.lease_until <= now_unix && !d.queue_hold_active(now_unix))
            .collect())
    }

    async fn claim_lease(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
        now_unix: i64,
        lease_until: i64,
    ) -> Result<bool, StoreError> {
        let result = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("internal_id", AttributeValue::S(internal_id.to_string()))
            .key(
                "method_status",
                AttributeValue::S(delivery_sk(method_id, status)),
            )
            .update_expression("SET lease_until = :until, queued = :q, queued_until = :zero")
            .condition_expression(
                "#st = :pending AND (attribute_not_exists(lease_until) OR lease_until <= :now)",
            )
            .expression_attribute_names("#st", "state")
            .expression_attribute_values(":until", AttributeValue::N(lease_until.to_string()))
            .expression_attribute_values(":q", AttributeValue::Bool(false))
            .expression_attribute_values(":zero", AttributeValue::N("0".into()))
            .expression_attribute_values(":pending", AttributeValue::S("pending".into()))
            .expression_attribute_values(":now", AttributeValue::N(now_unix.to_string()))
            .send()
            .await;
        match result {
            Ok(_) => Ok(true),
            Err(err) => {
                if err
                    .into_service_error()
                    .is_conditional_check_failed_exception()
                {
                    Ok(false)
                } else {
                    Err(StoreError::Backend)
                }
            }
        }
    }
}

fn delivery_from_item(
    item: &HashMap<String, AttributeValue>,
) -> Result<DeliveryRecord, StoreError> {
    Ok(DeliveryRecord {
        internal_id: str_attr(item, "internal_id").ok_or(StoreError::Backend)?,
        method_id: str_attr(item, "method_id").unwrap_or_default(),
        status: str_attr(item, "status").unwrap_or_else(|| "loaded".into()),
        method_kind: str_attr(item, "method_kind").unwrap_or_else(|| "webhook".into()),
        dedup_key: str_attr(item, "dedup_key").unwrap_or_default(),
        vendor_id: str_attr(item, "vendor_id").unwrap_or_default(),
        state: DeliveryState::parse(&str_attr(item, "state").unwrap_or_default()),
        attempts: num_attr(item, "attempts").unwrap_or(0) as u32,
        last_http_status: num_attr(item, "last_http_status").map(|n| n as u16),
        last_attempt_at: str_attr(item, "last_attempt_at"),
        delivered_at: str_attr(item, "delivered_at"),
        external_ref: str_attr(item, "external_ref"),
        next_attempt_at: num_attr(item, "next_attempt_at").unwrap_or(0),
        first_attempt_at: num_attr(item, "first_attempt_at"),
        created_at: num_attr(item, "created_at").unwrap_or(0),
        lease_until: num_attr(item, "lease_until").unwrap_or(0),
        queued: bool_attr(item, "queued").unwrap_or(false),
        queued_until: num_attr(item, "queued_until").unwrap_or(0),
    })
}

pub struct AwsLimitStore {
    client: DynamoClient,
    table: String,
}

impl AwsLimitStore {
    pub fn new(client: DynamoClient, table: String) -> Self {
        Self { client, table }
    }
}

#[async_trait]
impl LimitStore for AwsLimitStore {
    async fn get(&self, client_key: &str) -> Result<Option<CheckLimitRecord>, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("client_key", AttributeValue::S(client_key.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(out.item.map(|item| CheckLimitRecord {
            miss_count: num_attr(&item, "miss_count").unwrap_or(0) as u32,
            window_start: num_attr(&item, "window_start").unwrap_or(0),
            blocked_until: num_attr(&item, "blocked_until").unwrap_or(0),
            version: num_attr(&item, "version").unwrap_or(0) as u64,
        }))
    }

    async fn compare_and_swap(
        &self,
        client_key: &str,
        expected_version: Option<u64>,
        next: CheckLimitRecord,
        ttl_unix: i64,
    ) -> Result<bool, StoreError> {
        let mut req = self
            .client
            .put_item()
            .table_name(&self.table)
            .item("client_key", AttributeValue::S(client_key.to_string()))
            .item("miss_count", AttributeValue::N(next.miss_count.to_string()))
            .item(
                "window_start",
                AttributeValue::N(next.window_start.to_string()),
            )
            .item(
                "blocked_until",
                AttributeValue::N(next.blocked_until.to_string()),
            )
            .item("version", AttributeValue::N(next.version.to_string()))
            .item("ttl", AttributeValue::N(ttl_unix.to_string()));
        req = match expected_version {
            None => req.condition_expression("attribute_not_exists(client_key)"),
            Some(version) => req
                .condition_expression("version = :v")
                .expression_attribute_values(":v", AttributeValue::N(version.to_string())),
        };
        match req.send().await {
            Ok(_) => Ok(true),
            Err(err) => {
                if err
                    .into_service_error()
                    .is_conditional_check_failed_exception()
                {
                    Ok(false)
                } else {
                    Err(StoreError::Backend)
                }
            }
        }
    }
}

pub struct AwsFaultStore {
    client: DynamoClient,
    table: String,
}

impl AwsFaultStore {
    pub fn new(client: DynamoClient, table: String) -> Self {
        Self { client, table }
    }
}

#[async_trait]
impl FaultStore for AwsFaultStore {
    async fn create_fault(
        &self,
        fault_id: &str,
        terminal_id: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut req = self
            .client
            .put_item()
            .table_name(&self.table)
            .item("fault_id", AttributeValue::S(fault_id.to_string()))
            .item(
                "created_at",
                AttributeValue::S(chrono::Utc::now().to_rfc3339()),
            );
        if let Some(tid) = terminal_id {
            req = req.item("terminal_id", AttributeValue::S(tid.to_string()));
        }
        req.send().await.map_err(|_| StoreError::Backend)?;
        Ok(())
    }
}

pub struct AwsMediaStore {
    client: S3Client,
    bucket: String,
}

impl AwsMediaStore {
    pub fn new(client: S3Client, bucket: String) -> Self {
        Self { client, bucket }
    }
}

#[async_trait]
impl MediaStore for AwsMediaStore {
    async fn presign_put(
        &self,
        object_key: &str,
        content_type: &str,
        content_length: u64,
        max_bytes: u64,
    ) -> Result<PresignedPut, StoreError> {
        if content_length == 0 || content_length > max_bytes {
            return Err(StoreError::Backend);
        }
        let cfg = PresigningConfig::expires_in(Duration::from_secs(PRESIGN_TTL_SECS))
            .map_err(|_| StoreError::Backend)?;
        let presigned = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(object_key)
            .content_type(content_type)
            .content_length(content_length as i64)
            .presigned(cfg)
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(PresignedPut {
            url: presigned.uri().to_string(),
            method: "PUT".to_string(),
            content_type: content_type.to_string(),
            content_length,
            max_bytes,
            object_key: object_key.to_string(),
        })
    }
}

pub struct AwsCallbackQueue {
    client: SqsClient,
    queue_url: String,
}

impl AwsCallbackQueue {
    pub fn new(client: SqsClient, queue_url: String) -> Self {
        Self { client, queue_url }
    }
}

#[async_trait]
impl CallbackQueue for AwsCallbackQueue {
    async fn enqueue(&self, message: &CallbackMessage) -> Result<(), StoreError> {
        let body = serde_json::to_string(message).map_err(|_| StoreError::Backend)?;
        self.client
            .send_message()
            .queue_url(&self.queue_url)
            .message_body(body)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(())
    }
}

async fn get_item(
    client: &DynamoClient,
    table: &str,
    pk: &str,
    sk: &str,
) -> Result<HashMap<String, AttributeValue>, StoreError> {
    let out = client
        .get_item()
        .table_name(table)
        .key("pk", AttributeValue::S(pk.to_string()))
        .key("sk", AttributeValue::S(sk.to_string()))
        .send()
        .await
        .map_err(|_| StoreError::Backend)?;
    out.item.ok_or(StoreError::NotFound)
}

async fn query_prefix(
    client: &DynamoClient,
    table: &str,
    pk: &str,
    prefix: &str,
) -> Result<Vec<HashMap<String, AttributeValue>>, StoreError> {
    let mut items = Vec::new();
    let mut start = None;
    loop {
        let out = client
            .query()
            .table_name(table)
            .key_condition_expression("pk = :pk AND begins_with(sk, :sk)")
            .expression_attribute_values(":pk", AttributeValue::S(pk.to_string()))
            .expression_attribute_values(":sk", AttributeValue::S(prefix.to_string()))
            .set_exclusive_start_key(start)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        items.extend(out.items.unwrap_or_default());
        start = out.last_evaluated_key;
        if start.is_none() {
            break;
        }
    }
    Ok(items)
}

pub async fn query_index_all(
    client: &DynamoClient,
    table: &str,
    index: &str,
    key_expr: &str,
    values: Vec<(&str, AttributeValue)>,
) -> Result<Vec<HashMap<String, AttributeValue>>, StoreError> {
    let mut items = Vec::new();
    let mut start = None;
    loop {
        let mut req = client
            .query()
            .table_name(table)
            .index_name(index)
            .key_condition_expression(key_expr)
            .set_exclusive_start_key(start);
        for (name, value) in &values {
            req = req.expression_attribute_values(*name, value.clone());
        }
        let out = req.send().await.map_err(|_| StoreError::Backend)?;
        items.extend(out.items.unwrap_or_default());
        start = out.last_evaluated_key;
        if start.is_none() {
            break;
        }
    }
    Ok(items)
}

fn str_attr(item: &HashMap<String, AttributeValue>, key: &str) -> Option<String> {
    item.get(key)?.as_s().ok().cloned()
}

fn bool_attr(item: &HashMap<String, AttributeValue>, key: &str) -> Option<bool> {
    item.get(key)?.as_bool().ok().copied()
}

fn num_attr(item: &HashMap<String, AttributeValue>, key: &str) -> Option<i64> {
    item.get(key)?.as_n().ok()?.parse().ok()
}

fn string_list_attr(item: &HashMap<String, AttributeValue>, key: &str) -> Vec<String> {
    item.get(key)
        .and_then(|v| v.as_ss().ok())
        .cloned()
        .or_else(|| {
            item.get(key).and_then(|v| v.as_l().ok()).map(|list| {
                list.iter()
                    .filter_map(|av| av.as_s().ok().cloned())
                    .collect()
            })
        })
        .unwrap_or_default()
}

pub fn required_env(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("missing env {name}"))
}

pub struct AwsAtomicStore {
    client: DynamoClient,
    scans_table: String,
    settlement_table: String,
    deliveries_table: String,
}

impl AwsAtomicStore {
    pub fn new(
        client: DynamoClient,
        scans_table: String,
        settlement_table: String,
        deliveries_table: String,
    ) -> Self {
        Self {
            client,
            scans_table,
            settlement_table,
            deliveries_table,
        }
    }
}

fn scan_item(record: &ScanRecord) -> HashMap<String, AttributeValue> {
    let mut item = HashMap::new();
    item.insert(
        "dedup_key".into(),
        AttributeValue::S(record.dedup_key.clone()),
    );
    item.insert(
        "internal_id".into(),
        AttributeValue::S(record.internal_id.clone()),
    );
    item.insert(
        "terminal_id".into(),
        AttributeValue::S(record.terminal_id.clone()),
    );
    item.insert(
        "amount_cents".into(),
        AttributeValue::N(record.amount_cents.to_string()),
    );
    item.insert(
        "currency".into(),
        AttributeValue::S(record.currency.clone()),
    );
    item.insert(
        "scanned_at".into(),
        AttributeValue::S(record.scanned_at.clone()),
    );
    item.insert(
        "outcome".into(),
        AttributeValue::S(match record.outcome {
            ScanOutcome::Rejected => "Rejected".into(),
            _ => "Done".into(),
        }),
    );
    item.insert(
        "date_time".into(),
        AttributeValue::S(record.date_time.clone()),
    );
    item.insert("uti".into(), AttributeValue::S(record.uti.clone()));
    item.insert("rrn".into(), AttributeValue::S(record.rrn.clone()));
    item.insert(
        "auth_code".into(),
        AttributeValue::S(record.auth_code.clone()),
    );
    item.insert(
        "response_code".into(),
        AttributeValue::S(record.response_code.clone()),
    );
    item.insert(
        "profile_id".into(),
        AttributeValue::S(record.profile_id.clone()),
    );
    item.insert(
        "terminal_known".into(),
        AttributeValue::Bool(record.terminal_known),
    );
    item.insert(
        "check_status".into(),
        AttributeValue::S(record.check_status.as_str().into()),
    );
    item.insert(
        "callbacks_eligible".into(),
        AttributeValue::Bool(record.callbacks_eligible),
    );
    item.insert(
        "event_seq".into(),
        AttributeValue::N(record.event_seq.to_string()),
    );
    item.insert(
        "receipt_day".into(),
        AttributeValue::S(record.receipt_day.clone()),
    );
    item.insert("review".into(), AttributeValue::Bool(record.review));
    item.insert(
        "scanned_rrn".into(),
        AttributeValue::S(record.scanned_rrn.clone()),
    );
    item.insert(
        "scanned_auth_code".into(),
        AttributeValue::S(record.scanned_auth_code.clone()),
    );
    if let Some(v) = &record.masked_pan_last4 {
        item.insert("masked_pan_last4".into(), AttributeValue::S(v.clone()));
    }
    if let Some(v) = &record.tsn {
        item.insert("tsn".into(), AttributeValue::S(v.clone()));
    }
    if let Some(v) = &record.video_object_key {
        item.insert("video_object_key".into(), AttributeValue::S(v.clone()));
    }
    if let Some(v) = &record.vendor_id {
        item.insert("vendor_id".into(), AttributeValue::S(v.clone()));
    }
    if let Some(v) = &record.terminal_user {
        item.insert("terminal_user".into(), AttributeValue::S(v.clone()));
    }
    item
}

fn delivery_item(record: &DeliveryRecord) -> HashMap<String, AttributeValue> {
    let mut item = HashMap::new();
    item.insert(
        "internal_id".into(),
        AttributeValue::S(record.internal_id.clone()),
    );
    item.insert(
        "method_status".into(),
        AttributeValue::S(delivery_sk(&record.method_id, &record.status)),
    );
    item.insert(
        "method_id".into(),
        AttributeValue::S(record.method_id.clone()),
    );
    item.insert("status".into(), AttributeValue::S(record.status.clone()));
    item.insert(
        "method_kind".into(),
        AttributeValue::S(record.method_kind.clone()),
    );
    item.insert(
        "dedup_key".into(),
        AttributeValue::S(record.dedup_key.clone()),
    );
    item.insert(
        "vendor_id".into(),
        AttributeValue::S(record.vendor_id.clone()),
    );
    item.insert(
        "state".into(),
        AttributeValue::S(record.state.as_str().into()),
    );
    item.insert(
        "attempts".into(),
        AttributeValue::N(record.attempts.to_string()),
    );
    item.insert(
        "next_attempt_at".into(),
        AttributeValue::N(record.next_attempt_at.to_string()),
    );
    item.insert(
        "created_at".into(),
        AttributeValue::N(record.created_at.to_string()),
    );
    item.insert("lease_until".into(), AttributeValue::N("0".into()));
    item.insert("queued".into(), AttributeValue::Bool(false));
    item.insert("queued_until".into(), AttributeValue::N("0".into()));
    item
}

#[async_trait]
impl AtomicStore for AwsAtomicStore {
    async fn create_scan_with_deliveries(
        &self,
        record: ScanRecord,
        deliveries: &[DeliveryRecord],
    ) -> Result<ScanInsert, StoreError> {
        if 1 + deliveries.len() > crate::models::DYNAMO_TRANSACT_LIMIT {
            return Err(StoreError::Backend);
        }
        let mut tx = self.client.transact_write_items().transact_items(
            aws_sdk_dynamodb::types::TransactWriteItem::builder()
                .put(
                    aws_sdk_dynamodb::types::Put::builder()
                        .table_name(&self.scans_table)
                        .set_item(Some(scan_item(&record)))
                        .condition_expression("attribute_not_exists(dedup_key)")
                        .build()
                        .map_err(|_| StoreError::Backend)?,
                )
                .build(),
        );
        for delivery in deliveries {
            tx = tx.transact_items(
                aws_sdk_dynamodb::types::TransactWriteItem::builder()
                    .put(
                        aws_sdk_dynamodb::types::Put::builder()
                            .table_name(&self.deliveries_table)
                            .set_item(Some(delivery_item(delivery)))
                            .condition_expression("attribute_not_exists(internal_id)")
                            .build()
                            .map_err(|_| StoreError::Backend)?,
                    )
                    .build(),
            );
        }
        match tx.send().await {
            Ok(_) => Ok(ScanInsert::Created(record)),
            Err(_) => {
                let scans = AwsScanStore::new(self.client.clone(), self.scans_table.clone());
                match scans.get_by_dedup(&record.dedup_key).await {
                    Ok(existing) => Ok(ScanInsert::Duplicate(existing)),
                    Err(_) => Err(StoreError::Backend),
                }
            }
        }
    }

    async fn commit_payment(
        &self,
        expected_seq: u64,
        next: &ScanRecord,
        claim_row_id: Option<&str>,
        deliveries: &[DeliveryRecord],
    ) -> Result<(), StoreError> {
        let items = 1 + usize::from(claim_row_id.is_some()) + deliveries.len();
        if items > crate::models::DYNAMO_TRANSACT_LIMIT {
            return Err(StoreError::Backend);
        }
        let mut update = String::from(
            "SET check_status = :status, event_seq = :seq, review = :review, tolerant_match = :tol",
        );
        let mut values = HashMap::new();
        values.insert(
            ":status".into(),
            AttributeValue::S(next.check_status.as_str().into()),
        );
        values.insert(":seq".into(), AttributeValue::N(next.event_seq.to_string()));
        values.insert(":review".into(), AttributeValue::Bool(next.review));
        values.insert(":tol".into(), AttributeValue::Bool(next.tolerant_match));
        values.insert(
            ":expected".into(),
            AttributeValue::N(expected_seq.to_string()),
        );
        values.insert(":confirmed".into(), AttributeValue::S("confirmed".into()));
        values.insert(":one".into(), AttributeValue::N("1".into()));
        if let Some(at) = &next.confirmed_at {
            update.push_str(", confirmed_at = :at");
            values.insert(":at".into(), AttributeValue::S(at.clone()));
        }
        if let Some(reason) = &next.failure_reason {
            update.push_str(", failure_reason = :reason");
            values.insert(":reason".into(), AttributeValue::S(reason.clone()));
        }
        if let Some(amount) = next.settled_amount_cents {
            update.push_str(", settled_amount_cents = :settled");
            values.insert(":settled".into(), AttributeValue::N(amount.to_string()));
        }
        if let Some(row) = &next.matched_row_id {
            update.push_str(", matched_row_id = :row");
            values.insert(":row".into(), AttributeValue::S(row.clone()));
        }
        if let Some(rrn) = &next.settlement_rrn {
            update.push_str(", settlement_rrn = :srrn");
            values.insert(":srrn".into(), AttributeValue::S(rrn.clone()));
        }
        if let Some(dup) = &next.duplicate_of {
            update.push_str(", duplicate_of = :dup");
            values.insert(":dup".into(), AttributeValue::S(dup.clone()));
        }
        let mut remove = Vec::new();
        if next.failure_reason.is_none() {
            remove.push("failure_reason");
        }
        if next.settled_amount_cents.is_none() {
            remove.push("settled_amount_cents");
        }
        if next.duplicate_of.is_none() {
            remove.push("duplicate_of");
        }
        if !remove.is_empty() {
            update.push_str(" REMOVE ");
            update.push_str(&remove.join(", "));
        }
        let mut tx = self.client.transact_write_items().transact_items(
            aws_sdk_dynamodb::types::TransactWriteItem::builder()
                .update(
                    aws_sdk_dynamodb::types::Update::builder()
                        .table_name(&self.scans_table)
                        .key("dedup_key", AttributeValue::S(next.dedup_key.clone()))
                        .update_expression(update)
                        .condition_expression(
                            "(attribute_not_exists(event_seq) AND :expected = :one OR event_seq = :expected) AND (attribute_not_exists(check_status) OR check_status <> :confirmed OR :status = :confirmed)",
                        )
                        .set_expression_attribute_values(Some(values))
                        .build()
                        .map_err(|_| StoreError::Backend)?,
                )
                .build(),
        );
        if let Some(row_id) = claim_row_id {
            let mut claim_values = HashMap::new();
            claim_values.insert(":id".into(), AttributeValue::S(next.internal_id.clone()));
            tx = tx.transact_items(
                aws_sdk_dynamodb::types::TransactWriteItem::builder()
                    .update(
                        aws_sdk_dynamodb::types::Update::builder()
                            .table_name(&self.settlement_table)
                            .key("source_row_id", AttributeValue::S(row_id.to_string()))
                            .update_expression("SET matched_internal_id = :id")
                            .condition_expression(
                                "attribute_exists(source_row_id) AND (attribute_not_exists(matched_internal_id) OR matched_internal_id = :id)",
                            )
                            .set_expression_attribute_values(Some(claim_values))
                            .build()
                            .map_err(|_| StoreError::Backend)?,
                    )
                    .build(),
            );
        }
        for delivery in deliveries {
            tx = tx.transact_items(
                aws_sdk_dynamodb::types::TransactWriteItem::builder()
                    .put(
                        aws_sdk_dynamodb::types::Put::builder()
                            .table_name(&self.deliveries_table)
                            .set_item(Some(delivery_item(delivery)))
                            .condition_expression("attribute_not_exists(internal_id)")
                            .build()
                            .map_err(|_| StoreError::Backend)?,
                    )
                    .build(),
            );
        }
        match tx.send().await {
            Ok(_) => Ok(()),
            Err(err) => Err(classify_transact_error(err)),
        }
    }
}

fn classify_transact_error(
    err: aws_sdk_dynamodb::error::SdkError<
        aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError,
    >,
) -> StoreError {
    if !matches!(err, aws_sdk_dynamodb::error::SdkError::ServiceError(_)) {
        return StoreError::Retryable;
    }
    match err.into_service_error() {
            aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError::TransactionCanceledException(ex) => {
                let reasons = ex.cancellation_reasons();
                if reasons
                    .iter()
                    .any(|reason| reason.code() == Some("ConditionalCheckFailed"))
                {
                    StoreError::Conflict
                } else if reasons.iter().any(|reason| {
                    matches!(
                        reason.code(),
                        Some("TransactionConflict")
                            | Some("ThrottlingError")
                            | Some("ProvisionedThroughputExceeded")
                    )
                }) {
                    StoreError::Retryable
                } else {
                    StoreError::Backend
                }
            }
            aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError::ThrottlingException(_)
            | aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError::ProvisionedThroughputExceededException(_)
            | aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError::RequestLimitExceeded(_)
            | aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError::InternalServerError(_) => {
                StoreError::Retryable
            }
            _ => StoreError::Backend,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vendor_item(until_end_of_day: Option<bool>) -> HashMap<String, AttributeValue> {
        let mut item = HashMap::new();
        item.insert(
            "display_name".into(),
            AttributeValue::S("Demo Vendor A".into()),
        );
        item.insert("enabled".into(), AttributeValue::Bool(true));
        item.insert(
            "max_receipt_age_hours".into(),
            AttributeValue::N("72".into()),
        );
        if let Some(flag) = until_end_of_day {
            item.insert(
                "receipt_age_until_end_of_day".into(),
                AttributeValue::Bool(flag),
            );
        }
        item
    }

    #[test]
    fn vendor_item_without_end_of_day_attribute_defaults_to_false() {
        let vendor = vendor_from_item("vendor-demo-a", &vendor_item(None));
        assert_eq!(vendor.max_receipt_age_hours, Some(72));
        assert!(!vendor.receipt_age_until_end_of_day);
    }

    #[test]
    fn vendor_item_round_trips_end_of_day_flag() {
        let enabled = vendor_from_item("vendor-demo-a", &vendor_item(Some(true)));
        assert!(enabled.receipt_age_until_end_of_day);
        let disabled = vendor_from_item("vendor-demo-a", &vendor_item(Some(false)));
        assert!(!disabled.receipt_age_until_end_of_day);
    }

    fn terminal_item(terminal_user: Option<&str>) -> HashMap<String, AttributeValue> {
        let mut item = HashMap::new();
        item.insert("enabled".into(), AttributeValue::Bool(true));
        item.insert(
            "vendor_id".into(),
            AttributeValue::S("vendor-demo-a".into()),
        );
        item.insert("currency".into(), AttributeValue::S("XXX".into()));
        if let Some(user) = terminal_user {
            item.insert("terminal_user".into(), AttributeValue::S(user.into()));
        }
        item
    }

    #[test]
    fn terminal_item_without_terminal_user_defaults_to_none() {
        let terminal = terminal_from_item("TERM-DEMO-001", &terminal_item(None));
        assert_eq!(terminal.vendor_id.as_deref(), Some("vendor-demo-a"));
        assert_eq!(terminal.terminal_user, None);
    }

    #[test]
    fn terminal_item_round_trips_terminal_user_and_treats_empty_as_none() {
        let set = terminal_from_item("TERM-DEMO-001", &terminal_item(Some(" till-demo-1 ")));
        assert_eq!(set.terminal_user.as_deref(), Some("till-demo-1"));
        let empty = terminal_from_item("TERM-DEMO-001", &terminal_item(Some("   ")));
        assert_eq!(empty.terminal_user, None);
    }
}

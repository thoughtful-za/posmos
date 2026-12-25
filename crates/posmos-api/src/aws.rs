use std::collections::HashMap;
use std::time::Duration;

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
    CallbackQueue, ConfigStore, DeliveryStore, FaultStore, LimitStore, MediaStore, ScanInsert,
    ScanStore, SettlementInsert, SettlementStore, StoreError,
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
        Ok(TerminalRecord {
            terminal_id: terminal_id.to_string(),
            enabled: bool_attr(&item, "enabled").unwrap_or(false),
            vendor_id: str_attr(&item, "vendor_id").filter(|s| !s.is_empty()),
            currency: str_attr(&item, "currency").unwrap_or_else(|| "XXX".to_string()),
        })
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

fn vendor_from_item(vendor_id: &str, item: &HashMap<String, AttributeValue>) -> VendorRecord {
    VendorRecord {
        vendor_id: vendor_id.to_string(),
        display_name: str_attr(item, "display_name").unwrap_or_default(),
        enabled: bool_attr(item, "enabled").unwrap_or(false),
        max_receipt_age_hours: num_attr(item, "max_receipt_age_hours").map(|n| n as u32),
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
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let item = out.item.ok_or(StoreError::NotFound)?;
        scan_from_item(&item)
    }

    async fn get_by_internal_id(&self, internal_id: &str) -> Result<ScanRecord, StoreError> {
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("internal_id-index")
            .key_condition_expression("internal_id = :id")
            .expression_attribute_values(":id", AttributeValue::S(internal_id.to_string()))
            .limit(1)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let item = out
            .items
            .unwrap_or_default()
            .into_iter()
            .next()
            .ok_or(StoreError::NotFound)?;
        let dedup = str_attr(&item, "dedup_key").ok_or(StoreError::Backend)?;
        self.get_by_dedup(&dedup).await
    }

    async fn promote_rejected(&self, record: ScanRecord) -> Result<ScanRecord, StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key("dedup_key", AttributeValue::S(record.dedup_key.clone()))
            .update_expression(
                "SET check_status = :loaded, outcome = :done, callbacks_eligible = :elig, vendor_id = :vendor",
            )
            .condition_expression("check_status = :rejected")
            .expression_attribute_values(":loaded", AttributeValue::S("loaded".into()))
            .expression_attribute_values(":done", AttributeValue::S("Done".into()))
            .expression_attribute_values(":elig", AttributeValue::Bool(record.callbacks_eligible))
            .expression_attribute_values(
                ":vendor",
                AttributeValue::S(record.vendor_id.clone().unwrap_or_default()),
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
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("terminal_rrn-index")
            .key_condition_expression("terminal_id = :t AND rrn = :r")
            .expression_attribute_values(":t", AttributeValue::S(terminal_id.to_string()))
            .expression_attribute_values(":r", AttributeValue::S(rrn.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let mut scans = Vec::new();
        for item in out.items.unwrap_or_default() {
            if let Some(dedup) = str_attr(&item, "dedup_key") {
                scans.push(self.get_by_dedup(&dedup).await?);
            }
        }
        Ok(scans)
    }

    async fn list_by_day(&self, day: &str) -> Result<Vec<ScanRecord>, StoreError> {
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("receipt_day-index")
            .key_condition_expression("receipt_day = :d")
            .expression_attribute_values(":d", AttributeValue::S(day.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let mut scans = Vec::new();
        for item in out.items.unwrap_or_default() {
            if let Some(dedup) = str_attr(&item, "dedup_key") {
                scans.push(self.get_by_dedup(&dedup).await?);
            }
        }
        Ok(scans)
    }

    async fn list_reviews(&self) -> Result<Vec<ScanRecord>, StoreError> {
        let out = self
            .client
            .scan()
            .table_name(&self.table)
            .filter_expression("review = :r")
            .expression_attribute_values(":r", AttributeValue::Bool(true))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let mut scans = Vec::new();
        for item in out.items.unwrap_or_default() {
            if let Some(dedup) = str_attr(&item, "dedup_key") {
                scans.push(self.get_by_dedup(&dedup).await?);
            }
        }
        Ok(scans)
    }

    async fn list_by_uti(&self, uti: &str) -> Result<Vec<ScanRecord>, StoreError> {
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("uti-index")
            .key_condition_expression("uti = :u")
            .expression_attribute_values(":u", AttributeValue::S(uti.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let mut scans = Vec::new();
        for item in out.items.unwrap_or_default() {
            if let Some(dedup) = str_attr(&item, "dedup_key") {
                scans.push(self.get_by_dedup(&dedup).await?);
            }
        }
        Ok(scans)
    }

    async fn save_scan(&self, record: &ScanRecord) -> Result<(), StoreError> {
        let mut req = self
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
            .item("outcome", AttributeValue::S("Done".into()))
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
            .item("review", AttributeValue::Bool(record.review))
            .item(
                "tolerant_match",
                AttributeValue::Bool(record.tolerant_match),
            )
            .item("scanned_rrn", AttributeValue::S(record.scanned_rrn.clone()))
            .item(
                "scanned_auth_code",
                AttributeValue::S(record.scanned_auth_code.clone()),
            );
        if let Some(at) = &record.confirmed_at {
            req = req.item("confirmed_at", AttributeValue::S(at.clone()));
        }
        if let Some(reason) = &record.failure_reason {
            req = req.item("failure_reason", AttributeValue::S(reason.clone()));
        }
        if let Some(amount) = record.settled_amount_cents {
            req = req.item(
                "settled_amount_cents",
                AttributeValue::N(amount.to_string()),
            );
        }
        if let Some(vendor) = &record.vendor_id {
            req = req.item("vendor_id", AttributeValue::S(vendor.clone()));
        }
        if let Some(row) = &record.matched_row_id {
            req = req.item("matched_row_id", AttributeValue::S(row.clone()));
        }
        if let Some(rrn) = &record.settlement_rrn {
            req = req.item("settlement_rrn", AttributeValue::S(rrn.clone()));
        }
        req.send().await.map_err(|_| StoreError::Backend)?;
        Ok(())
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
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("terminal_rrn-index")
            .key_condition_expression("terminal_id = :t AND rrn = :r")
            .expression_attribute_values(":t", AttributeValue::S(terminal_id.to_string()))
            .expression_attribute_values(":r", AttributeValue::S(rrn.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        out.items
            .unwrap_or_default()
            .iter()
            .map(settlement_from_item)
            .collect()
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
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("settlement_day-index")
            .key_condition_expression("settlement_date = :d")
            .expression_attribute_values(":d", AttributeValue::S(day.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        out.items
            .unwrap_or_default()
            .iter()
            .map(settlement_from_item)
            .collect()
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
                "attribute_not_exists(matched_internal_id) OR matched_internal_id = :id",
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
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        Ok(())
    }

    async fn list_days(&self) -> Result<Vec<crate::models::SettlementDay>, StoreError> {
        let out = self
            .client
            .scan()
            .table_name(&self.table)
            .filter_expression("begins_with(source_row_id, :p)")
            .expression_attribute_values(":p", AttributeValue::S("DAY#".into()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let mut days = Vec::new();
        for item in out.items.unwrap_or_default() {
            let id = str_attr(&item, "source_row_id").unwrap_or_default();
            let day = id.trim_start_matches("DAY#").to_string();
            days.push(crate::models::SettlementDay {
                day,
                complete: bool_attr(&item, "complete").unwrap_or(false),
                expected_count: num_attr(&item, "expected_count").unwrap_or(0) as u32,
                expected_total_cents: num_attr(&item, "expected_total_cents").unwrap_or(0),
                overdue_logged: bool_attr(&item, "overdue_logged").unwrap_or(false),
            });
        }
        Ok(days)
    }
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
            let _ = self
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
                .condition_expression("attribute_not_exists(internal_id)")
                .send()
                .await;
        }
        Ok(())
    }

    async fn list_for_scan(&self, internal_id: &str) -> Result<Vec<DeliveryRecord>, StoreError> {
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .key_condition_expression("internal_id = :id")
            .expression_attribute_values(":id", AttributeValue::S(internal_id.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        out.items
            .unwrap_or_default()
            .iter()
            .map(delivery_from_item)
            .collect()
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
            .update_expression("SET queued = :q")
            .expression_attribute_values(":q", AttributeValue::Bool(true))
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
            .item("queued", AttributeValue::Bool(record.queued));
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
            .key_condition_expression("state = :pending AND next_attempt_at <= :now")
            .expression_attribute_values(":pending", AttributeValue::S("pending".into()))
            .expression_attribute_values(":now", AttributeValue::N(now_unix.to_string()))
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        out.items
            .unwrap_or_default()
            .iter()
            .map(delivery_from_item)
            .collect()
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
    let out = client
        .query()
        .table_name(table)
        .key_condition_expression("pk = :pk AND begins_with(sk, :sk)")
        .expression_attribute_values(":pk", AttributeValue::S(pk.to_string()))
        .expression_attribute_values(":sk", AttributeValue::S(prefix.to_string()))
        .send()
        .await
        .map_err(|_| StoreError::Backend)?;
    Ok(out.items.unwrap_or_default())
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

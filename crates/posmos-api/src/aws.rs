use std::time::Duration;

use async_trait::async_trait;
use aws_sdk_dynamodb::types::AttributeValue;
use aws_sdk_dynamodb::Client as DynamoClient;
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::Client as S3Client;
use aws_sdk_sqs::Client as SqsClient;

use crate::models::{
    AuthMaterial, CallbackMessage, PresignedPut, RuntimeFlags, ScanOutcome, ScanRecord,
    TerminalRecord, PRESIGN_TTL_SECS,
};
use crate::store::{
    CallbackQueue, ConfigStore, FaultStore, MediaStore, ScanInsert, ScanStore, StoreError,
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
        })
    }

    async fn auth_material(&self) -> Result<AuthMaterial, StoreError> {
        let item = get_item(&self.client, &self.table, "AUTH", "CLIENT").await?;
        Ok(AuthMaterial {
            token_sha256_hex: str_attr(&item, "token_sha256").ok_or(StoreError::Backend)?,
            hmac_secret: str_attr(&item, "hmac_secret").ok_or(StoreError::Backend)?,
        })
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
            webhook_url: str_attr(&item, "webhook_url").unwrap_or_default(),
            webhook_secret: str_attr(&item, "webhook_secret").unwrap_or_default(),
            currency: str_attr(&item, "currency").unwrap_or_else(|| "XXX".to_string()),
        })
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
            .item("outcome", AttributeValue::S("Done".to_string()))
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
            );
        if let Some(last4) = &record.masked_pan_last4 {
            put = put.item("masked_pan_last4", AttributeValue::S(last4.clone()));
        }
        if let Some(tsn) = &record.tsn {
            put = put.item("tsn", AttributeValue::S(tsn.clone()));
        }
        if let Some(key) = &record.video_object_key {
            put = put.item("video_object_key", AttributeValue::S(key.clone()));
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
                    let existing = self
                        .client
                        .get_item()
                        .table_name(&self.table)
                        .key("dedup_key", AttributeValue::S(record.dedup_key.clone()))
                        .send()
                        .await
                        .map_err(|_| StoreError::Backend)?;
                    let item = existing.item.ok_or(StoreError::Backend)?;
                    Ok(ScanInsert::Duplicate(ScanRecord {
                        dedup_key: record.dedup_key,
                        internal_id: str_attr(&item, "internal_id").ok_or(StoreError::Backend)?,
                        terminal_id: str_attr(&item, "terminal_id").unwrap_or_default(),
                        amount_cents: num_attr(&item, "amount_cents").unwrap_or(0),
                        currency: str_attr(&item, "currency").unwrap_or_else(|| "XXX".into()),
                        scanned_at: str_attr(&item, "scanned_at").unwrap_or_default(),
                        outcome: ScanOutcome::Duplicate,
                        date_time: str_attr(&item, "date_time").unwrap_or_default(),
                        uti: str_attr(&item, "uti").unwrap_or_default(),
                        rrn: str_attr(&item, "rrn").unwrap_or_default(),
                        auth_code: str_attr(&item, "auth_code").unwrap_or_default(),
                        response_code: str_attr(&item, "response_code").unwrap_or_default(),
                        masked_pan_last4: str_attr(&item, "masked_pan_last4"),
                        tsn: str_attr(&item, "tsn"),
                        profile_id: str_attr(&item, "profile_id").unwrap_or_default(),
                        video_object_key: str_attr(&item, "video_object_key"),
                        terminal_known: item
                            .get("terminal_known")
                            .and_then(|v| v.as_bool().ok().copied())
                            .unwrap_or(true),
                    }))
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
) -> Result<std::collections::HashMap<String, AttributeValue>, StoreError> {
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

fn str_attr(item: &std::collections::HashMap<String, AttributeValue>, key: &str) -> Option<String> {
    item.get(key)?.as_s().ok().cloned()
}

fn bool_attr(item: &std::collections::HashMap<String, AttributeValue>, key: &str) -> Option<bool> {
    item.get(key)?.as_bool().ok().copied()
}

fn num_attr(item: &std::collections::HashMap<String, AttributeValue>, key: &str) -> Option<i64> {
    item.get(key)?.as_n().ok()?.parse().ok()
}

pub fn required_env(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("missing env {name}"))
}

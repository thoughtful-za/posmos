#![allow(dead_code)]

use std::sync::Arc;

use aws_sdk_dynamodb::types::AttributeValue;
use posmos_api::aws::{
    AwsAtomicStore, AwsConfigStore, AwsDeliveryStore, AwsLimitStore, AwsScanStore,
    AwsSettlementStore,
};
use posmos_api::dynamo_local::{create_tables, local_client, table_name};
use posmos_api::handler::{ApiRequest, ApiResponse, ApiState};
use posmos_api::memory::MemoryBackend;
use posmos_api::models::{CallbackMessage, DeliveryRecord, ScanRecord, SettlementRow};
use posmos_api::schema::{
    CHECK_LIMITS_TABLE, CONFIG_TABLE, DELIVERIES_TABLE, SCANS_TABLE, SETTLEMENT_TABLE,
};
use posmos_api::settlement::{complete_day, ingest_rows, reconcile_scan};
use posmos_api::store::{DeliveryStore, ScanStore, SettlementStore};

pub enum World {
    Memory(Arc<MemoryBackend>),
    Dynamo(DynamoWorld),
}

pub struct DynamoWorld {
    pub client: aws_sdk_dynamodb::Client,
    pub prefix: String,
    pub config: Arc<AwsConfigStore>,
    pub scans: Arc<AwsScanStore>,
    pub deliveries: Arc<AwsDeliveryStore>,
    pub settlements: Arc<AwsSettlementStore>,
    pub atomic: Arc<FlakyAtomic>,
    pub limits: Arc<AwsLimitStore>,
    pub queue: Arc<MemoryBackend>,
    pub fail_commit: Arc<std::sync::atomic::AtomicU32>,
}

impl World {
    pub fn memory() -> Self {
        let mut backend = MemoryBackend::demo();
        backend.flags.max_receipt_age_hours = 24 * 365 * 40;
        Self::Memory(Arc::new(backend))
    }

    pub async fn dynamo() -> Self {
        let client = local_client().await;
        let prefix = format!("w{}", uuid::Uuid::new_v4().simple());
        let mut created = false;
        for _ in 0..8 {
            if create_tables(&client, &prefix).await.is_ok() {
                created = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        assert!(created, "create DynamoDB Local tables");
        seed_demo(&client, &prefix).await;
        let queue = Arc::new(MemoryBackend::demo());
        let fail_commit = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let inner_atomic = Arc::new(AwsAtomicStore::new(
            client.clone(),
            table_name(&prefix, SCANS_TABLE),
            table_name(&prefix, SETTLEMENT_TABLE),
            table_name(&prefix, DELIVERIES_TABLE),
        ));
        Self::Dynamo(DynamoWorld {
            config: Arc::new(AwsConfigStore::new(
                client.clone(),
                table_name(&prefix, CONFIG_TABLE),
            )),
            scans: Arc::new(AwsScanStore::new(
                client.clone(),
                table_name(&prefix, SCANS_TABLE),
            )),
            deliveries: Arc::new(AwsDeliveryStore::new(
                client.clone(),
                table_name(&prefix, DELIVERIES_TABLE),
            )),
            settlements: Arc::new(AwsSettlementStore::new(
                client.clone(),
                table_name(&prefix, SETTLEMENT_TABLE),
            )),
            atomic: Arc::new(FlakyAtomic {
                inner: inner_atomic,
                fail_commit: fail_commit.clone(),
            }),
            limits: Arc::new(AwsLimitStore::new(
                client.clone(),
                table_name(&prefix, CHECK_LIMITS_TABLE),
            )),
            queue,
            fail_commit,
            client,
            prefix,
        })
    }

    pub async fn insert_scan(&self, record: ScanRecord) {
        match self {
            Self::Memory(backend) => backend.insert_legacy_scan(record),
            Self::Dynamo(dynamo) => {
                dynamo.scans.put_if_absent(record).await.unwrap();
            }
        }
    }

    pub async fn stored_scan(&self, dedup_key: &str) -> ScanRecord {
        match self {
            Self::Memory(backend) => backend.stored_scan(dedup_key).expect("scan"),
            Self::Dynamo(dynamo) => dynamo.scans.get_by_dedup(dedup_key).await.unwrap(),
        }
    }

    pub async fn stored_scan_by_id(&self, payment_id: &str) -> ScanRecord {
        match self {
            Self::Memory(backend) => backend.stored_scan_by_id(payment_id).expect("scan"),
            Self::Dynamo(dynamo) => dynamo.scans.get_by_internal_id(payment_id).await.unwrap(),
        }
    }

    pub async fn callback_count(&self) -> usize {
        match self {
            Self::Memory(backend) => backend.callback_count(),
            Self::Dynamo(dynamo) => dynamo.queue.callback_count(),
        }
    }

    pub async fn callbacks(&self) -> Vec<CallbackMessage> {
        match self {
            Self::Memory(backend) => backend.callbacks(),
            Self::Dynamo(dynamo) => dynamo.queue.callbacks(),
        }
    }

    pub async fn scan_count(&self) -> usize {
        match self {
            Self::Memory(backend) => backend.scan_count(),
            Self::Dynamo(dynamo) => dynamo.scans.list_by_day("2026-11-05").await.unwrap().len(),
        }
    }

    pub async fn put_row(&self, row: SettlementRow) {
        match self {
            Self::Memory(backend) => {
                posmos_api::store::SettlementStore::put_if_absent(backend.as_ref(), row)
                    .await
                    .unwrap();
            }
            Self::Dynamo(dynamo) => {
                dynamo.settlements.put_if_absent(row).await.unwrap();
            }
        }
    }

    pub async fn ingest(&self, rows: Vec<SettlementRow>) {
        match self {
            Self::Memory(backend) => {
                ingest_rows(
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    rows,
                )
                .await
                .unwrap();
            }
            Self::Dynamo(dynamo) => {
                ingest_rows(
                    dynamo.scans.as_ref(),
                    dynamo.settlements.as_ref(),
                    dynamo.config.as_ref(),
                    dynamo.deliveries.as_ref(),
                    dynamo.queue.as_ref(),
                    dynamo.atomic.as_ref(),
                    rows,
                )
                .await
                .unwrap();
            }
        }
    }

    pub async fn complete_day(&self, day: &str, count: u32, total: i64) {
        match self {
            Self::Memory(backend) => {
                complete_day(
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    day,
                    count,
                    total,
                )
                .await
                .unwrap();
            }
            Self::Dynamo(dynamo) => {
                complete_day(
                    dynamo.scans.as_ref(),
                    dynamo.settlements.as_ref(),
                    dynamo.config.as_ref(),
                    dynamo.deliveries.as_ref(),
                    dynamo.queue.as_ref(),
                    dynamo.atomic.as_ref(),
                    day,
                    count,
                    total,
                )
                .await
                .unwrap();
            }
        }
    }

    pub async fn reconcile_scan(&self, scan: &ScanRecord) {
        match self {
            Self::Memory(backend) => {
                reconcile_scan(
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    scan,
                )
                .await
                .unwrap();
            }
            Self::Dynamo(dynamo) => {
                reconcile_scan(
                    dynamo.scans.as_ref(),
                    dynamo.settlements.as_ref(),
                    dynamo.config.as_ref(),
                    dynamo.deliveries.as_ref(),
                    dynamo.queue.as_ref(),
                    dynamo.atomic.as_ref(),
                    scan,
                )
                .await
                .unwrap();
            }
        }
    }

    pub async fn list_rows(&self, day: &str) -> Vec<posmos_api::models::SettlementRecord> {
        match self {
            Self::Memory(backend) => SettlementStore::list_by_day(backend.as_ref(), day)
                .await
                .unwrap(),
            Self::Dynamo(dynamo) => dynamo.settlements.list_by_day(day).await.unwrap(),
        }
    }

    pub async fn get_row(
        &self,
        source_row_id: &str,
    ) -> Result<posmos_api::models::SettlementRecord, posmos_api::store::StoreError> {
        match self {
            Self::Memory(backend) => backend.get_row(source_row_id).await,
            Self::Dynamo(dynamo) => dynamo.settlements.get_row(source_row_id).await,
        }
    }

    pub async fn delivery(
        &self,
        payment_id: &str,
        method_id: &str,
        status: &str,
    ) -> Option<DeliveryRecord> {
        match self {
            Self::Memory(backend) => backend.delivery(payment_id, method_id, status),
            Self::Dynamo(dynamo) => dynamo
                .deliveries
                .get(payment_id, method_id, status)
                .await
                .ok(),
        }
    }

    pub async fn save_delivery(&self, record: DeliveryRecord) {
        match self {
            Self::Memory(backend) => backend.save_delivery(record),
            Self::Dynamo(dynamo) => dynamo.deliveries.save(&record).await.unwrap(),
        }
    }

    pub async fn list_due(&self, now: i64) -> Vec<DeliveryRecord> {
        match self {
            Self::Memory(backend) => backend.list_due(now).await.unwrap(),
            Self::Dynamo(dynamo) => dynamo.deliveries.list_due(now).await.unwrap(),
        }
    }

    pub async fn settle_review(
        &self,
        payment_id: &str,
        confirm: bool,
        row_id: Option<&str>,
    ) -> Result<(), posmos_api::store::StoreError> {
        match self {
            Self::Memory(backend) => {
                posmos_api::settlement::settle_review(
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    backend.as_ref(),
                    payment_id,
                    confirm,
                    row_id,
                )
                .await
            }
            Self::Dynamo(dynamo) => {
                posmos_api::settlement::settle_review(
                    dynamo.scans.as_ref(),
                    dynamo.settlements.as_ref(),
                    dynamo.config.as_ref(),
                    dynamo.deliveries.as_ref(),
                    dynamo.queue.as_ref(),
                    dynamo.atomic.as_ref(),
                    payment_id,
                    confirm,
                    row_id,
                )
                .await
            }
        }
    }

    pub async fn add_method(&self, method_id: &str, statuses: &[&str]) {
        match self {
            Self::Memory(backend) => {
                backend
                    .extra_methods
                    .lock()
                    .unwrap()
                    .entry("vendor-demo-a".into())
                    .or_default()
                    .push(posmos_api::models::DeliveryMethod {
                        method_id: method_id.into(),
                        kind: posmos_api::models::MethodKind::Webhook,
                        enabled: true,
                        webhook_url: "https://callbacks.example.invalid/other".into(),
                        webhook_secret: "demo-callback-secret-not-for-prod".into(),
                        statuses: statuses
                            .iter()
                            .filter_map(|s| posmos_api::models::PaymentStatus::parse(s))
                            .collect(),
                    });
            }
            Self::Dynamo(dynamo) => {
                let table = table_name(&dynamo.prefix, CONFIG_TABLE);
                dynamo
                    .client
                    .put_item()
                    .table_name(table)
                    .item("pk", AttributeValue::S("VENDOR#vendor-demo-a".into()))
                    .item("sk", AttributeValue::S(format!("METHOD#{method_id}")))
                    .item("method_id", AttributeValue::S(method_id.into()))
                    .item("type", AttributeValue::S("webhook".into()))
                    .item("enabled", AttributeValue::Bool(true))
                    .item(
                        "webhook_url",
                        AttributeValue::S("https://callbacks.example.invalid/other".into()),
                    )
                    .item(
                        "webhook_secret",
                        AttributeValue::S("demo-callback-secret-not-for-prod".into()),
                    )
                    .item(
                        "statuses",
                        AttributeValue::L(
                            statuses
                                .iter()
                                .map(|s| AttributeValue::S((*s).into()))
                                .collect(),
                        ),
                    )
                    .send()
                    .await
                    .unwrap();
            }
        }
    }

    pub async fn list_deliveries(&self, payment_id: &str) -> Vec<DeliveryRecord> {
        match self {
            Self::Memory(backend) => backend.list_for_scan(payment_id).await.unwrap(),
            Self::Dynamo(dynamo) => dynamo.deliveries.list_for_scan(payment_id).await.unwrap(),
        }
    }

    pub async fn fail_next_commits(&self, count: u32) {
        match self {
            Self::Memory(backend) => {
                *backend.fail_commit.lock().unwrap() = count;
            }
            Self::Dynamo(dynamo) => {
                dynamo
                    .fail_commit
                    .store(count, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    pub async fn handle(&self, req: ApiRequest) -> ApiResponse {
        match self {
            Self::Memory(backend) => api_for_memory(backend.clone()).handle(req).await,
            Self::Dynamo(dynamo) => dynamo.api().handle(req).await,
        }
    }
}

impl DynamoWorld {
    #[allow(clippy::type_complexity)]
    pub fn api(
        &self,
    ) -> ApiState<
        AwsConfigStore,
        AwsScanStore,
        MemoryBackend,
        MemoryBackend,
        MemoryBackend,
        AwsDeliveryStore,
        AwsLimitStore,
        AwsSettlementStore,
        FlakyAtomic,
    > {
        ApiState {
            config: self.config.clone(),
            scans: self.scans.clone(),
            faults: self.queue.clone(),
            media: self.queue.clone(),
            queue: self.queue.clone(),
            deliveries: self.deliveries.clone(),
            limits: self.limits.clone(),
            settlements: self.settlements.clone(),
            atomic: self.atomic.clone(),
            origin_verify_secret: None,
        }
    }
}

#[allow(clippy::type_complexity)]
fn api_for_memory(
    backend: Arc<MemoryBackend>,
) -> ApiState<
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
    MemoryBackend,
> {
    ApiState {
        config: backend.clone(),
        scans: backend.clone(),
        faults: backend.clone(),
        media: backend.clone(),
        queue: backend.clone(),
        deliveries: backend.clone(),
        limits: backend.clone(),
        settlements: backend.clone(),
        atomic: backend,
        origin_verify_secret: None,
    }
}

async fn seed_demo(client: &aws_sdk_dynamodb::Client, prefix: &str) {
    let table = table_name(prefix, CONFIG_TABLE);
    let flags = posmos_api::models::RuntimeFlags::defaults_for_tests();
    client
        .put_item()
        .table_name(&table)
        .item("pk", AttributeValue::S("GLOBAL".into()))
        .item("sk", AttributeValue::S("FLAGS".into()))
        .item("video_upload_enabled", AttributeValue::Bool(true))
        .item("fault_report_enabled", AttributeValue::Bool(true))
        .item(
            "max_receipt_age_hours",
            AttributeValue::N((24 * 365 * 40).to_string()),
        )
        .item(
            "video_max_bytes",
            AttributeValue::N(flags.video_max_bytes.to_string()),
        )
        .item(
            "photo_max_bytes",
            AttributeValue::N(flags.photo_max_bytes.to_string()),
        )
        .item("allow_unknown_terminals", AttributeValue::Bool(false))
        .send()
        .await
        .unwrap();
    client
        .put_item()
        .table_name(&table)
        .item("pk", AttributeValue::S("AUTH".into()))
        .item("sk", AttributeValue::S("CLIENT".into()))
        .item(
            "token_sha256",
            AttributeValue::S(posmos_api::auth::sha256_hex("demo-client-token")),
        )
        .item(
            "hmac_secret",
            AttributeValue::S("demo-hmac-secret-not-for-prod".into()),
        )
        .item("enabled", AttributeValue::Bool(true))
        .send()
        .await
        .unwrap();
    client
        .put_item()
        .table_name(&table)
        .item("pk", AttributeValue::S("AUTH".into()))
        .item("sk", AttributeValue::S("CHECK".into()))
        .item(
            "check_ip_hmac_secret",
            AttributeValue::S("demo-check-ip-secret-not-for-prod".into()),
        )
        .send()
        .await
        .unwrap();
    client
        .put_item()
        .table_name(&table)
        .item("pk", AttributeValue::S("VENDOR#vendor-demo-a".into()))
        .item("sk", AttributeValue::S("META".into()))
        .item("vendor_id", AttributeValue::S("vendor-demo-a".into()))
        .item("display_name", AttributeValue::S("Demo Vendor A".into()))
        .item("enabled", AttributeValue::Bool(true))
        .item(
            "callback_url",
            AttributeValue::S("https://callbacks.example.invalid/posmos".into()),
        )
        .item(
            "callback_secret",
            AttributeValue::S("demo-callback-secret-not-for-prod".into()),
        )
        .send()
        .await
        .unwrap();
    client
        .put_item()
        .table_name(&table)
        .item("pk", AttributeValue::S("TERMINAL#TERM-DEMO-001".into()))
        .item("sk", AttributeValue::S("META".into()))
        .item("enabled", AttributeValue::Bool(true))
        .item("vendor_id", AttributeValue::S("vendor-demo-a".into()))
        .item("currency", AttributeValue::S("XXX".into()))
        .send()
        .await
        .unwrap();
}

pub async fn both_backends() -> Vec<World> {
    vec![World::memory(), World::dynamo().await]
}

pub struct FlakyAtomic {
    inner: Arc<AwsAtomicStore>,
    fail_commit: Arc<std::sync::atomic::AtomicU32>,
}

#[async_trait::async_trait]
impl posmos_api::store::AtomicStore for FlakyAtomic {
    async fn create_scan_with_deliveries(
        &self,
        record: ScanRecord,
        deliveries: &[DeliveryRecord],
    ) -> Result<posmos_api::store::ScanInsert, posmos_api::store::StoreError> {
        self.inner
            .create_scan_with_deliveries(record, deliveries)
            .await
    }

    async fn commit_payment(
        &self,
        expected_seq: u64,
        next: &ScanRecord,
        claim_row_id: Option<&str>,
        deliveries: &[DeliveryRecord],
    ) -> Result<(), posmos_api::store::StoreError> {
        let left = self.fail_commit.load(std::sync::atomic::Ordering::SeqCst);
        if left > 0 {
            self.fail_commit
                .store(left - 1, std::sync::atomic::Ordering::SeqCst);
            return Err(posmos_api::store::StoreError::Retryable);
        }
        self.inner
            .commit_payment(expected_seq, next, claim_row_id, deliveries)
            .await
    }
}

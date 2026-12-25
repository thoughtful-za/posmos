use async_trait::async_trait;

use crate::models::{
    AllowListSnapshot, AuthMaterial, CallbackMessage, CheckLimitRecord, DeliveryMethod,
    DeliveryRecord, MismatchRecord, PresignedPut, RuntimeFlags, ScanRecord, SettlementDay,
    SettlementRecord, SettlementRow, TerminalRecord, VendorKey, VendorRecord,
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
    #[error("conflict")]
    Conflict,
    #[error("backend error")]
    Backend,
    #[error("retryable")]
    Retryable,
}

#[async_trait]
pub trait ConfigStore: Send + Sync {
    async fn flags(&self) -> Result<RuntimeFlags, StoreError>;
    async fn auth_material(&self) -> Result<AuthMaterial, StoreError>;
    async fn clients(&self) -> Result<Vec<crate::models::ClientRecord>, StoreError>;
    async fn terminal(&self, terminal_id: &str) -> Result<TerminalRecord, StoreError>;
    async fn vendor(&self, vendor_id: &str) -> Result<VendorRecord, StoreError>;
    async fn vendor_keys(&self, vendor_id: &str) -> Result<Vec<VendorKey>, StoreError>;
    async fn methods(&self, vendor_id: &str) -> Result<Vec<DeliveryMethod>, StoreError>;
    async fn allow_list_snapshot(&self) -> Result<AllowListSnapshot, StoreError>;
    async fn save_allow_list_snapshot(
        &self,
        snapshot: &AllowListSnapshot,
    ) -> Result<(), StoreError>;
}

#[async_trait]
pub trait ScanStore: Send + Sync {
    /// Insert if `dedup_key` is new. Returns the existing record on conflict.
    async fn put_if_absent(&self, record: ScanRecord) -> Result<ScanInsert, StoreError>;
    async fn get_by_dedup(&self, dedup_key: &str) -> Result<ScanRecord, StoreError>;
    async fn get_by_internal_id(&self, internal_id: &str) -> Result<ScanRecord, StoreError>;
    async fn promote_rejected(&self, record: ScanRecord) -> Result<ScanRecord, StoreError>;
    async fn list_by_terminal_rrn(
        &self,
        terminal_id: &str,
        rrn: &str,
    ) -> Result<Vec<ScanRecord>, StoreError>;
    async fn confirm_loaded(
        &self,
        dedup_key: &str,
        confirmed_at: &str,
    ) -> Result<ScanRecord, StoreError>;
    async fn list_by_day(&self, day: &str) -> Result<Vec<ScanRecord>, StoreError>;
    async fn list_by_uti(&self, uti: &str) -> Result<Vec<ScanRecord>, StoreError>;
    async fn list_reviews(&self) -> Result<Vec<ScanRecord>, StoreError>;
    /// Update settlement fields only. `expected_seq` is the stored sequence
    /// before this write. Confirmed payments never move backwards.
    async fn save_scan(&self, record: &ScanRecord, expected_seq: u64) -> Result<(), StoreError>;
}

#[async_trait]
pub trait AtomicStore: Send + Sync {
    async fn create_scan_with_deliveries(
        &self,
        record: ScanRecord,
        deliveries: &[DeliveryRecord],
    ) -> Result<ScanInsert, StoreError>;
    async fn commit_payment(
        &self,
        expected_seq: u64,
        next: &ScanRecord,
        claim_row_id: Option<&str>,
        deliveries: &[DeliveryRecord],
    ) -> Result<(), StoreError>;
}

#[async_trait]
pub trait SettlementStore: Send + Sync {
    async fn put_if_absent(&self, row: SettlementRow) -> Result<SettlementInsert, StoreError>;
    async fn list_by_terminal_rrn(
        &self,
        terminal_id: &str,
        rrn: &str,
    ) -> Result<Vec<SettlementRecord>, StoreError>;
    async fn mark_matched(&self, source_row_id: &str, internal_id: &str) -> Result<(), StoreError>;
    async fn mark_mismatch(
        &self,
        source_row_id: &str,
        internal_id: &str,
        reason: &str,
    ) -> Result<(), StoreError>;
    async fn record_mismatch(&self, mismatch: MismatchRecord) -> Result<(), StoreError>;
    async fn list_by_day(&self, day: &str) -> Result<Vec<SettlementRecord>, StoreError>;
    async fn get_row(&self, source_row_id: &str) -> Result<SettlementRecord, StoreError>;
    async fn claim_row(&self, source_row_id: &str, internal_id: &str) -> Result<bool, StoreError>;
    async fn get_day(&self, day: &str) -> Result<Option<SettlementDay>, StoreError>;
    async fn save_day(&self, day: &SettlementDay) -> Result<(), StoreError>;
    async fn list_days(&self) -> Result<Vec<SettlementDay>, StoreError>;
}

#[derive(Debug, Clone)]
pub enum SettlementInsert {
    Created(SettlementRecord),
    Duplicate(SettlementRecord),
}

#[derive(Debug, Clone)]
pub enum ScanInsert {
    Created(ScanRecord),
    Duplicate(ScanRecord),
}

#[async_trait]
pub trait DeliveryStore: Send + Sync {
    async fn put_pending(&self, records: &[DeliveryRecord]) -> Result<(), StoreError>;
    async fn list_for_scan(&self, internal_id: &str) -> Result<Vec<DeliveryRecord>, StoreError>;
    async fn get(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
    ) -> Result<DeliveryRecord, StoreError>;
    async fn mark_queued(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
    ) -> Result<(), StoreError>;
    async fn save(&self, record: &DeliveryRecord) -> Result<(), StoreError>;
    async fn list_due(&self, now_unix: i64) -> Result<Vec<DeliveryRecord>, StoreError>;
    async fn claim_lease(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
        now_unix: i64,
        lease_until: i64,
    ) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait LimitStore: Send + Sync {
    async fn get(&self, client_key: &str) -> Result<Option<CheckLimitRecord>, StoreError>;
    async fn compare_and_swap(
        &self,
        client_key: &str,
        expected_version: Option<u64>,
        next: CheckLimitRecord,
        ttl_unix: i64,
    ) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait FaultStore: Send + Sync {
    async fn create_fault(
        &self,
        fault_id: &str,
        terminal_id: Option<&str>,
    ) -> Result<(), StoreError>;
}

#[async_trait]
pub trait MediaStore: Send + Sync {
    async fn presign_put(
        &self,
        object_key: &str,
        content_type: &str,
        content_length: u64,
        max_bytes: u64,
    ) -> Result<PresignedPut, StoreError>;
}

#[async_trait]
pub trait CallbackQueue: Send + Sync {
    async fn enqueue(&self, message: &CallbackMessage) -> Result<(), StoreError>;
}

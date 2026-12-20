use async_trait::async_trait;

use crate::models::{
    AuthMaterial, CallbackMessage, PresignedPut, RuntimeFlags, ScanRecord, TerminalRecord,
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
    #[error("conflict")]
    Conflict,
    #[error("backend error")]
    Backend,
}

#[async_trait]
pub trait ConfigStore: Send + Sync {
    async fn flags(&self) -> Result<RuntimeFlags, StoreError>;
    async fn auth_material(&self) -> Result<AuthMaterial, StoreError>;
    async fn terminal(&self, terminal_id: &str) -> Result<TerminalRecord, StoreError>;
}

#[async_trait]
pub trait ScanStore: Send + Sync {
    /// Insert if `dedup_key` is new. Returns the existing record on conflict.
    async fn put_if_absent(&self, record: ScanRecord) -> Result<ScanInsert, StoreError>;
}

#[derive(Debug, Clone)]
pub enum ScanInsert {
    Created(ScanRecord),
    Duplicate(ScanRecord),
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

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::models::{
    AuthMaterial, CallbackMessage, PresignedPut, RuntimeFlags, ScanRecord, TerminalRecord,
};
use crate::store::{
    CallbackQueue, ConfigStore, FaultStore, MediaStore, ScanInsert, ScanStore, StoreError,
};

/// In-memory stores for unit tests. Never used in production.
pub struct MemoryBackend {
    pub flags: RuntimeFlags,
    pub auth: AuthMaterial,
    pub terminals: HashMap<String, TerminalRecord>,
    scans: Mutex<HashMap<String, ScanRecord>>,
    faults: Mutex<Vec<String>>,
    callbacks: Mutex<Vec<CallbackMessage>>,
}

impl MemoryBackend {
    pub fn demo() -> Self {
        let mut terminals = HashMap::new();
        terminals.insert(
            "TERM-DEMO-001".to_string(),
            TerminalRecord {
                terminal_id: "TERM-DEMO-001".to_string(),
                enabled: true,
                webhook_url: "https://callbacks.example.invalid/posmos".to_string(),
                webhook_secret: "demo-webhook-secret-not-for-prod".to_string(),
                currency: "XXX".to_string(),
            },
        );
        Self {
            flags: RuntimeFlags {
                video_upload_enabled: true,
                fault_report_enabled: true,
                max_receipt_age_hours: 24,
                video_max_bytes: 25 * 1024 * 1024,
                photo_max_bytes: 8 * 1024 * 1024,
                allow_unknown_terminals: false,
            },
            auth: AuthMaterial {
                token_sha256_hex: crate::auth::sha256_hex("demo-client-token"),
                hmac_secret: "demo-hmac-secret-not-for-prod".to_string(),
            },
            terminals,
            scans: Mutex::new(HashMap::new()),
            faults: Mutex::new(Vec::new()),
            callbacks: Mutex::new(Vec::new()),
        }
    }

    /// Test helper: fetch a stored scan by dedup key.
    pub fn stored_scan(&self, dedup_key: &str) -> Option<ScanRecord> {
        self.scans.lock().ok()?.get(dedup_key).cloned()
    }

    pub fn callback_count(&self) -> usize {
        self.callbacks.lock().map(|g| g.len()).unwrap_or(0)
    }
}

#[async_trait]
impl ConfigStore for MemoryBackend {
    async fn flags(&self) -> Result<RuntimeFlags, StoreError> {
        Ok(self.flags.clone())
    }
    async fn auth_material(&self) -> Result<AuthMaterial, StoreError> {
        Ok(self.auth.clone())
    }
    async fn terminal(&self, terminal_id: &str) -> Result<TerminalRecord, StoreError> {
        self.terminals
            .get(terminal_id)
            .cloned()
            .ok_or(StoreError::NotFound)
    }
}

#[async_trait]
impl ScanStore for MemoryBackend {
    async fn put_if_absent(&self, record: ScanRecord) -> Result<ScanInsert, StoreError> {
        let mut scans = self.scans.lock().map_err(|_| StoreError::Backend)?;
        if let Some(existing) = scans.get(&record.dedup_key) {
            return Ok(ScanInsert::Duplicate(existing.clone()));
        }
        scans.insert(record.dedup_key.clone(), record.clone());
        Ok(ScanInsert::Created(record))
    }
}

#[async_trait]
impl FaultStore for MemoryBackend {
    async fn create_fault(
        &self,
        fault_id: &str,
        _terminal_id: Option<&str>,
    ) -> Result<(), StoreError> {
        self.faults
            .lock()
            .map_err(|_| StoreError::Backend)?
            .push(fault_id.to_string());
        Ok(())
    }
}

#[async_trait]
impl MediaStore for MemoryBackend {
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
        Ok(PresignedPut {
            url: format!("https://media.example.invalid/{object_key}"),
            method: "PUT".to_string(),
            content_type: content_type.to_string(),
            content_length,
            max_bytes,
            object_key: object_key.to_string(),
        })
    }
}

#[async_trait]
impl CallbackQueue for MemoryBackend {
    async fn enqueue(&self, message: &CallbackMessage) -> Result<(), StoreError> {
        self.callbacks
            .lock()
            .map_err(|_| StoreError::Backend)?
            .push(message.clone());
        Ok(())
    }
}

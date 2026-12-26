use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::models::{
    AllowListSnapshot, AuthMaterial, CallbackMessage, CheckLimitRecord, CheckStatus, ClientMode,
    ClientRecord, DeliveryMethod, DeliveryRecord, MethodKind, MismatchRecord, PaymentStatus,
    PresignedPut, RuntimeFlags, ScanRecord, SettlementRecord, SettlementRow, TerminalRecord,
    VendorKey, VendorRecord,
};
use crate::store::{
    AtomicStore, CallbackQueue, ConfigStore, DeliveryStore, FaultStore, LimitStore, MediaStore,
    ScanInsert, ScanStore, SettlementInsert, SettlementStore, StoreError,
};

/// In-memory stores for unit tests. Never used in production.
pub struct MemoryBackend {
    pub flags: RuntimeFlags,
    pub auth: AuthMaterial,
    pub clients: Vec<ClientRecord>,
    pub terminals: HashMap<String, TerminalRecord>,
    pub vendors: Mutex<HashMap<String, VendorRecord>>,
    pub vendor_keys: HashMap<String, Vec<VendorKey>>,
    pub extra_methods: Mutex<HashMap<String, Vec<DeliveryMethod>>>,
    pub allow_list: Mutex<AllowListSnapshot>,
    scans: Mutex<HashMap<String, ScanRecord>>,
    deliveries: Mutex<HashMap<String, DeliveryRecord>>,
    settlements: Mutex<HashMap<String, SettlementRecord>>,
    days: Mutex<HashMap<String, crate::models::SettlementDay>>,
    mismatches: Mutex<Vec<MismatchRecord>>,
    limits: Mutex<HashMap<String, CheckLimitRecord>>,
    faults: Mutex<Vec<String>>,
    callbacks: Mutex<Vec<CallbackMessage>>,
    pub fail_enqueue: Mutex<bool>,
    pub fail_limits: Mutex<bool>,
    pub fail_commit: Mutex<u32>,
}

impl MemoryBackend {
    pub fn demo() -> Self {
        let mut terminals = HashMap::new();
        terminals.insert(
            "TERM-DEMO-001".to_string(),
            TerminalRecord {
                terminal_id: "TERM-DEMO-001".to_string(),
                enabled: true,
                vendor_id: Some("vendor-demo-a".to_string()),
                currency: "XXX".to_string(),
                terminal_user: None,
            },
        );
        let mut vendors = HashMap::new();
        vendors.insert(
            "vendor-demo-a".to_string(),
            VendorRecord {
                vendor_id: "vendor-demo-a".to_string(),
                display_name: "Demo Vendor A".to_string(),
                enabled: true,
                max_receipt_age_hours: None,
                receipt_age_until_end_of_day: false,
                callback_url: Some("https://callbacks.example.invalid/posmos".to_string()),
                callback_secret: Some("demo-callback-secret-not-for-prod".to_string()),
                callback_statuses: Vec::new(),
            },
        );
        let token_sha = crate::auth::sha256_hex("demo-client-token");
        Self {
            flags: RuntimeFlags::defaults_for_tests(),
            auth: AuthMaterial {
                token_sha256_hex: token_sha.clone(),
                hmac_secret: "demo-hmac-secret-not-for-prod".to_string(),
                check_ip_hmac_secret: "demo-check-ip-secret-not-for-prod".to_string(),
            },
            clients: vec![ClientRecord {
                client_id: "legacy".to_string(),
                token_sha256_hex: token_sha,
                hmac_secret: "demo-hmac-secret-not-for-prod".to_string(),
                enabled: true,
                mode: ClientMode::Open,
                vendor_id: None,
                legacy: true,
            }],
            terminals,
            vendors: Mutex::new(vendors),
            vendor_keys: HashMap::new(),
            extra_methods: Mutex::new(HashMap::new()),
            allow_list: Mutex::new(AllowListSnapshot::default()),
            scans: Mutex::new(HashMap::new()),
            deliveries: Mutex::new(HashMap::new()),
            settlements: Mutex::new(HashMap::new()),
            days: Mutex::new(HashMap::new()),
            mismatches: Mutex::new(Vec::new()),
            limits: Mutex::new(HashMap::new()),
            faults: Mutex::new(Vec::new()),
            callbacks: Mutex::new(Vec::new()),
            fail_enqueue: Mutex::new(false),
            fail_limits: Mutex::new(false),
            fail_commit: Mutex::new(0),
        }
    }

    pub fn stored_scan(&self, dedup_key: &str) -> Option<ScanRecord> {
        self.scans.lock().ok()?.get(dedup_key).cloned()
    }

    pub fn stored_scan_by_id(&self, payment_id: &str) -> Option<ScanRecord> {
        self.scans
            .lock()
            .ok()?
            .values()
            .find(|s| s.internal_id == payment_id)
            .cloned()
    }

    pub fn insert_legacy_scan(&self, record: ScanRecord) {
        if let Ok(mut scans) = self.scans.lock() {
            scans.insert(record.dedup_key.clone(), record);
        }
    }

    pub fn callback_count(&self) -> usize {
        self.callbacks.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn callbacks(&self) -> Vec<CallbackMessage> {
        self.callbacks.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn delivery(
        &self,
        payment_id: &str,
        method_id: &str,
        status: &str,
    ) -> Option<DeliveryRecord> {
        self.deliveries
            .lock()
            .ok()?
            .get(&delivery_key(payment_id, method_id, status))
            .cloned()
    }

    pub fn save_delivery(&self, record: DeliveryRecord) {
        if let Ok(mut map) = self.deliveries.lock() {
            map.insert(
                delivery_key(&record.internal_id, &record.method_id, &record.status),
                record,
            );
        }
    }

    pub fn mismatches(&self) -> Vec<MismatchRecord> {
        self.mismatches
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn scan_count(&self) -> usize {
        self.scans.lock().map(|g| g.len()).unwrap_or(0)
    }
}

fn delivery_key(payment_id: &str, method_id: &str, status: &str) -> String {
    format!("{payment_id}#{method_id}#{status}")
}

#[async_trait]
impl ConfigStore for MemoryBackend {
    async fn flags(&self) -> Result<RuntimeFlags, StoreError> {
        Ok(self.flags.clone())
    }
    async fn auth_material(&self) -> Result<AuthMaterial, StoreError> {
        Ok(self.auth.clone())
    }
    async fn clients(&self) -> Result<Vec<ClientRecord>, StoreError> {
        let mut out = self.clients.clone();
        for keys in self.vendor_keys.values() {
            for key in keys {
                out.push(ClientRecord {
                    client_id: format!("{}:{}", key.vendor_id, key.key_id),
                    token_sha256_hex: key.token_sha256_hex.clone(),
                    hmac_secret: key.hmac_secret.clone(),
                    enabled: key.enabled,
                    mode: ClientMode::Vendor,
                    vendor_id: Some(key.vendor_id.clone()),
                    legacy: false,
                });
            }
        }
        Ok(out)
    }
    async fn terminal(&self, terminal_id: &str) -> Result<TerminalRecord, StoreError> {
        self.terminals
            .get(terminal_id)
            .cloned()
            .ok_or(StoreError::NotFound)
    }
    async fn vendor(&self, vendor_id: &str) -> Result<VendorRecord, StoreError> {
        self.vendors
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(vendor_id)
            .cloned()
            .ok_or(StoreError::NotFound)
    }
    async fn vendor_keys(&self, vendor_id: &str) -> Result<Vec<VendorKey>, StoreError> {
        Ok(self.vendor_keys.get(vendor_id).cloned().unwrap_or_default())
    }
    async fn methods(&self, vendor_id: &str) -> Result<Vec<DeliveryMethod>, StoreError> {
        let mut methods = self
            .extra_methods
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(vendor_id)
            .cloned()
            .unwrap_or_default();
        let vendor = self
            .vendors
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(vendor_id)
            .cloned();
        if let Some(vendor) = vendor.as_ref() {
            if vendor.callback_config_ok() {
                if let (Some(url), Some(secret)) = (&vendor.callback_url, &vendor.callback_secret) {
                    methods.push(DeliveryMethod {
                        method_id: "callback".to_string(),
                        kind: MethodKind::Webhook,
                        enabled: true,
                        webhook_url: url.clone(),
                        webhook_secret: secret.clone(),
                        statuses: vendor.callback_statuses.clone(),
                    });
                }
            }
        }
        Ok(methods)
    }
    async fn allow_list_snapshot(&self) -> Result<AllowListSnapshot, StoreError> {
        self.allow_list
            .lock()
            .map(|g| g.clone())
            .map_err(|_| StoreError::Backend)
    }
    async fn save_allow_list_snapshot(
        &self,
        snapshot: &AllowListSnapshot,
    ) -> Result<(), StoreError> {
        *self.allow_list.lock().map_err(|_| StoreError::Backend)? = snapshot.clone();
        Ok(())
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

    async fn get_by_dedup(&self, dedup_key: &str) -> Result<ScanRecord, StoreError> {
        self.scans
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(dedup_key)
            .cloned()
            .ok_or(StoreError::NotFound)
    }

    async fn get_by_internal_id(&self, internal_id: &str) -> Result<ScanRecord, StoreError> {
        self.scans
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .find(|s| s.internal_id.eq_ignore_ascii_case(internal_id))
            .cloned()
            .ok_or(StoreError::NotFound)
    }

    async fn promote_rejected(&self, record: ScanRecord) -> Result<ScanRecord, StoreError> {
        let mut scans = self.scans.lock().map_err(|_| StoreError::Backend)?;
        let existing = scans.get(&record.dedup_key).ok_or(StoreError::NotFound)?;
        if existing.check_status != CheckStatus::Rejected {
            return Ok(existing.clone());
        }
        scans.insert(record.dedup_key.clone(), record.clone());
        Ok(record)
    }

    async fn list_by_terminal_rrn(
        &self,
        terminal_id: &str,
        rrn: &str,
    ) -> Result<Vec<ScanRecord>, StoreError> {
        Ok(self
            .scans
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|s| s.terminal_id == terminal_id && s.rrn == rrn)
            .cloned()
            .collect())
    }

    async fn list_by_day(&self, day: &str) -> Result<Vec<ScanRecord>, StoreError> {
        Ok(self
            .scans
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|s| s.receipt_day == day || s.date_time.starts_with(day))
            .cloned()
            .collect())
    }

    async fn list_by_uti(&self, uti: &str) -> Result<Vec<ScanRecord>, StoreError> {
        Ok(self
            .scans
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|s| s.uti.eq_ignore_ascii_case(uti))
            .cloned()
            .collect())
    }

    async fn list_reviews(&self) -> Result<Vec<ScanRecord>, StoreError> {
        Ok(self
            .scans
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|s| s.review)
            .cloned()
            .collect())
    }

    async fn save_scan(&self, record: &ScanRecord, expected_seq: u64) -> Result<(), StoreError> {
        let mut scans = self.scans.lock().map_err(|_| StoreError::Backend)?;
        let current = scans
            .get(&record.dedup_key)
            .cloned()
            .ok_or(StoreError::NotFound)?;
        if current.event_seq != expected_seq {
            return Err(StoreError::Conflict);
        }
        if current.check_status == CheckStatus::Confirmed
            && record.check_status != CheckStatus::Confirmed
        {
            return Err(StoreError::Conflict);
        }
        let mut next = record.clone();
        next.masked_pan_last4 = current.masked_pan_last4;
        next.tsn = current.tsn;
        next.video_object_key = current.video_object_key;
        if next.later_reading_json.is_none() {
            next.later_reading_json = current.later_reading_json;
        }
        if next.check_status == CheckStatus::Confirmed {
            next.failure_reason = None;
            next.settled_amount_cents = None;
            next.duplicate_of = None;
        }
        scans.insert(record.dedup_key.clone(), next);
        Ok(())
    }

    async fn confirm_loaded(
        &self,
        dedup_key: &str,
        confirmed_at: &str,
    ) -> Result<ScanRecord, StoreError> {
        let mut scans = self.scans.lock().map_err(|_| StoreError::Backend)?;
        let existing = scans.get_mut(dedup_key).ok_or(StoreError::NotFound)?;
        if existing.check_status == CheckStatus::Confirmed {
            return Ok(existing.clone());
        }
        if existing.check_status != CheckStatus::Loaded {
            return Err(StoreError::Conflict);
        }
        existing.check_status = CheckStatus::Confirmed;
        existing.confirmed_at = Some(confirmed_at.to_string());
        Ok(existing.clone())
    }
}

#[async_trait]
impl DeliveryStore for MemoryBackend {
    async fn put_pending(&self, records: &[DeliveryRecord]) -> Result<(), StoreError> {
        let mut map = self.deliveries.lock().map_err(|_| StoreError::Backend)?;
        for record in records {
            let key = delivery_key(&record.internal_id, &record.method_id, &record.status);
            map.entry(key).or_insert_with(|| record.clone());
        }
        Ok(())
    }

    async fn list_for_scan(&self, internal_id: &str) -> Result<Vec<DeliveryRecord>, StoreError> {
        Ok(self
            .deliveries
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|d| d.internal_id == internal_id)
            .cloned()
            .collect())
    }

    async fn get(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
    ) -> Result<DeliveryRecord, StoreError> {
        self.deliveries
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(&delivery_key(internal_id, method_id, status))
            .cloned()
            .ok_or(StoreError::NotFound)
    }

    async fn mark_queued(
        &self,
        internal_id: &str,
        method_id: &str,
        status: &str,
    ) -> Result<(), StoreError> {
        let mut map = self.deliveries.lock().map_err(|_| StoreError::Backend)?;
        if let Some(record) = map.get_mut(&delivery_key(internal_id, method_id, status)) {
            record.queued = true;
            record.queued_until =
                chrono::Utc::now().timestamp() + crate::models::DELIVERY_QUEUE_HOLD_SECS;
        }
        Ok(())
    }

    async fn list_due(&self, now_unix: i64) -> Result<Vec<DeliveryRecord>, StoreError> {
        Ok(self
            .deliveries
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|d| {
                d.state == crate::models::DeliveryState::Pending
                    && d.next_attempt_at <= now_unix
                    && d.lease_until <= now_unix
                    && !d.queue_hold_active(now_unix)
            })
            .cloned()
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
        let mut map = self.deliveries.lock().map_err(|_| StoreError::Backend)?;
        let Some(record) = map.get_mut(&delivery_key(internal_id, method_id, status)) else {
            return Ok(false);
        };
        if record.state != crate::models::DeliveryState::Pending || record.lease_until > now_unix {
            return Ok(false);
        }
        record.lease_until = lease_until;
        record.queued = false;
        record.queued_until = 0;
        Ok(true)
    }

    async fn save(&self, record: &DeliveryRecord) -> Result<(), StoreError> {
        self.deliveries
            .lock()
            .map_err(|_| StoreError::Backend)?
            .insert(
                delivery_key(&record.internal_id, &record.method_id, &record.status),
                record.clone(),
            );
        Ok(())
    }
}

#[async_trait]
impl SettlementStore for MemoryBackend {
    async fn put_if_absent(&self, row: SettlementRow) -> Result<SettlementInsert, StoreError> {
        let mut map = self.settlements.lock().map_err(|_| StoreError::Backend)?;
        if let Some(existing) = map.get(&row.source_row_id) {
            return Ok(SettlementInsert::Duplicate(existing.clone()));
        }
        let record = SettlementRecord {
            row: row.clone(),
            matched_internal_id: None,
            mismatch_reason: None,
        };
        map.insert(row.source_row_id, record.clone());
        Ok(SettlementInsert::Created(record))
    }

    async fn list_by_terminal_rrn(
        &self,
        terminal_id: &str,
        rrn: &str,
    ) -> Result<Vec<SettlementRecord>, StoreError> {
        Ok(self
            .settlements
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|r| r.row.terminal_id == terminal_id && r.row.rrn == rrn)
            .cloned()
            .collect())
    }

    async fn mark_matched(&self, source_row_id: &str, internal_id: &str) -> Result<(), StoreError> {
        if let Some(record) = self
            .settlements
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get_mut(source_row_id)
        {
            record.matched_internal_id = Some(internal_id.to_string());
        }
        Ok(())
    }

    async fn mark_mismatch(
        &self,
        source_row_id: &str,
        _internal_id: &str,
        reason: &str,
    ) -> Result<(), StoreError> {
        if let Some(record) = self
            .settlements
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get_mut(source_row_id)
        {
            record.mismatch_reason = Some(reason.to_string());
        }
        Ok(())
    }

    async fn record_mismatch(&self, mismatch: MismatchRecord) -> Result<(), StoreError> {
        self.mismatches
            .lock()
            .map_err(|_| StoreError::Backend)?
            .push(mismatch);
        Ok(())
    }

    async fn list_by_day(&self, day: &str) -> Result<Vec<SettlementRecord>, StoreError> {
        Ok(self
            .settlements
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .filter(|r| r.row.settlement_date == day)
            .cloned()
            .collect())
    }

    async fn get_row(&self, source_row_id: &str) -> Result<SettlementRecord, StoreError> {
        self.settlements
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(source_row_id)
            .cloned()
            .ok_or(StoreError::NotFound)
    }

    async fn claim_row(&self, source_row_id: &str, internal_id: &str) -> Result<bool, StoreError> {
        let mut map = self.settlements.lock().map_err(|_| StoreError::Backend)?;
        let Some(record) = map.get_mut(source_row_id) else {
            return Ok(false);
        };
        match &record.matched_internal_id {
            Some(owner) if owner != internal_id => Ok(false),
            _ => {
                record.matched_internal_id = Some(internal_id.to_string());
                Ok(true)
            }
        }
    }

    async fn get_day(&self, day: &str) -> Result<Option<crate::models::SettlementDay>, StoreError> {
        Ok(self
            .days
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(day)
            .cloned())
    }

    async fn save_day(&self, day: &crate::models::SettlementDay) -> Result<(), StoreError> {
        self.days
            .lock()
            .map_err(|_| StoreError::Backend)?
            .insert(day.day.clone(), day.clone());
        Ok(())
    }

    async fn list_days(&self) -> Result<Vec<crate::models::SettlementDay>, StoreError> {
        Ok(self
            .days
            .lock()
            .map_err(|_| StoreError::Backend)?
            .values()
            .cloned()
            .collect())
    }
}

#[async_trait]
impl LimitStore for MemoryBackend {
    async fn get(&self, client_key: &str) -> Result<Option<CheckLimitRecord>, StoreError> {
        if *self.fail_limits.lock().map_err(|_| StoreError::Backend)? {
            return Err(StoreError::Backend);
        }
        Ok(self
            .limits
            .lock()
            .map_err(|_| StoreError::Backend)?
            .get(client_key)
            .cloned())
    }

    async fn compare_and_swap(
        &self,
        client_key: &str,
        expected_version: Option<u64>,
        next: CheckLimitRecord,
        _ttl_unix: i64,
    ) -> Result<bool, StoreError> {
        if *self.fail_limits.lock().map_err(|_| StoreError::Backend)? {
            return Err(StoreError::Backend);
        }
        let mut map = self.limits.lock().map_err(|_| StoreError::Backend)?;
        match (map.get(client_key), expected_version) {
            (None, None) => {
                map.insert(client_key.to_string(), next);
                Ok(true)
            }
            (Some(current), Some(version)) if current.version == version => {
                map.insert(client_key.to_string(), next);
                Ok(true)
            }
            _ => Ok(false),
        }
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
impl AtomicStore for MemoryBackend {
    async fn create_scan_with_deliveries(
        &self,
        record: ScanRecord,
        deliveries: &[DeliveryRecord],
    ) -> Result<ScanInsert, StoreError> {
        match ScanStore::put_if_absent(self, record).await? {
            ScanInsert::Duplicate(existing) => Ok(ScanInsert::Duplicate(existing)),
            ScanInsert::Created(created) => {
                DeliveryStore::put_pending(self, deliveries).await?;
                Ok(ScanInsert::Created(created))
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
        {
            let mut left = self.fail_commit.lock().map_err(|_| StoreError::Backend)?;
            if *left > 0 {
                *left -= 1;
                return Err(StoreError::Retryable);
            }
        }
        let items = 1 + usize::from(claim_row_id.is_some()) + deliveries.len();
        if items > crate::models::DYNAMO_TRANSACT_LIMIT {
            return Err(StoreError::Backend);
        }
        if let Some(row_id) = claim_row_id {
            if SettlementStore::get_row(self, row_id).await.is_err() {
                return Err(StoreError::Conflict);
            }
            if !SettlementStore::claim_row(self, row_id, &next.internal_id).await? {
                return Err(StoreError::Conflict);
            }
        }
        ScanStore::save_scan(self, next, expected_seq).await?;
        DeliveryStore::put_pending(self, deliveries).await?;
        Ok(())
    }
}

#[async_trait]
impl CallbackQueue for MemoryBackend {
    async fn enqueue(&self, message: &CallbackMessage) -> Result<(), StoreError> {
        if *self.fail_enqueue.lock().map_err(|_| StoreError::Backend)? {
            return Err(StoreError::Backend);
        }
        self.callbacks
            .lock()
            .map_err(|_| StoreError::Backend)?
            .push(message.clone());
        Ok(())
    }
}

#[allow(dead_code)]
fn _keep_payment_status(_: PaymentStatus) {}

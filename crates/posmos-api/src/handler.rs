use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;

use chrono::{FixedOffset, NaiveDateTime, TimeZone, Utc};
use posmos_core::{validate_receipt, ParsedReceipt};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::allowlist::{ip_allowed, snapshot_fresh};
use crate::auth::{verify_client_request, AuthFailure};
use crate::ip::{check_client_ip, keyed_client_hash};
use crate::models::{
    amount_from_cents, public_vendor_label, summarise_delivery, CallbackMessage, CheckResponse,
    CheckStatus, ClientConfigResponse, ClientMode, ClientRecord, DeliveryRecord, DeliveryState,
    ErrorBody, FaultRequest, FaultResponse, ScanOutcome, ScanRequest, ScanResponse, TerminalRecord,
    VendorRecord, MAX_BODY_BYTES, PHOTO_CONTENT_TYPE, VIDEO_CONTENT_TYPE,
};
use crate::sanitize::{looks_like_terminal_id, reject_if_pan_present};
use crate::settlement::reconcile_scan;
use crate::store::{
    AtomicStore, CallbackQueue, ConfigStore, DeliveryStore, FaultStore, LimitStore, MediaStore,
    ScanInsert, ScanStore, SettlementStore, StoreError,
};

const UNKNOWN_TERMINAL_CURRENCY: &str = "ZAR";
const SAST_OFFSET_SECS: i32 = 2 * 3600;

pub struct ApiState<C, S, F, M, Q, D, L, T, A> {
    pub config: Arc<C>,
    pub scans: Arc<S>,
    pub faults: Arc<F>,
    pub media: Arc<M>,
    pub queue: Arc<Q>,
    pub deliveries: Arc<D>,
    pub limits: Arc<L>,
    pub settlements: Arc<T>,
    pub atomic: Arc<A>,
    /// Optional CloudFront origin-verify secret. Blank or unset disables
    /// trusting `CloudFront-Viewer-Address`.
    pub origin_verify_secret: Option<String>,
}

pub struct ApiRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub now_unix: i64,
    /// API Gateway `sourceIp`. `/check` uses `CloudFront-Viewer-Address` only
    /// after origin verify succeeds, and never trusts `X-Forwarded-For`.
    pub source_ip: Option<String>,
}

pub struct ApiResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: Vec<(String, String)>,
}

impl<C, S, F, M, Q, D, L, T, A> ApiState<C, S, F, M, Q, D, L, T, A>
where
    C: ConfigStore,
    S: ScanStore,
    F: FaultStore,
    M: MediaStore,
    Q: CallbackQueue,
    D: DeliveryStore,
    L: LimitStore,
    T: SettlementStore,
    A: AtomicStore,
{
    pub async fn handle(&self, req: ApiRequest) -> ApiResponse {
        if req.body.len() > MAX_BODY_BYTES {
            return json_error(413, "payload_too_large");
        }

        let path = normalize_path(&req.path);
        if req.method == "GET" && path == "/v1/health" {
            return json(200, &serde_json::json!({"ok": true}));
        }

        if req.method == "GET" {
            if let Some(id) = path.strip_prefix("/check/") {
                return self.get_check(&req, id).await;
            }
            if path == "/check" {
                return check_not_found();
            }
        }

        let client = match self.authenticate(&req, &path).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };

        match (req.method.as_str(), path.as_str()) {
            ("GET", "/v1/config") => self.get_config().await,
            ("POST", "/v1/scans") => self.post_scan(&req.body, &client, req.now_unix).await,
            ("POST", "/v1/faults") => self.post_fault(&req.body, &client).await,
            _ => json_error(404, "not_found"),
        }
    }

    async fn authenticate(
        &self,
        req: &ApiRequest,
        path: &str,
    ) -> Result<ClientRecord, ApiResponse> {
        let clients = self
            .config
            .clients()
            .await
            .map_err(|_| json_error(503, "unavailable"))?;
        let header = |name: &str| {
            req.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        match verify_client_request(
            &clients,
            &req.method,
            path,
            &req.body,
            crate::auth::SignedHeaders {
                authorization: header("authorization"),
                timestamp: header("x-posmos-timestamp"),
                signature: header("x-posmos-signature"),
            },
            req.now_unix,
        ) {
            Ok(client) => {
                if client.mode == ClientMode::Vendor {
                    let Some(vendor_id) = client.vendor_id.as_deref() else {
                        return Err(json_error(401, "unauthorized"));
                    };
                    match self.config.vendor(vendor_id).await {
                        Ok(vendor) if vendor.enabled => Ok(client),
                        _ => Err(json_error(401, "unauthorized")),
                    }
                } else {
                    Ok(client)
                }
            }
            Err(AuthFailure::Stale) => Err(json_error(401, "stale_request")),
            Err(_) => Err(json_error(401, "unauthorized")),
        }
    }

    async fn get_config(&self) -> ApiResponse {
        match self.config.flags().await {
            Ok(flags) => json(
                200,
                &ClientConfigResponse {
                    video_upload_enabled: flags.video_upload_enabled,
                    fault_report_enabled: flags.fault_report_enabled,
                    max_receipt_age_hours: flags.max_receipt_age_hours,
                },
            ),
            Err(_) => json_error(503, "unavailable"),
        }
    }

    async fn post_scan(&self, body: &[u8], client: &ClientRecord, now_unix: i64) -> ApiResponse {
        let raw = match std::str::from_utf8(body) {
            Ok(s) => s,
            Err(_) => return json_error(400, "malformed"),
        };
        if reject_if_pan_present(raw) {
            return json_error(400, "rejected");
        }
        let scan: ScanRequest = match parse_json(body) {
            Ok(v) => v,
            Err(_) => return json_error(400, "malformed"),
        };
        let uti_pan = if posmos_core::uuid_field_exempt(&scan.uti) {
            false
        } else {
            reject_if_pan_present_field(&scan.uti)
        };
        if reject_if_pan_present_field(&scan.terminal_id)
            || uti_pan
            || reject_if_pan_present_field(&scan.rrn)
            || reject_if_pan_present_field(&scan.auth_code)
        {
            return json_error(400, "rejected");
        }
        if !looks_like_terminal_id(&scan.terminal_id) {
            return rejected(None);
        }

        let flags = match self.config.flags().await {
            Ok(f) => f,
            Err(_) => return json_error(503, "unavailable"),
        };

        let access = match self
            .resolve_terminal_access(&scan.terminal_id, client, &flags)
            .await
        {
            Ok(v) => v,
            Err(resp) => return resp,
        };

        let receipt = ParsedReceipt {
            date_time: scan.date_time.clone(),
            terminal_id: scan.terminal_id.clone(),
            uti: scan.uti.clone(),
            rrn: scan.rrn.clone(),
            auth_code: scan.auth_code.clone(),
            response_code: scan.response_code.clone(),
            total_amount_cents: scan.total_amount_cents,
            masked_pan_last4: scan.masked_pan_last4.clone(),
            tsn: scan.tsn.clone(),
            dedup_key: scan.dedup_key.clone(),
            profile_id: scan
                .profile_id
                .clone()
                .unwrap_or_else(|| "emv-thermal-v1".to_string()),
        };
        if validate_receipt(&receipt).is_err() {
            return rejected(None);
        }
        if !crate::models::receipt_time_parseable(&receipt.date_time) {
            return rejected(Some("invalid_date_time"));
        }

        let age_limit = access.max_receipt_age_hours(flags.max_receipt_age_hours);
        let too_old = receipt_exceeds_max_age(
            &receipt.date_time,
            age_limit,
            access.receipt_age_until_end_of_day(),
            now_unix,
        );

        if let Ok(existing) = self.scans.get_by_dedup(&receipt.dedup_key).await {
            return self
                .handle_existing_scan(existing, too_old, &access, &flags, &scan, client)
                .await;
        }
        if let Some(existing) = self.find_same_slip(&receipt, &flags).await {
            if client.mode == ClientMode::Vendor
                && existing.terminal_id != receipt.terminal_id
                && !self
                    .vendor_may_see_terminal(client, &existing.terminal_id)
                    .await
            {
                tracing::info!(client_id = %client.client_id, reason = "terminal_not_allowed", "scan refused");
                return rejected(Some("terminal_not_allowed"));
            }
            if client.mode == ClientMode::Vendor {
                match self.config.terminal(&existing.terminal_id).await {
                    Ok(terminal) if self.vendor_allows(client, &terminal).await => {}
                    _ => {
                        tracing::info!(client_id = %client.client_id, reason = "terminal_not_allowed", "scan refused");
                        return rejected(Some("terminal_not_allowed"));
                    }
                }
            }
            let mut kept = existing.clone();
            if kept.rrn != receipt.rrn
                || kept.auth_code != receipt.auth_code
                || kept.amount_cents != receipt.total_amount_cents
                || kept.date_time != receipt.date_time
                || kept.terminal_id != receipt.terminal_id
                || kept.uti != receipt.uti
            {
                kept.later_reading_json = serde_json::to_string(&serde_json::json!({
                    "terminal_id": receipt.terminal_id,
                    "uti": receipt.uti,
                    "rrn": receipt.rrn,
                    "auth_code": receipt.auth_code,
                    "amount_cents": receipt.total_amount_cents,
                    "date_time": receipt.date_time,
                }))
                .ok();
                let _ = self.scans.save_scan(&kept, kept.event_seq).await;
            }
            return self
                .handle_existing_scan(kept, too_old, &access, &flags, &scan, client)
                .await;
        }

        let scanned_at = Utc::now().to_rfc3339();
        let internal_id = Uuid::new_v4().to_string();
        let planned_video_key = format!("scans/{internal_id}/video.mp4");
        let video_eligible = flags.video_upload_enabled
            && matches!(
                (scan.video_content_type.as_deref(), scan.video_content_length),
                (Some(ct), Some(len))
                    if ct == VIDEO_CONTENT_TYPE && len > 0 && len <= flags.video_max_bytes
            );
        let record = crate::models::ScanRecord {
            dedup_key: receipt.dedup_key.clone(),
            internal_id: internal_id.clone(),
            terminal_id: receipt.terminal_id.clone(),
            amount_cents: receipt.total_amount_cents,
            currency: access.currency.clone(),
            scanned_at: scanned_at.clone(),
            outcome: if too_old {
                ScanOutcome::Rejected
            } else {
                ScanOutcome::Done
            },
            date_time: receipt.date_time.clone(),
            uti: receipt.uti.clone(),
            rrn: receipt.rrn.clone(),
            auth_code: receipt.auth_code.clone(),
            response_code: receipt.response_code.clone(),
            masked_pan_last4: receipt.masked_pan_last4.clone(),
            tsn: receipt.tsn.clone(),
            profile_id: receipt.profile_id.clone(),
            video_object_key: video_eligible.then(|| planned_video_key.clone()),
            terminal_known: access.terminal_known,
            check_status: if too_old {
                CheckStatus::Rejected
            } else {
                CheckStatus::Loaded
            },
            vendor_id: access.vendor_id.clone(),
            terminal_user: access.terminal_user.clone(),
            confirmed_at: None,
            callbacks_eligible: !too_old && !access.methods.is_empty(),
            failure_reason: None,
            settled_amount_cents: None,
            event_seq: 1,
            review: false,
            receipt_day: receipt
                .date_time
                .get(..10)
                .unwrap_or(&receipt.date_time)
                .to_string(),
            matched_row_id: None,
            tolerant_match: false,
            scanned_rrn: receipt.rrn.clone(),
            scanned_auth_code: receipt.auth_code.clone(),
            settlement_rrn: None,
            duplicate_of: None,
            later_reading_json: None,
        };

        let pending = if too_old {
            Vec::new()
        } else {
            self.pending_deliveries(&record, &access, crate::models::PaymentStatus::Loaded)
        };
        match self
            .atomic
            .create_scan_with_deliveries(record, &pending)
            .await
        {
            Ok(ScanInsert::Duplicate(existing)) => {
                self.handle_existing_scan(existing, too_old, &access, &flags, &scan, client)
                    .await
            }
            Ok(ScanInsert::Created(created)) => {
                if too_old {
                    return rejected(Some("receipt_too_old"));
                }
                self.enqueue_pending(&created.internal_id).await;
                let _ = reconcile_scan(
                    self.scans.as_ref(),
                    self.settlements.as_ref(),
                    self.config.as_ref(),
                    self.deliveries.as_ref(),
                    self.queue.as_ref(),
                    self.atomic.as_ref(),
                    &created,
                )
                .await;
                let latest = self
                    .scans
                    .get_by_dedup(&created.dedup_key)
                    .await
                    .unwrap_or(created);
                let video_upload = self.maybe_presign(&scan, &flags, &planned_video_key).await;
                json(
                    200,
                    &self
                        .scan_response(ScanOutcome::Done, &latest, video_upload, client)
                        .await,
                )
            }
            Err(_) => json_error(503, "unavailable"),
        }
    }

    async fn handle_existing_scan(
        &self,
        existing: crate::models::ScanRecord,
        too_old: bool,
        access: &TerminalAccess,
        flags: &crate::models::RuntimeFlags,
        scan: &ScanRequest,
        client: &ClientRecord,
    ) -> ApiResponse {
        if existing.check_status == CheckStatus::Rejected {
            if too_old {
                return rejected(Some("receipt_too_old"));
            }
            let mut promoted = existing.clone();
            promoted.check_status = CheckStatus::Loaded;
            promoted.outcome = ScanOutcome::Done;
            promoted.vendor_id = access.vendor_id.clone();
            promoted.terminal_user = access.terminal_user.clone();
            promoted.currency = access.currency.clone();
            promoted.callbacks_eligible = !access.methods.is_empty();
            match self.scans.promote_rejected(promoted).await {
                Ok(saved) => {
                    let pending = self.pending_deliveries(
                        &saved,
                        access,
                        crate::models::PaymentStatus::Loaded,
                    );
                    let _ = self.deliveries.put_pending(&pending).await;
                    self.enqueue_pending(&saved.internal_id).await;
                    let _ = reconcile_scan(
                        self.scans.as_ref(),
                        self.settlements.as_ref(),
                        self.config.as_ref(),
                        self.deliveries.as_ref(),
                        self.queue.as_ref(),
                        self.atomic.as_ref(),
                        &saved,
                    )
                    .await;
                    let latest = self
                        .scans
                        .get_by_dedup(&saved.dedup_key)
                        .await
                        .unwrap_or(saved);
                    let video_upload = if let Some(key) = &latest.video_object_key {
                        self.maybe_presign(scan, flags, key).await
                    } else {
                        None
                    };
                    json(
                        200,
                        &self
                            .scan_response(ScanOutcome::Done, &latest, video_upload, client)
                            .await,
                    )
                }
                Err(_) => json_error(503, "unavailable"),
            }
        } else {
            self.recover_pending(&existing.internal_id).await;
            let _ = reconcile_scan(
                self.scans.as_ref(),
                self.settlements.as_ref(),
                self.config.as_ref(),
                self.deliveries.as_ref(),
                self.queue.as_ref(),
                self.atomic.as_ref(),
                &existing,
            )
            .await;
            let latest = self
                .scans
                .get_by_dedup(&existing.dedup_key)
                .await
                .unwrap_or(existing);
            json(
                200,
                &self
                    .scan_response(ScanOutcome::Duplicate, &latest, None, client)
                    .await,
            )
        }
    }

    async fn resolve_terminal_access(
        &self,
        terminal_id: &str,
        client: &ClientRecord,
        flags: &crate::models::RuntimeFlags,
    ) -> Result<TerminalAccess, ApiResponse> {
        match self.config.terminal(terminal_id).await {
            Ok(terminal) if terminal.enabled => {
                if client.mode == ClientMode::Vendor && !self.vendor_allows(client, &terminal).await
                {
                    tracing::info!(client_id = %client.client_id, reason = "terminal_not_allowed", "scan refused");
                    return Err(rejected(Some("terminal_not_allowed")));
                }
                let (vendor, methods) = self
                    .load_vendor_methods(terminal.vendor_id.as_deref())
                    .await;
                Ok(TerminalAccess {
                    currency: terminal.currency,
                    terminal_known: true,
                    vendor_id: terminal.vendor_id,
                    terminal_user: terminal.terminal_user,
                    vendor,
                    methods,
                })
            }
            Ok(_) => {
                if client.mode == ClientMode::Vendor {
                    tracing::info!(client_id = %client.client_id, reason = "terminal_not_allowed", "scan refused");
                    return Err(rejected(Some("terminal_not_allowed")));
                }
                Err(rejected(None))
            }
            Err(StoreError::NotFound)
                if client.mode == ClientMode::Open && flags.allow_unknown_terminals =>
            {
                Ok(TerminalAccess {
                    currency: UNKNOWN_TERMINAL_CURRENCY.to_string(),
                    terminal_known: false,
                    vendor_id: None,
                    terminal_user: None,
                    vendor: None,
                    methods: Vec::new(),
                })
            }
            Err(StoreError::NotFound) if client.mode == ClientMode::Vendor => {
                tracing::info!(client_id = %client.client_id, reason = "terminal_not_allowed", "scan refused");
                Err(rejected(Some("terminal_not_allowed")))
            }
            Err(_) => Err(rejected(None)),
        }
    }

    async fn scan_response(
        &self,
        outcome: ScanOutcome,
        scan: &crate::models::ScanRecord,
        video_upload: Option<crate::models::PresignedPut>,
        client: &ClientRecord,
    ) -> ScanResponse {
        let show = self.duplicate_of_visible(scan, client).await;
        ScanResponse::from_scan_for_vendor(outcome, scan, video_upload, show)
    }

    async fn duplicate_of_visible(
        &self,
        scan: &crate::models::ScanRecord,
        client: &ClientRecord,
    ) -> bool {
        let Some(original_id) = scan.duplicate_of.as_deref() else {
            return false;
        };
        let Ok(original) = self.scans.get_by_internal_id(original_id).await else {
            return false;
        };
        if client.mode == ClientMode::Open {
            return true;
        }
        self.vendor_may_see_terminal(client, &scan.terminal_id)
            .await
            && self
                .vendor_may_see_terminal(client, &original.terminal_id)
                .await
    }

    async fn find_same_slip(
        &self,
        receipt: &ParsedReceipt,
        flags: &crate::models::RuntimeFlags,
    ) -> Option<crate::models::ScanRecord> {
        let cfg = flags.match_config();
        let mut candidates = self
            .scans
            .list_by_uti(&receipt.uti)
            .await
            .unwrap_or_default();
        let day = receipt.date_time.get(..10).unwrap_or(&receipt.date_time);
        if let Ok(day_scans) = self.scans.list_by_day(day).await {
            candidates.extend(day_scans);
        }
        if let Ok(date) = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d") {
            for delta in 1..=cfg.nearby_days {
                if let Some(prev) = date.checked_sub_days(chrono::Days::new(delta as u64)) {
                    if let Ok(day_scans) = self.scans.list_by_day(&prev.to_string()).await {
                        candidates.extend(day_scans);
                    }
                }
                if let Some(next) = date.checked_add_days(chrono::Days::new(delta as u64)) {
                    if let Ok(day_scans) = self.scans.list_by_day(&next.to_string()).await {
                        candidates.extend(day_scans);
                    }
                }
            }
        }
        let probe = crate::models::ScanRecord {
            dedup_key: receipt.dedup_key.clone(),
            internal_id: String::new(),
            terminal_id: receipt.terminal_id.clone(),
            amount_cents: receipt.total_amount_cents,
            currency: String::new(),
            scanned_at: String::new(),
            outcome: ScanOutcome::Done,
            date_time: receipt.date_time.clone(),
            uti: receipt.uti.clone(),
            rrn: receipt.rrn.clone(),
            auth_code: receipt.auth_code.clone(),
            response_code: receipt.response_code.clone(),
            masked_pan_last4: None,
            tsn: None,
            profile_id: receipt.profile_id.clone(),
            video_object_key: None,
            terminal_known: true,
            check_status: CheckStatus::Loaded,
            vendor_id: None,
            terminal_user: None,
            confirmed_at: None,
            callbacks_eligible: false,
            failure_reason: None,
            settled_amount_cents: None,
            event_seq: 1,
            review: false,
            receipt_day: day.to_string(),
            matched_row_id: None,
            tolerant_match: false,
            scanned_rrn: receipt.rrn.clone(),
            scanned_auth_code: receipt.auth_code.clone(),
            settlement_rrn: None,
            duplicate_of: None,
            later_reading_json: None,
        };
        crate::reconcile::certain_existing_payment(&probe, &candidates, &cfg).cloned()
    }

    async fn vendor_may_see_terminal(&self, client: &ClientRecord, terminal_id: &str) -> bool {
        match self.config.terminal(terminal_id).await {
            Ok(terminal) => self.vendor_allows(client, &terminal).await,
            Err(_) => false,
        }
    }

    async fn vendor_allows(&self, client: &ClientRecord, terminal: &TerminalRecord) -> bool {
        let Some(vendor_id) = terminal.vendor_id.as_deref() else {
            return false;
        };
        if client.vendor_id.as_deref() != Some(vendor_id) {
            return false;
        }
        match self.config.vendor(vendor_id).await {
            Ok(vendor) => vendor.enabled,
            Err(_) => false,
        }
    }

    async fn resolve_check_vendor_fields(
        &self,
        scan: &crate::models::ScanRecord,
    ) -> (Option<String>, Option<String>) {
        let terminal = self.config.terminal(&scan.terminal_id).await.ok();
        let terminal_user = scan.terminal_user.clone().or_else(|| {
            terminal
                .as_ref()
                .and_then(|record| record.terminal_user.clone())
        });
        let vendor_id = scan.vendor_id.clone().or_else(|| {
            terminal
                .as_ref()
                .and_then(|record| record.vendor_id.clone())
        });
        let vendor = match vendor_id {
            Some(vendor_id) => match self.config.vendor(&vendor_id).await {
                Ok(record) => Some(public_vendor_label(&record.display_name, &vendor_id)),
                Err(_) => Some(vendor_id),
            },
            None => None,
        };
        (vendor, terminal_user)
    }

    async fn load_vendor_methods(
        &self,
        vendor_id: Option<&str>,
    ) -> (Option<VendorRecord>, Vec<crate::models::DeliveryMethod>) {
        let Some(vendor_id) = vendor_id else {
            return (None, Vec::new());
        };
        let vendor = self.config.vendor(vendor_id).await.ok();
        let methods = if let Some(v) = vendor.as_ref() {
            if !v.enabled {
                Vec::new()
            } else if v.callback_url.is_some() && !v.callback_config_ok() {
                tracing::error!(
                    vendor_id,
                    reason = "invalid_callback_config",
                    "vendor callback config is invalid"
                );
                Vec::new()
            } else {
                self.config
                    .methods(vendor_id)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|m| m.enabled && m.kind == crate::models::MethodKind::Webhook)
                    .collect()
            }
        } else {
            Vec::new()
        };
        (vendor, methods)
    }

    fn pending_deliveries(
        &self,
        scan: &crate::models::ScanRecord,
        access: &TerminalAccess,
        status: crate::models::PaymentStatus,
    ) -> Vec<DeliveryRecord> {
        if access.methods.is_empty() {
            return Vec::new();
        }
        let now = Utc::now().timestamp();
        access
            .methods
            .iter()
            .filter(|method| method.wants(status))
            .map(|method| DeliveryRecord {
                internal_id: scan.internal_id.clone(),
                method_id: method.method_id.clone(),
                status: format!("{}#-#{}", status.as_str(), scan.event_seq),
                method_kind: method.kind.as_str().to_string(),
                dedup_key: scan.dedup_key.clone(),
                vendor_id: access.vendor_id.clone().unwrap_or_default(),
                state: DeliveryState::Pending,
                attempts: 0,
                last_http_status: None,
                last_attempt_at: None,
                delivered_at: None,
                external_ref: None,
                next_attempt_at: now,
                first_attempt_at: None,
                created_at: now,
                lease_until: 0,
                queued: false,
                queued_until: 0,
            })
            .collect()
    }

    async fn enqueue_pending(&self, internal_id: &str) {
        let Ok(records) = self.deliveries.list_for_scan(internal_id).await else {
            return;
        };
        for record in records {
            if record.state == DeliveryState::Pending
                && !record.queue_hold_active(Utc::now().timestamp())
            {
                self.enqueue_delivery(&record).await;
            }
        }
    }

    async fn recover_pending(&self, internal_id: &str) {
        let Ok(records) = self.deliveries.list_for_scan(internal_id).await else {
            return;
        };
        for record in records {
            if record.state == DeliveryState::Pending
                && !record.queue_hold_active(Utc::now().timestamp())
            {
                self.enqueue_delivery(&record).await;
            }
        }
    }

    async fn enqueue_delivery(&self, record: &DeliveryRecord) {
        match self
            .queue
            .enqueue(&CallbackMessage {
                internal_id: record.internal_id.clone(),
                method_id: record.method_id.clone(),
                status: record.status.clone(),
            })
            .await
        {
            Ok(()) => {
                let _ = self
                    .deliveries
                    .mark_queued(&record.internal_id, &record.method_id, &record.status)
                    .await;
            }
            Err(_) => {
                tracing::warn!(
                    internal_id = %record.internal_id,
                    method_id = %record.method_id,
                    "delivery queue write failed"
                );
            }
        }
    }

    async fn maybe_presign(
        &self,
        scan: &ScanRequest,
        flags: &crate::models::RuntimeFlags,
        key: &str,
    ) -> Option<crate::models::PresignedPut> {
        if !flags.video_upload_enabled {
            return None;
        }
        match (
            scan.video_content_type.as_deref(),
            scan.video_content_length,
        ) {
            (Some(ct), Some(len))
                if ct == VIDEO_CONTENT_TYPE && len > 0 && len <= flags.video_max_bytes =>
            {
                self.media
                    .presign_put(key, ct, len, flags.video_max_bytes)
                    .await
                    .ok()
            }
            _ => None,
        }
    }

    async fn post_fault(&self, body: &[u8], client: &ClientRecord) -> ApiResponse {
        let raw = match std::str::from_utf8(body) {
            Ok(s) => s,
            Err(_) => return json_error(400, "malformed"),
        };
        if reject_if_pan_present(raw) {
            return json_error(400, "rejected");
        }
        let flags = match self.config.flags().await {
            Ok(f) => f,
            Err(_) => return json_error(503, "unavailable"),
        };
        if !flags.fault_report_enabled {
            return json_error(403, "fault_report_disabled");
        }
        let fault: FaultRequest = match parse_json(body) {
            Ok(v) => v,
            Err(_) => return json_error(400, "malformed"),
        };
        if let Some(tid) = &fault.terminal_id {
            if !looks_like_terminal_id(tid) {
                return json_error(400, "malformed");
            }
            if client.mode == ClientMode::Vendor {
                match self.config.terminal(tid).await {
                    Ok(terminal)
                        if terminal.enabled && self.vendor_allows(client, &terminal).await => {}
                    _ => {
                        tracing::info!(client_id = %client.client_id, reason = "terminal_not_allowed", "fault refused");
                        return json_error(403, "terminal_not_allowed");
                    }
                }
            }
        } else if client.mode == ClientMode::Vendor {
            tracing::info!(client_id = %client.client_id, reason = "terminal_not_allowed", "fault refused");
            return json_error(403, "terminal_not_allowed");
        }

        let video_len = fault.video_content_length.unwrap_or(0);
        let photo_len = fault.photo_content_length.unwrap_or(0);
        let video_ct = fault
            .video_content_type
            .as_deref()
            .unwrap_or(VIDEO_CONTENT_TYPE);
        let photo_ct = fault
            .photo_content_type
            .as_deref()
            .unwrap_or(PHOTO_CONTENT_TYPE);
        if video_ct != VIDEO_CONTENT_TYPE
            || photo_ct != PHOTO_CONTENT_TYPE
            || video_len == 0
            || photo_len == 0
            || video_len > flags.video_max_bytes
            || photo_len > flags.photo_max_bytes
        {
            return json_error(400, "malformed");
        }

        let fault_id = Uuid::new_v4().to_string();
        if self
            .faults
            .create_fault(&fault_id, fault.terminal_id.as_deref())
            .await
            .is_err()
        {
            return json_error(503, "unavailable");
        }

        let video_key = format!("faults/{fault_id}/video.mp4");
        let photo_key = format!("faults/{fault_id}/photo.jpg");
        let video_upload = match self
            .media
            .presign_put(&video_key, video_ct, video_len, flags.video_max_bytes)
            .await
        {
            Ok(v) => v,
            Err(_) => return json_error(503, "unavailable"),
        };
        let photo_upload = match self
            .media
            .presign_put(&photo_key, photo_ct, photo_len, flags.photo_max_bytes)
            .await
        {
            Ok(v) => v,
            Err(_) => return json_error(503, "unavailable"),
        };

        json(
            200,
            &FaultResponse {
                fault_id,
                video_upload,
                photo_upload,
            },
        )
    }

    async fn get_check(&self, req: &ApiRequest, raw_id: &str) -> ApiResponse {
        let flags = match self.config.flags().await {
            Ok(f) => f,
            Err(_) => return check_unavailable(),
        };
        let auth = match self.config.auth_material().await {
            Ok(a) => a,
            Err(_) => return check_unavailable(),
        };
        if auth.check_ip_hmac_secret.is_empty() {
            return check_unavailable();
        }

        let client_ip = check_client_ip(
            &req.headers,
            req.source_ip.as_deref(),
            self.origin_verify_secret.as_deref(),
        );
        let allowlisted = match (client_ip, self.config.allow_list_snapshot().await) {
            (Some(ip), Ok(snapshot))
                if snapshot_fresh(&snapshot, req.now_unix, flags.allow_list_max_age_secs) =>
            {
                ip_allowed(&snapshot, ip)
            }
            _ => false,
        };

        if !allowlisted {
            let Some(ip) = client_ip else {
                return check_unavailable();
            };
            match self
                .check_block_state(&auth.check_ip_hmac_secret, ip, req.now_unix, &flags)
                .await
            {
                Ok(Some(retry_after)) => return check_blocked(retry_after),
                Ok(None) => {}
                Err(_) => return check_unavailable(),
            }
        }

        let Some(internal_id) = normalize_issued_uuid(raw_id) else {
            if !allowlisted {
                if let Some(ip) = client_ip {
                    if self
                        .record_check_miss(&auth.check_ip_hmac_secret, ip, req.now_unix, &flags)
                        .await
                        .is_err()
                    {
                        return check_unavailable();
                    }
                }
            }
            return check_not_found();
        };

        match self.scans.get_by_internal_id(&internal_id).await {
            Ok(scan) if scan.check_status == CheckStatus::Rejected => {
                if !allowlisted {
                    if let Some(ip) = client_ip {
                        if self
                            .record_check_miss(&auth.check_ip_hmac_secret, ip, req.now_unix, &flags)
                            .await
                            .is_err()
                        {
                            return check_unavailable();
                        }
                    }
                }
                check_not_found()
            }
            Ok(scan) => {
                let delivery = match self.deliveries.list_for_scan(&scan.internal_id).await {
                    Ok(records) => {
                        let states: Vec<DeliveryState> = records.iter().map(|r| r.state).collect();
                        summarise_delivery(&states).to_string()
                    }
                    Err(_) => return check_unavailable(),
                };
                let (vendor, terminal_user) = self.resolve_check_vendor_fields(&scan).await;
                check_ok(&CheckResponse {
                    payment_id: scan.internal_id.clone(),
                    status: scan.public_status().to_string(),
                    amount: amount_from_cents(scan.amount_cents),
                    currency: scan.currency,
                    terminal_id: scan.terminal_id,
                    vendor,
                    terminal_user,
                    paid_at: match crate::models::paid_at_from_receipt(&scan.date_time) {
                        Some(paid_at) => paid_at,
                        None => {
                            tracing::error!(
                                payment_id = %scan.internal_id,
                                reason = "unparseable_receipt_time",
                                "check held for internal review"
                            );
                            return check_unavailable();
                        }
                    },
                    scanned_at: rfc3339_to_sast(&scan.scanned_at),
                    confirmed_at: scan.confirmed_at.as_deref().map(rfc3339_to_sast),
                    failure_reason: if scan.check_status == CheckStatus::Failed {
                        scan.failure_reason.clone()
                    } else {
                        None
                    },
                    event_seq: scan.event_seq,
                    delivery,
                })
            }
            Err(StoreError::NotFound) => {
                if !allowlisted {
                    if let Some(ip) = client_ip {
                        if self
                            .record_check_miss(&auth.check_ip_hmac_secret, ip, req.now_unix, &flags)
                            .await
                            .is_err()
                        {
                            return check_unavailable();
                        }
                    }
                }
                check_not_found()
            }
            Err(_) => check_unavailable(),
        }
    }

    async fn check_block_state(
        &self,
        secret: &str,
        ip: IpAddr,
        now: i64,
        flags: &crate::models::RuntimeFlags,
    ) -> Result<Option<u64>, StoreError> {
        let key = keyed_client_hash(secret, ip);
        let current = self.limits.get(&key).await?;
        if let Some(rec) = current {
            if rec.blocked_until > now {
                return Ok(Some((rec.blocked_until - now) as u64));
            }
            if rec.blocked_until > 0 && rec.blocked_until <= now {
                // Block expired. Count starts fresh; do not treat as blocked.
                let _ = flags;
            }
        }
        Ok(None)
    }

    async fn record_check_miss(
        &self,
        secret: &str,
        ip: IpAddr,
        now: i64,
        flags: &crate::models::RuntimeFlags,
    ) -> Result<(), StoreError> {
        let key = keyed_client_hash(secret, ip);
        for _ in 0..8 {
            let current = self.limits.get(&key).await?;
            if let Some(rec) = &current {
                if rec.blocked_until > now {
                    return Ok(());
                }
            }
            let window = flags.check_miss_window_secs as i64;
            let (expected, mut next) = match current {
                Some(rec) if rec.blocked_until > 0 && rec.blocked_until <= now => (
                    Some(rec.version),
                    crate::models::CheckLimitRecord {
                        miss_count: 1,
                        window_start: now,
                        blocked_until: 0,
                        version: rec.version + 1,
                    },
                ),
                Some(rec) if now.saturating_sub(rec.window_start) >= window => (
                    Some(rec.version),
                    crate::models::CheckLimitRecord {
                        miss_count: 1,
                        window_start: now,
                        blocked_until: 0,
                        version: rec.version + 1,
                    },
                ),
                Some(rec) => (
                    Some(rec.version),
                    crate::models::CheckLimitRecord {
                        miss_count: rec.miss_count + 1,
                        window_start: rec.window_start,
                        blocked_until: 0,
                        version: rec.version + 1,
                    },
                ),
                None => (
                    None,
                    crate::models::CheckLimitRecord {
                        miss_count: 1,
                        window_start: now,
                        blocked_until: 0,
                        version: 1,
                    },
                ),
            };
            if next.miss_count >= flags.check_miss_limit {
                next.blocked_until = now + flags.check_block_secs as i64;
                next.miss_count = 0;
            }
            let ttl = now + window.max(flags.check_block_secs as i64) + 60;
            if self
                .limits
                .compare_and_swap(&key, expected, next, ttl)
                .await?
            {
                return Ok(());
            }
        }
        Err(StoreError::Backend)
    }
}

struct TerminalAccess {
    currency: String,
    terminal_known: bool,
    vendor_id: Option<String>,
    terminal_user: Option<String>,
    vendor: Option<VendorRecord>,
    methods: Vec<crate::models::DeliveryMethod>,
}

impl TerminalAccess {
    fn max_receipt_age_hours(&self, global: u32) -> u32 {
        self.vendor
            .as_ref()
            .and_then(|g| g.max_receipt_age_hours)
            .unwrap_or(global)
    }

    fn receipt_age_until_end_of_day(&self) -> bool {
        self.vendor
            .as_ref()
            .map(|vendor| vendor.receipt_age_until_end_of_day)
            .unwrap_or(false)
    }
}

pub fn receipt_too_old(date_time: &str, max_age_hours: u32) -> bool {
    let parsed = NaiveDateTime::parse_from_str(date_time, "%Y-%m-%dT%H:%M:%S");
    match parsed {
        Ok(dt) => {
            let offset = FixedOffset::east_opt(SAST_OFFSET_SECS).expect("SAST offset");
            let now = Utc::now().with_timezone(&offset).naive_local();
            let age = now - dt;
            age.num_hours() > i64::from(max_age_hours) || age.num_hours() < -2
        }
        Err(_) => true,
    }
}

pub fn receipt_exceeds_max_age(
    date_time: &str,
    max_age_hours: u32,
    until_end_of_day: bool,
    now_unix: i64,
) -> bool {
    let Ok(dt) = NaiveDateTime::parse_from_str(date_time, "%Y-%m-%dT%H:%M:%S") else {
        return true;
    };
    let Some(now) = sast_naive(now_unix) else {
        return true;
    };
    let age = now - dt;
    if age.num_hours() < -2 {
        return true;
    }
    if !until_end_of_day {
        return age.num_hours() > i64::from(max_age_hours);
    }
    let Some(delta) = chrono::TimeDelta::try_hours(i64::from(max_age_hours)) else {
        return true;
    };
    let Some(limit) = dt.checked_add_signed(delta) else {
        return true;
    };
    let Some(expiry) = limit.date().and_hms_opt(23, 59, 59) else {
        return true;
    };
    now > expiry
}

fn sast_naive(now_unix: i64) -> Option<NaiveDateTime> {
    let offset = FixedOffset::east_opt(SAST_OFFSET_SECS)?;
    Some(offset.timestamp_opt(now_unix, 0).single()?.naive_local())
}

pub fn normalize_issued_uuid(raw: &str) -> Option<String> {
    let parsed = Uuid::parse_str(raw).ok()?;
    let issued = parsed.hyphenated().to_string();
    if raw.len() != 36 {
        return None;
    }
    Some(issued)
}

pub fn rfc3339_to_sast(raw: &str) -> String {
    let offset = FixedOffset::east_opt(SAST_OFFSET_SECS).expect("SAST offset");
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return dt
            .with_timezone(&offset)
            .format("%Y-%m-%dT%H:%M:%S%:z")
            .to_string();
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S") {
        if let Some(utc) = Utc.from_local_datetime(&dt).single() {
            return utc
                .with_timezone(&offset)
                .format("%Y-%m-%dT%H:%M:%S%:z")
                .to_string();
        }
    }
    raw.to_string()
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.split('?').next().unwrap_or(path);
    if trimmed.len() > 1 {
        trimmed.trim_end_matches('/').to_string()
    } else {
        trimmed.to_string()
    }
}

fn reject_if_pan_present_field(raw: &str) -> bool {
    posmos_core::contains_unmasked_pan(raw)
}

fn parse_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, ()> {
    serde_json::from_slice(body).map_err(|_| ())
}

fn json<T: serde::Serialize>(status: u16, value: &T) -> ApiResponse {
    ApiResponse {
        status,
        body: serde_json::to_vec(value).unwrap_or_else(|_| b"{\"error\":\"internal\"}".to_vec()),
        headers: Vec::new(),
    }
}

fn json_error(status: u16, error: &str) -> ApiResponse {
    json(
        status,
        &ErrorBody {
            error: error.to_string(),
        },
    )
}

fn rejected(reason: Option<&str>) -> ApiResponse {
    json(200, &ScanResponse::rejected(reason))
}

fn check_headers(cache_control: &str) -> Vec<(String, String)> {
    vec![
        ("cache-control".into(), cache_control.into()),
        ("x-robots-tag".into(), "noindex".into()),
        ("x-content-type-options".into(), "nosniff".into()),
    ]
}

fn check_cache_control(status: &str) -> &'static str {
    match status {
        "confirmed" | "failed" => "public, max-age=3600",
        _ => "public, max-age=60",
    }
}

fn check_ok(value: &CheckResponse) -> ApiResponse {
    let mut resp = json(200, value);
    resp.headers = check_headers(check_cache_control(&value.status));
    resp
}

fn check_not_found() -> ApiResponse {
    let mut resp = json_error(404, "not_found");
    resp.headers = check_headers("no-store");
    resp
}

fn check_unavailable() -> ApiResponse {
    let mut resp = json_error(503, "unavailable");
    resp.headers = check_headers("no-store");
    resp
}

fn check_blocked(retry_after: u64) -> ApiResponse {
    let mut resp = json_error(429, "rate_limited");
    resp.headers = check_headers("no-store");
    resp.headers
        .push(("retry-after".into(), retry_after.max(1).to_string()));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn sast_unix(date_time: &str) -> i64 {
        let naive = NaiveDateTime::parse_from_str(date_time, "%Y-%m-%dT%H:%M:%S").unwrap();
        let offset = FixedOffset::east_opt(SAST_OFFSET_SECS).unwrap();
        offset.from_local_datetime(&naive).unwrap().timestamp()
    }

    fn too_old(receipt: &str, hours: u32, until_end_of_day: bool, now: &str) -> bool {
        receipt_exceeds_max_age(receipt, hours, until_end_of_day, sast_unix(now))
    }

    #[test]
    fn end_of_day_keeps_monday_receipts_through_thursday_midnight() {
        for receipt in [
            "2026-11-02T00:00:00",
            "2026-11-02T09:00:00",
            "2026-11-02T23:55:00",
        ] {
            assert!(
                !too_old(receipt, 72, true, "2026-11-05T23:59:59"),
                "{receipt} should remain valid at Thursday 23:59:59 SAST"
            );
            assert!(
                too_old(receipt, 72, true, "2026-11-06T00:00:00"),
                "{receipt} should be rejected at Friday 00:00:00 SAST"
            );
        }
    }

    #[test]
    fn end_of_day_still_rejects_receipts_more_than_two_hours_ahead() {
        assert!(too_old(
            "2026-11-02T15:00:01",
            72,
            true,
            "2026-11-02T12:00:00"
        ));
        assert!(!too_old(
            "2026-11-02T13:30:00",
            72,
            true,
            "2026-11-02T12:00:00"
        ));
    }

    #[test]
    fn flat_hour_window_is_unchanged_without_end_of_day() {
        assert!(!too_old(
            "2026-11-02T00:00:00",
            72,
            false,
            "2026-11-05T00:30:00"
        ));
        assert!(too_old(
            "2026-11-02T00:00:00",
            72,
            false,
            "2026-11-05T01:00:00"
        ));
        assert!(!too_old(
            "2026-11-02T09:00:00",
            72,
            false,
            "2026-11-05T09:30:00"
        ));
        assert!(too_old(
            "2026-11-02T09:00:00",
            72,
            false,
            "2026-11-05T10:00:00"
        ));
        assert!(too_old(
            "2026-11-02T09:00:00",
            72,
            false,
            "2026-11-05T23:59:59"
        ));
        assert!(!too_old(
            "2026-11-02T09:00:00",
            72,
            true,
            "2026-11-05T23:59:59"
        ));
    }
}

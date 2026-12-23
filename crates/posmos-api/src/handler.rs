use std::collections::HashMap;
use std::sync::Arc;

use chrono::{NaiveDateTime, Utc};
use posmos_core::{validate_receipt, ParsedReceipt};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::auth::{verify_request, AuthFailure};
use crate::models::TerminalRecord;
use crate::models::{
    CallbackMessage, ClientConfigResponse, ErrorBody, FaultRequest, FaultResponse, ScanOutcome,
    ScanRequest, ScanResponse, MAX_BODY_BYTES, PHOTO_CONTENT_TYPE, VIDEO_CONTENT_TYPE,
};
use crate::sanitize::{looks_like_terminal_id, reject_if_pan_present};
use crate::store::{
    CallbackQueue, ConfigStore, FaultStore, MediaStore, ScanInsert, ScanStore, StoreError,
};

/// Currency recorded for scans from terminals without a terminal record.
const UNKNOWN_TERMINAL_CURRENCY: &str = "ZAR";

pub struct ApiState<C, S, F, M, Q> {
    pub config: Arc<C>,
    pub scans: Arc<S>,
    pub faults: Arc<F>,
    pub media: Arc<M>,
    pub queue: Arc<Q>,
}

pub struct ApiRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub now_unix: i64,
}

pub struct ApiResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl<C, S, F, M, Q> ApiState<C, S, F, M, Q>
where
    C: ConfigStore,
    S: ScanStore,
    F: FaultStore,
    M: MediaStore,
    Q: CallbackQueue,
{
    pub async fn handle(&self, req: ApiRequest) -> ApiResponse {
        if req.body.len() > MAX_BODY_BYTES {
            return json_error(413, "payload_too_large");
        }

        let path = normalize_path(&req.path);
        if req.method == "GET" && path == "/v1/health" {
            return json(200, &serde_json::json!({"ok": true}));
        }

        if let Err(resp) = self.authenticate(&req, &path).await {
            return resp;
        }

        match (req.method.as_str(), path.as_str()) {
            ("GET", "/v1/config") => self.get_config().await,
            ("POST", "/v1/scans") => self.post_scan(&req.body).await,
            ("POST", "/v1/faults") => self.post_fault(&req.body).await,
            _ => json_error(404, "not_found"),
        }
    }

    async fn authenticate(&self, req: &ApiRequest, path: &str) -> Result<(), ApiResponse> {
        let material = self
            .config
            .auth_material()
            .await
            .map_err(|_| json_error(503, "unavailable"))?;
        let header = |name: &str| {
            req.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        match verify_request(
            &material,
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
            Ok(()) => Ok(()),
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

    async fn post_scan(&self, body: &[u8]) -> ApiResponse {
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
            return rejected();
        }

        let flags = match self.config.flags().await {
            Ok(f) => f,
            Err(_) => return json_error(503, "unavailable"),
        };
        // Resolve the terminal. Unknown terminals are rejected unless the
        // explicit collection-mode flag is enabled. A disabled terminal is
        // always rejected. Backend errors are treated as rejection.
        let (terminal, terminal_known, dispatch_webhook) =
            match self.config.terminal(&scan.terminal_id).await {
                Ok(t) if t.enabled => {
                    let has_webhook = !t.webhook_url.trim().is_empty();
                    (t, true, has_webhook)
                }
                Ok(_) => return rejected(),
                Err(StoreError::NotFound) if flags.allow_unknown_terminals => (
                    TerminalRecord {
                        terminal_id: scan.terminal_id.clone(),
                        enabled: true,
                        webhook_url: String::new(),
                        webhook_secret: String::new(),
                        currency: UNKNOWN_TERMINAL_CURRENCY.to_string(),
                    },
                    false,
                    false,
                ),
                Err(_) => return rejected(),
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
            return rejected();
        }
        if receipt_too_old(&receipt.date_time, flags.max_receipt_age_hours) {
            return rejected();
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
            currency: terminal.currency.clone(),
            scanned_at: scanned_at.clone(),
            outcome: ScanOutcome::Done,
            date_time: receipt.date_time.clone(),
            uti: receipt.uti.clone(),
            rrn: receipt.rrn.clone(),
            auth_code: receipt.auth_code.clone(),
            response_code: receipt.response_code.clone(),
            masked_pan_last4: receipt.masked_pan_last4.clone(),
            tsn: receipt.tsn.clone(),
            profile_id: receipt.profile_id.clone(),
            video_object_key: video_eligible.then(|| planned_video_key.clone()),
            terminal_known,
        };

        match self.scans.put_if_absent(record).await {
            Ok(ScanInsert::Duplicate(existing)) => json(
                200,
                &ScanResponse {
                    outcome: ScanOutcome::Duplicate,
                    internal_id: Some(existing.internal_id),
                    video_upload: None,
                },
            ),
            Ok(ScanInsert::Created(created)) => {
                // Only dispatch a callback when the terminal has a webhook
                // configured; otherwise the scan is simply stored.
                if dispatch_webhook {
                    let _ = self
                        .queue
                        .enqueue(&CallbackMessage {
                            internal_id: created.internal_id.clone(),
                            amount_cents: created.amount_cents,
                            currency: created.currency.clone(),
                            terminal_id: created.terminal_id.clone(),
                            scanned_at: created.scanned_at.clone(),
                        })
                        .await;
                }

                let video_upload = if flags.video_upload_enabled {
                    match (
                        scan.video_content_type.as_deref(),
                        scan.video_content_length,
                    ) {
                        (Some(ct), Some(len))
                            if ct == VIDEO_CONTENT_TYPE
                                && len > 0
                                && len <= flags.video_max_bytes =>
                        {
                            let key = planned_video_key.clone();
                            self.media
                                .presign_put(&key, ct, len, flags.video_max_bytes)
                                .await
                                .ok()
                        }
                        _ => None,
                    }
                } else {
                    None
                };

                json(
                    200,
                    &ScanResponse {
                        outcome: ScanOutcome::Done,
                        internal_id: Some(created.internal_id),
                        video_upload,
                    },
                )
            }
            Err(_) => json_error(503, "unavailable"),
        }
    }

    async fn post_fault(&self, body: &[u8]) -> ApiResponse {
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
}

fn receipt_too_old(date_time: &str, max_age_hours: u32) -> bool {
    let parsed = NaiveDateTime::parse_from_str(date_time, "%Y-%m-%dT%H:%M:%S");
    match parsed {
        Ok(dt) => {
            let age = Utc::now().naive_utc() - dt;
            age.num_hours() > i64::from(max_age_hours) || age.num_hours() < -2
        }
        Err(_) => true,
    }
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

fn rejected() -> ApiResponse {
    json(
        200,
        &ScanResponse {
            outcome: ScanOutcome::Rejected,
            internal_id: None,
            video_upload: None,
        },
    )
}

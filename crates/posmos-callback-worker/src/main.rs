use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use chrono::Utc;
use lambda_runtime::{run, service_fn, Error, LambdaEvent};
use posmos_api::aws::{AwsCallbackQueue, AwsConfigStore, AwsDeliveryStore, AwsScanStore};
use posmos_api::ip::is_public_ip;
use posmos_api::models::{DeliveryRecord, DeliveryState};
use posmos_api::store::{CallbackQueue, ConfigStore, DeliveryStore, ScanStore};
use posmos_callback_worker::{
    callback_overtaken, delivery_not_due, delivery_succeeded, hide_foreign_duplicate,
    https_webhook_ok, is_legacy_queue_message, next_backoff_secs, retry_window_exhausted,
    should_skip_send, sign_webhook, webhook_host, webhook_payload, BatchItemFailure,
    CallbackMessage, SqsBatchResponse, SqsEvent, CALLBACK_HTTP_TIMEOUT_SECS, CALLBACK_LEASE_SECS,
};
use serde_json::Value;
use tokio::sync::OnceCell;

struct Stores {
    config: AwsConfigStore,
    scans: AwsScanStore,
    deliveries: AwsDeliveryStore,
    queue: AwsCallbackQueue,
}

static STORES: OnceCell<Arc<Stores>> = OnceCell::const_new();

#[tokio::main]
async fn main() -> Result<(), Error> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .without_time()
        .init();

    run(service_fn(move |event: LambdaEvent<Value>| async move {
        handle(event).await
    }))
    .await
}

async fn handle(event: LambdaEvent<Value>) -> Result<Value, Error> {
    if event.payload.get("Records").is_some() {
        let sqs: SqsEvent = serde_json::from_value(event.payload)?;
        let mut failures = Vec::new();
        for record in sqs.records {
            if process_body(&record.body).await.is_err() {
                tracing::warn!(message_id = %record.message_id, "callback delivery failed");
                failures.push(BatchItemFailure {
                    item_identifier: record.message_id,
                });
            }
        }
        return Ok(serde_json::to_value(SqsBatchResponse {
            batch_item_failures: failures,
        })?);
    }
    match event.payload.get("posmos_job").and_then(|v| v.as_str()) {
        Some("resend") => {
            let payment_id = event
                .payload
                .get("payment_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| Error::from("missing payment_id"))?;
            let method_id = event
                .payload
                .get("method_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| Error::from("missing method_id"))?;
            let status = event
                .payload
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("loaded");
            resend(payment_id, method_id, status)
                .await
                .map_err(Error::from)?;
            Ok(serde_json::json!({"ok": true}))
        }
        Some("sweep") | None => {
            sweep().await.map_err(Error::from)?;
            Ok(serde_json::json!({"ok": true}))
        }
        Some(_) => Ok(serde_json::json!({"ok": true})),
    }
}

async fn stores() -> Result<Arc<Stores>, String> {
    STORES
        .get_or_try_init(|| async {
            let config_table = std::env::var("CONFIG_TABLE").map_err(|_| "CONFIG_TABLE")?;
            let scans_table = std::env::var("SCANS_TABLE").map_err(|_| "SCANS_TABLE")?;
            let deliveries_table =
                std::env::var("DELIVERIES_TABLE").map_err(|_| "DELIVERIES_TABLE")?;
            let queue_url =
                std::env::var("CALLBACKS_QUEUE_URL").map_err(|_| "CALLBACKS_QUEUE_URL")?;
            let shared = aws_config::load_from_env().await;
            let dynamo = aws_sdk_dynamodb::Client::new(&shared);
            let sqs = aws_sdk_sqs::Client::new(&shared);
            Ok(Arc::new(Stores {
                config: AwsConfigStore::new(dynamo.clone(), config_table),
                scans: AwsScanStore::new(dynamo.clone(), scans_table),
                deliveries: AwsDeliveryStore::new(dynamo, deliveries_table),
                queue: AwsCallbackQueue::new(sqs, queue_url),
            }))
        })
        .await
        .cloned()
}

async fn process_body(body: &str) -> Result<(), ()> {
    if is_legacy_queue_message(body) {
        tracing::info!(
            reason = "legacy_queue_message",
            "dropped old callback message"
        );
        return Ok(());
    }
    let msg: CallbackMessage = match serde_json::from_str(body) {
        Ok(msg) => msg,
        Err(_) => {
            tracing::info!(
                reason = "unreadable_queue_message",
                "dropped callback message"
            );
            return Ok(());
        }
    };
    let (status, _reason, seq) = posmos_callback_worker::parse_delivery_status(&msg.status);
    deliver(&msg.internal_id, &msg.method_id, &msg.status, &status, seq).await
}

async fn defer(deliveries: &AwsDeliveryStore, record: &mut DeliveryRecord, secs: i64) {
    record.queued = false;
    record.queued_until = 0;
    record.lease_until = 0;
    record.next_attempt_at = Utc::now().timestamp() + secs;
    let _ = deliveries.save(record).await;
}

async fn load_scan(
    scans: &AwsScanStore,
    record: &DeliveryRecord,
) -> Result<posmos_api::models::ScanRecord, ()> {
    if !record.dedup_key.is_empty() {
        scans.get_by_dedup(&record.dedup_key).await.map_err(|_| ())
    } else {
        scans
            .get_by_internal_id(&record.internal_id)
            .await
            .map_err(|_| ())
    }
}

async fn deliver(
    payment_id: &str,
    method_id: &str,
    delivery_key: &str,
    status: &str,
    queued_seq: u64,
) -> Result<(), ()> {
    let stores = stores().await.map_err(|_| ())?;
    let config = &stores.config;
    let scans = &stores.scans;
    let deliveries = &stores.deliveries;
    let mut record = deliveries
        .get(payment_id, method_id, delivery_key)
        .await
        .map_err(|_| ())?;
    if should_skip_send(&record) {
        return Ok(());
    }
    let now = Utc::now().timestamp();
    if delivery_not_due(&record, now) {
        record.queued = false;
        record.queued_until = 0;
        deliveries.save(&record).await.map_err(|_| ())?;
        return Ok(());
    }
    if !deliveries
        .claim_lease(
            payment_id,
            method_id,
            delivery_key,
            now,
            now + CALLBACK_LEASE_SECS,
        )
        .await
        .map_err(|_| ())?
    {
        return Ok(());
    }
    record.lease_until = now + CALLBACK_LEASE_SECS;
    record.queued = false;
    record.queued_until = 0;
    let scan_now = load_scan(scans, &record).await?;
    if posmos_api::models::paid_at_from_receipt(&scan_now.date_time).is_none() {
        record.state = DeliveryState::Review;
        record.lease_until = 0;
        deliveries.save(&record).await.map_err(|_| ())?;
        tracing::error!(
            payment_id,
            method_id,
            reason = "unparseable_receipt_time",
            "delivery held for internal review"
        );
        return Ok(());
    }
    let existing = deliveries.list_for_scan(payment_id).await.map_err(|_| ())?;
    if callback_overtaken(&existing, method_id, delivery_key, queued_seq) {
        record.state = DeliveryState::Skipped;
        record.lease_until = 0;
        deliveries.save(&record).await.map_err(|_| ())?;
        return Ok(());
    }
    let vendor = config.vendor(&record.vendor_id).await.map_err(|_| ())?;
    if !vendor.enabled {
        defer(deliveries, &mut record, 60).await;
        return Ok(());
    }
    let methods = config.methods(&record.vendor_id).await.map_err(|_| ())?;
    let method = match methods.into_iter().find(|m| m.method_id == method_id) {
        Some(method) => method,
        None => {
            defer(deliveries, &mut record, 60).await;
            return Ok(());
        }
    };
    if !https_webhook_ok(&method.webhook_url) {
        tracing::error!(vendor_id = %record.vendor_id, reason = "invalid_callback_config", "callback not sent");
        defer(deliveries, &mut record, 300).await;
        return Ok(());
    }
    let host = match webhook_host(&method.webhook_url) {
        Some(host) => host,
        None => {
            defer(deliveries, &mut record, 300).await;
            return Ok(());
        }
    };
    let addrs = match resolve_host(&host).await {
        Ok(addrs) => addrs,
        Err(_) => {
            defer(deliveries, &mut record, 60).await;
            return Ok(());
        }
    };
    if addrs.is_empty() || !addrs.iter().copied().all(is_public_ip) {
        tracing::error!(vendor_id = %record.vendor_id, reason = "private_callback_host", "callback not sent");
        defer(deliveries, &mut record, 300).await;
        return Ok(());
    }
    let pinned = SocketAddr::new(addrs[0], 443);
    let http = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(CALLBACK_HTTP_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .resolve(&host, pinned)
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            defer(deliveries, &mut record, 60).await;
            return Ok(());
        }
    };
    let mut scan = scan_now;
    if scan.terminal_user.is_none() {
        if let Ok(terminal) = config.terminal(&scan.terminal_id).await {
            scan.terminal_user = terminal.terminal_user;
        }
    }
    if scan.failure_reason.as_deref() == Some("duplicate") {
        if let Some(original_id) = scan.duplicate_of.clone() {
            let visible = match (
                config.terminal(&scan.terminal_id).await,
                scans.get_by_internal_id(&original_id).await,
            ) {
                (Ok(failed_terminal), Ok(original)) => {
                    match config.terminal(&original.terminal_id).await {
                        Ok(original_terminal) => {
                            failed_terminal.vendor_id.is_some()
                                && failed_terminal.vendor_id == original_terminal.vendor_id
                                && failed_terminal.vendor_id.as_deref()
                                    == Some(record.vendor_id.as_str())
                        }
                        Err(_) => false,
                    }
                }
                _ => false,
            };
            hide_foreign_duplicate(&mut scan, visible);
        }
    }
    let payload = webhook_payload(&scan, status).map_err(|_| ())?;
    let signature = sign_webhook(&method.webhook_secret, &payload);
    let now_dt = Utc::now();
    record.attempts = record.attempts.saturating_add(1);
    if record.first_attempt_at.is_none() {
        record.first_attempt_at = Some(now_dt.timestamp());
    }
    record.last_attempt_at = Some(now_dt.to_rfc3339());
    let response = http
        .post(&method.webhook_url)
        .header("content-type", "application/json")
        .header("x-posmos-signature", signature)
        .body(payload)
        .send()
        .await;
    match response {
        Ok(resp) => {
            let code = resp.status().as_u16();
            record.last_http_status = Some(code);
            if delivery_succeeded(code) {
                record.state = DeliveryState::Delivered;
                record.delivered_at = Some(now_dt.to_rfc3339());
                record.lease_until = 0;
                deliveries.save(&record).await.map_err(|_| ())?;
                return Ok(());
            }
        }
        Err(_) => {
            record.last_http_status = None;
        }
    }
    if retry_window_exhausted(&record, now_dt.timestamp()) {
        record.state = DeliveryState::Failed;
        record.lease_until = 0;
        deliveries.save(&record).await.map_err(|_| ())?;
        tracing::error!(
            payment_id,
            method_id,
            status,
            reason = "delivery_failed",
            "delivery marked failed"
        );
        return Ok(());
    }
    record.state = DeliveryState::Pending;
    record.next_attempt_at = now_dt.timestamp() + next_backoff_secs(record.attempts);
    record.queued = false;
    record.queued_until = 0;
    record.lease_until = 0;
    deliveries.save(&record).await.map_err(|_| ())?;
    Ok(())
}

async fn resolve_host(host: &str) -> Result<Vec<IpAddr>, ()> {
    let mut addrs = Vec::new();
    let lookup = tokio::net::lookup_host((host, 443)).await.map_err(|_| ())?;
    for addr in lookup {
        addrs.push(addr.ip());
    }
    Ok(addrs)
}

async fn sweep() -> Result<(), String> {
    let stores = stores().await?;
    let deliveries = &stores.deliveries;
    let queue = &stores.queue;
    let due = deliveries
        .list_due(Utc::now().timestamp())
        .await
        .map_err(|_| "due".to_string())?;
    for mut record in due {
        if record.queue_hold_active(Utc::now().timestamp())
            || record.lease_until > Utc::now().timestamp()
        {
            continue;
        }
        if queue
            .enqueue(&posmos_api::models::CallbackMessage {
                internal_id: record.internal_id.clone(),
                method_id: record.method_id.clone(),
                status: record.status.clone(),
            })
            .await
            .is_ok()
        {
            record.queued = true;
            let _ = deliveries
                .mark_queued(&record.internal_id, &record.method_id, &record.status)
                .await;
        }
    }
    Ok(())
}

async fn resend(payment_id: &str, method_id: &str, status: &str) -> Result<(), String> {
    let stores = stores().await?;
    let deliveries = &stores.deliveries;
    let queue = &stores.queue;
    let mut record: DeliveryRecord = deliveries
        .get(payment_id, method_id, status)
        .await
        .map_err(|_| "missing".to_string())?;
    if record.state != DeliveryState::Failed {
        return Err("not failed".into());
    }
    record.state = DeliveryState::Pending;
    record.attempts = 0;
    record.first_attempt_at = None;
    record.next_attempt_at = Utc::now().timestamp();
    record.queued = false;
    record.queued_until = 0;
    record.lease_until = 0;
    deliveries
        .save(&record)
        .await
        .map_err(|_| "save".to_string())?;
    queue
        .enqueue(&posmos_api::models::CallbackMessage {
            internal_id: payment_id.to_string(),
            method_id: method_id.to_string(),
            status: status.to_string(),
        })
        .await
        .map_err(|_| "queue".to_string())?;
    Ok(())
}

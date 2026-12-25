use std::net::IpAddr;

use chrono::Utc;
use lambda_runtime::{run, service_fn, Error, LambdaEvent};
use posmos_api::aws::{AwsCallbackQueue, AwsConfigStore, AwsDeliveryStore, AwsScanStore};
use posmos_api::models::{DeliveryRecord, DeliveryState};
use posmos_api::store::{CallbackQueue, ConfigStore, DeliveryStore, ScanStore};
use posmos_callback_worker::{
    delivery_succeeded, https_webhook_ok, next_backoff_secs, resolved_ips_are_public,
    retry_window_exhausted, should_skip_send, sign_webhook, webhook_host, webhook_payload,
    BatchItemFailure, CallbackMessage, SqsBatchResponse, SqsEvent,
};
use serde_json::Value;

#[tokio::main]
async fn main() -> Result<(), Error> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .without_time()
        .init();

    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .build()
        .map_err(|e| Error::from(e.to_string()))?;

    run(service_fn(move |event: LambdaEvent<Value>| {
        let http = http.clone();
        async move { handle(event, http).await }
    }))
    .await
}

async fn handle(event: LambdaEvent<Value>, http: reqwest::Client) -> Result<Value, Error> {
    if event.payload.get("Records").is_some() {
        let sqs: SqsEvent = serde_json::from_value(event.payload)?;
        let mut failures = Vec::new();
        for record in sqs.records {
            if process_body(&http, &record.body).await.is_err() {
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

async fn stores() -> Result<
    (
        AwsConfigStore,
        AwsScanStore,
        AwsDeliveryStore,
        AwsCallbackQueue,
    ),
    String,
> {
    let config_table = std::env::var("CONFIG_TABLE").map_err(|_| "CONFIG_TABLE")?;
    let scans_table = std::env::var("SCANS_TABLE").map_err(|_| "SCANS_TABLE")?;
    let deliveries_table = std::env::var("DELIVERIES_TABLE").map_err(|_| "DELIVERIES_TABLE")?;
    let queue_url = std::env::var("CALLBACKS_QUEUE_URL").map_err(|_| "CALLBACKS_QUEUE_URL")?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let sqs = aws_sdk_sqs::Client::new(&shared);
    Ok((
        AwsConfigStore::new(dynamo.clone(), config_table),
        AwsScanStore::new(dynamo.clone(), scans_table),
        AwsDeliveryStore::new(dynamo, deliveries_table),
        AwsCallbackQueue::new(sqs, queue_url),
    ))
}

async fn process_body(http: &reqwest::Client, body: &str) -> Result<(), ()> {
    let msg: CallbackMessage = serde_json::from_str(body).map_err(|_| ())?;
    let (status, _reason, seq) = posmos_callback_worker::parse_delivery_status(&msg.status);
    deliver(
        http,
        &msg.internal_id,
        &msg.method_id,
        &msg.status,
        &status,
        seq,
    )
    .await
}

async fn deliver(
    http: &reqwest::Client,
    payment_id: &str,
    method_id: &str,
    delivery_key: &str,
    status: &str,
    queued_seq: u64,
) -> Result<(), ()> {
    let (config, scans, deliveries, queue) = stores().await.map_err(|_| ())?;
    let mut record = deliveries
        .get(payment_id, method_id, delivery_key)
        .await
        .map_err(|_| ())?;
    if should_skip_send(&record) {
        return Ok(());
    }
    let scan_now = scans.get_by_internal_id(payment_id).await.map_err(|_| ())?;
    if posmos_callback_worker::callback_overtaken(&scan_now, queued_seq) {
        record.state = DeliveryState::Delivered;
        deliveries.save(&record).await.map_err(|_| ())?;
        return Ok(());
    }
    let vendor = config.vendor(&record.vendor_id).await.map_err(|_| ())?;
    if !vendor.enabled {
        // Hold without consuming the retry window. Sweep will try again.
        record.queued = false;
        record.next_attempt_at = Utc::now().timestamp() + 60;
        deliveries.save(&record).await.map_err(|_| ())?;
        return Ok(());
    }
    let methods = config.methods(&record.vendor_id).await.map_err(|_| ())?;
    let method = methods
        .into_iter()
        .find(|m| m.method_id == method_id)
        .ok_or(())?;
    if !https_webhook_ok(&method.webhook_url) {
        tracing::error!(vendor_id = %record.vendor_id, reason = "invalid_callback_config", "callback not sent");
        return Ok(());
    }
    let host = webhook_host(&method.webhook_url).ok_or(())?;
    let addrs = resolve_host(&host).await?;
    if !resolved_ips_are_public(&addrs) {
        tracing::error!(vendor_id = %record.vendor_id, reason = "private_callback_host", "callback not sent");
        return Ok(());
    }
    let scan = scan_now;
    let mut scan = scan;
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
            if !visible {
                scan.duplicate_of = None;
            }
        }
    }
    let payload = webhook_payload(&scan, status).map_err(|_| ())?;
    let signature = sign_webhook(&method.webhook_secret, &payload);
    let now = Utc::now();
    record.attempts = record.attempts.saturating_add(1);
    if record.first_attempt_at.is_none() {
        record.first_attempt_at = Some(now.timestamp());
    }
    record.last_attempt_at = Some(now.to_rfc3339());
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
                record.delivered_at = Some(now.to_rfc3339());
                deliveries.save(&record).await.map_err(|_| ())?;
                return Ok(());
            }
        }
        Err(_) => {
            record.last_http_status = None;
        }
    }
    if retry_window_exhausted(&record, now.timestamp()) {
        record.state = DeliveryState::Failed;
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
    record.next_attempt_at = now.timestamp() + next_backoff_secs(record.attempts);
    record.queued = false;
    deliveries.save(&record).await.map_err(|_| ())?;
    let _ = queue
        .enqueue(&posmos_api::models::CallbackMessage {
            internal_id: payment_id.to_string(),
            method_id: method_id.to_string(),
            status: delivery_key.to_string(),
        })
        .await;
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
    let (_config, _scans, deliveries, queue) = stores().await?;
    let due = deliveries
        .list_due(Utc::now().timestamp())
        .await
        .map_err(|_| "due".to_string())?;
    for record in due {
        let _ = queue
            .enqueue(&posmos_api::models::CallbackMessage {
                internal_id: record.internal_id,
                method_id: record.method_id,
                status: record.status,
            })
            .await;
    }
    Ok(())
}

async fn resend(payment_id: &str, method_id: &str, status: &str) -> Result<(), String> {
    let (_config, _scans, deliveries, queue) = stores().await?;
    let mut record: DeliveryRecord = deliveries
        .get(payment_id, method_id, status)
        .await
        .map_err(|_| "missing".to_string())?;
    if record.state != DeliveryState::Failed {
        return Err("not failed".into());
    }
    record.state = DeliveryState::Pending;
    record.next_attempt_at = Utc::now().timestamp();
    record.queued = false;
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

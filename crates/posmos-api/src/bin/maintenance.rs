use lambda_runtime::{run, service_fn, Error, LambdaEvent};
use posmos_api::allowlist::{refresh_allow_list, HickoryDnsLookup, HttpListFetcher};
use posmos_api::aws::{
    required_env, AwsConfigStore, AwsDeliveryStore, AwsScanStore, AwsSettlementStore,
};
use posmos_api::models::{AllowListSnapshot, SettlementRow};
use posmos_api::settlement::{complete_day, ingest_rows, log_overdue_days};
use posmos_api::store::{ConfigStore, DeliveryStore};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct Job {
    posmos_job: Option<String>,
    rows: Option<Vec<SettlementRow>>,
    day: Option<String>,
    expected_count: Option<u32>,
    expected_total_cents: Option<i64>,
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .without_time()
        .init();

    run(service_fn(handler)).await
}

async fn handler(event: LambdaEvent<Value>) -> Result<Value, Error> {
    let job: Job = serde_json::from_value(event.payload.clone()).unwrap_or(Job {
        posmos_job: None,
        rows: None,
        day: None,
        expected_count: None,
        expected_total_cents: None,
    });
    match job.posmos_job.as_deref() {
        Some("settlement") => {
            let rows = job.rows.unwrap_or_default();
            let n = ingest_settlement(rows).await.map_err(Error::from)?;
            Ok(serde_json::json!({"accepted": n}))
        }
        Some("settlement_complete") => {
            let day = job.day.ok_or_else(|| Error::from("missing day"))?;
            let expected_count = job
                .expected_count
                .ok_or_else(|| Error::from("missing expected_count"))?;
            let expected_total_cents = job
                .expected_total_cents
                .ok_or_else(|| Error::from("missing expected_total_cents"))?;
            mark_day_complete(&day, expected_count, expected_total_cents)
                .await
                .map_err(Error::from)?;
            Ok(serde_json::json!({"ok": true}))
        }
        _ => {
            refresh_lists().await.map_err(Error::from)?;
            check_overdue().await.map_err(Error::from)?;
            Ok(serde_json::json!({"ok": true}))
        }
    }
}

async fn refresh_lists() -> Result<(), String> {
    let config_table = required_env("CONFIG_TABLE")?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let config = AwsConfigStore::new(dynamo, config_table);
    let flags = config.flags().await.map_err(|_| "flags".to_string())?;
    let previous = config
        .allow_list_snapshot()
        .await
        .unwrap_or_else(|_| AllowListSnapshot::default());
    let fetcher = HttpListFetcher::new().map_err(|_| "http".to_string())?;
    let dns = HickoryDnsLookup::new().map_err(|_| "dns".to_string())?;
    let now = chrono::Utc::now().timestamp();
    let snapshot = refresh_allow_list(
        &flags.allow_list_urls,
        &previous,
        &fetcher,
        &dns,
        now,
        flags.allow_list_max_age_secs,
        flags.dns_ttl_floor_secs,
    )
    .await;
    config
        .save_allow_list_snapshot(&snapshot)
        .await
        .map_err(|_| "save".to_string())?;
    Ok(())
}

async fn settlement_stores() -> Result<
    (
        AwsConfigStore,
        AwsScanStore,
        AwsSettlementStore,
        AwsDeliveryStore,
        posmos_api::aws::AwsCallbackQueue,
    ),
    String,
> {
    let config_table = required_env("CONFIG_TABLE")?;
    let scans_table = required_env("SCANS_TABLE")?;
    let settlement_table = required_env("SETTLEMENT_TABLE")?;
    let deliveries_table = required_env("DELIVERIES_TABLE")?;
    let queue_url = required_env("CALLBACKS_QUEUE_URL")?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let sqs = aws_sdk_sqs::Client::new(&shared);
    Ok((
        AwsConfigStore::new(dynamo.clone(), config_table),
        AwsScanStore::new(dynamo.clone(), scans_table),
        AwsSettlementStore::new(dynamo.clone(), settlement_table),
        AwsDeliveryStore::new(dynamo, deliveries_table),
        posmos_api::aws::AwsCallbackQueue::new(sqs, queue_url),
    ))
}

async fn ingest_settlement(rows: Vec<SettlementRow>) -> Result<usize, String> {
    let (config, scans, settlements, deliveries, queue) = settlement_stores().await?;
    let atomic = posmos_api::aws::AwsAtomicStore::new(
        aws_sdk_dynamodb::Client::new(&aws_config::load_from_env().await),
        required_env("SCANS_TABLE")?,
        required_env("SETTLEMENT_TABLE")?,
        required_env("DELIVERIES_TABLE")?,
    );
    ingest_rows(
        &scans,
        &settlements,
        &config,
        &deliveries,
        &queue,
        &atomic,
        rows,
    )
    .await
    .map_err(|_| "ingest".to_string())
}

async fn mark_day_complete(
    day: &str,
    expected_count: u32,
    expected_total_cents: i64,
) -> Result<(), String> {
    let (config, scans, settlements, deliveries, queue) = settlement_stores().await?;
    complete_day(
        &scans,
        &settlements,
        &config,
        &deliveries,
        &queue,
        &posmos_api::aws::AwsAtomicStore::new(
            aws_sdk_dynamodb::Client::new(&aws_config::load_from_env().await),
            required_env("SCANS_TABLE")?,
            required_env("SETTLEMENT_TABLE")?,
            required_env("DELIVERIES_TABLE")?,
        ),
        day,
        expected_count,
        expected_total_cents,
    )
    .await
    .map_err(|_| "complete".to_string())
}

async fn check_overdue() -> Result<(), String> {
    let config_table = required_env("CONFIG_TABLE")?;
    let scans_table = required_env("SCANS_TABLE")?;
    let settlement_table = required_env("SETTLEMENT_TABLE")?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let config = AwsConfigStore::new(dynamo.clone(), config_table);
    let scans = AwsScanStore::new(dynamo.clone(), scans_table);
    let settlements = AwsSettlementStore::new(dynamo, settlement_table);
    let flags = config.flags().await.map_err(|_| "flags".to_string())?;
    log_overdue_days(
        &scans,
        &settlements,
        chrono::Utc::now(),
        flags.settlement_overdue_hours,
    )
    .await
    .map_err(|_| "overdue".to_string())
}

#[allow(dead_code)]
fn _keep_delivery_trait(_: &dyn DeliveryStore) {}

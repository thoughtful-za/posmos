use lambda_runtime::{run, service_fn, Error, LambdaEvent};
use posmos_api::allowlist::{refresh_allow_list, HickoryDnsLookup, HttpListFetcher};
use posmos_api::aws::{
    required_env, AwsConfigStore, AwsDeliveryStore, AwsScanStore, AwsSettlementStore,
};
use posmos_api::models::{AllowListSnapshot, SettlementRow};
use posmos_api::settlement::ingest_rows;
use posmos_api::store::{ConfigStore, DeliveryStore};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct Job {
    posmos_job: Option<String>,
    rows: Option<Vec<SettlementRow>>,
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
    });
    match job.posmos_job.as_deref() {
        Some("settlement") => {
            let rows = job.rows.unwrap_or_default();
            let n = ingest_settlement(rows).await.map_err(Error::from)?;
            Ok(serde_json::json!({"accepted": n}))
        }
        _ => {
            refresh_lists().await.map_err(Error::from)?;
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

async fn ingest_settlement(rows: Vec<SettlementRow>) -> Result<usize, String> {
    let config_table = required_env("CONFIG_TABLE")?;
    let scans_table = required_env("SCANS_TABLE")?;
    let settlement_table = required_env("SETTLEMENT_TABLE")?;
    let deliveries_table = required_env("DELIVERIES_TABLE")?;
    let queue_url = required_env("CALLBACKS_QUEUE_URL")?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let sqs = aws_sdk_sqs::Client::new(&shared);
    let config = AwsConfigStore::new(dynamo.clone(), config_table);
    let scans = AwsScanStore::new(dynamo.clone(), scans_table);
    let settlements = AwsSettlementStore::new(dynamo.clone(), settlement_table);
    let deliveries = AwsDeliveryStore::new(dynamo, deliveries_table);
    let queue = posmos_api::aws::AwsCallbackQueue::new(sqs, queue_url);
    ingest_rows(&scans, &settlements, &config, &deliveries, &queue, rows)
        .await
        .map_err(|_| "ingest".to_string())
}

#[allow(dead_code)]
fn _keep_delivery_trait(_: &dyn DeliveryStore) {}

use aws_sdk_dynamodb::types::AttributeValue;
use lambda_runtime::{run, service_fn, Error, LambdaEvent};
use posmos_callback_worker::{
    delivery_succeeded, https_webhook_ok, sign_webhook, webhook_payload, BatchItemFailure,
    CallbackMessage, SqsBatchResponse, SqsEvent, TerminalCallback,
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

    let config_table = std::env::var("CONFIG_TABLE").map_err(|e| Error::from(e.to_string()))?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| Error::from(e.to_string()))?;

    run(service_fn(move |event: LambdaEvent<Value>| {
        let dynamo = dynamo.clone();
        let http = http.clone();
        let config_table = config_table.clone();
        async move { handle(event, dynamo, http, config_table).await }
    }))
    .await
}

async fn handle(
    event: LambdaEvent<Value>,
    dynamo: aws_sdk_dynamodb::Client,
    http: reqwest::Client,
    config_table: String,
) -> Result<SqsBatchResponse, Error> {
    let sqs: SqsEvent = serde_json::from_value(event.payload)?;
    let mut failures = Vec::new();

    for record in sqs.records {
        match process_one(&dynamo, &http, &config_table, &record.body).await {
            Ok(()) => {}
            Err(_) => {
                tracing::warn!(message_id = %record.message_id, "callback delivery failed");
                failures.push(BatchItemFailure {
                    item_identifier: record.message_id,
                });
            }
        }
    }

    Ok(SqsBatchResponse {
        batch_item_failures: failures,
    })
}

async fn process_one(
    dynamo: &aws_sdk_dynamodb::Client,
    http: &reqwest::Client,
    config_table: &str,
    body: &str,
) -> Result<(), ()> {
    let msg: CallbackMessage = serde_json::from_str(body).map_err(|_| ())?;
    let terminal = load_terminal(dynamo, config_table, &msg.terminal_id).await?;
    if !https_webhook_ok(&terminal.webhook_url) {
        return Err(());
    }
    let payload = webhook_payload(&msg).map_err(|_| ())?;
    let signature = sign_webhook(&terminal.webhook_secret, &payload);
    let response = http
        .post(&terminal.webhook_url)
        .header("content-type", "application/json")
        .header("x-posmos-signature", signature)
        .body(payload)
        .send()
        .await
        .map_err(|_| ())?;
    if delivery_succeeded(response.status().as_u16()) {
        Ok(())
    } else {
        Err(())
    }
}

async fn load_terminal(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    terminal_id: &str,
) -> Result<TerminalCallback, ()> {
    let out = dynamo
        .get_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("TERMINAL#{terminal_id}")))
        .key("sk", AttributeValue::S("META".to_string()))
        .send()
        .await
        .map_err(|_| ())?;
    let item = out.item.ok_or(())?;
    let enabled = item
        .get("enabled")
        .and_then(|v| v.as_bool().ok().copied())
        .unwrap_or(false);
    if !enabled {
        return Err(());
    }
    Ok(TerminalCallback {
        webhook_url: item
            .get("webhook_url")
            .and_then(|v| v.as_s().ok().cloned())
            .ok_or(())?,
        webhook_secret: item
            .get("webhook_secret")
            .and_then(|v| v.as_s().ok().cloned())
            .ok_or(())?,
    })
}

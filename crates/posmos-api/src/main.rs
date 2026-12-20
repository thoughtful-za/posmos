use std::collections::HashMap;
use std::sync::Arc;

use lambda_http::{run, service_fn, Body, Error, Request, Response};
use posmos_api::aws::{
    required_env, AwsCallbackQueue, AwsConfigStore, AwsFaultStore, AwsMediaStore, AwsScanStore,
};
use posmos_api::handler::{ApiRequest, ApiState};

#[tokio::main]
async fn main() -> Result<(), Error> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .without_time()
        .init();

    let config_table = required_env("CONFIG_TABLE").map_err(Error::from)?;
    let scans_table = required_env("SCANS_TABLE").map_err(Error::from)?;
    let faults_table = required_env("FAULTS_TABLE").map_err(Error::from)?;
    let media_bucket = required_env("MEDIA_BUCKET").map_err(Error::from)?;
    let callbacks_queue = required_env("CALLBACKS_QUEUE_URL").map_err(Error::from)?;

    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let s3 = aws_sdk_s3::Client::new(&shared);
    let sqs = aws_sdk_sqs::Client::new(&shared);

    let state = Arc::new(ApiState {
        config: Arc::new(AwsConfigStore::new(dynamo.clone(), config_table)),
        scans: Arc::new(AwsScanStore::new(dynamo.clone(), scans_table)),
        faults: Arc::new(AwsFaultStore::new(dynamo, faults_table)),
        media: Arc::new(AwsMediaStore::new(s3, media_bucket)),
        queue: Arc::new(AwsCallbackQueue::new(sqs, callbacks_queue)),
    });

    run(service_fn(move |req: Request| {
        let state = state.clone();
        async move { dispatch(state, req).await }
    }))
    .await
}

async fn dispatch<C, S, F, M, Q>(
    state: Arc<ApiState<C, S, F, M, Q>>,
    req: Request,
) -> Result<Response<Body>, Error>
where
    C: posmos_api::store::ConfigStore,
    S: posmos_api::store::ScanStore,
    F: posmos_api::store::FaultStore,
    M: posmos_api::store::MediaStore,
    Q: posmos_api::store::CallbackQueue,
{
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let mut headers = HashMap::new();
    for (k, v) in req.headers().iter() {
        if let Ok(val) = v.to_str() {
            headers.insert(k.as_str().to_string(), val.to_string());
        }
    }
    let body = match req.body() {
        Body::Empty => Vec::new(),
        Body::Text(t) => t.as_bytes().to_vec(),
        Body::Binary(b) => b.clone(),
        _ => Vec::new(),
    };

    tracing::info!(method = %method, path = %path, body_len = body.len(), "request");

    let api_resp = state
        .handle(ApiRequest {
            method,
            path,
            headers,
            body,
            now_unix: chrono::Utc::now().timestamp(),
        })
        .await;

    let mut builder = Response::builder()
        .status(api_resp.status)
        .header("content-type", "application/json")
        .header("cache-control", "no-store");
    if api_resp.status == 401 {
        builder = builder.header("www-authenticate", "Bearer");
    }
    Ok(builder.body(Body::Binary(api_resp.body))?)
}

use std::collections::HashMap;
use std::sync::Arc;

use lambda_http::{run, service_fn, Body, Error, Request, RequestExt, Response};
use posmos_api::aws::{
    required_env, AwsCallbackQueue, AwsConfigStore, AwsDeliveryStore, AwsFaultStore, AwsLimitStore,
    AwsMediaStore, AwsScanStore, AwsSettlementStore,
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
    let deliveries_table = required_env("DELIVERIES_TABLE").map_err(Error::from)?;
    let settlement_table = required_env("SETTLEMENT_TABLE").map_err(Error::from)?;
    let limits_table = required_env("CHECK_LIMITS_TABLE").map_err(Error::from)?;

    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let s3 = aws_sdk_s3::Client::new(&shared);
    let sqs = aws_sdk_sqs::Client::new(&shared);

    let state = Arc::new(ApiState {
        config: Arc::new(AwsConfigStore::new(dynamo.clone(), config_table)),
        scans: Arc::new(AwsScanStore::new(dynamo.clone(), scans_table.clone())),
        faults: Arc::new(AwsFaultStore::new(dynamo.clone(), faults_table)),
        media: Arc::new(AwsMediaStore::new(s3, media_bucket)),
        queue: Arc::new(AwsCallbackQueue::new(sqs, callbacks_queue)),
        deliveries: Arc::new(AwsDeliveryStore::new(
            dynamo.clone(),
            deliveries_table.clone(),
        )),
        limits: Arc::new(AwsLimitStore::new(dynamo.clone(), limits_table)),
        settlements: Arc::new(AwsSettlementStore::new(
            dynamo.clone(),
            settlement_table.clone(),
        )),
        atomic: Arc::new(posmos_api::aws::AwsAtomicStore::new(
            dynamo,
            scans_table,
            settlement_table,
            deliveries_table,
        )),
        origin_verify_secret: posmos_api::ip::load_origin_verify_secret(),
    });

    run(service_fn(move |req: Request| {
        let state = state.clone();
        async move { dispatch(state, req).await }
    }))
    .await
}

#[allow(clippy::type_complexity)]
async fn dispatch<C, S, F, M, Q, D, L, T, A>(
    state: Arc<ApiState<C, S, F, M, Q, D, L, T, A>>,
    req: Request,
) -> Result<Response<Body>, Error>
where
    C: posmos_api::store::ConfigStore,
    S: posmos_api::store::ScanStore,
    F: posmos_api::store::FaultStore,
    M: posmos_api::store::MediaStore,
    Q: posmos_api::store::CallbackQueue,
    D: posmos_api::store::DeliveryStore,
    L: posmos_api::store::LimitStore,
    T: posmos_api::store::SettlementStore,
    A: posmos_api::store::AtomicStore,
{
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let source_ip = source_ip_from_request(&req);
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
            source_ip,
        })
        .await;

    let mut builder = Response::builder()
        .status(api_resp.status)
        .header("content-type", "application/json");
    if !api_resp
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("cache-control"))
    {
        builder = builder.header("cache-control", "no-store");
    }
    if api_resp.status == 401 {
        builder = builder.header("www-authenticate", "Bearer");
    }
    for (name, value) in api_resp.headers {
        builder = builder.header(name, value);
    }
    Ok(builder.body(Body::Binary(api_resp.body))?)
}

fn source_ip_from_request(req: &Request) -> Option<String> {
    match req.request_context_ref() {
        Some(lambda_http::request::RequestContext::ApiGatewayV1(ctx)) => {
            ctx.identity.source_ip.clone()
        }
        Some(lambda_http::request::RequestContext::ApiGatewayV2(ctx)) => ctx.http.source_ip.clone(),
        _ => None,
    }
}

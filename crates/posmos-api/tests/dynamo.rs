use aws_sdk_dynamodb::config::{Credentials, Region};
use posmos_api::aws::{AwsConfigStore, AwsDeliveryStore, AwsScanStore, AwsSettlementStore};
use posmos_api::dynamo_local::{create_tables, table_name};
use posmos_api::models::{
    CheckStatus, DeliveryRecord, DeliveryState, ScanOutcome, ScanRecord, SettlementRow,
};
use posmos_api::schema::{CONFIG_TABLE, DELIVERIES_TABLE, SCANS_TABLE, SETTLEMENT_TABLE};
use posmos_api::store::{ConfigStore, DeliveryStore, ScanStore, SettlementStore};

async fn client() -> aws_sdk_dynamodb::Client {
    let endpoint = std::env::var("DYNAMODB_ENDPOINT")
        .expect("DYNAMODB_ENDPOINT is required; DynamoDB Local tests must not skip");
    let conf = aws_sdk_dynamodb::Config::builder()
        .behavior_version_latest()
        .region(Region::new("af-south-1"))
        .endpoint_url(endpoint)
        .credentials_provider(Credentials::new("local", "local", None, None, "test"))
        .build();
    aws_sdk_dynamodb::Client::from_conf(conf)
}

fn sample_scan() -> ScanRecord {
    ScanRecord {
        dedup_key: "dedup-dynamo-1".into(),
        internal_id: "2f67e198-6734-4764-886a-0ef81c3f7bdc".into(),
        terminal_id: "TERM-DEMO-001".into(),
        amount_cents: 18750,
        currency: "XXX".into(),
        scanned_at: "2026-11-06T00:01:02Z".into(),
        outcome: ScanOutcome::Done,
        date_time: "2026-11-05T23:59:01".into(),
        uti: "12345678-9012-4aaa-8000-000000000001".into(),
        rrn: "123456789012".into(),
        auth_code: "A1B2C3".into(),
        response_code: "00".into(),
        masked_pan_last4: Some("1234".into()),
        tsn: Some("000042".into()),
        profile_id: "emv-thermal-v1".into(),
        video_object_key: Some("scans/demo/video.mp4".into()),
        terminal_known: true,
        check_status: CheckStatus::Loaded,
        vendor_id: Some("vendor-demo-a".into()),
        terminal_user: None,
        confirmed_at: None,
        callbacks_eligible: true,
        failure_reason: None,
        settled_amount_cents: None,
        event_seq: 1,
        review: false,
        receipt_day: "2026-11-05".into(),
        matched_row_id: None,
        tolerant_match: false,
        scanned_rrn: "123456789012".into(),
        scanned_auth_code: "A1B2C3".into(),
        settlement_rrn: None,
        duplicate_of: Some("11111111-2222-4333-8444-555555555555".into()),
        later_reading_json: Some("{\"rrn\":\"123456789012\"}".into()),
    }
}

#[tokio::test]
async fn dynamo_store_keeps_fields_and_lists_due_deliveries() {
    let client = client().await;
    let prefix = format!("t{}", uuid::Uuid::new_v4().simple());
    create_tables(&client, &prefix).await.unwrap();
    let scans = AwsScanStore::new(client.clone(), table_name(&prefix, SCANS_TABLE));
    let deliveries = AwsDeliveryStore::new(client.clone(), table_name(&prefix, DELIVERIES_TABLE));
    let settlements =
        AwsSettlementStore::new(client.clone(), table_name(&prefix, SETTLEMENT_TABLE));

    let scan = sample_scan();
    scans.put_if_absent(scan.clone()).await.unwrap();
    let mut next = scan.clone();
    next.check_status = CheckStatus::Confirmed;
    next.event_seq = 2;
    next.confirmed_at = Some("2026-11-06T08:00:00Z".into());
    scans.save_scan(&next, 1).await.unwrap();
    let stored = scans.get_by_dedup(&scan.dedup_key).await.unwrap();
    assert_eq!(
        stored.video_object_key.as_deref(),
        Some("scans/demo/video.mp4")
    );
    assert_eq!(stored.duplicate_of, scan.duplicate_of);
    assert_eq!(stored.later_reading_json, scan.later_reading_json);
    assert_eq!(stored.masked_pan_last4.as_deref(), Some("1234"));
    assert_eq!(stored.tsn.as_deref(), Some("000042"));
    assert_eq!(stored.check_status, CheckStatus::Confirmed);

    let mut stale = stored.clone();
    stale.check_status = CheckStatus::Loaded;
    stale.event_seq = 3;
    assert!(scans.save_scan(&stale, 2).await.is_err());
    let still = scans.get_by_dedup(&scan.dedup_key).await.unwrap();
    assert_eq!(still.check_status, CheckStatus::Confirmed);

    let delivery = DeliveryRecord {
        internal_id: scan.internal_id.clone(),
        method_id: "callback".into(),
        status: "loaded#-#1".into(),
        method_kind: "webhook".into(),
        dedup_key: scan.dedup_key.clone(),
        vendor_id: "vendor-demo-a".into(),
        state: DeliveryState::Pending,
        attempts: 0,
        last_http_status: None,
        last_attempt_at: None,
        delivered_at: None,
        external_ref: None,
        next_attempt_at: 10,
        first_attempt_at: None,
        created_at: 10,
        lease_until: 0,
        queued: false,
        queued_until: 0,
    };
    deliveries
        .put_pending(std::slice::from_ref(&delivery))
        .await
        .unwrap();
    deliveries
        .put_pending(std::slice::from_ref(&delivery))
        .await
        .unwrap();
    let due = deliveries.list_due(20).await.unwrap();
    assert_eq!(due.len(), 1);
    assert!(deliveries
        .claim_lease(&scan.internal_id, "callback", "loaded#-#1", 20, 65)
        .await
        .unwrap());
    assert!(!deliveries
        .claim_lease(&scan.internal_id, "callback", "loaded#-#1", 20, 65)
        .await
        .unwrap());

    settlements
        .put_if_absent(SettlementRow {
            source_row_id: "row-demo-1".into(),
            terminal_id: "TERM-DEMO-001".into(),
            rrn: "123456789012".into(),
            amount_cents: 18750,
            direction: "credit".into(),
            transaction_time: "2026-11-05T23:59:01+02:00".into(),
            settlement_date: "2026-11-05".into(),
            auth_code: Some("A1B2C3".into()),
        })
        .await
        .unwrap();
    let rows = settlements.list_by_day("2026-11-05").await.unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn dynamo_legacy_scan_without_event_seq_can_be_updated() {
    let client = client().await;
    let prefix = format!("L{}", uuid::Uuid::new_v4().simple());
    create_tables(&client, &prefix).await.unwrap();
    let table = table_name(&prefix, SCANS_TABLE);
    client
        .put_item()
        .table_name(&table)
        .item(
            "dedup_key",
            aws_sdk_dynamodb::types::AttributeValue::S("legacy-1".into()),
        )
        .item(
            "internal_id",
            aws_sdk_dynamodb::types::AttributeValue::S(
                "2f67e198-6734-4764-886a-0ef81c3f7bdc".into(),
            ),
        )
        .item(
            "terminal_id",
            aws_sdk_dynamodb::types::AttributeValue::S("TERM-DEMO-001".into()),
        )
        .send()
        .await
        .unwrap();
    let scans = AwsScanStore::new(client, table);
    let mut scan = scans.get_by_dedup("legacy-1").await.unwrap();
    assert_eq!(scan.check_status, CheckStatus::Loaded);
    assert_eq!(scan.event_seq, 1);
    scan.check_status = CheckStatus::Confirmed;
    scan.event_seq = 2;
    scans.save_scan(&scan, 1).await.unwrap();
    assert_eq!(
        scans.get_by_dedup("legacy-1").await.unwrap().check_status,
        CheckStatus::Confirmed
    );
}

#[tokio::test]
async fn dynamo_vendor_end_of_day_flag_round_trips_and_defaults_false() {
    let client = client().await;
    let prefix = format!("v{}", uuid::Uuid::new_v4().simple());
    create_tables(&client, &prefix).await.unwrap();
    let table = table_name(&prefix, CONFIG_TABLE);
    client
        .put_item()
        .table_name(&table)
        .item(
            "pk",
            aws_sdk_dynamodb::types::AttributeValue::S("VENDOR#vendor-demo-a".into()),
        )
        .item(
            "sk",
            aws_sdk_dynamodb::types::AttributeValue::S("META".into()),
        )
        .item(
            "vendor_id",
            aws_sdk_dynamodb::types::AttributeValue::S("vendor-demo-a".into()),
        )
        .item(
            "display_name",
            aws_sdk_dynamodb::types::AttributeValue::S("Demo Vendor A".into()),
        )
        .item(
            "enabled",
            aws_sdk_dynamodb::types::AttributeValue::Bool(true),
        )
        .item(
            "max_receipt_age_hours",
            aws_sdk_dynamodb::types::AttributeValue::N("72".into()),
        )
        .send()
        .await
        .unwrap();
    let config = AwsConfigStore::new(client.clone(), table.clone());
    let missing = config.vendor("vendor-demo-a").await.unwrap();
    assert_eq!(missing.max_receipt_age_hours, Some(72));
    assert!(!missing.receipt_age_until_end_of_day);

    client
        .update_item()
        .table_name(&table)
        .key(
            "pk",
            aws_sdk_dynamodb::types::AttributeValue::S("VENDOR#vendor-demo-a".into()),
        )
        .key(
            "sk",
            aws_sdk_dynamodb::types::AttributeValue::S("META".into()),
        )
        .update_expression("SET receipt_age_until_end_of_day = :e")
        .expression_attribute_values(":e", aws_sdk_dynamodb::types::AttributeValue::Bool(true))
        .send()
        .await
        .unwrap();
    let enabled = config.vendor("vendor-demo-a").await.unwrap();
    assert!(enabled.receipt_age_until_end_of_day);

    client
        .update_item()
        .table_name(&table)
        .key(
            "pk",
            aws_sdk_dynamodb::types::AttributeValue::S("VENDOR#vendor-demo-a".into()),
        )
        .key(
            "sk",
            aws_sdk_dynamodb::types::AttributeValue::S("META".into()),
        )
        .update_expression("REMOVE receipt_age_until_end_of_day")
        .send()
        .await
        .unwrap();
    let cleared = config.vendor("vendor-demo-a").await.unwrap();
    assert!(!cleared.receipt_age_until_end_of_day);
}

#[tokio::test]
async fn dynamo_terminal_round_trips_optional_terminal_user() {
    let client = client().await;
    let prefix = format!("u{}", uuid::Uuid::new_v4().simple());
    create_tables(&client, &prefix).await.unwrap();
    let table = table_name(&prefix, CONFIG_TABLE);
    client
        .put_item()
        .table_name(&table)
        .item(
            "pk",
            aws_sdk_dynamodb::types::AttributeValue::S("TERMINAL#TERM-DEMO-001".into()),
        )
        .item(
            "sk",
            aws_sdk_dynamodb::types::AttributeValue::S("META".into()),
        )
        .item(
            "enabled",
            aws_sdk_dynamodb::types::AttributeValue::Bool(true),
        )
        .item(
            "vendor_id",
            aws_sdk_dynamodb::types::AttributeValue::S("vendor-demo-a".into()),
        )
        .item(
            "currency",
            aws_sdk_dynamodb::types::AttributeValue::S("XXX".into()),
        )
        .send()
        .await
        .unwrap();
    let config = AwsConfigStore::new(client.clone(), table.clone());
    let missing = config.terminal("TERM-DEMO-001").await.unwrap();
    assert_eq!(missing.terminal_user, None);

    client
        .update_item()
        .table_name(&table)
        .key(
            "pk",
            aws_sdk_dynamodb::types::AttributeValue::S("TERMINAL#TERM-DEMO-001".into()),
        )
        .key(
            "sk",
            aws_sdk_dynamodb::types::AttributeValue::S("META".into()),
        )
        .update_expression("SET terminal_user = :u")
        .expression_attribute_values(
            ":u",
            aws_sdk_dynamodb::types::AttributeValue::S("till-demo-1".into()),
        )
        .send()
        .await
        .unwrap();
    let set = config.terminal("TERM-DEMO-001").await.unwrap();
    assert_eq!(set.terminal_user.as_deref(), Some("till-demo-1"));

    client
        .update_item()
        .table_name(&table)
        .key(
            "pk",
            aws_sdk_dynamodb::types::AttributeValue::S("TERMINAL#TERM-DEMO-001".into()),
        )
        .key(
            "sk",
            aws_sdk_dynamodb::types::AttributeValue::S("META".into()),
        )
        .update_expression("REMOVE terminal_user")
        .send()
        .await
        .unwrap();
    let cleared = config.terminal("TERM-DEMO-001").await.unwrap();
    assert_eq!(cleared.terminal_user, None);
}

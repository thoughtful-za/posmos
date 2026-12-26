use std::env;
use std::path::PathBuf;

use aws_sdk_dynamodb::types::AttributeValue;
use posmos_api::auth::sha256_hex;
use posmos_api::vendor_admin::{
    can_enable_another_key, format_terminal_show_line, generate_secret, hidden_secret,
    normalize_terminal_user, parse_max_age_update, parse_statuses, refuse_takeover,
    validate_callback_url, validate_display_name, validate_secrets_differ, validate_terminal_id,
    validate_vendor_id, write_secret_file,
};

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        return Err(usage());
    }
    let table = env::var("CONFIG_TABLE").map_err(|_| "CONFIG_TABLE is required".to_string())?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let cmd = args.remove(0);
    match cmd.as_str() {
        "create" => create(&dynamo, &table, &args).await,
        "rotate-key" => rotate_key(&dynamo, &table, &args).await,
        "rotate-callback-secret" => rotate_callback_secret(&dynamo, &table, &args).await,
        "add-terminal" => set_terminal(&dynamo, &table, &args, false).await,
        "move-terminal" => set_terminal(&dynamo, &table, &args, true).await,
        "set-terminal-user" => set_terminal_user(&dynamo, &table, &args).await,
        "remove-terminal" => remove_terminal(&dynamo, &table, &args).await,
        "set-name" => set_name(&dynamo, &table, &args).await,
        "set-callback" => set_callback(&dynamo, &table, &args).await,
        "clear-callback" => clear_callback(&dynamo, &table, &args).await,
        "enable" => set_enabled(&dynamo, &table, &args, true).await,
        "disable" => set_enabled(&dynamo, &table, &args, false).await,
        "show" => show(&dynamo, &table, &args).await,
        "list-review" => list_review().await,
        "settle-review" => settle_review_cmd(&args).await,
        "revoke-key" => revoke_key(&dynamo, &table, &args).await,
        "set-max-age" => set_max_age(&dynamo, &table, &args).await,
        _ => Err(usage()),
    }
}

fn usage() -> String {
    "usage: posmos-vendor <create|rotate-key|revoke-key|rotate-callback-secret|add-terminal|move-terminal|set-terminal-user|remove-terminal|set-name|set-callback|clear-callback|set-max-age|enable|disable|show|list-review|settle-review> ...".into()
}

async fn list_review() -> Result<(), String> {
    let scans_table = env::var("SCANS_TABLE").map_err(|_| "SCANS_TABLE is required".to_string())?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let scans = posmos_api::aws::AwsScanStore::new(dynamo, scans_table);
    let rows = posmos_api::store::ScanStore::list_reviews(&scans)
        .await
        .map_err(|_| "could not list review payments".to_string())?;
    for scan in rows {
        println!(
            "payment_id={} day={} terminal_id={} status={}",
            scan.internal_id,
            scan.receipt_day,
            scan.terminal_id,
            scan.public_status()
        );
    }
    Ok(())
}

async fn settle_review_cmd(args: &[String]) -> Result<(), String> {
    let payment_id = flag(args, "--payment-id").ok_or("--payment-id is required")?;
    let decision = flag(args, "--as").ok_or("--as confirmed|failed is required")?;
    let confirm = match decision.as_str() {
        "confirmed" => true,
        "failed" => false,
        _ => return Err("--as must be confirmed or failed".into()),
    };
    let row_id = flag(args, "--row-id");
    if confirm && row_id.as_deref().unwrap_or("").is_empty() {
        return Err("--row-id is required when confirming a review".into());
    }
    let config_table =
        env::var("CONFIG_TABLE").map_err(|_| "CONFIG_TABLE is required".to_string())?;
    let scans_table = env::var("SCANS_TABLE").map_err(|_| "SCANS_TABLE is required".to_string())?;
    let deliveries_table =
        env::var("DELIVERIES_TABLE").map_err(|_| "DELIVERIES_TABLE is required".to_string())?;
    let queue_url = env::var("CALLBACKS_QUEUE_URL")
        .map_err(|_| "CALLBACKS_QUEUE_URL is required".to_string())?;
    let shared = aws_config::load_from_env().await;
    let dynamo = aws_sdk_dynamodb::Client::new(&shared);
    let sqs = aws_sdk_sqs::Client::new(&shared);
    let settlement_table =
        env::var("SETTLEMENT_TABLE").map_err(|_| "SETTLEMENT_TABLE is required".to_string())?;
    posmos_api::settlement::settle_review(
        &posmos_api::aws::AwsScanStore::new(dynamo.clone(), scans_table.clone()),
        &posmos_api::aws::AwsSettlementStore::new(dynamo.clone(), settlement_table.clone()),
        &posmos_api::aws::AwsConfigStore::new(dynamo.clone(), config_table),
        &posmos_api::aws::AwsDeliveryStore::new(dynamo.clone(), deliveries_table.clone()),
        &posmos_api::aws::AwsCallbackQueue::new(sqs, queue_url),
        &posmos_api::aws::AwsAtomicStore::new(
            dynamo,
            scans_table,
            settlement_table,
            deliveries_table,
        ),
        &payment_id,
        confirm,
        row_id.as_deref(),
    )
    .await
    .map_err(|_| "could not settle review payment".to_string())?;
    println!("payment {payment_id} settled as {decision}");
    Ok(())
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

async fn create(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    let name = flag(args, "--name").ok_or("--name is required")?;
    let out = PathBuf::from(flag(args, "--secret-file").ok_or("--secret-file is required")?);
    validate_vendor_id(&vendor_id).map_err(err)?;
    validate_display_name(&name).map_err(err)?;
    let name = name.trim().to_string();
    let token = generate_secret();
    let hmac = generate_secret();
    let key_id = "key-1".to_string();
    dynamo
        .put_item()
        .table_name(table)
        .item("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .item("sk", AttributeValue::S("META".into()))
        .item("vendor_id", AttributeValue::S(vendor_id.clone()))
        .item("display_name", AttributeValue::S(name))
        .item("enabled", AttributeValue::Bool(true))
        .condition_expression("attribute_not_exists(pk)")
        .send()
        .await
        .map_err(|_| "could not create vendor".to_string())?;
    put_key(dynamo, table, &vendor_id, &key_id, &token, &hmac).await?;
    write_secret_file(
        &out,
        &format!("vendor_id={vendor_id}\nkey_id={key_id}\ntoken={token}\nhmac_secret={hmac}\n"),
    )
    .map_err(err)?;
    println!("created vendor {vendor_id}; secrets written to owner-only file");
    Ok(())
}

async fn rotate_key(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    let out = PathBuf::from(flag(args, "--secret-file").ok_or("--secret-file is required")?);
    validate_vendor_id(&vendor_id).map_err(err)?;
    let keys = list_keys(dynamo, table, &vendor_id).await?;
    let enabled: Vec<bool> = keys.iter().map(|k| k.2).collect();
    can_enable_another_key(&enabled).map_err(err)?;
    let key_id = format!("key-{}", keys.len() + 1);
    let token = generate_secret();
    let hmac = generate_secret();
    if let Some(vendor) = get_vendor(dynamo, table, &vendor_id).await? {
        if let Some(callback) = vendor.callback_secret {
            validate_secrets_differ(&hmac, &callback).map_err(err)?;
        }
    }
    put_key(dynamo, table, &vendor_id, &key_id, &token, &hmac).await?;
    write_secret_file(
        &out,
        &format!("vendor_id={vendor_id}\nkey_id={key_id}\ntoken={token}\nhmac_secret={hmac}\n"),
    )
    .map_err(err)?;
    println!("rotated key for {vendor_id}; secrets written to owner-only file");
    Ok(())
}

async fn rotate_callback_secret(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    let out = PathBuf::from(flag(args, "--secret-file").ok_or("--secret-file is required")?);
    validate_vendor_id(&vendor_id).map_err(err)?;
    let secret = generate_secret();
    for key in list_keys(dynamo, table, &vendor_id).await? {
        validate_secrets_differ(&key.1, &secret).map_err(err)?;
    }
    dynamo
        .update_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .update_expression("SET callback_secret = :s")
        .expression_attribute_values(":s", AttributeValue::S(secret.clone()))
        .send()
        .await
        .map_err(|_| "could not store callback secret".to_string())?;
    write_secret_file(
        &out,
        &format!("vendor_id={vendor_id}\ncallback_secret={secret}\n"),
    )
    .map_err(err)?;
    println!("callback secret rotated; secret written to owner-only file");
    Ok(())
}

async fn set_terminal(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
    moving: bool,
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    let terminal_id = flag(args, "--terminal").ok_or("--terminal is required")?;
    let currency = flag(args, "--currency").unwrap_or_else(|| "ZAR".into());
    validate_vendor_id(&vendor_id).map_err(err)?;
    validate_terminal_id(&terminal_id).map_err(err)?;
    if get_vendor(dynamo, table, &vendor_id).await?.is_none() {
        return Err("vendor not found".into());
    }
    let current = get_terminal(dynamo, table, &terminal_id).await?;
    let _ = moving;
    refuse_takeover(
        current.as_ref().and_then(|t| t.vendor_id.as_deref()),
        &vendor_id,
        has_flag(args, "--force"),
    )
    .map_err(err)?;
    let terminal_user = match flag(args, "--terminal-user") {
        Some(raw) => normalize_terminal_user(&raw).map_err(err)?,
        None => current.and_then(|t| t.terminal_user),
    };
    let mut put = dynamo
        .put_item()
        .table_name(table)
        .item("pk", AttributeValue::S(format!("TERMINAL#{terminal_id}")))
        .item("sk", AttributeValue::S("META".into()))
        .item("enabled", AttributeValue::Bool(true))
        .item("vendor_id", AttributeValue::S(vendor_id.clone()))
        .item("currency", AttributeValue::S(currency));
    if let Some(user) = &terminal_user {
        put = put.item("terminal_user", AttributeValue::S(user.clone()));
    }
    put.send()
        .await
        .map_err(|_| "could not write terminal".to_string())?;
    println!("terminal {terminal_id} assigned to {vendor_id}");
    Ok(())
}

async fn set_terminal_user(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let terminal_id = flag(args, "--terminal").ok_or("--terminal is required")?;
    validate_terminal_id(&terminal_id).map_err(err)?;
    if get_terminal(dynamo, table, &terminal_id).await?.is_none() {
        return Err("terminal not found".into());
    }
    let clear = has_flag(args, "--clear");
    let user_flag = flag(args, "--user");
    if clear && user_flag.is_some() {
        return Err("--clear cannot be combined with --user".into());
    }
    let terminal_user = if clear {
        None
    } else {
        let raw = user_flag.ok_or("--user is required")?;
        normalize_terminal_user(&raw).map_err(err)?
    };
    if let Some(user) = terminal_user {
        dynamo
            .update_item()
            .table_name(table)
            .key("pk", AttributeValue::S(format!("TERMINAL#{terminal_id}")))
            .key("sk", AttributeValue::S("META".into()))
            .update_expression("SET terminal_user = :u")
            .expression_attribute_values(":u", AttributeValue::S(user.clone()))
            .send()
            .await
            .map_err(|_| "could not set terminal user".to_string())?;
        println!("terminal {terminal_id} terminal_user={user}");
    } else {
        dynamo
            .update_item()
            .table_name(table)
            .key("pk", AttributeValue::S(format!("TERMINAL#{terminal_id}")))
            .key("sk", AttributeValue::S("META".into()))
            .update_expression("REMOVE terminal_user")
            .send()
            .await
            .map_err(|_| "could not clear terminal user".to_string())?;
        println!("terminal {terminal_id} terminal_user cleared");
    }
    Ok(())
}

async fn set_name(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    let name = flag(args, "--name").ok_or("--name is required")?;
    validate_vendor_id(&vendor_id).map_err(err)?;
    validate_display_name(&name).map_err(err)?;
    if get_vendor(dynamo, table, &vendor_id).await?.is_none() {
        return Err("vendor not found".into());
    }
    let name = name.trim().to_string();
    dynamo
        .update_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .update_expression("SET display_name = :n")
        .expression_attribute_values(":n", AttributeValue::S(name.clone()))
        .send()
        .await
        .map_err(|_| "could not set display name".to_string())?;
    println!("display_name set for {vendor_id}");
    Ok(())
}

async fn remove_terminal(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let terminal_id = flag(args, "--terminal").ok_or("--terminal is required")?;
    validate_terminal_id(&terminal_id).map_err(err)?;
    dynamo
        .update_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("TERMINAL#{terminal_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .update_expression("REMOVE vendor_id")
        .send()
        .await
        .map_err(|_| "could not remove terminal".to_string())?;
    println!("terminal {terminal_id} removed from its vendor");
    Ok(())
}

async fn set_callback(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    let url = flag(args, "--url").ok_or("--url is required")?;
    validate_vendor_id(&vendor_id).map_err(err)?;
    validate_callback_url(&url).map_err(err)?;
    let statuses = parse_statuses(flag(args, "--statuses").as_deref()).map_err(err)?;
    let vendor = get_vendor(dynamo, table, &vendor_id)
        .await?
        .ok_or("vendor not found")?;
    if vendor.callback_secret.is_none() {
        return Err("set a callback secret before the callback URL".into());
    }
    let status_list = if statuses.is_empty() {
        vec![
            "loaded".to_string(),
            "confirmed".to_string(),
            "failed".to_string(),
        ]
    } else {
        statuses.iter().map(|s| s.as_str().to_string()).collect()
    };
    dynamo
        .update_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .update_expression("SET callback_url = :u, callback_statuses = :st")
        .expression_attribute_values(":u", AttributeValue::S(url))
        .expression_attribute_values(":st", AttributeValue::Ss(status_list))
        .send()
        .await
        .map_err(|_| "could not set callback URL".to_string())?;
    println!("callback URL set for {vendor_id}; existing scans are not sent");
    Ok(())
}

async fn clear_callback(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    validate_vendor_id(&vendor_id).map_err(err)?;
    dynamo
        .update_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .update_expression("REMOVE callback_url")
        .send()
        .await
        .map_err(|_| "could not clear callback URL".to_string())?;
    println!("callback URL cleared for {vendor_id}");
    Ok(())
}

async fn set_enabled(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
    enabled: bool,
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    validate_vendor_id(&vendor_id).map_err(err)?;
    dynamo
        .update_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .update_expression("SET enabled = :e")
        .expression_attribute_values(":e", AttributeValue::Bool(enabled))
        .send()
        .await
        .map_err(|_| "could not update vendor".to_string())?;
    println!("vendor {vendor_id} enabled={enabled}");
    Ok(())
}

async fn show(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    validate_vendor_id(&vendor_id).map_err(err)?;
    let vendor = get_vendor(dynamo, table, &vendor_id)
        .await?
        .ok_or("vendor not found")?;
    println!("vendor_id={}", vendor.vendor_id);
    println!("display_name={}", vendor.display_name);
    println!("enabled={}", vendor.enabled);
    println!(
        "max_receipt_age_hours={}",
        vendor
            .max_receipt_age_hours
            .map(|hours| hours.to_string())
            .unwrap_or_else(|| "(global)".into())
    );
    println!(
        "receipt_age_until_end_of_day={}",
        vendor.receipt_age_until_end_of_day
    );
    println!(
        "callback_url={}",
        vendor.callback_url.unwrap_or_else(|| "(none)".into())
    );
    println!(
        "callback_secret={}",
        hidden_secret(vendor.callback_secret.is_some())
    );
    for key in list_keys(dynamo, table, &vendor_id).await? {
        println!(
            "key_id={} enabled={} hmac_secret={}",
            key.0,
            key.2,
            hidden_secret(true)
        );
    }
    for terminal in list_terminals(dynamo, table, &vendor_id).await? {
        println!(
            "{}",
            format_terminal_show_line(
                &terminal.terminal_id,
                terminal.enabled,
                &terminal.currency,
                terminal.terminal_user.as_deref(),
            )
        );
    }
    Ok(())
}

struct VendorView {
    vendor_id: String,
    display_name: String,
    enabled: bool,
    max_receipt_age_hours: Option<u32>,
    receipt_age_until_end_of_day: bool,
    callback_url: Option<String>,
    callback_secret: Option<String>,
}

async fn get_vendor(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    vendor_id: &str,
) -> Result<Option<VendorView>, String> {
    let out = dynamo
        .get_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .send()
        .await
        .map_err(|_| "read failed".to_string())?;
    Ok(out.item.map(|item| VendorView {
        vendor_id: vendor_id.to_string(),
        display_name: item
            .get("display_name")
            .and_then(|v| v.as_s().ok())
            .cloned()
            .unwrap_or_default(),
        enabled: item
            .get("enabled")
            .and_then(|v| v.as_bool().ok())
            .copied()
            .unwrap_or(false),
        max_receipt_age_hours: item
            .get("max_receipt_age_hours")
            .and_then(|v| v.as_n().ok())
            .and_then(|n| n.parse().ok()),
        receipt_age_until_end_of_day: item
            .get("receipt_age_until_end_of_day")
            .and_then(|v| v.as_bool().ok())
            .copied()
            .unwrap_or(false),
        callback_url: item
            .get("callback_url")
            .and_then(|v| v.as_s().ok())
            .cloned(),
        callback_secret: item
            .get("callback_secret")
            .and_then(|v| v.as_s().ok())
            .cloned(),
    }))
}

struct TerminalView {
    terminal_id: String,
    enabled: bool,
    vendor_id: Option<String>,
    currency: String,
    terminal_user: Option<String>,
}

fn terminal_view_from_item(
    terminal_id: &str,
    item: &std::collections::HashMap<String, AttributeValue>,
) -> TerminalView {
    TerminalView {
        terminal_id: terminal_id.to_string(),
        enabled: item
            .get("enabled")
            .and_then(|v| v.as_bool().ok())
            .copied()
            .unwrap_or(false),
        vendor_id: item
            .get("vendor_id")
            .and_then(|v| v.as_s().ok())
            .cloned()
            .filter(|s| !s.is_empty()),
        currency: item
            .get("currency")
            .and_then(|v| v.as_s().ok())
            .cloned()
            .unwrap_or_else(|| "XXX".into()),
        terminal_user: item
            .get("terminal_user")
            .and_then(|v| v.as_s().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    }
}

async fn get_terminal(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    terminal_id: &str,
) -> Result<Option<TerminalView>, String> {
    let out = dynamo
        .get_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("TERMINAL#{terminal_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .send()
        .await
        .map_err(|_| "read failed".to_string())?;
    Ok(out
        .item
        .map(|item| terminal_view_from_item(terminal_id, &item)))
}

async fn list_terminals(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    vendor_id: &str,
) -> Result<Vec<TerminalView>, String> {
    let mut terminals = Vec::new();
    let mut start = None;
    loop {
        let out = dynamo
            .scan()
            .table_name(table)
            .filter_expression("begins_with(pk, :prefix) AND vendor_id = :vendor")
            .expression_attribute_values(":prefix", AttributeValue::S("TERMINAL#".into()))
            .expression_attribute_values(":vendor", AttributeValue::S(vendor_id.to_string()))
            .set_exclusive_start_key(start)
            .send()
            .await
            .map_err(|_| "read failed".to_string())?;
        for item in out.items.unwrap_or_default() {
            let Some(pk) = item.get("pk").and_then(|v| v.as_s().ok()) else {
                continue;
            };
            let Some(terminal_id) = pk.strip_prefix("TERMINAL#") else {
                continue;
            };
            terminals.push(terminal_view_from_item(terminal_id, &item));
        }
        start = out.last_evaluated_key;
        if start.is_none() {
            break;
        }
    }
    terminals.sort_by(|a, b| a.terminal_id.cmp(&b.terminal_id));
    Ok(terminals)
}

async fn list_keys(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    vendor_id: &str,
) -> Result<Vec<(String, String, bool)>, String> {
    let out = dynamo
        .query()
        .table_name(table)
        .key_condition_expression("pk = :pk AND begins_with(sk, :sk)")
        .expression_attribute_values(":pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .expression_attribute_values(":sk", AttributeValue::S("KEY#".into()))
        .send()
        .await
        .map_err(|_| "read failed".to_string())?;
    Ok(out
        .items
        .unwrap_or_default()
        .into_iter()
        .map(|item| {
            (
                item.get("key_id")
                    .and_then(|v| v.as_s().ok())
                    .cloned()
                    .unwrap_or_default(),
                item.get("hmac_secret")
                    .and_then(|v| v.as_s().ok())
                    .cloned()
                    .unwrap_or_default(),
                item.get("enabled")
                    .and_then(|v| v.as_bool().ok())
                    .copied()
                    .unwrap_or(false),
            )
        })
        .collect())
}

async fn revoke_key(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let vendor_id = flag(args, "--id").ok_or("--id is required")?;
    let key_id = flag(args, "--key-id").ok_or("--key-id is required")?;
    validate_vendor_id(&vendor_id).map_err(err)?;
    dynamo
        .transact_write_items()
        .transact_items(
            aws_sdk_dynamodb::types::TransactWriteItem::builder()
                .update(
                    aws_sdk_dynamodb::types::Update::builder()
                        .table_name(table)
                        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
                        .key("sk", AttributeValue::S(format!("KEY#{key_id}")))
                        .update_expression("SET enabled = :e")
                        .expression_attribute_values(":e", AttributeValue::Bool(false))
                        .build()
                        .map_err(|_| "could not revoke key".to_string())?,
                )
                .build(),
        )
        .transact_items(
            aws_sdk_dynamodb::types::TransactWriteItem::builder()
                .update(
                    aws_sdk_dynamodb::types::Update::builder()
                        .table_name(table)
                        .key("pk", AttributeValue::S("AUTH".into()))
                        .key(
                            "sk",
                            AttributeValue::S(format!("VENDORKEY#{key_id}-{vendor_id}")),
                        )
                        .update_expression("SET enabled = :e")
                        .expression_attribute_values(":e", AttributeValue::Bool(false))
                        .build()
                        .map_err(|_| "could not revoke key".to_string())?,
                )
                .build(),
        )
        .send()
        .await
        .map_err(|_| "could not revoke key".to_string())?;
    println!("revoked key {key_id} for {vendor_id}");
    Ok(())
}

async fn set_max_age(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    args: &[String],
) -> Result<(), String> {
    let update = parse_max_age_update(args).map_err(err)?;
    let vendor_id = update.vendor_id;
    if update.clear {
        dynamo
            .update_item()
            .table_name(table)
            .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
            .key("sk", AttributeValue::S("META".into()))
            .update_expression("REMOVE max_receipt_age_hours, receipt_age_until_end_of_day")
            .send()
            .await
            .map_err(|_| "could not clear max receipt age".to_string())?;
        println!("max receipt age cleared for {vendor_id}");
        return Ok(());
    }
    let mut sets = Vec::new();
    let mut removes = Vec::new();
    if update.hours.is_some() {
        sets.push("max_receipt_age_hours = :h");
    }
    match update.until_end_of_day {
        Some(true) => sets.push("receipt_age_until_end_of_day = :e"),
        Some(false) => removes.push("receipt_age_until_end_of_day"),
        None => {}
    }
    let mut expression = String::new();
    if !sets.is_empty() {
        expression.push_str("SET ");
        expression.push_str(&sets.join(", "));
    }
    if !removes.is_empty() {
        if !expression.is_empty() {
            expression.push(' ');
        }
        expression.push_str("REMOVE ");
        expression.push_str(&removes.join(", "));
    }
    let mut request = dynamo
        .update_item()
        .table_name(table)
        .key("pk", AttributeValue::S(format!("VENDOR#{vendor_id}")))
        .key("sk", AttributeValue::S("META".into()))
        .update_expression(expression);
    if let Some(hours) = update.hours {
        request = request.expression_attribute_values(":h", AttributeValue::N(hours.to_string()));
    }
    if update.until_end_of_day == Some(true) {
        request = request.expression_attribute_values(":e", AttributeValue::Bool(true));
    }
    request
        .send()
        .await
        .map_err(|_| "could not set max receipt age".to_string())?;
    println!("max receipt age set for {vendor_id}");
    Ok(())
}

async fn put_key(
    dynamo: &aws_sdk_dynamodb::Client,
    table: &str,
    vendor_id: &str,
    key_id: &str,
    token: &str,
    hmac: &str,
) -> Result<(), String> {
    let hash = sha256_hex(token);
    let key_item = [
        ("pk", AttributeValue::S(format!("VENDOR#{vendor_id}"))),
        ("sk", AttributeValue::S(format!("KEY#{key_id}"))),
        ("key_id", AttributeValue::S(key_id.to_string())),
        ("vendor_id", AttributeValue::S(vendor_id.to_string())),
        ("token_sha256", AttributeValue::S(hash.clone())),
        ("hmac_secret", AttributeValue::S(hmac.to_string())),
        ("enabled", AttributeValue::Bool(true)),
    ];
    let index_item = [
        ("pk", AttributeValue::S("AUTH".into())),
        (
            "sk",
            AttributeValue::S(format!("VENDORKEY#{key_id}-{vendor_id}")),
        ),
        ("key_id", AttributeValue::S(key_id.to_string())),
        ("vendor_id", AttributeValue::S(vendor_id.to_string())),
        ("token_sha256", AttributeValue::S(hash)),
        ("hmac_secret", AttributeValue::S(hmac.to_string())),
        ("enabled", AttributeValue::Bool(true)),
    ];
    let mut key_put = aws_sdk_dynamodb::types::Put::builder()
        .table_name(table)
        .condition_expression("attribute_not_exists(pk)");
    for (k, v) in key_item {
        key_put = key_put.item(k, v);
    }
    let mut index_put = aws_sdk_dynamodb::types::Put::builder()
        .table_name(table)
        .condition_expression("attribute_not_exists(pk)");
    for (k, v) in index_item {
        index_put = index_put.item(k, v);
    }
    dynamo
        .transact_write_items()
        .transact_items(
            aws_sdk_dynamodb::types::TransactWriteItem::builder()
                .put(
                    key_put
                        .build()
                        .map_err(|_| "could not store key".to_string())?,
                )
                .build(),
        )
        .transact_items(
            aws_sdk_dynamodb::types::TransactWriteItem::builder()
                .put(
                    index_put
                        .build()
                        .map_err(|_| "could not store key".to_string())?,
                )
                .build(),
        )
        .send()
        .await
        .map_err(|_| "could not store key".to_string())?;
    Ok(())
}

fn err(e: posmos_api::vendor_admin::AdminError) -> String {
    match e {
        posmos_api::vendor_admin::AdminError::Invalid(m)
        | posmos_api::vendor_admin::AdminError::Conflict(m) => m,
    }
}

//! Create DynamoDB Local tables from the same schema the docs describe.

use aws_sdk_dynamodb::types::{
    AttributeDefinition, BillingMode, GlobalSecondaryIndex, KeySchemaElement, KeyType, Projection,
    ProjectionType, ScalarAttributeType,
};
use aws_sdk_dynamodb::Client;

use crate::schema::{TableSchema, TABLES};
use crate::store::StoreError;

pub async fn create_tables(client: &Client, prefix: &str) -> Result<(), StoreError> {
    static CREATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = CREATE_LOCK.lock().await;
    for table in TABLES {
        create_table(client, prefix, table).await?;
    }
    Ok(())
}

pub fn table_name(prefix: &str, schema_name: &str) -> String {
    format!("{prefix}-{schema_name}")
}

pub fn require_endpoint() -> String {
    std::env::var("DYNAMODB_ENDPOINT").unwrap_or_else(|_| {
        panic!("DYNAMODB_ENDPOINT is required; DynamoDB Local tests must not skip")
    })
}

pub async fn local_client() -> Client {
    let endpoint = require_endpoint();
    let conf = aws_sdk_dynamodb::Config::builder()
        .behavior_version_latest()
        .region(aws_sdk_dynamodb::config::Region::new("af-south-1"))
        .endpoint_url(endpoint)
        .credentials_provider(aws_sdk_dynamodb::config::Credentials::new(
            "local", "local", None, None, "test",
        ))
        .build();
    Client::from_conf(conf)
}

async fn create_table(
    client: &Client,
    prefix: &str,
    table: &TableSchema,
) -> Result<(), StoreError> {
    let name = table_name(prefix, table.name);
    let mut attrs = vec![attr(table.key.hash)];
    if let Some(range) = table.key.range {
        attrs.push(attr(range));
    }
    for index in table.indexes {
        if !attrs.iter().any(|a| a.attribute_name() == index.hash) {
            attrs.push(attr(index.hash));
        }
        if let Some(range) = index.range {
            if !attrs.iter().any(|a| a.attribute_name() == range) {
                attrs.push(attr(range));
            }
        }
    }
    let mut key = vec![KeySchemaElement::builder()
        .attribute_name(table.key.hash)
        .key_type(KeyType::Hash)
        .build()
        .map_err(|_| StoreError::Backend)?];
    if let Some(range) = table.key.range {
        key.push(
            KeySchemaElement::builder()
                .attribute_name(range)
                .key_type(KeyType::Range)
                .build()
                .map_err(|_| StoreError::Backend)?,
        );
    }
    let mut req = client
        .create_table()
        .table_name(&name)
        .set_attribute_definitions(Some(attrs))
        .set_key_schema(Some(key))
        .billing_mode(BillingMode::PayPerRequest);
    for index in table.indexes {
        let mut index_key = vec![KeySchemaElement::builder()
            .attribute_name(index.hash)
            .key_type(KeyType::Hash)
            .build()
            .map_err(|_| StoreError::Backend)?];
        if let Some(range) = index.range {
            index_key.push(
                KeySchemaElement::builder()
                    .attribute_name(range)
                    .key_type(KeyType::Range)
                    .build()
                    .map_err(|_| StoreError::Backend)?,
            );
        }
        req = req.global_secondary_indexes(
            GlobalSecondaryIndex::builder()
                .index_name(index.name)
                .set_key_schema(Some(index_key))
                .projection(
                    Projection::builder()
                        .projection_type(ProjectionType::All)
                        .build(),
                )
                .build()
                .map_err(|_| StoreError::Backend)?,
        );
    }
    match req.send().await {
        Ok(_) => {}
        Err(err) => {
            let text = err.to_string();
            if !text.contains("ResourceInUse") {
                return Err(StoreError::Backend);
            }
        }
    }
    for _ in 0..40 {
        let desc = client
            .describe_table()
            .table_name(&name)
            .send()
            .await
            .map_err(|_| StoreError::Backend)?;
        let table = desc.table.ok_or(StoreError::Backend)?;
        let table_ready =
            table.table_status() == Some(&aws_sdk_dynamodb::types::TableStatus::Active);
        let indexes_ready = table.global_secondary_indexes().iter().all(|index| {
            index.index_status() == Some(&aws_sdk_dynamodb::types::IndexStatus::Active)
        });
        if table_ready && indexes_ready {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    Err(StoreError::Backend)
}

fn attr(name: &str) -> AttributeDefinition {
    let ty = if name == "next_attempt_at" {
        ScalarAttributeType::N
    } else {
        ScalarAttributeType::S
    };
    AttributeDefinition::builder()
        .attribute_name(name)
        .attribute_type(ty)
        .build()
        .expect("attribute")
}

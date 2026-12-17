use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use opendal::Operator;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use sqlx::prelude::*;
use tokio::sync::RwLock;

use super::Error;

/// Storage backend in the db
#[derive(Debug, FromRow)]
struct DBStorageBackend {
    pub name: String,

    pub config: String,

    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub created_at: jiff::civil::DateTime,

    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub updated_at: jiff::civil::DateTime,
}

/// A storage backend we can store songs and images in
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/StorageBackend.ts")]
pub struct StorageBackend {
    pub name: String,

    pub config: StorageBackendConfig,

    #[ts(type = "string")]
    #[serde(skip_deserializing)]
    pub created_at: jiff::civil::DateTime,

    #[ts(type = "string")]
    #[serde(skip_deserializing)]
    pub updated_at: jiff::civil::DateTime,
}

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/StorageBackendConfig.ts")]
#[serde(rename_all = "camelCase")]
pub enum StorageBackendConfig {
    Fs(FsConfig),
    S3(S3Config),
}

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/FsConfig.ts")]
pub struct FsConfig {
    pub root: Arc<str>,
}

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/S3Config.ts")]
pub struct S3Config {
    pub access_key_id: Arc<str>,

    pub secret_access_key: Arc<str>,

    pub region: Arc<str>,

    pub bucket: Arc<str>,

    /// For S3 compatible services, AWS when unset
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub endpoint: Option<Arc<str>>,
}

impl DBStorageBackend {
    fn parse(self) -> Result<StorageBackend, Error> {
        Ok(StorageBackend {
            config: serde_json::from_str(&self.config)
                .map_err(|e| Error::Deserialize("storage_backends", e))?,
            created_at: self.created_at,
            name: self.name,
            updated_at: self.updated_at,
        })
    }
}

/// Stalled connections error out instead of hanging forever
const STORAGE_TIMEOUT: Duration = Duration::from_secs(60);
/// Per read or write call, a part can wait behind others on a slow link
const STORAGE_IO_TIMEOUT: Duration = Duration::from_secs(5 * 60);

impl StorageBackendConfig {
    pub fn operator(&self) -> Result<Operator, Error> {
        Ok(match self {
            StorageBackendConfig::Fs(fs_config) => {
                Operator::new(opendal::services::Fs::default().root(&fs_config.root)).unwrap()
            }
            StorageBackendConfig::S3(s3_config) => Operator::new({
                tracing::info!(
                    "Creating S3 operator with access_key_id: {}",
                    s3_config.access_key_id
                );

                let builder = opendal::services::S3::default()
                    .access_key_id(&s3_config.access_key_id)
                    .secret_access_key(&s3_config.secret_access_key)
                    .region(&s3_config.region)
                    .bucket(&s3_config.bucket)
                    .disable_config_load();
                match &s3_config.endpoint {
                    Some(endpoint) => builder.endpoint(endpoint),
                    None => builder,
                }
            })
            .unwrap(),
        }
        // Timeout goes before retry so each attempt gets its own. Generous for slow uplinks
        .layer(
            opendal::layers::TimeoutLayer::new()
                .with_timeout(STORAGE_TIMEOUT)
                .with_io_timeout(STORAGE_IO_TIMEOUT),
        )
        .layer(opendal::layers::RetryLayer::new())
        .layer(opendal::layers::TracingLayer::new())
        .layer(super::upload_progress::UploadProgressLayer)
        .layer(super::storage_reads::StorageReadsLayer))
    }
}

static OPERATORS: OnceLock<RwLock<FxHashMap<String, Operator>>> = OnceLock::new();

impl StorageBackend {
    pub async fn get_by_name(
        name: &str,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Option<Self>, Error> {
        sqlx::query_as!(
            DBStorageBackend,
            r#"
                SELECT * FROM storage_backends WHERE name = ?
                "#,
            name
        )
        .fetch_optional(executor)
        .await
        .map_err(|e| Error::Select("storage_backends", e))?
        .map(|db_ver| db_ver.parse())
        .transpose()
    }

    pub async fn try_insert_new(
        name: &str,
        config: &StorageBackendConfig,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<(), Error> {
        let config_json = serde_json::to_string(config).unwrap();
        sqlx::query!(
            r#"
		INSERT OR IGNORE INTO storage_backends(name, config)
		VALUES (?1, ?2)
		"#,
            name,
            config_json,
        )
        .execute(executor)
        .await
        .map_err(|e| Error::Insert("tags", e))
        .map(|_| ())
    }

    pub async fn update_config(
        name: &str,
        config: &StorageBackendConfig,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<(), Error> {
        let config_str = serde_json::to_string(config).unwrap();
        sqlx::query!(
            "UPDATE storage_backends SET config = $1 WHERE name = $2",
            config_str,
            name
        )
        .execute(executor)
        .await
        .map_err(|e| Error::Update("storage_backends", e))
        .map(|_| ())
    }

    pub async fn operator_by_name(
        name: &str,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Option<Operator>, Error> {
        let Some(backend) = Self::get_by_name(name, executor).await? else {
            return Ok(None);
        };

        Some(backend.operator().await).transpose()
    }

    pub async fn operator(&self) -> Result<Operator, Error> {
        let operators =
            OPERATORS.get_or_init(|| RwLock::new(FxHashMap::with_hasher(Default::default())));

        // Use cached operator if it exists
        if let Some(operator) = operators.read().await.get(&self.name).cloned() {
            tracing::debug!("Using cached operator for {}", self.name);
            return Ok(operator);
        }

        // Create new operator for backend
        tracing::info!("Creating new operator for {}", self.name);
        let new_operator = self.config.operator()?;
        operators
            .write()
            .await
            .insert(self.name.clone(), new_operator);

        Ok(operators.read().await.get(&self.name).cloned().unwrap())
    }
}

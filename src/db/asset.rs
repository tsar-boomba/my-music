use std::{
    path::Path,
    sync::{Arc, LazyLock, atomic::AtomicI64},
    time::{Duration, Instant},
};

use axum::body::Bytes;
use opendal::Operator;
use rustc_hash::FxHashMap;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Pool, prelude::*};
use tokio::{io::AsyncReadExt, sync::RwLock};

use super::{Error, StorageBackend, upload_progress::Tracked};

/// S3 multipart part size, it needs at least 5MiB
const PART_SIZE: usize = 8 * 1024 * 1024;
const PARTS_IN_FLIGHT: usize = 4;
const READ_SIZE: usize = 1024 * 1024;

/// A stored blob, audio or image
#[derive(Debug, Clone, FromRow, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Asset.ts")]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub id: i64,
    pub storage_backend_name: String,
    pub path: String,
    pub rev: i64,
    pub mime_type: String,
    pub size: Option<i64>,
    pub upload_sha256: Option<String>,
    pub codec: Option<String>,
    pub container: Option<String>,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bit_depth: Option<i64>,
    pub channels: Option<i64>,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub created_at: jiff::civil::DateTime,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub updated_at: jiff::civil::DateTime,
}

/// 6 days
const URL_VALID_FOR: Duration = Duration::from_secs(6 * 24 * 60 * 60);

/// Presigned urls by (asset id, rev)
static URL_CACHE: LazyLock<RwLock<FxHashMap<(i64, i64), (Instant, http::Uri)>>> =
    LazyLock::new(Default::default);

impl Asset {
    pub async fn get_all(
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Vec<Self>, Error> {
        sqlx::query_as!(Asset, "SELECT * FROM assets")
            .fetch_all(executor)
            .await
            .map_err(|e| Error::Select("assets", e))
    }

    pub async fn get_by_id(
        id: i64,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Option<Self>, Error> {
        sqlx::query_as!(Asset, "SELECT * FROM assets WHERE id = $1", id)
            .fetch_optional(executor)
            .await
            .map_err(|e| Error::Select("assets", e))
    }

    /// Deletes a cover and its sizes once nothing shows it
    pub async fn forget_unused_cover(cover_id: i64, conn: &mut super::Conn) -> Result<(), Error> {
        let in_use = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                SELECT 1 FROM albums WHERE cover_asset_id = $1
                UNION ALL SELECT 1 FROM tracks WHERE cover_asset_id = $1
            ) AS "in_use!: bool""#,
            cover_id
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| Error::Select("assets", e))?;
        if in_use {
            return Ok(());
        }

        let files = sqlx::query!(
            r#"
            SELECT id, storage_backend_name, path FROM assets
            WHERE id = $1 OR id IN (SELECT asset_id FROM asset_variants WHERE source_asset_id = $1)
            "#,
            cover_id
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| Error::Select("assets", e))?;
        for file in &files {
            crate::jobs::delete_blob_later(&file.storage_backend_name, &file.path, &mut *conn)
                .await?;
        }
        // Variants first, they reference the cover
        for file in files
            .iter()
            .filter(|f| f.id != cover_id)
            .chain(files.iter().filter(|f| f.id == cover_id))
        {
            sqlx::query!("DELETE FROM assets WHERE id = $1", file.id)
                .execute(&mut *conn)
                .await
                .map_err(|e| Error::Delete("assets", e))?;
        }
        Ok(())
    }

    /// Writes data to `media/` in the backend and inserts a row for it
    pub async fn store_new(
        backend: &StorageBackend,
        mime_type: &str,
        data: Bytes,
        executor: &Pool<super::DB>,
    ) -> Result<Self, Error> {
        let operator = backend.operator().await?;
        let size = data.len() as i64;
        let sha256 = sha256_hex(&data);
        // Insert first to get the id the path is built from
        let id = sqlx::query!(
            "INSERT INTO assets (storage_backend_name, path, mime_type, size, upload_sha256) VALUES ($1, '', $2, $3, $4)",
            backend.name,
            mime_type,
            size,
            sha256
        )
        .execute(executor)
        .await
        .map_err(|e| Error::Insert("assets", e))?
        .last_insert_rowid();

        let path = media_path(id, 0, mime_type);
        if let Err(err) = operator.write(&path, data).await {
            sqlx::query!("DELETE FROM assets WHERE id = $1", id)
                .execute(executor)
                .await
                .ok();
            return Err(Error::Storage(Box::new(err)));
        }

        sqlx::query!("UPDATE assets SET path = $1 WHERE id = $2", path, id)
            .execute(executor)
            .await
            .map_err(|e| Error::Update("assets", e))?;

        Self::get_by_id(id, executor)
            .await?
            .ok_or_else(|| Error::InvalidRow("assets", format!("asset {id} vanished")))
    }

    /// Streams a local file into storage, in concurrent multipart chunks where the backend
    /// has them
    pub async fn store_file(
        backend: &StorageBackend,
        mime_type: &str,
        file: &Path,
        sha256: &str,
        sent: Arc<AtomicI64>,
        executor: &Pool<super::DB>,
    ) -> Result<Self, Error> {
        let operator = backend.operator().await?;
        let size = tokio::fs::metadata(file).await?.len() as i64;
        let id = sqlx::query!(
            "INSERT INTO assets (storage_backend_name, path, mime_type, size, upload_sha256) VALUES ($1, '', $2, $3, $4)",
            backend.name,
            mime_type,
            size,
            sha256
        )
        .execute(executor)
        .await
        .map_err(|e| Error::Insert("assets", e))?
        .last_insert_rowid();

        let path = media_path(id, 0, mime_type);
        let tracked = Tracked::new(&path, sent);
        if let Err(err) = Self::stream_to(&operator, &path, file).await {
            sqlx::query!("DELETE FROM assets WHERE id = $1", id)
                .execute(executor)
                .await
                .ok();
            return Err(err);
        }
        tracked.finish(size);

        sqlx::query!("UPDATE assets SET path = $1 WHERE id = $2", path, id)
            .execute(executor)
            .await
            .map_err(|e| Error::Update("assets", e))?;

        Self::get_by_id(id, executor)
            .await?
            .ok_or_else(|| Error::InvalidRow("assets", format!("asset {id} vanished")))
    }

    async fn stream_to(operator: &Operator, path: &str, file: &Path) -> Result<(), Error> {
        let mut writer = operator
            .writer_with(path)
            .chunk(PART_SIZE)
            .concurrent(PARTS_IN_FLIGHT)
            .await
            .map_err(|e| Error::Storage(Box::new(e)))?;
        let res = async {
            let mut file = tokio::fs::File::open(file).await?;
            let mut buf = vec![0; READ_SIZE];
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                writer
                    .write(Bytes::copy_from_slice(&buf[..n]))
                    .await
                    .map_err(|e| Error::Storage(Box::new(e)))?;
            }
            writer
                .close()
                .await
                .map_err(|e| Error::Storage(Box::new(e)))?;
            Ok(())
        }
        .await;
        if res.is_err() {
            writer.abort().await.ok();
        }
        res
    }

    /// Reuses a cover with the same bytes, otherwise stores it and queues its sizes
    pub async fn find_or_store_cover(
        backend: &StorageBackend,
        data: Bytes,
        executor: &Pool<super::DB>,
    ) -> Result<Self, Error> {
        let sha256 = sha256_hex(&data);
        if let Some(asset) = sqlx::query_as!(
            Asset,
            r#"
            SELECT * FROM assets WHERE upload_sha256 = $1
            AND (id IN (SELECT cover_asset_id FROM albums) OR id IN (SELECT cover_asset_id FROM tracks))
            LIMIT 1
            "#,
            sha256
        )
        .fetch_optional(executor)
        .await
        .map_err(|e| Error::Select("assets", e))?
        {
            return Ok(asset);
        }

        let mime_type = image::guess_format(&data)
            .map(|f| f.to_mime_type())
            .unwrap_or("application/octet-stream");
        let asset = Self::store_new(backend, mime_type, data, executor).await?;
        crate::jobs::Job::CoverVariants { asset_id: asset.id }
            .enqueue(executor)
            .await?;
        Ok(asset)
    }

    pub async fn operator(
        &self,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Operator, Error> {
        let Some(operator) =
            StorageBackend::operator_by_name(&self.storage_backend_name, executor).await?
        else {
            // foreign key constraints should make this impossible
            unreachable!("asset has no associated backend!");
        };
        Ok(operator)
    }

    /// Presigned url for reading this asset, if its backend supports it
    pub async fn presigned_url(
        &self,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Option<http::Uri>, Error> {
        let key = (self.id, self.rev);
        if let Some((inserted_at, uri)) = URL_CACHE.read().await.get(&key)
            && inserted_at.elapsed() <= URL_VALID_FOR
        {
            return Ok(Some(uri.clone()));
        }

        let operator = self.operator(executor).await?;
        if !operator.info().capability().presign_read {
            return Ok(None);
        }

        // Actually expire later than the cache, to mitigate risk of returning an invalid url from cache
        let presigned = match operator
            .presign_read_with(
                &self.path,
                URL_VALID_FOR + Duration::from_secs((24 * 60 * 60) - 1),
            )
            .override_content_type(&self.mime_type)
            .override_cache_control(&format!(
                "private, max-age={}, immutable",
                URL_VALID_FOR.as_secs()
            ))
            .await
        {
            Ok(presigned) => presigned,
            Err(err) => {
                tracing::error!("error creating presigned url, falling back to api: {err:?}");
                return Ok(None);
            }
        };

        let uri = presigned.uri().clone();
        URL_CACHE
            .write()
            .await
            .insert(key, (Instant::now(), uri.clone()));
        Ok(Some(uri))
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn media_path(id: i64, rev: i64, mime_type: &str) -> String {
    format!("media/{id}-{rev}.{}", extension_for(mime_type))
}

fn extension_for(mime_type: &str) -> &str {
    match mime_type {
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/flac" => "flac",
        "audio/ogg" => "ogg",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        other => other.split_once('/').map_or("bin", |(_, sub)| sub),
    }
}

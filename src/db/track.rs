use serde::Serialize;
use sqlx::{Pool, prelude::*};

use super::{Asset, Error};
use crate::jobs::delete_blob_later;

#[derive(Debug, FromRow, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Track.ts")]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: i64,
    pub title: String,
    pub album_id: Option<i64>,
    pub disc_no: Option<i64>,
    pub track_no: Option<i64>,
    pub duration_ms: Option<i64>,
    /// Own art when it differs from the album's
    pub cover_asset_id: Option<i64>,
    /// Integrated loudness, LUFS
    pub loudness_lufs: Option<f64>,
    /// True peak, dBFS
    pub peak_dbfs: Option<f64>,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub created_at: jiff::civil::DateTime,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub updated_at: jiff::civil::DateTime,
}

/// A file for a track, either the original or a transcode
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Rendition.ts")]
#[serde(rename_all = "camelCase")]
pub struct Rendition {
    pub asset_id: i64,
    pub kind: String,
    pub mime_type: String,
    pub codec: Option<String>,
    /// mp4, flac, ogg...
    pub container: Option<String>,
    /// Probed from the file when the rendition doesn't say
    pub bitrate_kbps: Option<i64>,
    pub sample_rate: Option<i64>,
    /// Lossless only
    pub bit_depth: Option<i64>,
    /// Bytes, for how much downloading takes
    pub size: Option<i64>,
}

pub const ORIGINAL: &str = "original";
pub const OPUS: &str = "opus";

impl Track {
    pub async fn get_all(
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Vec<Self>, Error> {
        sqlx::query_as!(Track, "SELECT * FROM tracks")
            .fetch_all(executor)
            .await
            .map_err(|e| Error::Select("tracks", e))
    }

    pub async fn insert(
        title: &str,
        album_id: Option<i64>,
        conn: &mut super::Conn,
    ) -> Result<i64, Error> {
        sqlx::query!(
            "INSERT INTO tracks (title, album_id) VALUES ($1, $2)",
            title,
            album_id
        )
        .execute(conn)
        .await
        .map_err(|e| Error::Insert("tracks", e))
        .map(|r| r.last_insert_rowid())
    }

    pub async fn add_rendition(
        track_id: i64,
        asset_id: i64,
        kind: &str,
        bitrate_kbps: Option<i64>,
        conn: &mut super::Conn,
    ) -> Result<(), Error> {
        sqlx::query!(
            "INSERT INTO renditions (track_id, asset_id, kind, bitrate_kbps) VALUES ($1, $2, $3, $4)",
            track_id,
            asset_id,
            kind,
            bitrate_kbps
        )
        .execute(conn)
        .await
        .map_err(|e| Error::Insert("renditions", e))
        .map(|_| ())
    }

    pub async fn add_artists(
        track_id: i64,
        artist_ids: &[i64],
        conn: &mut super::Conn,
    ) -> Result<(), Error> {
        for (position, artist_id) in artist_ids.iter().enumerate() {
            let position = position as i64;
            sqlx::query!(
                "INSERT OR IGNORE INTO track_artists (track_id, artist_id, position) VALUES ($1, $2, $3)",
                track_id,
                artist_id,
                position
            )
            .execute(&mut *conn)
            .await
            .map_err(|e| Error::Insert("track_artists", e))?;
        }
        Ok(())
    }

    pub async fn renditions(
        track_id: i64,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Vec<Rendition>, Error> {
        sqlx::query_as!(
            Rendition,
            r#"
            SELECT r.asset_id, r.kind, a.mime_type, a.codec, a.container,
                COALESCE(r.bitrate_kbps, a.bitrate / 1000) AS bitrate_kbps,
                a.sample_rate, a.bit_depth, a.size
            FROM renditions r JOIN assets a ON a.id = r.asset_id
            WHERE r.track_id = $1
            "#,
            track_id
        )
        .fetch_all(executor)
        .await
        .map_err(|e| Error::Select("renditions", e))
    }

    pub async fn original_asset(
        track_id: i64,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Option<Asset>, Error> {
        sqlx::query_as!(
            Asset,
            r#"
            SELECT a.* FROM renditions r JOIN assets a ON a.id = r.asset_id
            WHERE r.track_id = $1 AND r.kind = 'original'
            LIMIT 1
            "#,
            track_id
        )
        .fetch_optional(executor)
        .await
        .map_err(|e| Error::Select("assets", e))
    }

    /// Deletes the assets of its renditions, of one kind or all, and their files later
    pub async fn delete_files(
        id: i64,
        kind: Option<&str>,
        conn: &mut super::Conn,
    ) -> Result<(), Error> {
        let files = sqlx::query!(
            r#"
            DELETE FROM assets WHERE id IN
                (SELECT asset_id FROM renditions WHERE track_id = $1 AND kind = COALESCE($2, kind))
            RETURNING storage_backend_name, path
            "#,
            id,
            kind
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| Error::Delete("assets", e))?;
        for file in files {
            delete_blob_later(&file.storage_backend_name, &file.path, &mut *conn).await?;
        }
        Ok(())
    }

    /// Deletes the track and its asset rows, files in `media/` get deleted later
    pub async fn delete_w_assets(id: i64, executor: &Pool<super::DB>) -> Result<(), Error> {
        let mut transaction = super::begin_write(executor)
            .await
            .map_err(|e| Error::Transaction("tracks", e))?;

        Self::delete_files(id, None, &mut transaction).await?;
        let cover_id = sqlx::query_scalar!(
            "DELETE FROM tracks WHERE id = $1 RETURNING cover_asset_id",
            id
        )
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|e| Error::Delete("tracks", e))?;
        if let Some(cover_id) = cover_id.flatten() {
            Asset::forget_unused_cover(cover_id, &mut transaction).await?;
        }

        transaction
            .commit()
            .await
            .map_err(|e| Error::Transaction("tracks", e))
    }
}

/// Picks the rendition to stream, opus unless the original is preferred
pub fn pick_rendition(renditions: &[Rendition], prefer_original: bool) -> Option<&Rendition> {
    let find = |kind: &str| renditions.iter().find(|r| r.kind == kind);
    if prefer_original {
        find(ORIGINAL).or_else(|| find(OPUS))
    } else {
        find(OPUS).or_else(|| find(ORIGINAL))
    }
}

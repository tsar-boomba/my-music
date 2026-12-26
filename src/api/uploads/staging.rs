//! Working out what a file that landed in staging is

use axum::body::Bytes;
use sqlx::{Pool, Sqlite};
use tokio::io::AsyncReadExt;

use super::{
    ALLOWED_MIME_TYPES, IMAGE_MIME_TYPES, UploadMeta, cover_path, downloads::unzip, sql,
    staging_path,
};
use crate::{ApiError, api::State, api::audio::get_metadata, db, jobs::media};

/// What a file in staging turned out to be
pub(super) enum Staged {
    Song(UploadMeta),
    Image,
    Duplicate(i64),
    Zip,
}

/// Settles a file that just landed in staging. A zip is opened in the
/// background into a file per song or cover, in its place
pub(super) async fn land(
    state: &State,
    session_id: i64,
    file_id: i64,
    name: &str,
    mime: Option<&str>,
) {
    let res = stage(state, file_id, name, mime).await;
    if !matches!(res, Ok(Staged::Zip)) {
        finish(state, file_id, res).await;
        return;
    }
    let res = sqlx::query!(
        "UPDATE upload_files SET status = 'unpacking' WHERE id = $1",
        file_id
    )
    .execute(&state.sqlite)
    .await;
    if let Err(err) = res {
        tracing::error!("error updating upload file {file_id}: {err:?}");
    }
    let state = state.clone();
    tokio::spawn(async move {
        let res = unzip(&state, session_id, file_id).await;
        tokio::fs::remove_file(staging_path(&state.config, file_id))
            .await
            .ok();
        // Done, its row is gone
        if let Err(err) = res {
            finish(&state, file_id, Err(err)).await;
        }
    });
}

/// Works out what a file in staging is from its type, name or first bytes,
/// recording its size and hash
pub(super) async fn stage(
    state: &State,
    file_id: i64,
    name: &str,
    mime: Option<&str>,
) -> Result<Staged, ApiError> {
    let path = staging_path(&state.config, file_id);
    let mut head = [0u8; 12];
    let size = {
        let mut file = tokio::fs::File::open(&path).await?;
        // Shorter files leave zeros, which match nothing
        let _ = file.read(&mut head).await?;
        file.metadata().await?.len() as i64
    };
    if size == 0 {
        return Err(ApiError::BadRequest(format!("{name} arrived empty")));
    }
    if head.starts_with(b"PK\x03\x04") {
        return Ok(Staged::Zip);
    }
    // Often just octet-stream, so the name or the bytes decide then
    let mime = mime
        .filter(|m| is_supported(m))
        .or_else(|| mime_for_name(name))
        .or_else(|| sniff_mime(&head))
        .ok_or_else(|| ApiError::BadRequest(format!("{name} isn't music or a cover")))?;

    let sha256 = media::sha256_file(&path)
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    sqlx::query!(
        "UPDATE upload_files SET name = $1, mime_type = $2, size = $3, sha256 = $4 WHERE id = $5",
        name,
        mime,
        size,
        sha256,
        file_id
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Update("upload_files", e))?;

    if let Some(track_id) = duplicate_of(&sha256, &state.sqlite).await? {
        return Ok(Staged::Duplicate(track_id));
    }
    if IMAGE_MIME_TYPES.contains(&mime) {
        let data = tokio::fs::read(&path).await?;
        image::guess_format(&data)
            .map_err(|_| ApiError::BadRequest("can't read this image".into()))?;
        return Ok(Staged::Image);
    }
    Ok(Staged::Song(read_tags(state, file_id, name, mime).await?))
}

/// Records how staging went, false if it was discarded meanwhile
pub(super) async fn finish(state: &State, file_id: i64, res: Result<Staged, ApiError>) -> bool {
    let (status, error, meta, duplicate) = match res {
        Ok(Staged::Song(meta)) => ("ready", None, Some(serde_json::to_string(&meta)), None),
        Ok(Staged::Image) => ("ready", None, None, None),
        Ok(Staged::Duplicate(track_id)) => {
            tokio::fs::remove_file(staging_path(&state.config, file_id))
                .await
                .ok();
            ("duplicate", None, None, Some(track_id))
        }
        Ok(Staged::Zip) => {
            let error = "zips in zips aren't opened".to_string();
            ("error", Some(error), None, None)
        }
        Err(err) => {
            tracing::warn!("upload file {file_id} failed: {err}");
            let error = match err {
                ApiError::BadRequest(msg) => msg,
                err => err.to_string(),
            };
            ("error", Some(error), None, None)
        }
    };
    let meta = meta.transpose().unwrap();
    let res = sqlx::query!(
        "UPDATE upload_files SET status = $1, error = $2, meta = $3, duplicate_of_track_id = $4 WHERE id = $5",
        status,
        error,
        meta,
        duplicate,
        file_id
    )
    .execute(&state.sqlite)
    .await;
    match res {
        Ok(done) if done.rows_affected() == 0 => {
            for path in [staging_path, cover_path] {
                tokio::fs::remove_file(path(&state.config, file_id))
                    .await
                    .ok();
            }
            return false;
        }
        Ok(_) => {}
        Err(err) => tracing::error!("error updating upload file {file_id}: {err:?}"),
    }
    true
}

/// Reads tags from a staged file, keeping its cover next to it
async fn read_tags(
    state: &State,
    file_id: i64,
    name: &str,
    mime: &str,
) -> Result<UploadMeta, ApiError> {
    let data = tokio::fs::read(staging_path(&state.config, file_id)).await?;
    // File name without extension when there's no title
    let fallback = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let parsed = get_metadata(Bytes::from(data), Some(fallback), Some(mime))
        .await
        .map_err(|_| ApiError::BadRequest("can't read this file".into()))?;

    let cover_mime = match &parsed.album_cover {
        Some(cover) => {
            tokio::fs::write(cover_path(&state.config, file_id), &cover.data).await?;
            Some(cover.mime_type.to_string())
        }
        None => None,
    };
    Ok(UploadMeta {
        title: parsed.title.as_deref().unwrap_or(fallback).to_string(),
        album: parsed.album.map(|a| a.to_string()),
        album_artists: parsed.album_artists,
        artists: parsed.artists.iter().map(|a| a.to_string()).collect(),
        track_no: parsed.track_no,
        disc_no: parsed.disc_no,
        year: parsed.year,
        has_cover: cover_mime.is_some(),
        cover_mime,
    })
}

/// Music and covers by extension, what zips and bare links are read by
pub(super) fn mime_for_name(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => return None,
    })
}

/// Music and covers by their first bytes
fn sniff_mime(head: &[u8; 12]) -> Option<&'static str> {
    Some(match head {
        [b'f', b'L', b'a', b'C', ..] => "audio/flac",
        [b'I', b'D', b'3', ..] => "audio/mpeg",
        // An mp3 frame sync
        [0xFF, b, ..] if b & 0xE0 == 0xE0 => "audio/mpeg",
        [b'O', b'g', b'g', b'S', ..] => "audio/ogg",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "audio/mp4",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P'] => "image/webp",
        _ => return None,
    })
}

fn is_supported(mime: &str) -> bool {
    ALLOWED_MIME_TYPES.contains(&mime) || IMAGE_MIME_TYPES.contains(&mime)
}

/// The track already holding a file with this hash
async fn duplicate_of(sha256: &str, pool: &Pool<Sqlite>) -> Result<Option<i64>, ApiError> {
    Ok(sqlx::query_scalar!(
        r#"
        SELECT r.track_id FROM assets a JOIN renditions r ON r.asset_id = a.id
        WHERE a.upload_sha256 = $1 AND r.kind = 'original' LIMIT 1
        "#,
        sha256
    )
    .fetch_optional(pool)
    .await
    .map_err(sql("assets"))?)
}

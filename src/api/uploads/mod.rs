//! Upload sessions: files stream to staging, get reviewed, then commit as tracks

use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use axum::{
    Json,
    body::Body,
    extract,
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use futures::TryStreamExt;
use http::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use sqlx::{Pool, Sqlite};
use tokio::io::AsyncWriteExt;

use crate::{ApiError, config::Config, db, yt_dlp};

use super::{State, auth::authenticate_admin};

mod commit;
mod downloads;
mod staging;

pub use commit::commit;
use commit::{CommitProgress, committing};
use downloads::{FromPlaylist, TRANSFERS, url_download, yt_download};
use staging::{finish, land};

const ALLOWED_MIME_TYPES: [&str; 6] = [
    "audio/flac",
    "audio/mp3",
    "audio/mpeg",
    "audio/mp4",
    "audio/ogg",
    "audio/x-m4a",
];
/// For album covers
const IMAGE_MIME_TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];
pub(super) const DEFAULT_BACKEND: &str = "init";
const SESSION_TTL: &str = "-24 hours";

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewUpload.ts")]
#[serde(rename_all = "camelCase")]
pub struct NewUpload {
    #[serde(default)]
    files: Vec<NewUploadFile>,
    /// SoundCloud's too
    #[serde(default)]
    yt_urls: Vec<String>,
    /// Direct links to a song, cover or zip of them
    #[serde(default)]
    #[ts(optional)]
    urls: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewUploadFile.ts")]
#[serde(rename_all = "camelCase")]
pub struct NewUploadFile {
    name: String,
    size: i64,
    /// A hint, what the bytes turn out to be decides
    mime_type: String,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/UploadSession.ts")]
#[serde(rename_all = "camelCase")]
pub struct UploadSession {
    id: i64,
    files: Vec<UploadFile>,
    /// Why the last try at adding it failed
    commit_error: Option<String>,
    /// While it's being added. Gone from the list once it's in the library
    adding: Option<CommitProgress>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/UploadFile.ts")]
#[serde(rename_all = "camelCase")]
pub struct UploadFile {
    id: i64,
    name: String,
    /// waiting | downloading | unpacking | ready | duplicate | error
    status: String,
    error: Option<String>,
    duplicate_of_track_id: Option<i64>,
    /// Goes in this playlist once added
    playlist: Option<String>,
    /// For album covers, has no meta
    is_image: bool,
    meta: Option<UploadMeta>,
    /// While a link downloads or a zip's file comes out of it
    progress: Option<DownloadProgress>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/DownloadProgress.ts")]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    /// Bytes
    done: i64,
    /// Unset when the server doesn't say
    total: Option<i64>,
}

/// Tags read from the file
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/UploadMeta.ts")]
#[serde(rename_all = "camelCase")]
pub struct UploadMeta {
    title: String,
    album: Option<String>,
    album_artists: Vec<String>,
    artists: Vec<String>,
    track_no: Option<i64>,
    disc_no: Option<i64>,
    year: Option<i64>,
    has_cover: bool,
    #[ts(skip)]
    #[serde(default)]
    cover_mime: Option<String>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/CommitUpload.ts")]
#[serde(rename_all = "camelCase")]
pub struct CommitUpload {
    tracks: Vec<CommitTrack>,
    /// Image files to use as album covers, by album title
    #[serde(default)]
    #[ts(optional)]
    album_covers: Option<Vec<AlbumCoverChoice>>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/AlbumCoverChoice.ts")]
#[serde(rename_all = "camelCase")]
pub struct AlbumCoverChoice {
    album: String,
    file_id: i64,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/CommitTrack.ts")]
#[serde(rename_all = "camelCase")]
pub struct CommitTrack {
    file_id: i64,
    title: String,
    album: Option<String>,
    /// Into this album instead of one found by title
    #[serde(default)]
    #[ts(optional)]
    album_id: Option<i64>,
    album_artists: Vec<String>,
    artists: Vec<String>,
    track_no: Option<i64>,
    disc_no: Option<i64>,
    year: Option<i64>,
    tag_ids: Vec<i64>,
}

fn staging_path(config: &Config, file_id: i64) -> PathBuf {
    config.staging_dir().join(file_id.to_string())
}

fn cover_path(config: &Config, file_id: i64) -> PathBuf {
    config.staging_dir().join(format!("{file_id}.cover"))
}

fn sql(table: &'static str) -> impl Fn(sqlx::Error) -> db::Error {
    move |e| db::Error::Select(table, e)
}

pub async fn create(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(new): Json<NewUpload>,
) -> Result<Json<UploadSession>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let urls = new
        .urls
        .iter()
        .flatten()
        .map(|raw| {
            url::Url::parse(raw.trim())
                .ok()
                .filter(|url| matches!(url.scheme(), "http" | "https"))
                .ok_or_else(|| ApiError::BadRequest(format!("{raw} isn't a link")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if new.files.is_empty() && new.yt_urls.is_empty() && urls.is_empty() {
        return Err(ApiError::BadRequest("nothing to upload".into()));
    }
    tokio::fs::create_dir_all(state.config.staging_dir()).await?;

    // Playlists are listed first so a bad link fails before anything starts
    let mut downloads = Vec::new();
    for raw in &new.yt_urls {
        let url = yt_dlp::check_url(raw).map_err(ApiError::BadRequest)?;
        let url = yt_dlp::follow_share(url)
            .await
            .map_err(ApiError::BadRequest)?;
        let Some(list) = yt_dlp::playlist_url(&url) else {
            downloads.push((url.to_string(), None, None));
            continue;
        };
        let playlist = yt_dlp::playlist(&state.config, &list)
            .await
            .map_err(ApiError::BadRequest)?;
        for (i, video) in playlist.videos.iter().enumerate() {
            let album = playlist.is_album.then(|| {
                Arc::new(FromPlaylist {
                    title: playlist.title.clone(),
                    artist: playlist.artist.clone(),
                    track_no: i as i64 + 1,
                })
            });
            let name = (!playlist.is_album).then(|| playlist.title.clone());
            downloads.push((video.clone(), album, name));
        }
    }

    let session_id = sqlx::query!("INSERT INTO upload_sessions DEFAULT VALUES")
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Insert("upload_sessions", e))?
        .last_insert_rowid();

    // Checked once they land, zips included
    for file in new.files {
        sqlx::query!(
            "INSERT INTO upload_files (session_id, name, size, mime_type, status) VALUES ($1, $2, $3, $4, 'waiting')",
            session_id,
            file.name,
            file.size,
            file.mime_type
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Insert("upload_files", e))?;
    }

    for (url, album, playlist) in downloads {
        let file_id = sqlx::query!(
            "INSERT INTO upload_files (session_id, name, yt_url, playlist, status) VALUES ($1, $2, $2, $3, 'downloading')",
            session_id,
            url,
            playlist
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Insert("upload_files", e))?
        .last_insert_rowid();

        let state = state.clone();
        tokio::spawn(async move {
            let res = yt_download(&state, file_id, &url, album.as_deref()).await;
            finish(&state, file_id, res).await;
        });
    }

    for url in urls {
        let name = url.as_str();
        let file_id = sqlx::query!(
            "INSERT INTO upload_files (session_id, name, status) VALUES ($1, $2, 'downloading')",
            session_id,
            name
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Insert("upload_files", e))?
        .last_insert_rowid();

        let state = state.clone();
        tokio::spawn(async move {
            match url_download(&state, file_id, &url).await {
                Ok((name, mime)) => land(&state, session_id, file_id, &name, mime.as_deref()).await,
                Err(err) => {
                    finish(&state, file_id, Err(err)).await;
                }
            }
        });
    }

    Ok(Json(load_session(session_id, &state.sqlite).await?))
}

/// Uploads not added yet, newest first, to come back to
pub async fn list(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<UploadSession>>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let ids = sqlx::query_scalar!("SELECT id FROM upload_sessions ORDER BY id DESC")
        .fetch_all(&state.sqlite)
        .await
        .map_err(sql("upload_sessions"))?;
    let mut sessions = Vec::with_capacity(ids.len());
    for id in ids {
        match load_session(id, &state.sqlite).await {
            Ok(session) => sessions.push(session),
            Err(ApiError::NotFound) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(Json(sessions))
}

pub async fn get(
    extract::State(state): extract::State<State>,
    extract::Path(session_id): extract::Path<i64>,
    cookies: CookieJar,
) -> Result<Json<UploadSession>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    Ok(Json(load_session(session_id, &state.sqlite).await?))
}

/// Where a file sent in parts is at, whole without
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Part {
    offset: u64,
    more: bool,
}

/// Raw bytes for one waiting file, streamed to disk. Returns the session,
/// since a zip turns into the files in it
pub async fn put_file(
    extract::State(state): extract::State<State>,
    extract::Path((session_id, file_id)): extract::Path<(i64, i64)>,
    extract::Query(part): extract::Query<Part>,
    cookies: CookieJar,
    body: Body,
) -> Result<Json<UploadSession>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let Some(file) = sqlx::query!(
        "SELECT name, mime_type, status FROM upload_files WHERE id = $1 AND session_id = $2",
        file_id,
        session_id
    )
    .fetch_optional(&state.sqlite)
    .await
    .map_err(sql("upload_files"))?
    else {
        return Err(ApiError::NotFound);
    };
    // Error is allowed so a failed file can be retried
    if file.status != "waiting" && file.status != "error" {
        return Err(ApiError::BadRequest(format!("file is {}", file.status)));
    }

    let written = async {
        let mut out = tokio::fs::File::options()
            .create(true)
            .append(true)
            .open(staging_path(&state.config, file_id))
            .await?;
        if out.metadata().await?.len() < part.offset {
            return Err(ApiError::BadRequest("part of the file is missing".into()));
        }
        // Drops what's left of an earlier try
        out.set_len(part.offset).await?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.try_next().await? {
            out.write_all(&chunk).await?;
        }
        out.flush().await?;
        Ok::<_, ApiError>(())
    }
    .await;
    let mime = file.mime_type.as_deref();
    match written {
        Ok(()) if part.more => {}
        Ok(()) => land(&state, session_id, file_id, &file.name, mime).await,
        Err(err) => {
            finish(&state, file_id, Err(err)).await;
        }
    }
    Ok(Json(load_session(session_id, &state.sqlite).await?))
}

pub async fn get_cover(
    extract::State(state): extract::State<State>,
    extract::Path((session_id, file_id)): extract::Path<(i64, i64)>,
    cookies: CookieJar,
) -> Result<Response, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let Some(file) = sqlx::query!(
        "SELECT mime_type, meta FROM upload_files WHERE id = $1 AND session_id = $2 AND status = 'ready'",
        file_id,
        session_id
    )
    .fetch_optional(&state.sqlite)
    .await
    .map_err(sql("upload_files"))?
    else {
        return Err(ApiError::NotFound);
    };

    // An image file is its own cover
    let mime = file.mime_type.unwrap_or_default();
    let (mime, path) = if IMAGE_MIME_TYPES.contains(&mime.as_str()) {
        (mime, staging_path(&state.config, file_id))
    } else {
        let meta: Option<UploadMeta> =
            file.meta.as_deref().map(serde_json::from_str).transpose()?;
        let Some(mime) = meta.and_then(|m| m.cover_mime) else {
            return Err(ApiError::NotFound);
        };
        (mime, cover_path(&state.config, file_id))
    };
    let data = tokio::fs::read(path).await?;
    Ok(([(CONTENT_TYPE, mime)], data).into_response())
}

pub async fn delete(
    extract::State(state): extract::State<State>,
    extract::Path(session_id): extract::Path<i64>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    if committing(session_id).is_some() {
        return Err(ApiError::BadRequest("it's being added".into()));
    }
    delete_session(&state.config, session_id, &state.sqlite).await
}

struct FileRow {
    id: i64,
    name: String,
    status: String,
    error: Option<String>,
    duplicate_of_track_id: Option<i64>,
    playlist: Option<String>,
    mime_type: Option<String>,
    meta: Option<String>,
}

impl FileRow {
    fn into_file(self) -> Result<UploadFile, ApiError> {
        Ok(UploadFile {
            is_image: self
                .mime_type
                .as_deref()
                .is_some_and(|m| IMAGE_MIME_TYPES.contains(&m)),
            meta: self.meta.as_deref().map(serde_json::from_str).transpose()?,
            progress: TRANSFERS
                .lock()
                .unwrap()
                .get(&self.id)
                .map(|t| DownloadProgress {
                    done: t.done.load(Ordering::Relaxed),
                    total: t.total,
                }),
            id: self.id,
            name: self.name,
            status: self.status,
            error: self.error,
            duplicate_of_track_id: self.duplicate_of_track_id,
            playlist: self.playlist,
        })
    }
}

async fn load_session(session_id: i64, pool: &Pool<Sqlite>) -> Result<UploadSession, ApiError> {
    let files = sqlx::query_as!(
        FileRow,
        "SELECT id, name, status, error, duplicate_of_track_id, playlist, mime_type, meta FROM upload_files WHERE session_id = $1 ORDER BY id",
        session_id
    )
    .fetch_all(pool)
    .await
    .map_err(sql("upload_files"))?
    .into_iter()
    .map(FileRow::into_file)
    .collect::<Result<Vec<_>, _>>()?;
    if files.is_empty() {
        return Err(ApiError::NotFound);
    }
    let commit_error = sqlx::query_scalar!(
        "SELECT commit_error FROM upload_sessions WHERE id = $1",
        session_id
    )
    .fetch_optional(pool)
    .await
    .map_err(sql("upload_sessions"))?
    .flatten();
    Ok(UploadSession {
        id: session_id,
        files,
        commit_error,
        adding: committing(session_id).map(|c| c.progress()),
    })
}

async fn delete_session(
    config: &Config,
    session_id: i64,
    pool: &Pool<Sqlite>,
) -> Result<(), ApiError> {
    let ids = sqlx::query_scalar!(
        "SELECT id FROM upload_files WHERE session_id = $1",
        session_id
    )
    .fetch_all(pool)
    .await
    .map_err(sql("upload_files"))?;
    // First, so what's still landing sees it's gone
    sqlx::query!("DELETE FROM upload_sessions WHERE id = $1", session_id)
        .execute(pool)
        .await
        .map_err(|e| db::Error::Delete("upload_sessions", e))?;
    for id in ids {
        if let Some(transfer) = TRANSFERS.lock().unwrap().get(&id) {
            transfer.cancelled.store(true, Ordering::Relaxed);
        }
        tokio::fs::remove_file(staging_path(config, id)).await.ok();
        tokio::fs::remove_file(cover_path(config, id)).await.ok();
    }
    Ok(())
}

/// Drops sessions untouched for a day, hourly
pub fn spawn_cleanup(config: Arc<Config>, pool: Pool<Sqlite>) {
    tokio::spawn(async move {
        let cut_off = sqlx::query!(
            "UPDATE upload_files SET status = 'error', error = 'cut off by a restart' WHERE status IN ('downloading', 'unpacking')"
        )
        .execute(&pool)
        .await;
        if let Err(err) = cut_off {
            tracing::error!("error finding cut off uploads: {err:?}");
        }
        loop {
            let expired = sqlx::query_scalar!(
                r#"
                SELECT s.id AS "id!" FROM upload_sessions s
                WHERE MAX(s.updated_at, COALESCE((SELECT MAX(f.updated_at) FROM upload_files f WHERE f.session_id = s.id), s.updated_at))
                    < datetime('now', $1)
                "#,
                SESSION_TTL
            )
            .fetch_all(&pool)
            .await;
            match expired {
                Ok(ids) => {
                    for id in ids {
                        if let Err(err) = delete_session(&config, id, &pool).await {
                            tracing::error!("error expiring upload session {id}: {err:?}");
                        } else {
                            tracing::info!("expired upload session {id}");
                        }
                    }
                }
                Err(err) => tracing::error!("error finding expired uploads: {err:?}"),
            }
            tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        }
    });
}

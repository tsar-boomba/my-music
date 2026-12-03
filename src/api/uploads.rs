//! Upload sessions: files stream to staging, get reviewed, then commit as tracks

use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::Duration,
};

use axum::{
    Json,
    body::{Body, Bytes},
    extract,
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use futures::{StreamExt, TryStreamExt};
use http::header::CONTENT_TYPE;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use sqlx::{Pool, Sqlite};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
};

use crate::{
    ApiError,
    config::Config,
    db::{self, Album, Artist, Asset, StorageBackend, Track, asset::sha256_hex, track},
    jobs::{self, Job, media},
    yt_dlp,
};

use super::{State, audio::get_metadata, auth::authenticate_admin, ranged};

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
const DEFAULT_BACKEND: &str = "init";
const SESSION_TTL: &str = "-24 hours";

/// One at a time: YouTube's ~5s wait per video spaces them out like yt-dlp
/// recommends, faster risks rate limits and the cookies' account
static YT_DOWNLOADS: Semaphore = Semaphore::const_new(1);

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewUpload.ts")]
#[serde(rename_all = "camelCase")]
pub struct NewUpload {
    #[serde(default)]
    files: Vec<NewUploadFile>,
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
    mime_type: String,
    /// Hex, lets duplicates skip the upload
    #[ts(optional)]
    sha256: Option<String>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/UploadSession.ts")]
#[serde(rename_all = "camelCase")]
pub struct UploadSession {
    id: i64,
    files: Vec<UploadFile>,
    /// Why the last try at adding it failed
    commit_error: Option<String>,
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

/// A download or unzip running for a file
struct Transfer {
    done: AtomicI64,
    total: Option<i64>,
    /// Set when its upload is discarded
    cancelled: AtomicBool,
}

impl Transfer {
    fn check(&self) -> std::io::Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("discarded"));
        }
        Ok(())
    }
}

static TRANSFERS: LazyLock<StdMutex<FxHashMap<i64, Arc<Transfer>>>> =
    LazyLock::new(Default::default);

/// Counts a file's bytes until dropped
struct Tracked(i64, Arc<Transfer>);

impl Tracked {
    fn start(file_id: i64, total: Option<i64>) -> Self {
        let transfer = Arc::new(Transfer {
            done: AtomicI64::new(0),
            total,
            cancelled: AtomicBool::new(false),
        });
        TRANSFERS
            .lock()
            .unwrap()
            .insert(file_id, Arc::clone(&transfer));
        Self(file_id, transfer)
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        TRANSFERS.lock().unwrap().remove(&self.0);
    }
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
        let Some(list) = yt_dlp::playlist_url(&url) else {
            downloads.push((url.to_string(), None));
            continue;
        };
        let playlist = yt_dlp::playlist(&state.config, &list)
            .await
            .map_err(ApiError::BadRequest)?;
        for (i, video) in playlist.videos.iter().enumerate() {
            let album = Arc::new(FromPlaylist {
                title: playlist.title.clone(),
                artist: playlist.artist.clone(),
                track_no: i as i64 + 1,
            });
            downloads.push((video.clone(), Some(album)));
        }
    }

    let session_id = sqlx::query!("INSERT INTO upload_sessions DEFAULT VALUES")
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Insert("upload_sessions", e))?
        .last_insert_rowid();

    for file in new.files {
        let duplicate = match &file.sha256 {
            Some(sha256) => duplicate_of(sha256, &state.sqlite).await?,
            None => None,
        };
        let (status, error) = if duplicate.is_some() {
            ("duplicate", None)
        } else if !ALLOWED_MIME_TYPES.contains(&file.mime_type.as_str())
            && !IMAGE_MIME_TYPES.contains(&file.mime_type.as_str())
        {
            (
                "error",
                Some(format!("unsupported type {}", file.mime_type)),
            )
        } else {
            ("waiting", None)
        };
        sqlx::query!(
            r#"
            INSERT INTO upload_files (session_id, name, size, mime_type, sha256, status, error, duplicate_of_track_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
            session_id,
            file.name,
            file.size,
            file.mime_type,
            file.sha256,
            status,
            error,
            duplicate
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Insert("upload_files", e))?;
    }

    for (url, album) in downloads {
        let file_id = sqlx::query!(
            "INSERT INTO upload_files (session_id, name, yt_url, status) VALUES ($1, $2, $2, 'downloading')",
            session_id,
            url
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
                Err(err) => finish(&state, file_id, Err(err)).await,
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
        // Being added right now. A failed one is left to try again
        if committing(id).is_some_and(|c| c.running()) {
            continue;
        }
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

/// Raw bytes for one waiting file, streamed to disk
pub async fn put_file(
    extract::State(state): extract::State<State>,
    extract::Path((session_id, file_id)): extract::Path<(i64, i64)>,
    cookies: CookieJar,
    body: Body,
) -> Result<Json<UploadFile>, ApiError> {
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
        let mut out = tokio::fs::File::create(staging_path(&state.config, file_id)).await?;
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
        Ok(()) => land(&state, session_id, file_id, &file.name, mime).await,
        Err(err) => finish(&state, file_id, Err(err)).await,
    }
    load_file(file_id, &state.sqlite)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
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
    if committing(session_id).is_some_and(|c| c.running()) {
        return Err(ApiError::BadRequest("it's being committed".into()));
    }
    delete_session(&state.config, session_id, &state.sqlite).await
}

/// Stores this many files at once, storage is the slow part on S3
const COMMIT_CONCURRENCY: usize = 8;
/// Finished commits stay readable this long
const COMMIT_RESULT_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/CommitProgress.ts")]
#[serde(rename_all = "camelCase")]
pub struct CommitProgress {
    files_done: i64,
    files_total: i64,
    bytes_done: i64,
    bytes_total: i64,
    /// Set once it worked
    track_ids: Option<Vec<i64>>,
    /// Set once it failed
    error: Option<String>,
}

/// A commit for the uploads list, running or finished lately
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/CommitStatus.ts")]
#[serde(rename_all = "camelCase")]
pub struct CommitStatus {
    session_id: i64,
    /// The album, else the song, else how many
    title: String,
    progress: CommitProgress,
}

/// A commit running in the background
struct Committing {
    title: String,
    files_done: AtomicI64,
    files_total: i64,
    /// Counted as storage accepts each part
    bytes_done: Arc<AtomicI64>,
    bytes_total: i64,
    result: StdMutex<Option<Result<Vec<i64>, String>>>,
}

impl Committing {
    fn progress(&self) -> CommitProgress {
        let result = self.result.lock().unwrap();
        CommitProgress {
            files_done: self.files_done.load(Ordering::Relaxed),
            files_total: self.files_total,
            bytes_done: self.bytes_done.load(Ordering::Relaxed),
            bytes_total: self.bytes_total,
            track_ids: result.as_ref().and_then(|r| r.as_ref().ok().cloned()),
            error: result.as_ref().and_then(|r| r.as_ref().err().cloned()),
        }
    }

    fn running(&self) -> bool {
        self.result.lock().unwrap().is_none()
    }
}

static COMMITS: LazyLock<StdMutex<FxHashMap<i64, Arc<Committing>>>> =
    LazyLock::new(Default::default);

fn committing(session_id: i64) -> Option<Arc<Committing>> {
    COMMITS.lock().unwrap().get(&session_id).cloned()
}

/// A checked file ready to store
struct Checked {
    name: String,
    mime: String,
    meta: UploadMeta,
    sha256: Option<String>,
}

/// Checks everything, then stores and creates tracks in the background.
/// Poll `commit_progress` for how it's going
pub async fn commit(
    extract::State(state): extract::State<State>,
    extract::Path(session_id): extract::Path<i64>,
    cookies: CookieJar,
    Json(commit): Json<CommitUpload>,
) -> Result<Json<CommitProgress>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let backend = StorageBackend::get_by_name(DEFAULT_BACKEND, &state.sqlite)
        .await?
        .ok_or(ApiError::NotFound)?;
    if committing(session_id).is_some_and(|c| c.running()) {
        return Err(ApiError::BadRequest("already committing".into()));
    }

    // Check everything before storing anything
    let mut checked = Vec::with_capacity(commit.tracks.len());
    let mut bytes_total = 0;
    for track in &commit.tracks {
        let Some(file) = sqlx::query!(
            "SELECT name, mime_type, meta, sha256 FROM upload_files WHERE id = $1 AND session_id = $2 AND status = 'ready'",
            track.file_id,
            session_id
        )
        .fetch_optional(&state.sqlite)
        .await
        .map_err(sql("upload_files"))?
        else {
            return Err(ApiError::BadRequest(format!(
                "file {} isn't ready",
                track.file_id
            )));
        };
        if track.title.trim().is_empty() {
            return Err(ApiError::BadRequest("titles can't be empty".into()));
        }
        let Some(meta) = file.meta.as_deref() else {
            return Err(ApiError::BadRequest(format!(
                "file {} isn't a song",
                track.file_id
            )));
        };
        bytes_total += tokio::fs::metadata(staging_path(&state.config, track.file_id))
            .await?
            .len() as i64;
        checked.push(Checked {
            name: file.name,
            mime: file.mime_type.unwrap_or_default(),
            meta: serde_json::from_str(meta)?,
            sha256: file.sha256,
        });
    }

    let mut albums = commit.tracks.iter().map(|t| t.album.as_deref().unwrap_or_default());
    let title = match (albums.next(), &commit.tracks[..]) {
        (Some(album), _) if !album.is_empty() && albums.all(|a| a == album) => album.to_string(),
        (_, [track]) => track.title.clone(),
        (_, tracks) => format!("{} songs", tracks.len()),
    };
    let progress = Arc::new(Committing {
        title,
        files_done: AtomicI64::new(0),
        files_total: checked.len() as i64,
        bytes_done: Default::default(),
        bytes_total,
        result: StdMutex::new(None),
    });
    COMMITS
        .lock()
        .unwrap()
        .insert(session_id, Arc::clone(&progress));
    set_commit_error(session_id, None, &state.sqlite).await;

    let initial = progress.progress();
    tokio::spawn(async move {
        tracing::info!(
            "commit {session_id}: storing {} files, {} MB",
            progress.files_total,
            progress.bytes_total / 1_000_000
        );
        let started = std::time::Instant::now();
        let res = commit_tracks(&state, &backend, session_id, &commit, checked, &progress).await;
        if res.is_ok() {
            tracing::info!("commit {session_id}: done in {:.1?}", started.elapsed());
        }
        if let Err(err) = &res {
            tracing::error!("commit of upload {session_id} failed: {err:?}");
        }
        let res = res.map_err(|err| err.describe());
        if let Err(err) = &res {
            set_commit_error(session_id, Some(err), &state.sqlite).await;
        }
        *progress.result.lock().unwrap() = Some(res);

        tokio::time::sleep(COMMIT_RESULT_TTL).await;
        let mut commits = COMMITS.lock().unwrap();
        if commits
            .get(&session_id)
            .is_some_and(|c| Arc::ptr_eq(c, &progress))
        {
            commits.remove(&session_id);
        }
    });
    Ok(Json(initial))
}

async fn set_commit_error(session_id: i64, error: Option<&str>, pool: &Pool<Sqlite>) {
    let res = sqlx::query!(
        "UPDATE upload_sessions SET commit_error = $1 WHERE id = $2",
        error,
        session_id
    )
    .execute(pool)
    .await;
    if let Err(err) = res {
        tracing::error!("error saving commit error for upload {session_id}: {err:?}");
    }
}

/// Commits running or finished lately, newest first
pub async fn list_commits(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<CommitStatus>>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let mut commits: Vec<_> = COMMITS
        .lock()
        .unwrap()
        .iter()
        .map(|(&session_id, c)| CommitStatus {
            session_id,
            title: c.title.clone(),
            progress: c.progress(),
        })
        .collect();
    commits.sort_by_key(|c| std::cmp::Reverse(c.session_id));
    Ok(Json(commits))
}

pub async fn commit_progress(
    extract::State(state): extract::State<State>,
    extract::Path(session_id): extract::Path<i64>,
    cookies: CookieJar,
) -> Result<Json<CommitProgress>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    committing(session_id)
        .map(|c| Json(c.progress()))
        .ok_or(ApiError::NotFound)
}

/// Stores files concurrently, then creates tracks in one transaction and drops the session
async fn commit_tracks(
    state: &State,
    backend: &StorageBackend,
    session_id: i64,
    commit: &CommitUpload,
    checked: Vec<Checked>,
    progress: &Committing,
) -> Result<Vec<i64>, ApiError> {
    let shas: Vec<_> = checked
        .iter()
        .map(|c| (c.name.clone(), c.sha256.clone()))
        .collect();
    let staged: Vec<_> = commit
        .tracks
        .iter()
        .zip(checked)
        .map(|(track, c)| (track, c.mime, c.meta))
        .collect();

    // Owned items, borrowed ones trip up spawn's Send check
    let files: Vec<_> = staged
        .iter()
        .zip(shas)
        .map(|((track, mime, _), (name, sha256))| {
            (
                staging_path(&state.config, track.file_id),
                name.clone(),
                mime.clone(),
                sha256,
            )
        })
        .collect();
    let results: Vec<Result<Asset, ApiError>> = futures::stream::iter(files)
        .map(|(path, name, mime, sha256)| async move {
            // Older sessions may not have the server's hash
            let sha256 = match sha256 {
                Some(sha256) => sha256,
                None => media::sha256_file(&path)
                    .await
                    .map_err(|e| std::io::Error::other(e.to_string()))?,
            };
            let asset = Asset::store_file(
                backend,
                &mime,
                &path,
                &sha256,
                progress.bytes_done.clone(),
                &state.sqlite,
            )
            .await
            .map_err(|err| {
                ApiError::BadRequest(format!("saving {name}: {}", ApiError::from(err).describe()))
            })?;
            let done = progress.files_done.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::info!(
                "commit {session_id}: stored {done}/{} files",
                progress.files_total
            );
            Ok(asset)
        })
        .buffered(COMMIT_CONCURRENCY)
        .collect()
        .await;

    let mut assets = Vec::with_capacity(results.len());
    let mut failed = None;
    for res in results {
        match res {
            Ok(asset) => assets.push(asset),
            Err(err) => failed = failed.or(Some(err)),
        }
    }
    if let Some(err) = failed {
        forget_assets(&assets, &state.sqlite).await;
        return Err(err);
    }

    let (track_ids, album_ids) = match insert_tracks(&staged, &assets, &state.sqlite).await {
        Ok(ids) => ids,
        Err(err) => {
            forget_assets(&assets, &state.sqlite).await;
            return Err(err);
        }
    };

    // Covers are best effort
    if let Err(err) = store_covers(
        state, backend, session_id, commit, &staged, &track_ids, &album_ids,
    )
    .await
    {
        tracing::error!("error storing covers: {err:?}");
    }

    delete_session(&state.config, session_id, &state.sqlite).await?;
    Ok(track_ids)
}

/// Album covers come from a chosen image, else the art most of its tracks share.
/// Tracks whose art differs from their album's keep their own
async fn store_covers(
    state: &State,
    backend: &StorageBackend,
    session_id: i64,
    commit: &CommitUpload,
    staged: &[(&CommitTrack, String, UploadMeta)],
    track_ids: &[i64],
    album_ids: &[Option<i64>],
) -> Result<(), ApiError> {
    let mut art = Vec::with_capacity(staged.len());
    for (track, _, meta) in staged {
        art.push(match meta.cover_mime {
            Some(_) => tokio::fs::read(cover_path(&state.config, track.file_id))
                .await
                .ok()
                .map(Bytes::from),
            None => None,
        });
    }

    let mut albums: Vec<i64> = album_ids.iter().flatten().copied().collect();
    albums.sort_unstable();
    albums.dedup();
    for album_id in albums {
        let Some(album) = Album::get_by_id(album_id, &state.sqlite).await? else {
            continue;
        };
        if album.cover_asset_id.is_some() {
            continue;
        }

        let chosen = commit
            .album_covers
            .iter()
            .flatten()
            .find(|c| c.album.trim().eq_ignore_ascii_case(&album.title));
        let data = match chosen {
            Some(choice) => Some(image_file(state, session_id, choice.file_id).await?),
            None => most_common(
                album_ids
                    .iter()
                    .zip(&art)
                    .filter(|(id, _)| **id == Some(album_id))
                    .filter_map(|(_, data)| data.clone()),
            ),
        };
        if let Some(data) = data {
            let cover = Asset::find_or_store_cover(backend, data, &state.sqlite).await?;
            Album::set_cover(album_id, cover.id, &state.sqlite).await?;
        }
    }

    for ((track_id, album_id), data) in track_ids.iter().zip(album_ids).zip(art) {
        let Some(data) = data else { continue };
        let album_sha = match album_id {
            Some(album_id) => sqlx::query_scalar!(
                "SELECT a.upload_sha256 FROM albums al JOIN assets a ON a.id = al.cover_asset_id WHERE al.id = $1",
                album_id
            )
            .fetch_optional(&state.sqlite)
            .await
            .map_err(sql("albums"))?
            .flatten(),
            None => None,
        };
        if album_sha.as_deref() == Some(sha256_hex(&data).as_str()) {
            continue;
        }
        let cover = Asset::find_or_store_cover(backend, data, &state.sqlite).await?;
        sqlx::query!(
            "UPDATE tracks SET cover_asset_id = $1 WHERE id = $2",
            cover.id,
            track_id
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Update("tracks", e))?;
    }
    Ok(())
}

/// A ready image file from the session
async fn image_file(state: &State, session_id: i64, file_id: i64) -> Result<Bytes, ApiError> {
    let mime = sqlx::query_scalar!(
        "SELECT mime_type FROM upload_files WHERE id = $1 AND session_id = $2 AND status = 'ready'",
        file_id,
        session_id
    )
    .fetch_optional(&state.sqlite)
    .await
    .map_err(sql("upload_files"))?
    .flatten();
    if !mime.is_some_and(|m| IMAGE_MIME_TYPES.contains(&m.as_str())) {
        return Err(ApiError::BadRequest(format!(
            "file {file_id} isn't an image"
        )));
    }
    Ok(Bytes::from(
        tokio::fs::read(staging_path(&state.config, file_id)).await?,
    ))
}

/// Ties go to the first seen
fn most_common(items: impl Iterator<Item = Bytes>) -> Option<Bytes> {
    let mut counts: Vec<(String, usize, Bytes)> = Vec::new();
    for data in items {
        let sha = sha256_hex(&data);
        match counts.iter_mut().find(|(s, _, _)| *s == sha) {
            Some(entry) => entry.1 += 1,
            None => counts.push((sha, 1, data)),
        }
    }
    counts
        .into_iter()
        .rev()
        .max_by_key(|(_, count, _)| *count)
        .map(|(_, _, data)| data)
}

/// Returns track ids and each track's album id
async fn insert_tracks(
    staged: &[(&CommitTrack, String, UploadMeta)],
    assets: &[Asset],
    pool: &Pool<Sqlite>,
) -> Result<(Vec<i64>, Vec<Option<i64>>), ApiError> {
    let mut tx = db::begin_write(pool)
        .await
        .map_err(|e| db::Error::Transaction("tracks", e))?;
    let mut track_ids = Vec::with_capacity(staged.len());
    let mut album_ids = Vec::with_capacity(staged.len());

    for ((track, _, meta), asset) in staged.iter().zip(assets) {
        let title = track.title.trim();
        let album = track
            .album
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty());
        let album_id = match album {
            Some(album) => Some(Album::find_or_create(album, &mut tx).await?.0),
            None => None,
        };

        if let Some(album_id) = album_id {
            // Only fill in, an existing album keeps what it has
            let has_artists =
                sqlx::query_scalar!("SELECT 1 FROM album_artists WHERE album_id = $1", album_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(sql("album_artists"))?
                    .is_some();
            if !has_artists {
                for (position, name) in track.album_artists.iter().enumerate() {
                    let name = name.trim();
                    if name.is_empty() {
                        continue;
                    }
                    let (artist_id, _) = Artist::find_or_create(name, &mut tx).await?;
                    let position = position as i64;
                    sqlx::query!(
                        "INSERT OR IGNORE INTO album_artists (album_id, artist_id, position) VALUES ($1, $2, $3)",
                        album_id,
                        artist_id,
                        position
                    )
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| db::Error::Insert("album_artists", e))?;
                }
            }
            sqlx::query!(
                "UPDATE albums SET year = COALESCE(year, $1) WHERE id = $2",
                track.year,
                album_id
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Update("albums", e))?;
        }

        let track_id = Track::insert(title, album_id, &mut tx).await?;
        sqlx::query!(
            "UPDATE tracks SET track_no = $1, disc_no = $2 WHERE id = $3",
            track.track_no,
            track.disc_no,
            track_id
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Update("tracks", e))?;
        Track::add_rendition(track_id, asset.id, track::ORIGINAL, None, &mut tx).await?;

        let mut artist_ids = Vec::new();
        for name in &track.artists {
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let (id, _) = Artist::find_or_create(name, &mut tx).await?;
            if !artist_ids.contains(&id) {
                artist_ids.push(id);
            }
        }
        Track::add_artists(track_id, &artist_ids, &mut tx).await?;

        for tag_id in &track.tag_ids {
            sqlx::query!(
                "INSERT OR IGNORE INTO track_tags (track_id, tag_id) SELECT $1, id FROM tags WHERE id = $2",
                track_id,
                tag_id
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Insert("track_tags", e))?;
        }

        Job::Probe { asset_id: asset.id }.enqueue(&mut *tx).await?;
        Job::LeanCopy { asset_id: asset.id }
            .enqueue(&mut *tx)
            .await?;
        // Files only change when the review did
        let edited = title != meta.title
            || album != meta.album.as_deref()
            || track.artists != meta.artists
            || track.album_artists != meta.album_artists
            || track.track_no != meta.track_no
            || track.disc_no != meta.disc_no
            || track.year != meta.year
            || !track.tag_ids.is_empty();
        if edited {
            Job::WriteTags { track_id }.enqueue(&mut *tx).await?;
        }

        track_ids.push(track_id);
        album_ids.push(album_id);
    }

    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("tracks", e))?;
    Ok((track_ids, album_ids))
}

/// Undoes stored assets after a failed commit
async fn forget_assets(assets: &[Asset], pool: &Pool<Sqlite>) {
    for asset in assets {
        sqlx::query!("DELETE FROM assets WHERE id = $1", asset.id)
            .execute(pool)
            .await
            .ok();
        jobs::delete_blob_later(&asset.storage_backend_name, &asset.path, pool)
            .await
            .ok();
    }
}

/// What a file in staging turned out to be
enum Staged {
    Song(UploadMeta),
    Image,
    Duplicate(i64),
    Zip,
}

/// Settles a file that just landed in staging. A zip is opened into a file
/// per song or cover in its place
async fn land(state: &State, session_id: i64, file_id: i64, name: &str, mime: Option<&str>) {
    let res = match stage(state, file_id, name, mime).await {
        Ok(Staged::Zip) => {
            let res = unzip(state, session_id, file_id).await;
            tokio::fs::remove_file(staging_path(&state.config, file_id))
                .await
                .ok();
            match res {
                // Its row is gone
                Ok(()) => return,
                Err(err) => Err(err),
            }
        }
        res => res,
    };
    finish(state, file_id, res).await;
}

/// Works out what a file in staging is from its type, name or first bytes,
/// recording its size and hash
async fn stage(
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
    // The browser's hash, if it sent one
    let expected = sqlx::query_scalar!("SELECT sha256 FROM upload_files WHERE id = $1", file_id)
        .fetch_one(&state.sqlite)
        .await
        .map_err(sql("upload_files"))?;
    if expected.is_some_and(|s| s != sha256) {
        return Err(ApiError::BadRequest("hash doesn't match, try again".into()));
    }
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

/// Records how staging went
async fn finish(state: &State, file_id: i64, res: Result<Staged, ApiError>) {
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
    if let Err(err) = res {
        tracing::error!("error updating upload file {file_id}: {err:?}");
    }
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
fn mime_for_name(name: &str) -> Option<&'static str> {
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

/// The name a download says it has, else the link's last part
fn download_name(res: &reqwest::Response) -> String {
    let disposition = res
        .headers()
        .get(http::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').find_map(|p| p.trim().strip_prefix("filename=")))
        .map(|name| name.trim_matches('"').to_string());
    let from_url = || {
        res.url()
            .path_segments()?
            .next_back()
            .filter(|s| !s.is_empty())
            .map(|s| {
                url::form_urlencoded::parse(s.as_bytes())
                    .map(|(k, v)| format!("{k}{v}"))
                    .collect()
            })
    };
    disposition
        .or_else(from_url)
        .unwrap_or_else(|| "download".into())
}

/// Downloads a link into staging, giving its name and type
async fn url_download(
    state: &State,
    file_id: i64,
    url: &url::Url,
) -> Result<(String, Option<String>), ApiError> {
    let fail = |e: reqwest::Error| ApiError::BadRequest(format!("download failed: {e}"));
    let res = reqwest::get(url.clone())
        .await
        .and_then(|r| r.error_for_status())
        .map_err(fail)?;
    let name = download_name(&res);
    let content_type = res
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or_default().trim().to_string());

    // Its own name while it downloads, not the whole link
    sqlx::query!("UPDATE upload_files SET name = $1 WHERE id = $2", name, file_id)
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Update("upload_files", e))?;

    let path = staging_path(&state.config, file_id);
    let tracked = Tracked::start(file_id, res.content_length().map(|n| n as i64));
    let transfer = &tracked.1;
    let written = async {
        let Some(len) = ranged::ranged_len(&res) else {
            return stream_whole(res, &path, transfer).await;
        };
        let url = res.url().clone();
        drop(res);
        match ranged::download(&url, &path, len, &transfer.done, || transfer.check()).await {
            Ok(()) => Ok(()),
            Err(ranged::Error::NotRanged) => {
                tracing::info!("{url} doesn't take ranges after all, downloading it whole");
                transfer.done.store(0, Ordering::Relaxed);
                let res = reqwest::get(url)
                    .await
                    .and_then(|r| r.error_for_status())
                    .map_err(fail)?;
                stream_whole(res, &path, transfer).await
            }
            Err(ranged::Error::Io(err)) => Err(err.into()),
            Err(ranged::Error::Http(err)) => {
                Err(ApiError::BadRequest(format!("download failed: {err}")))
            }
        }
    }
    .await;
    drop(tracked);
    if let Err(err) = written {
        tokio::fs::remove_file(&path).await.ok();
        return Err(err);
    }

    Ok((name, content_type))
}

/// One request start to end, for small files or servers without ranges
async fn stream_whole(
    res: reqwest::Response,
    path: &std::path::Path,
    transfer: &Transfer,
) -> Result<(), ApiError> {
    let mut out = tokio::fs::File::create(path).await?;
    let mut stream = res.bytes_stream();
    let mut size = 0;
    while let Some(chunk) = stream.next().await {
        transfer.check()?;
        let chunk = chunk.map_err(|e| ApiError::BadRequest(format!("download failed: {e}")))?;
        size += chunk.len() as i64;
        transfer.done.store(size, Ordering::Relaxed);
        out.write_all(&chunk).await?;
    }
    out.flush().await?;
    Ok(())
}

/// Stages a zip's music and covers as their own files, then drops the zip's row
async fn unzip(state: &State, session_id: i64, zip_id: i64) -> Result<(), ApiError> {
    let zip_path = staging_path(&state.config, zip_id);
    let bad = |e: zip::result::ZipError| ApiError::BadRequest(format!("can't open the zip: {e}"));

    // Index, file name and type of what's worth keeping, skipping folders
    // and macOS junk
    let list_path = zip_path.clone();
    let mut entries = tokio::task::spawn_blocking(move || {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(list_path)?).map_err(bad)?;
        let mut entries = Vec::new();
        for i in 0..archive.len() {
            let entry = archive.by_index(i).map_err(bad)?;
            let path = entry.name().map_err(bad)?.to_string();
            let name = path.rsplit('/').next().unwrap_or_default().to_string();
            if entry.is_dir() || path.starts_with("__MACOSX/") || name.starts_with('.') {
                continue;
            }
            if let Some(mime) = mime_for_name(&name) {
                entries.push((i, path, name, mime, entry.size() as i64));
            }
        }
        Ok::<_, ApiError>(entries)
    })
    .await
    .map_err(std::io::Error::other)??;
    if entries.is_empty() {
        return Err(ApiError::BadRequest("no music in the zip".into()));
    }
    entries.sort_by(|a, b| a.1.cmp(&b.1));

    // All rows first, so they show up together
    let mut staged = Vec::with_capacity(entries.len());
    for (index, _, name, mime, size) in entries {
        let file_id = sqlx::query!(
            "INSERT INTO upload_files (session_id, name, mime_type, size, status) VALUES ($1, $2, $3, $4, 'unpacking')",
            session_id,
            name,
            mime,
            size
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Insert("upload_files", e))?
        .last_insert_rowid();
        staged.push((index, file_id, name, mime, size));
    }
    sqlx::query!("DELETE FROM upload_files WHERE id = $1", zip_id)
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Delete("upload_files", e))?;

    let mut discarded = false;
    for (index, file_id, name, mime, size) in staged {
        let out_path = staging_path(&state.config, file_id);
        if discarded {
            continue;
        }
        let tracked = Tracked::start(file_id, Some(size));
        let transfer = Arc::clone(&tracked.1);
        let (zip_path, out) = (zip_path.clone(), out_path.clone());
        let extracted = tokio::task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(zip_path)?).map_err(bad)?;
            let mut entry = archive.by_index(index).map_err(bad)?;
            let mut out = Counted {
                out: std::fs::File::create(out)?,
                transfer: &transfer,
            };
            std::io::copy(&mut entry, &mut out)?;
            Ok::<_, ApiError>(())
        })
        .await
        .map_err(std::io::Error::other)?;
        if tracked.1.cancelled.load(Ordering::Relaxed) {
            // The rest of the zip isn't wanted either
            discarded = true;
            tokio::fs::remove_file(&out_path).await.ok();
            continue;
        }
        drop(tracked);
        let res = match extracted {
            Ok(()) => stage(state, file_id, &name, Some(mime)).await,
            Err(err) => Err(err),
        };
        finish(state, file_id, res).await;
    }
    Ok(())
}

/// Counts what's written through it, stopping once discarded
struct Counted<'a> {
    out: std::fs::File,
    transfer: &'a Transfer,
}

impl std::io::Write for Counted<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.transfer.check()?;
        let n = self.out.write(buf)?;
        self.transfer.done.fetch_add(n as i64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// A video downloaded as part of a playlist, which becomes its album
struct FromPlaylist {
    title: String,
    artist: Option<String>,
    track_no: i64,
}

/// Downloads into staging, remuxed to mp4 since there's no ogg in the library
async fn yt_download(
    state: &State,
    file_id: i64,
    url: &str,
    album: Option<&FromPlaylist>,
) -> Result<Staged, ApiError> {
    let _permit = YT_DOWNLOADS.acquire().await.unwrap();
    let staging = state.config.staging_dir();
    let opus = staging.join(format!("{file_id}.yt.opus"));

    let mut args: Vec<OsString> = [
        "-x",
        "--audio-format",
        "opus",
        "--audio-quality",
        "0",
        "--embed-metadata",
        "--embed-thumbnail",
        "--sleep-requests",
        "0.75",
        "--no-playlist",
        "-o",
    ]
    .map(OsString::from)
    .into();
    args.push(opus.clone().into());
    args.push(url.into());
    yt_dlp::run(&state.config, &args)
        .await
        .map_err(ApiError::BadRequest)?;

    let path = staging_path(&state.config, file_id);
    let remuxed = media::remux_opus_to_mp4(&opus, &path).await;
    tokio::fs::remove_file(&opus).await.ok();
    remuxed.map_err(|err| ApiError::BadRequest(format!("remux failed: {err}")))?;

    let mut staged = stage(state, file_id, url, Some("audio/mp4")).await?;
    if let Staged::Song(meta) = &mut staged {
        if let Some(album) = album {
            // The playlist is the album, in its order
            meta.album = Some(album.title.clone());
            meta.track_no = Some(album.track_no);
            meta.disc_no = None;
            if meta.album_artists.is_empty() {
                meta.album_artists.extend(album.artist.clone());
            }
        }
        // Use the video title over the url
        sqlx::query!(
            "UPDATE upload_files SET name = $1 WHERE id = $2",
            meta.title,
            file_id
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Update("upload_files", e))?;
    }
    Ok(staged)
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

struct FileRow {
    id: i64,
    name: String,
    status: String,
    error: Option<String>,
    duplicate_of_track_id: Option<i64>,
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
        })
    }
}

async fn load_file(file_id: i64, pool: &Pool<Sqlite>) -> Result<Option<UploadFile>, ApiError> {
    sqlx::query_as!(
        FileRow,
        "SELECT id, name, status, error, duplicate_of_track_id, mime_type, meta FROM upload_files WHERE id = $1",
        file_id
    )
    .fetch_optional(pool)
    .await
    .map_err(sql("upload_files"))?
    .map(FileRow::into_file)
    .transpose()
}

async fn load_session(session_id: i64, pool: &Pool<Sqlite>) -> Result<UploadSession, ApiError> {
    let files = sqlx::query_as!(
        FileRow,
        "SELECT id, name, status, error, duplicate_of_track_id, mime_type, meta FROM upload_files WHERE session_id = $1 ORDER BY id",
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
    for &id in &ids {
        if let Some(transfer) = TRANSFERS.lock().unwrap().get(&id) {
            transfer.cancelled.store(true, Ordering::Relaxed);
        }
    }
    for id in ids {
        tokio::fs::remove_file(staging_path(config, id)).await.ok();
        tokio::fs::remove_file(cover_path(config, id)).await.ok();
    }
    sqlx::query!("DELETE FROM upload_sessions WHERE id = $1", session_id)
        .execute(pool)
        .await
        .map_err(|e| db::Error::Delete("upload_sessions", e))?;
    Ok(())
}

/// Drops sessions untouched for a day, hourly
pub fn spawn_cleanup(config: Arc<Config>, pool: Pool<Sqlite>) {
    tokio::spawn(async move {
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

//! Adding reviewed files to the library as tracks, in the background

use std::{
    collections::hash_map::Entry,
    sync::{
        Arc, LazyLock, Mutex as StdMutex,
        atomic::{AtomicI64, Ordering},
    },
};

use axum::{Json, body::Bytes, extract};
use axum_extra::extract::CookieJar;
use futures::StreamExt;
use rustc_hash::FxHashMap;
use serde::Serialize;
use sqlx::{Pool, Sqlite};
use tokio::sync::Mutex;

use super::{
    CommitTrack, CommitUpload, DEFAULT_BACKEND, IMAGE_MIME_TYPES, UploadMeta, UploadSession,
    cover_path, delete_session, load_session, sql, staging_path,
};
use crate::{
    ApiError,
    api::{State, auth::authenticate_admin},
    db::{self, Album, Artist, Asset, StorageBackend, Track, asset::sha256_hex, track},
    jobs::{self, Job, file_tags::FileTags, media},
};

/// Stores this many files at once, storage is the slow part on S3
const COMMIT_CONCURRENCY: usize = 8;

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/CommitProgress.ts")]
#[serde(rename_all = "camelCase")]
pub struct CommitProgress {
    /// The album, else the song, else how many
    title: String,
    files_done: i64,
    files_total: i64,
    bytes_done: i64,
    bytes_total: i64,
}

/// A commit running in the background
pub(super) struct Committing {
    title: String,
    files_done: AtomicI64,
    files_total: i64,
    /// Counted as storage accepts each part
    bytes_done: Arc<AtomicI64>,
    bytes_total: i64,
}

impl Committing {
    pub(super) fn progress(&self) -> CommitProgress {
        CommitProgress {
            title: self.title.clone(),
            files_done: self.files_done.load(Ordering::Relaxed),
            files_total: self.files_total,
            bytes_done: self.bytes_done.load(Ordering::Relaxed),
            bytes_total: self.bytes_total,
        }
    }
}

/// Only while running: done ones are out of the list, failed ones have `commit_error`
static COMMITS: LazyLock<StdMutex<FxHashMap<i64, Arc<Committing>>>> =
    LazyLock::new(Default::default);

pub(super) fn committing(session_id: i64) -> Option<Arc<Committing>> {
    COMMITS.lock().unwrap().get(&session_id).cloned()
}

/// Its place in `COMMITS`, given up when dropped
struct Running(i64);

impl Running {
    /// None when it's already being added
    fn start(session_id: i64, progress: Arc<Committing>) -> Option<Self> {
        match COMMITS.lock().unwrap().entry(session_id) {
            Entry::Occupied(_) => None,
            Entry::Vacant(entry) => {
                entry.insert(progress);
                Some(Self(session_id))
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        COMMITS.lock().unwrap().remove(&self.0);
    }
}

/// Hashes of the files running commits are adding, by session
static ADDING: LazyLock<Mutex<Vec<(i64, String)>>> = LazyLock::new(Default::default);

/// A checked file ready to store
struct Checked {
    name: String,
    mime: String,
    meta: UploadMeta,
    sha256: Option<String>,
}

/// Checks everything, then stores and creates tracks in the background.
/// The session shows how it's going until it's gone, or has a `commit_error`
pub async fn commit(
    extract::State(state): extract::State<State>,
    extract::Path(session_id): extract::Path<i64>,
    cookies: CookieJar,
    Json(commit): Json<CommitUpload>,
) -> Result<Json<UploadSession>, ApiError> {
    let user = authenticate_admin(&state, &cookies).await?;
    let backend = StorageBackend::get_by_name(DEFAULT_BACKEND, &state.sqlite)
        .await?
        .ok_or(ApiError::NotFound)?;
    if committing(session_id).is_some() {
        return Err(ApiError::BadRequest("it's already being added".into()));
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
        if let Some(album_id) = track.album_id
            && Album::get_by_id(album_id, &state.sqlite).await?.is_none()
        {
            return Err(ApiError::BadRequest(format!("no album {album_id}")));
        }
        let Some(meta) = file.meta.as_deref() else {
            return Err(ApiError::BadRequest(format!(
                "file {} isn't a song",
                track.file_id
            )));
        };
        match tokio::fs::metadata(staging_path(&state.config, track.file_id)).await {
            Ok(staged) => bytes_total += staged.len() as i64,
            // Stored by a commit that was cut off, it's used again
            Err(_)
                if stored_before(file.sha256.as_deref(), &state.sqlite)
                    .await?
                    .is_some() => {}
            Err(_) => {
                return Err(ApiError::BadRequest(format!(
                    "{} is gone from the server, remove it and add it again",
                    file.name
                )));
            }
        }
        checked.push(Checked {
            name: file.name,
            mime: file.mime_type.unwrap_or_default(),
            meta: serde_json::from_str(meta)?,
            sha256: file.sha256,
        });
    }

    let mut albums = commit
        .tracks
        .iter()
        .map(|t| t.album.as_deref().unwrap_or_default());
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
    });
    let Some(running) = Running::start(session_id, Arc::clone(&progress)) else {
        return Err(ApiError::BadRequest("it's already being added".into()));
    };
    set_commit_error(session_id, None, &state.sqlite).await;

    let session = load_session(session_id, &state.sqlite).await?;
    tokio::spawn(async move {
        let _running = running;
        tracing::info!(
            "commit {session_id}: storing {} files, {} MB",
            progress.files_total,
            progress.bytes_total / 1_000_000
        );
        let started = std::time::Instant::now();
        let res = async {
            commit_tracks(&state, &backend, session_id, &commit, checked, &progress).await?;
            fill_playlists(session_id, &user.username, &state.sqlite).await?;
            delete_session(&state.config, session_id, &state.sqlite).await
        }
        .await;
        ADDING.lock().await.retain(|(id, _)| *id != session_id);
        if res.is_ok() {
            tracing::info!("commit {session_id}: done in {:.1?}", started.elapsed());
        }
        if let Err(err) = &res {
            tracing::error!("commit of upload {session_id} failed: {err:?}");
        }
        // The error first, so it's never neither running nor failed
        if let Err(err) = res {
            set_commit_error(session_id, Some(&err.describe()), &state.sqlite).await;
        }
    });
    Ok(Json(session))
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

/// Stores files concurrently, then creates tracks in one transaction
async fn commit_tracks(
    state: &State,
    backend: &StorageBackend,
    session_id: i64,
    commit: &CommitUpload,
    checked: Vec<Checked>,
    progress: &Committing,
) -> Result<(), ApiError> {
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

    // Edits go into the files before they're stored, instead of uploading them twice
    let planned = if crate::settings::get().write_tags_to_originals {
        planned_tags(&staged, &state.sqlite).await?
    } else {
        vec![None; staged.len()]
    };

    // Owned items, borrowed ones trip up spawn's Send check
    let files: Vec<_> = staged
        .iter()
        .zip(shas)
        .zip(planned.clone())
        .map(|(((track, mime, _), (name, sha256)), tags)| {
            (
                staging_path(&state.config, track.file_id),
                name.clone(),
                mime.clone(),
                sha256,
                tags,
            )
        })
        .collect();
    let results: Vec<Result<(Asset, bool), ApiError>> = futures::stream::iter(files)
        .map(|(path, name, mime, sha256, tags)| async move {
            // Older sessions may not have the server's hash
            let sha256 = match sha256 {
                Some(sha256) => sha256,
                None => media::sha256_file(&path)
                    .await
                    .map_err(|e| std::io::Error::other(e.to_string()))?,
            };
            if let Some(asset) = left_over(session_id, &sha256, &state.sqlite).await? {
                tracing::info!("commit {session_id}: {name} was stored before, using it");
                progress.files_done.fetch_add(1, Ordering::Relaxed);
                return Ok((asset, false));
            }
            // The hash stays the uploaded file's, so uploading it again is still caught
            let tagged = match tags {
                Some(tags) => match jobs::write_file_tags(path.clone(), tags).await {
                    Ok(written) => written,
                    Err(err) => {
                        tracing::warn!("couldn't tag {name}, a job will: {err:?}");
                        false
                    }
                },
                None => false,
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
            // Its jobs read this instead of downloading it again
            if let Err(err) = jobs::local::keep(&state.config, asset.id, asset.rev, &path).await {
                tracing::warn!("couldn't keep {name} for its jobs: {err:?}");
            }
            let done = progress.files_done.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::info!(
                "commit {session_id}: stored {done}/{} files",
                progress.files_total
            );
            Ok((asset, tagged))
        })
        .buffered(COMMIT_CONCURRENCY)
        .collect()
        .await;

    let mut assets = Vec::with_capacity(results.len());
    let mut tagged = Vec::with_capacity(results.len());
    let mut failed = None;
    for res in results {
        match res {
            Ok((asset, t)) => {
                assets.push(asset);
                tagged.push(t);
            }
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

    // Unless the files already have what the library ended up with
    for (i, &track_id) in track_ids.iter().enumerate() {
        let (track, _, meta) = &staged[i];
        if !edited(track, meta) {
            continue;
        }
        let tags = tagged[i].then(|| planned[i].as_ref()).flatten();
        if !needs_write_tags(track_id, tags, meta.has_cover, &state.sqlite).await {
            continue;
        }
        if let Err(err) = (Job::WriteTags { track_id }).enqueue(&state.sqlite).await {
            tracing::error!("error queueing tags for track {track_id}: {err:?}");
        }
    }

    Ok(())
}

/// Playlists the session's links were, with the songs just added and ones the
/// library had. Goes on the end of one with the same name, so importing likes
/// again adds the new ones
async fn fill_playlists(
    session_id: i64,
    username: &str,
    pool: &Pool<Sqlite>,
) -> Result<(), ApiError> {
    let mut tx = db::begin_write(pool)
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    let names = sqlx::query_scalar!(
        r#"
        SELECT playlist AS "playlist!" FROM upload_files
        WHERE session_id = $1 AND playlist IS NOT NULL AND duplicate_of_track_id IS NOT NULL
        GROUP BY playlist ORDER BY MIN(id)
        "#,
        session_id
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(sql("upload_files"))?;
    for name in names {
        let existing = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM playlists WHERE username = $1 AND name = $2 ORDER BY id LIMIT 1"#,
            username,
            name
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(sql("playlists"))?;
        let id = match existing {
            Some(id) => id,
            None => sqlx::query!(
                "INSERT INTO playlists (username, name) VALUES ($1, $2)",
                username,
                name
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Insert("playlists", e))?
            .last_insert_rowid(),
        };
        // Added files point at their new track too by now
        sqlx::query!(
            r#"
            INSERT INTO playlist_tracks (playlist_id, position, track_id)
            SELECT $1,
                (SELECT COALESCE(MAX(position), -1) FROM playlist_tracks WHERE playlist_id = $1)
                    + ROW_NUMBER() OVER (ORDER BY MIN(f.id)),
                t.id
            FROM upload_files f JOIN tracks t ON t.id = f.duplicate_of_track_id
            WHERE f.session_id = $2 AND f.playlist = $3
            AND t.id NOT IN (SELECT track_id FROM playlist_tracks WHERE playlist_id = $1)
            GROUP BY t.id
            "#,
            id,
            session_id,
            name
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Insert("playlist_tracks", e))?;
        // Its updated_at
        sqlx::query!("UPDATE playlists SET name = name WHERE id = $1", id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Update("playlists", e))?;
    }
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    Ok(())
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
            Some(choice) => image_file(state, session_id, choice.file_id)
                .await
                .inspect_err(|err| tracing::error!("error reading a cover: {err:?}"))
                .ok(),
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

/// A file a commit stored but didn't make a song of, e.g. cut off by a restart
async fn stored_before(
    sha256: Option<&str>,
    pool: &Pool<Sqlite>,
) -> Result<Option<Asset>, ApiError> {
    let Some(sha256) = sha256 else {
        return Ok(None);
    };
    Ok(sqlx::query_as!(
        Asset,
        r#"
        SELECT a.* FROM assets a
        WHERE a.upload_sha256 = $1 AND a.path LIKE 'media/%'
        AND NOT EXISTS (SELECT 1 FROM renditions WHERE asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM lean_copies WHERE asset_id = a.id OR source_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM asset_variants WHERE asset_id = a.id OR source_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM albums WHERE cover_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM tracks WHERE cover_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM artists WHERE image_asset_id = a.id)
        ORDER BY a.id DESC LIMIT 1
        "#,
        sha256
    )
    .fetch_optional(pool)
    .await
    .map_err(sql("assets"))?)
}

/// `stored_before`, unless a running commit has the same file. What that one
/// stored isn't left over, it just has no song yet
async fn left_over(
    session_id: i64,
    sha256: &str,
    pool: &Pool<Sqlite>,
) -> Result<Option<Asset>, ApiError> {
    // Held while looking, so another can't store it meanwhile
    let mut adding = ADDING.lock().await;
    let taken = adding.iter().any(|(_, sha)| sha == sha256);
    adding.push((session_id, sha256.to_string()));
    if taken {
        return Ok(None);
    }
    stored_before(Some(sha256), pool).await
}

/// Files only change when the review did
fn edited(track: &CommitTrack, meta: &UploadMeta) -> bool {
    let album = track
        .album
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty());
    track.title.trim() != meta.title
        || album != meta.album.as_deref()
        || track.artists != meta.artists
        || track.album_artists != meta.album_artists
        || track.track_no != meta.track_no
        || track.disc_no != meta.disc_no
        || track.year != meta.year
        || !track.tag_ids.is_empty()
}

/// What write_tags would put in each edited file, from the review. Albums take
/// the first artists and year given for them, as `insert_tracks` does. Existing
/// albums may differ, which `needs_write_tags` catches
async fn planned_tags(
    staged: &[(&CommitTrack, String, UploadMeta)],
    pool: &Pool<Sqlite>,
) -> Result<Vec<Option<FileTags>>, ApiError> {
    let tag_names: FxHashMap<i64, String> = sqlx::query!("SELECT id, name FROM tags")
        .fetch_all(pool)
        .await
        .map_err(sql("tags"))?
        .into_iter()
        .map(|t| (t.id, t.name))
        .collect();
    let names = |names: &[String]| {
        let mut out: Vec<String> = Vec::new();
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            if !out.iter().any(|o| o == name) {
                out.push(name.to_string());
            }
        }
        out
    };

    let mut albums: FxHashMap<String, (Vec<String>, Option<i64>)> = FxHashMap::default();
    for (track, _, _) in staged {
        let Some(album) = track
            .album
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        else {
            continue;
        };
        let (artists, year) = albums.entry(album.to_lowercase()).or_default();
        if artists.is_empty() {
            *artists = names(&track.album_artists);
        }
        *year = year.or(track.year);
    }

    Ok(staged
        .iter()
        .map(|(track, _, meta)| {
            if !edited(track, meta) {
                return None;
            }
            let album = track
                .album
                .as_deref()
                .map(str::trim)
                .filter(|a| !a.is_empty());
            let (album_artists, year) = album
                .and_then(|a| albums.get(&a.to_lowercase()).cloned())
                .unwrap_or_default();
            let mut user_tags: Vec<String> = track
                .tag_ids
                .iter()
                .filter_map(|id| tag_names.get(id).cloned())
                .collect();
            user_tags.sort();
            user_tags.dedup();
            Some(FileTags {
                title: track.title.trim().to_string(),
                album: album.map(str::to_string),
                album_artists,
                artists: names(&track.artists),
                track_no: track.track_no.and_then(|n| u32::try_from(n).ok()),
                disc_no: track.disc_no.and_then(|n| u32::try_from(n).ok()),
                year: year.and_then(|y| u16::try_from(y).ok()),
                cover: None,
                user_tags,
            })
        })
        .collect())
}

/// Whether the file needs a write_tags job, given what's already in it
async fn needs_write_tags(
    track_id: i64,
    written: Option<&FileTags>,
    has_cover: bool,
    pool: &Pool<Sqlite>,
) -> bool {
    let Some(written) = written else {
        return true;
    };
    match jobs::db_file_tags(pool, track_id).await {
        // A file without art gets the cover
        Ok(Some((tags, cover))) => tags != *written || (!has_cover && cover.is_some()),
        Ok(None) => false,
        Err(err) => {
            tracing::error!("error loading tags for track {track_id}: {err:?}");
            true
        }
    }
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

    for ((track, _, _), asset) in staged.iter().zip(assets) {
        let title = track.title.trim();
        let album = track
            .album
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty());
        let album_id = match (track.album_id, album) {
            (Some(album_id), _) => Some(album_id),
            (None, Some(album)) => Some(Album::find_or_create(album, &mut tx).await?.0),
            (None, None) => None,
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
        // So it isn't added again if a restart keeps the session around
        sqlx::query!(
            "UPDATE upload_files SET status = 'duplicate', duplicate_of_track_id = $1 WHERE id = $2",
            track_id,
            track.file_id
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Update("upload_files", e))?;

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

        track_ids.push(track_id);
        album_ids.push(album_id);
    }

    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("tracks", e))?;
    Ok((track_ids, album_ids))
}

/// Undoes stored assets after a failed commit, never ones a song uses
async fn forget_assets(assets: &[Asset], pool: &Pool<Sqlite>) {
    for asset in assets {
        let deleted = sqlx::query!(
            "DELETE FROM assets WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM renditions WHERE asset_id = $1)",
            asset.id
        )
        .execute(pool)
        .await;
        if deleted.is_ok_and(|res| res.rows_affected() > 0) {
            jobs::delete_blob_later(&asset.storage_backend_name, &asset.path, pool)
                .await
                .ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    /// Sessions 1 and 2 with the same file, as files 1 and 2
    async fn setup(name: &str) -> (State, std::path::PathBuf) {
        let tmp = std::env::temp_dir().join(format!("my-music-{name}-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("staging")).unwrap();
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(tmp.join("db"))
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        let config =
            Config::from_json(&serde_json::json!({ "web_dir": ".", "data_dir": tmp }).to_string())
                .unwrap();
        sqlx::query("INSERT INTO storage_backends (name, config) VALUES ($1, $2)")
            .bind(name)
            .bind(serde_json::json!({ "fs": { "root": tmp } }).to_string())
            .execute(&pool)
            .await
            .unwrap();
        for id in [1, 2] {
            sqlx::query("INSERT INTO upload_sessions (id) VALUES ($1)")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            std::fs::write(staging_path(&config, id), "a song").unwrap();
        }
        let state = State {
            config: Arc::new(config),
            sqlite: pool,
        };
        (state, tmp)
    }

    fn track(file_id: i64) -> CommitTrack {
        serde_json::from_value(serde_json::json!({
            "fileId": file_id, "title": "one", "album": null, "albumArtists": [],
            "artists": [], "trackNo": null, "discNo": null, "year": null, "tagIds": [],
        }))
        .unwrap()
    }

    async fn store(state: &State, backend: &StorageBackend, file_id: i64) -> Asset {
        let path = staging_path(&state.config, file_id);
        let sent = Default::default();
        Asset::store_file(backend, "audio/flac", &path, "sha", sent, &state.sqlite)
            .await
            .unwrap()
    }

    async fn count(state: &State, query: &'static str) -> i64 {
        sqlx::query_scalar(query)
            .fetch_one(&state.sqlite)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn files_of_running_commits_arent_reused() {
        let (state, tmp) = setup("commit-reuse").await;
        let pool = &state.sqlite;
        let backend = StorageBackend::get_by_name("commit-reuse", pool)
            .await
            .unwrap()
            .unwrap();
        // Cut off by a restart, so it's used once
        let old = store(&state, &backend, 1).await;
        let reused = left_over(1, "sha", pool).await.unwrap();
        assert_eq!(reused.map(|a| a.id), Some(old.id));
        assert!(left_over(2, "sha", pool).await.unwrap().is_none());
        // The same file again in one upload
        assert!(left_over(1, "sha", pool).await.unwrap().is_none());
        ADDING.lock().await.clear();
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn failed_commits_keep_files_songs_use() {
        let (state, tmp) = setup("commit-forget").await;
        let pool = &state.sqlite;
        let backend = StorageBackend::get_by_name("commit-forget", pool)
            .await
            .unwrap()
            .unwrap();
        let used = store(&state, &backend, 1).await;
        let unused = store(&state, &backend, 2).await;
        let track = track(1);
        let staged = [(&track, "audio/flac".to_string(), UploadMeta::default())];
        insert_tracks(&staged, std::slice::from_ref(&used), pool)
            .await
            .unwrap();

        forget_assets(&[used, unused], pool).await;
        assert_eq!(count(&state, "SELECT COUNT(*) FROM renditions").await, 1);
        assert_eq!(count(&state, "SELECT COUNT(*) FROM assets").await, 1);
        let deletes = "SELECT COUNT(*) FROM jobs WHERE kind = 'delete_blob'";
        assert_eq!(count(&state, deletes).await, 1);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn a_session_is_added_once_at_a_time() {
        let progress = || {
            Arc::new(Committing {
                title: String::new(),
                files_done: AtomicI64::new(0),
                files_total: 0,
                bytes_done: Default::default(),
                bytes_total: 0,
            })
        };
        let running = Running::start(-1, progress()).unwrap();
        assert!(Running::start(-1, progress()).is_none());
        drop(running);
        assert!(Running::start(-1, progress()).is_some());
    }
}

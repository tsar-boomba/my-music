//! Files coming from links, YouTube or zips, with progress while they do

use std::{
    ffi::OsString,
    sync::{
        Arc, LazyLock, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
};

use futures::StreamExt;
use http::header::CONTENT_TYPE;
use rustc_hash::FxHashMap;
use tokio::{io::AsyncWriteExt, sync::Semaphore};

use super::{
    sql,
    staging::{Staged, finish, mime_for_name, stage},
    staging_path,
};
use crate::{
    ApiError,
    api::{State, ranged},
    db,
    jobs::media,
    yt_dlp,
};

/// One at a time: YouTube's ~5s wait per video spaces them out like yt-dlp
/// recommends, faster risks rate limits and the cookies' account
static YT_DOWNLOADS: Semaphore = Semaphore::const_new(1);

/// A download or unzip running for a file
pub(super) struct Transfer {
    pub(super) done: AtomicI64,
    pub(super) total: Option<i64>,
    /// Set when its upload is discarded
    pub(super) cancelled: AtomicBool,
}

impl Transfer {
    fn check(&self) -> std::io::Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("discarded"));
        }
        Ok(())
    }
}

pub(super) static TRANSFERS: LazyLock<StdMutex<FxHashMap<i64, Arc<Transfer>>>> =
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

/// The name a download says it has, else the link's last part
fn download_name(res: &reqwest::Response) -> String {
    let disposition = res
        .headers()
        .get(http::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';')
                .find_map(|p| p.trim().strip_prefix("filename="))
        })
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
pub(super) async fn url_download(
    state: &State,
    file_id: i64,
    url: &url::Url,
) -> Result<(String, Option<String>), ApiError> {
    let fail = |e: reqwest::Error| ApiError::BadRequest(format!("download failed: {e}"));
    let res = ranged::CLIENT
        .get(url.clone())
        .send()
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
    sqlx::query!(
        "UPDATE upload_files SET name = $1 WHERE id = $2",
        name,
        file_id
    )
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
                let res = ranged::CLIENT
                    .get(url)
                    .send()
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
pub(super) async fn unzip(state: &State, session_id: i64, zip_id: i64) -> Result<(), ApiError> {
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

    for (index, file_id, name, mime, size) in staged {
        let out_path = staging_path(&state.config, file_id);
        let tracked = Tracked::start(file_id, Some(size));
        let transfer = Arc::clone(&tracked.1);
        let zip_path = zip_path.clone();
        let extracted = tokio::task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(zip_path)?).map_err(bad)?;
            let mut entry = archive.by_index(index).map_err(bad)?;
            let mut out = Counted {
                out: std::fs::File::create(out_path)?,
                transfer: &transfer,
            };
            std::io::copy(&mut entry, &mut out)?;
            Ok::<_, ApiError>(())
        })
        .await
        .map_err(std::io::Error::other)?;
        drop(tracked);
        let res = match extracted {
            Ok(()) => stage(state, file_id, &name, Some(mime)).await,
            Err(err) => Err(err),
        };
        if !finish(state, file_id, res).await {
            // The rest of the zip isn't wanted either
            break;
        }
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
pub(super) struct FromPlaylist {
    pub(super) title: String,
    pub(super) artist: Option<String>,
    pub(super) track_no: i64,
}

/// Downloads into staging
pub(super) async fn yt_download(
    state: &State,
    file_id: i64,
    url: &str,
    album: Option<&FromPlaylist>,
) -> Result<Staged, ApiError> {
    let _permit = YT_DOWNLOADS.acquire().await.unwrap();
    let wanted = sqlx::query_scalar!("SELECT 1 FROM upload_files WHERE id = $1", file_id)
        .fetch_optional(&state.sqlite)
        .await
        .map_err(sql("upload_files"))?;
    if wanted.is_none() {
        return Err(ApiError::BadRequest("discarded".into()));
    }
    let mut staged = match yt_dlp::Site::of(url) {
        yt_dlp::Site::YouTube => from_youtube(state, file_id, url).await?,
        yt_dlp::Site::SoundCloud => from_soundcloud(state, file_id, url).await?,
    };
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

/// Remuxed to mp4 since there's no ogg in the library
async fn from_youtube(state: &State, file_id: i64, url: &str) -> Result<Staged, ApiError> {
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
    yt_dlp::run(&state.config, yt_dlp::Site::YouTube, &args)
        .await
        .map_err(ApiError::BadRequest)?;

    let path = staging_path(&state.config, file_id);
    let remuxed = media::remux_opus_to_mp4(&opus, &path).await;
    tokio::fs::remove_file(&opus).await.ok();
    remuxed.map_err(|err| ApiError::BadRequest(format!("remux failed: {err}")))?;

    stage(state, file_id, url, Some("audio/mp4")).await
}

/// The artist's own file when they offer it, else the best stream. Kept as it
/// is, converting would only lose quality
async fn from_soundcloud(state: &State, file_id: i64, url: &str) -> Result<Staged, ApiError> {
    let out = state.config.staging_dir().join(format!("{file_id}.sc"));
    let mut args: Vec<OsString> = [
        "-f",
        "ba[format_id!*=preview]",
        "-x",
        // Uncompressed ones aren't in the library
        "--audio-format",
        "wav>flac/aiff>flac/aif>flac/best",
        "--embed-metadata",
        "--embed-thumbnail",
        "--sleep-requests",
        "0.75",
        "--sleep-interval",
        "3",
        "--no-playlist",
        "--print",
        "after_move:filepath",
        "-o",
    ]
    .map(OsString::from)
    .into();
    args.push(format!("{}.%(ext)s", out.display()).into());
    args.push(url.into());
    let stdout = yt_dlp::run(&state.config, yt_dlp::Site::SoundCloud, &args)
        .await
        .map_err(ApiError::BadRequest)?;

    let file = String::from_utf8_lossy(&stdout).trim().to_string();
    tokio::fs::rename(&file, staging_path(&state.config, file_id)).await?;
    // Its type is in the name it had
    let ext = file.rsplit('.').next().unwrap_or_default();
    let mut staged = stage(state, file_id, &format!("{url}.{ext}"), None).await?;
    if let Staged::Song(meta) = &mut staged {
        // SoundCloud's artists are one text, yt-dlp takes it for one name and
        // swaps its commas
        meta.artists = db::artist::split_names(&meta.artists.join(",").replace('，', ","));
    }
    Ok(staged)
}

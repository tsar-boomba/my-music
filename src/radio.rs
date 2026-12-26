//! The library on a moq relay: a station with everything, plus a substation per tag
//! (`<path>/tags/<tag>`) and playlist that has it on (`<path>/playlists/<user>/<playlist>`)

use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use axum::body::Bytes;
use moq_radio::{
    demuxer::Metadata,
    publisher::{Publisher, PublisherConfig},
    songs::{Song, SongProvider},
    station::{StationConfig, slug},
    symphonia::core::io::{self as sio, ErrorType, MediaSource, SeekFrom},
};
use opendal::Operator;
use rustc_hash::FxHashMap;
use sqlx::{Pool, Sqlite};
use tokio::task::JoinHandle;
use tokio_util::task::AbortOnDropHandle;

use crate::{
    db::{Asset, StorageBackend, Track, track::pick_rendition},
    settings::{self, RadioSettings},
};

/// How often to look for new or removed tags and playlists
const REFRESH: Duration = Duration::from_secs(60);
/// Wait before restarting after the publisher stops on its own
const RESTART_BACKOFF: Duration = Duration::from_secs(10);
/// Bytes fetched per storage read, about 40s of opus. The next one is fetched while this
/// one plays
const READ_CHUNK: u64 = 1024 * 1024;
/// Its own threads, so busy uploads and jobs can't make it late
const RADIO_THREADS: usize = 2;

/// Separate from the app's so their connections run on the radio's threads
static OPERATORS: LazyLock<tokio::sync::Mutex<FxHashMap<String, Operator>>> =
    LazyLock::new(Default::default);

/// Station path for a playlist, `None` with radio off or no usable name
pub fn playlist_path(username: &str, name: &str) -> Option<String> {
    let settings = settings::get();
    if !settings.radio.enabled {
        return None;
    }
    station_path(&settings.radio, username, name)
}

fn station_path(radio: &RadioSettings, username: &str, name: &str) -> Option<String> {
    Some(format!(
        "{}/playlists/{}/{}",
        radio.path,
        slug(username)?,
        slug(name)?
    ))
}

pub fn spawn(pool: Pool<Sqlite>) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(RADIO_THREADS)
        .thread_name("radio")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!("couldn't start radio: {err:?}");
            return;
        }
    };
    std::thread::spawn(move || runtime.block_on(supervise(pool)));
}

/// Runs the radio while it's on, starting over when its settings change
async fn supervise(pool: Pool<Sqlite>) {
    let mut changes = settings::subscribe();
    loop {
        let radio = changes.borrow_and_update().radio.clone();
        // Dropping these stops the stations and the relay connection
        let _running = match (radio.enabled, radio.relay.parse::<url::Url>()) {
            (false, _) => None,
            (true, Err(err)) => {
                tracing::error!("radio relay {:?} isn't a url: {err}", radio.relay);
                None
            }
            (true, Ok(relay)) => {
                let origin = moq_tokio::origin::spawn();
                Some((
                    AbortOnDropHandle::new(tokio::spawn(session(origin.clone(), relay))),
                    AbortOnDropHandle::new(tokio::spawn(publish(
                        origin,
                        radio.clone(),
                        pool.clone(),
                    ))),
                ))
            }
        };
        loop {
            if changes.changed().await.is_err() {
                return;
            }
            if changes.borrow_and_update().radio != radio {
                tracing::info!("radio settings changed, restarting");
                break;
            }
        }
    }
}

async fn operator(name: &str, pool: &Pool<Sqlite>) -> moq_radio::eyre::Result<Operator> {
    let mut operators = OPERATORS.lock().await;
    if let Some(operator) = operators.get(name) {
        return Ok(operator.clone());
    }
    let backend = StorageBackend::get_by_name(name, pool)
        .await?
        .ok_or_else(|| moq_radio::eyre::eyre!("storage backend {name} is gone"))?;
    let operator = backend.config.operator()?;
    operators.insert(name.to_string(), operator.clone());
    Ok(operator)
}

/// Keeps a connection to the relay up
async fn session(origin: moq_net::origin::Producer, relay: url::Url) {
    loop {
        let res = async {
            let client = moq_tokio::connect::Config::default().init(Default::default())?;
            // Redials with backoff by itself, closed means it gave up
            client
                .with_publisher(&origin)
                .connect(relay.clone())
                .closed()
                .await?;
            Ok::<_, moq_radio::eyre::Report>(())
        }
        .await;
        tracing::warn!("radio relay connection ended: {res:?}");
        tokio::time::sleep(RESTART_BACKOFF).await;
    }
}

/// Runs the publisher, restarting it when the stations change
async fn publish(origin: moq_net::origin::Producer, radio: RadioSettings, pool: Pool<Sqlite>) {
    loop {
        let sources = match load_sources(&radio, &pool).await {
            Ok(sources) => sources,
            Err(err) => {
                tracing::error!("couldn't load radio stations: {err:?}");
                tokio::time::sleep(RESTART_BACKOFF).await;
                continue;
            }
        };
        tracing::info!("radio publishing {} stations", sources.len());
        let stations = sources
            .iter()
            .map(|s| StationConfig {
                path: s.path.clone(),
                name: s.name.clone(),
                songs: Arc::new(LibraryProvider::new(s.kind, pool.clone())),
            })
            .collect();
        let publisher = Publisher::new(
            origin.clone(),
            PublisherConfig {
                stations,
                voice: None,
                // Songs go out as stored, opus where there is one, so no re-encoded copy
                mix: false,
            },
        );
        let mut running = AbortOnDropHandle::new(tokio::spawn(publisher.run()));

        loop {
            tokio::select! {
                res = &mut running => {
                    tracing::warn!("radio publisher stopped: {res:?}");
                    tokio::time::sleep(RESTART_BACKOFF).await;
                    break;
                }
                _ = tokio::time::sleep(REFRESH) => {
                    match load_sources(&radio, &pool).await {
                        Ok(now) if now != sources => {
                            tracing::info!("radio stations changed, restarting");
                            running.abort();
                            break;
                        }
                        Ok(_) => {}
                        Err(err) => tracing::warn!("couldn't check radio stations: {err:?}"),
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    All,
    Tag(i64),
    Playlist { id: i64, shuffle: bool },
}

#[derive(Debug, PartialEq)]
struct Source {
    path: String,
    name: String,
    kind: Kind,
}

/// The top station first, then tags and radio playlists that have songs
async fn load_sources(radio: &RadioSettings, pool: &Pool<Sqlite>) -> sqlx::Result<Vec<Source>> {
    let mut sources = vec![Source {
        path: radio.path.clone(),
        name: radio.name.clone(),
        kind: Kind::All,
    }];
    let mut taken = HashSet::new();
    let mut push = |path: String, name: String, kind: Kind| {
        if taken.insert(path.clone()) {
            sources.push(Source { path, name, kind });
        } else {
            tracing::warn!("no radio station for {name}, {path} is taken");
        }
    };

    let tags = sqlx::query!(
        "SELECT id, name FROM tags WHERE id IN (SELECT tag_id FROM track_tags) ORDER BY name"
    )
    .fetch_all(pool)
    .await?;
    for tag in tags {
        if let Some(tag_slug) = slug(&tag.name) {
            push(
                format!("{}/tags/{tag_slug}", radio.path),
                tag.name,
                Kind::Tag(tag.id),
            );
        }
    }

    let playlists = sqlx::query!(
        "SELECT id, username, name, radio_shuffle FROM playlists WHERE radio AND id IN (SELECT playlist_id FROM playlist_tracks) ORDER BY username, name"
    )
    .fetch_all(pool)
    .await?;
    for playlist in playlists {
        if let Some(path) = station_path(radio, &playlist.username, &playlist.name) {
            push(
                path,
                playlist.name,
                Kind::Playlist {
                    id: playlist.id,
                    shuffle: playlist.radio_shuffle,
                },
            );
        }
    }
    Ok(sources)
}

/// Asks the library for songs every time, so edits show up without a restart.
/// Playlists can play in order, otherwise shuffled without recent repeats
struct LibraryProvider {
    kind: Kind,
    pool: Pool<Sqlite>,
    recent: Mutex<VecDeque<i64>>,
    position: Mutex<usize>,
}

impl LibraryProvider {
    fn new(kind: Kind, pool: Pool<Sqlite>) -> Self {
        Self {
            kind,
            pool,
            recent: Mutex::default(),
            position: Mutex::default(),
        }
    }

    async fn track_ids(&self) -> sqlx::Result<Vec<i64>> {
        match self.kind {
            Kind::All => {
                sqlx::query_scalar!("SELECT id FROM tracks ORDER BY id")
                    .fetch_all(&self.pool)
                    .await
            }
            Kind::Tag(tag_id) => {
                sqlx::query_scalar!(
                    "SELECT track_id FROM track_tags WHERE tag_id = $1 ORDER BY track_id",
                    tag_id
                )
                .fetch_all(&self.pool)
                .await
            }
            Kind::Playlist {
                id: playlist_id, ..
            } => {
                sqlx::query_scalar!(
                    "SELECT track_id FROM playlist_tracks WHERE playlist_id = $1 ORDER BY position",
                    playlist_id
                )
                .fetch_all(&self.pool)
                .await
            }
        }
    }

    fn pick(&self, ids: &[i64]) -> i64 {
        if let Kind::Playlist { shuffle: false, .. } = self.kind {
            let mut position = self.position.lock().unwrap();
            let id = ids[*position % ids.len()];
            *position = (*position + 1) % ids.len();
            return id;
        }

        // Skip the last half of the station's songs
        let mut recent = self.recent.lock().unwrap();
        // Playlists can have a song twice
        let ids: HashSet<_> = ids.iter().copied().collect();
        let keep = ids.len() / 2;
        while recent.len() > keep {
            recent.pop_front();
        }
        let fresh: Vec<_> = ids.into_iter().filter(|id| !recent.contains(id)).collect();
        let id = fresh[getrandom::u32().unwrap() as usize % fresh.len()];
        if keep > 0 {
            recent.push_back(id);
        }
        id
    }
}

#[async_trait]
impl SongProvider for LibraryProvider {
    async fn next(&self) -> Option<Arc<dyn Song>> {
        let ids = match self.track_ids().await {
            Ok(ids) => ids,
            Err(err) => {
                tracing::warn!("radio couldn't list songs: {err:?}");
                return None;
            }
        };
        if ids.is_empty() {
            return None;
        }
        Some(Arc::new(LibrarySong {
            track_id: self.pick(&ids),
            pool: self.pool.clone(),
        }))
    }
}

struct LibrarySong {
    track_id: i64,
    pool: Pool<Sqlite>,
}

#[async_trait]
impl Song for LibrarySong {
    fn id(&self) -> String {
        format!("track {}", self.track_id)
    }

    /// Read from the file, which has the library's tags and cover
    fn metadata(&self) -> Option<&Metadata> {
        None
    }

    /// Streamed from storage, opus when there is one
    async fn as_media_source(
        &self,
    ) -> moq_radio::eyre::Result<Box<dyn MediaSource<Error = sio::Error> + Sync + 'static>> {
        let renditions = Track::renditions(self.track_id, &self.pool).await?;
        let rendition = pick_rendition(&renditions, false)
            .ok_or_else(|| moq_radio::eyre::eyre!("track {} has no files", self.track_id))?;
        let asset = Asset::get_by_id(rendition.asset_id, &self.pool)
            .await?
            .ok_or_else(|| moq_radio::eyre::eyre!("asset {} is gone", rendition.asset_id))?;
        let operator = operator(&asset.storage_backend_name, &self.pool).await?;
        let len = operator.stat(&asset.path).await?.content_length();
        Ok(Box::new(StorageSource {
            reader: operator.reader(&asset.path).await?,
            len,
            next: 0,
            buf: Bytes::new(),
            ahead: None,
        }))
    }
}

/// Reads a stored file front to back in ranged chunks, so S3 isn't downloaded up front
struct StorageSource {
    reader: opendal::Reader,
    len: u64,
    /// Where the next chunk starts
    next: u64,
    buf: Bytes,
    ahead: Option<JoinHandle<opendal::Result<opendal::Buffer>>>,
}

impl StorageSource {
    fn fetch_next(&mut self) -> Option<JoinHandle<opendal::Result<opendal::Buffer>>> {
        if self.next >= self.len {
            return None;
        }
        let range = self.next..(self.next + READ_CHUNK).min(self.len);
        self.next = range.end;
        let reader = self.reader.clone();
        Some(tokio::spawn(async move { reader.read(range).await }))
    }
}

impl Drop for StorageSource {
    fn drop(&mut self) {
        if let Some(ahead) = &self.ahead {
            ahead.abort();
        }
    }
}

impl ErrorType for StorageSource {
    type Error = sio::Error;
}

#[async_trait]
impl sio::Read for StorageSource {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, sio::Error> {
        if self.buf.is_empty() {
            let pending = match self.ahead.take() {
                Some(pending) => Some(pending),
                None => self.fetch_next(),
            };
            if let Some(pending) = pending {
                self.buf = pending
                    .await
                    .map_err(|e| sio::Error::other(e.to_string()))?
                    .map_err(|e| sio::Error::other(e.to_string()))?
                    .to_bytes();
                self.ahead = self.fetch_next();
            }
        }
        let n = out.len().min(self.buf.len());
        out[..n].copy_from_slice(&self.buf.split_to(n));
        Ok(n)
    }
}

#[async_trait]
impl sio::Seek for StorageSource {
    async fn seek(&mut self, _: SeekFrom) -> Result<u64, sio::Error> {
        Err(sio::Error::new(sio::ErrorKind::Unsupported, "not seekable"))
    }
}

#[async_trait]
impl MediaSource for StorageSource {
    async fn is_seekable(&self) -> bool {
        false
    }

    async fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

#[cfg(test)]
mod tests {
    use moq_radio::symphonia::core::io::Read;

    use super::*;

    #[tokio::test]
    async fn storage_source_reads_everything() {
        let operator = opendal::Operator::new(opendal::services::Memory::default()).unwrap();
        let data: Vec<u8> = (0..(READ_CHUNK * 2 + 123))
            .map(|i| (i % 251) as u8)
            .collect();
        operator.write("song", data.clone()).await.unwrap();
        let mut source = StorageSource {
            reader: operator.reader("song").await.unwrap(),
            len: data.len() as u64,
            next: 0,
            buf: Bytes::new(),
            ahead: None,
        };

        // Odd sized reads cross chunk edges
        let mut all = Vec::new();
        let mut piece = vec![0; 70_001];
        loop {
            let n = source.read(&mut piece).await.unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&piece[..n]);
        }
        assert_eq!(all, data);
    }
}

//! Songs kept on the device, to play without the server. What to keep is
//! saved as pins (the library, albums, playlists), and syncing turns them into
//! files: opus, or originals when asked for. A copy of the library is kept too,
//! for browsing offline

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use reqwest::{Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use specta::Type;
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, watch},
    task::AbortHandle,
};

use crate::{
    cache::{SongCache, replace},
    net::{Failure, FetchError, Net, is_gateway_error, is_page},
    top,
    types::SourceKind,
};

/// Synced again this often while the app's open, for new songs in what's kept
const RESYNC: Duration = Duration::from_secs(30 * 60);
/// Failures in a row that stop a sync, likely no connection
const MAX_FAILURES: u32 = 3;
/// Saved at least this often while downloading
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// Covers are kept at one size, the big one
const COVER_SIZE: u32 = 700;

/// Top songs are picked again this often
const PICK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// Until it's set, phones are what end up offline
const TOP_BY_DEFAULT: bool = cfg!(any(target_os = "ios", target_os = "android"));

/// Something to keep downloaded
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Pin {
    Library,
    Album { id: i64 },
    Playlist { id: i64 },
    Track { id: i64 },
}

/// What's kept and how it's going
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DownloadStatus {
    pub pins: Vec<Pin>,
    /// Originals instead of opus
    pub originals: bool,
    /// Keeps the most played and newest songs too
    pub top: bool,
    /// Of those, ones that wait for a network that isn't metered
    pub waiting: u32,
    /// Songs to keep, as of the last sync
    pub wanted: u32,
    /// Of those, the ones on the device
    pub done: u32,
    /// On the device, songs and covers
    pub bytes: u64,
    pub syncing: bool,
    /// Why the last sync stopped short
    pub error: Option<String>,
    /// Changes whenever the songs on the device do
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Saved {
    kind: SourceKind,
    /// The rendition's, a new one is downloaded again
    asset_id: i64,
    bytes: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    pins: Vec<Pin>,
    originals: bool,
    tracks: BTreeMap<i64, Saved>,
    /// Asset id to bytes
    covers: BTreeMap<i64, u64>,
    /// Keeps top songs, unset until chosen. Apart from the pins, builds that
    /// don't know a pin can't read any of this
    #[serde(default)]
    top: Option<bool>,
    /// The top songs, likeliest first
    #[serde(default)]
    picks: Vec<i64>,
    /// When they were picked, unix seconds
    #[serde(default)]
    picked_at: u64,
}

impl Index {
    fn bytes(&self) -> u64 {
        self.tracks.values().map(|t| t.bytes).sum::<u64>() + self.covers.values().sum::<u64>()
    }

    fn top(&self) -> bool {
        // The whole library has them
        self.top.unwrap_or(TOP_BY_DEFAULT) && !self.pins.contains(&Pin::Library)
    }

    /// Picked a while ago, or by a clock that's since gone back
    fn picks_old(&self) -> bool {
        let now = unix_now();
        now < self.picked_at || now - self.picked_at >= PICK_EVERY.as_secs()
    }
}

/// A track to have, and in what
struct Want {
    kind: SourceKind,
    asset_id: i64,
    /// As the server has it now, its bytes can change under the same id
    size: Option<u64>,
}

pub struct Downloads {
    dir: PathBuf,
    net: Arc<Net>,
    base: Url,
    index: Mutex<Index>,
    /// Songs streamed before, copied instead of downloaded
    cache: Option<Arc<SongCache>>,
    status: watch::Sender<DownloadStatus>,
    wake: Notify,
    /// Pins changed mid-sync, so it starts over
    changed: AtomicBool,
    task: OnceLock<AbortHandle>,
}

impl Downloads {
    /// Loads what's in `dir` and starts syncing in the background on the
    /// current tokio runtime. `net`'s clients carry the login
    pub fn open(
        dir: PathBuf,
        net: Arc<Net>,
        base: Url,
        cache: Option<Arc<SongCache>>,
    ) -> Arc<Self> {
        let index: Index = std::fs::read(dir.join("index.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let status = DownloadStatus {
            pins: index.pins.clone(),
            originals: index.originals,
            top: index.top.unwrap_or(TOP_BY_DEFAULT),
            done: index.tracks.len() as u32,
            wanted: index.tracks.len() as u32,
            bytes: index.bytes(),
            ..Default::default()
        };
        let downloads = Arc::new(Self {
            dir,
            net,
            base,
            index: Mutex::new(index),
            cache,
            status: watch::channel(status).0,
            wake: Notify::new(),
            changed: AtomicBool::new(false),
            task: OnceLock::new(),
        });
        let task = tokio::spawn(downloads.clone().run());
        downloads.task.set(task.abort_handle()).ok();
        downloads
    }

    /// Stops syncing, before another one opens `dir`
    pub fn stop(&self) {
        if let Some(task) = self.task.get() {
            task.abort();
        }
    }

    /// Where everything's kept, other offline state can go here too
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn status(&self) -> watch::Receiver<DownloadStatus> {
        self.status.subscribe()
    }

    /// Checks the server for changes to what's kept
    pub fn sync(&self) {
        self.wake.notify_one();
    }

    pub fn set_pin(&self, pin: Pin, on: bool) {
        {
            let mut index = self.index.lock().unwrap();
            index.pins.retain(|p| *p != pin);
            if on {
                index.pins.push(pin);
            }
        }
        self.changed();
    }

    pub fn set_originals(&self, on: bool) {
        self.index.lock().unwrap().originals = on;
        self.changed();
    }

    /// Whether to keep top songs
    pub fn set_top(&self, on: bool) {
        {
            let mut index = self.index.lock().unwrap();
            index.top = Some(on);
            index.picks.clear();
            index.picked_at = 0;
        }
        self.changed();
    }

    fn changed(&self) {
        let index = self.index.lock().unwrap();
        self.save(&index);
        self.status.send_modify(|s| {
            s.pins = index.pins.clone();
            s.originals = index.originals;
            s.top = index.top.unwrap_or(TOP_BY_DEFAULT);
        });
        drop(index);
        self.changed.store(true, Ordering::Relaxed);
        self.sync();
    }

    /// Track ids on the device
    pub fn tracks(&self) -> Vec<i64> {
        self.index.lock().unwrap().tracks.keys().copied().collect()
    }

    /// What a track is downloaded as
    pub fn kind(&self, track_id: i64) -> Option<SourceKind> {
        self.index
            .lock()
            .unwrap()
            .tracks
            .get(&track_id)
            .map(|t| t.kind)
    }

    /// The file for a track, if it's downloaded as `kind`
    pub fn file(&self, track_id: i64, kind: SourceKind) -> Option<PathBuf> {
        (self.kind(track_id) == Some(kind)).then(|| self.track_path(track_id, kind))
    }

    /// Its file doesn't play, the next sync downloads it again
    pub fn drop_file(&self, track_id: i64, kind: SourceKind) {
        if let Some(path) = self.file(track_id, kind) {
            std::fs::remove_file(path).ok();
            let mut index = self.index.lock().unwrap();
            index.tracks.remove(&track_id);
            self.save(&index);
        }
    }

    pub fn cover(&self, asset_id: i64) -> Option<PathBuf> {
        let has = self.index.lock().unwrap().covers.contains_key(&asset_id);
        has.then(|| self.cover_path(asset_id))
    }

    /// The saved cover for an `/api/assets/{id}` url, or the offline page's `/cover/{id}`
    pub fn cover_for_url(&self, url: &str) -> Option<PathBuf> {
        self.cover(cover_id(url)?)
    }

    /// The library as last synced, cut down to what's on the device
    pub fn library(&self) -> Option<Value> {
        let library = read_json(&self.dir.join("library.json"))?;
        let kinds: HashMap<i64, SourceKind> = {
            let index = self.index.lock().unwrap();
            index.tracks.iter().map(|(id, t)| (*id, t.kind)).collect()
        };
        Some(only_downloaded(library, &kinds))
    }

    /// Who was logged in at the last sync
    pub fn user(&self) -> Option<Value> {
        read_json(&self.dir.join("user.json"))
    }

    /// Playlists as last synced, with only the songs on the device
    pub fn playlists(&self) -> Option<Value> {
        let mut playlists = read_json(&self.dir.join("playlists.json"))?;
        let keep: HashSet<i64> = self.tracks().into_iter().collect();
        if let Some(list) = playlists.as_array_mut() {
            for playlist in list.iter_mut() {
                if let Some(ids) = playlist.get_mut("trackIds").and_then(Value::as_array_mut) {
                    ids.retain(|id| id.as_i64().is_some_and(|id| keep.contains(&id)));
                }
            }
            list.retain(|p| p["trackIds"].as_array().is_some_and(|ids| !ids.is_empty()));
        }
        Some(playlists)
    }

    fn track_path(&self, track_id: i64, kind: SourceKind) -> PathBuf {
        let kind = kind_name(kind);
        self.dir.join("tracks").join(format!("{track_id}-{kind}"))
    }

    fn cover_path(&self, asset_id: i64) -> PathBuf {
        self.dir.join("covers").join(asset_id.to_string())
    }

    fn save(&self, index: &Index) {
        let write = || {
            std::fs::create_dir_all(&self.dir)?;
            replace(&self.dir.join("index.json"), &serde_json::to_vec(index)?)
        };
        if let Err(err) = write() {
            tracing::warn!("couldn't save downloads: {err}");
        }
    }

    async fn run(self: Arc<Self>) {
        let mut online = self.net.reach().subscribe();
        let mut metered = self.net.reach().metered();
        loop {
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(RESYNC) => {}
                // Songs may have waited for this
                changed = metered.changed() => {
                    if changed.is_err() || *metered.borrow_and_update() {
                        continue;
                    }
                }
                // Back, so whatever failed meanwhile goes again
                changed = online.changed() => {
                    if changed.is_err() || !*online.borrow_and_update() {
                        continue;
                    }
                }
            }
            if !self.net.reach().online() {
                self.status
                    .send_modify(|s| s.error = Some("waiting for the server".into()));
                continue;
            }
            self.status.send_modify(|s| {
                s.syncing = true;
                s.error = None;
            });
            let res = self.sync_once().await;
            if let Err(err) = &res {
                tracing::warn!("downloads stopped: {err}");
            }
            self.status.send_modify(|s| {
                s.syncing = false;
                s.error = res.err();
            });
        }
    }

    async fn sync_once(&self) -> Result<(), String> {
        let forced = self.changed.swap(false, Ordering::Relaxed);
        let (pins, originals, keep_top) = {
            let index = self.index.lock().unwrap();
            let fine = !index.picks_old()
                && (*self.net.reach().metered().borrow()
                    || index.picks.iter().all(|id| index.tracks.contains_key(id)));
            // With only top songs, there's nothing to ask the server till tomorrow
            if !forced && index.pins.is_empty() && index.top() && fine {
                return Ok(());
            }
            (index.pins.clone(), index.originals, index.top())
        };

        // Top songs, which nobody asked for
        let mut extra: Vec<i64> = Vec::new();
        let (wanted, covers) = if pins.is_empty() && !keep_top {
            for file in ["library.json", "playlists.json", "user.json"] {
                std::fs::remove_file(self.dir.join(file)).ok();
            }
            Default::default()
        } else {
            let library = self.get_json("/api/library").await?;
            let playlists = self.get_json("/api/playlists").await?;
            let user = self.get_json("/api/check-auth").await?;
            let (asked, _) = resolve(&library, &playlists, &pins, originals);
            if keep_top {
                extra = self.picks(&library).await;
                extra.retain(|id| !asked.contains_key(id));
            }
            let all: Vec<Pin> = pins
                .iter()
                .cloned()
                .chain(extra.iter().map(|&id| Pin::Track { id }))
                .collect();
            let (wanted, covers) = resolve(&library, &playlists, &all, originals);
            let keep = wanted.keys().copied().collect();
            write_json(&self.dir.join("library.json"), &cut_library(library, &keep))?;
            write_json(&self.dir.join("playlists.json"), &playlists)?;
            write_json(&self.dir.join("user.json"), &user)?;
            (wanted, covers)
        };

        self.forget(&wanted, &covers);
        let missing: Vec<i64> = {
            let index = self.index.lock().unwrap();
            let ours: HashSet<i64> = extra.iter().copied().collect();
            // What was asked for first
            wanted
                .keys()
                .filter(|id| !ours.contains(id))
                .chain(&extra)
                .filter(|id| {
                    wanted.get(id).is_some_and(|want| {
                        index
                            .tracks
                            .get(id)
                            .is_none_or(|t| t.kind != want.kind || t.asset_id != want.asset_id)
                    })
                })
                .copied()
                .collect()
        };
        self.status.send_modify(|s| {
            s.wanted = wanted.len() as u32;
            s.done = (wanted.len() - missing.len()) as u32;
            s.waiting = 0;
        });
        let metered = self.net.reach().metered();
        let extra: HashSet<i64> = extra.into_iter().collect();

        let mut failures = 0;
        let mut refused = None;
        let mut saved = Instant::now();
        for id in missing {
            if self.changed.load(Ordering::Relaxed) {
                return Ok(());
            }
            let want = &wanted[&id];
            let got = match self.copy_streamed(id, want).await {
                Some(bytes) => Ok(bytes),
                None if extra.contains(&id) && *metered.borrow() => {
                    self.status.send_modify(|s| s.waiting += 1);
                    continue;
                }
                None => self.download_track(id, want).await,
            };
            match got {
                Ok(bytes) => {
                    failures = 0;
                    let mut index = self.index.lock().unwrap();
                    let old = index.tracks.insert(
                        id,
                        Saved {
                            kind: want.kind,
                            asset_id: want.asset_id,
                            bytes,
                        },
                    );
                    if let Some(old) = old.filter(|old| old.kind != want.kind) {
                        std::fs::remove_file(self.track_path(id, old.kind)).ok();
                    }
                    if saved.elapsed() > SAVE_EVERY {
                        self.save(&index);
                        saved = Instant::now();
                    }
                    let total = index.bytes();
                    drop(index);
                    self.status.send_modify(|s| {
                        s.done += 1;
                        s.bytes = total;
                        s.version = s.version.wrapping_add(1);
                    });
                }
                Err(err) => {
                    tracing::warn!("downloading track {id} failed: {err}");
                    // Only this one, the rest may be fine
                    if !err.transient() {
                        refused = Some(err.message);
                        continue;
                    }
                    // Cut off midway, the next one starts on new connections
                    self.net.fresh();
                    failures += 1;
                    if failures >= MAX_FAILURES {
                        self.save(&self.index.lock().unwrap());
                        return Err(err.message);
                    }
                }
            }
        }

        for id in covers {
            if self.changed.load(Ordering::Relaxed) {
                return Ok(());
            }
            if self.index.lock().unwrap().covers.contains_key(&id) {
                continue;
            }
            match self.download_cover(id).await {
                Ok(bytes) => {
                    let mut index = self.index.lock().unwrap();
                    index.covers.insert(id, bytes);
                    let total = index.bytes();
                    drop(index);
                    self.status.send_modify(|s| s.bytes = total);
                }
                Err(err) => {
                    tracing::warn!("downloading cover {id} failed: {err}");
                    if err.transient() {
                        refused = Some(err.message);
                        break;
                    }
                }
            }
        }
        self.save(&self.index.lock().unwrap());
        refused.map_or(Ok(()), Err)
    }

    /// Deletes what isn't wanted anymore. Ones wanted in another form stay
    /// playable until it's downloaded
    fn forget(&self, wanted: &BTreeMap<i64, Want>, covers: &BTreeSet<i64>) {
        let mut index = self.index.lock().unwrap();
        let tracks: Vec<(i64, SourceKind)> = index
            .tracks
            .iter()
            .filter(|(id, _)| !wanted.contains_key(id))
            .map(|(&id, t)| (id, t.kind))
            .collect();
        let old_covers: Vec<i64> = index
            .covers
            .keys()
            .filter(|id| !covers.contains(id))
            .copied()
            .collect();
        if tracks.is_empty() && old_covers.is_empty() {
            return;
        }
        for (id, kind) in tracks {
            std::fs::remove_file(self.track_path(id, kind)).ok();
            index.tracks.remove(&id);
        }
        for id in old_covers {
            std::fs::remove_file(self.cover_path(id)).ok();
            index.covers.remove(&id);
        }
        self.save(&index);
        let total = index.bytes();
        drop(index);
        self.status.send_modify(|s| {
            s.bytes = total;
            s.version = s.version.wrapping_add(1);
        });
    }

    /// A dead connection, like after the phone slept or changed networks,
    /// gets one more try on new ones
    async fn get(&self, path: &str) -> Result<Response, FetchError> {
        let url = self.base.join(path).map_err(|e| e.to_string())?;
        let res = match self.net.client().get(url.clone()).send().await {
            Ok(res) => Ok(res),
            Err(_) => self.net.fresh().get(url).send().await,
        };
        match res {
            Ok(res) if is_page(&res) || is_gateway_error(res.status()) => {
                Err(transient(format!("{} not from the server", res.status())))
            }
            Ok(res) => {
                self.net.reach().answered();
                Ok(res.error_for_status().map_err(|e| describe(&e))?)
            }
            Err(err) => {
                self.net.reach().check();
                let err = describe(&err);
                Err(transient(format!("couldn't reach the server: {err}")))
            }
        }
    }

    async fn get_json(&self, path: &str) -> Result<Value, String> {
        self.get(path).await?.json().await.map_err(|e| describe(&e))
    }

    /// The top songs, picked again once a day. The last ones when that fails
    async fn picks(&self, library: &Value) -> Vec<i64> {
        let had = {
            let index = self.index.lock().unwrap();
            if !index.picks_old() {
                // Without ones deleted since
                let there: HashSet<i64> = array(&library["tracks"])
                    .filter_map(|t| t["id"].as_i64())
                    .collect();
                let mut picks = index.picks.clone();
                drop(index);
                picks.retain(|id| there.contains(id));
                self.index.lock().unwrap().picks = picks.clone();
                return picks;
            }
            index.picks.clone()
        };
        let lately = format!("/api/listens/stats?days={}", top::DAYS);
        let stats = async {
            let lately = self.get_json(&lately).await?;
            Ok::<_, String>((lately, self.get_json("/api/listens/stats").await?))
        };
        let (lately, ever) = match stats.await {
            Ok(stats) => stats,
            Err(err) => {
                tracing::warn!("couldn't pick top songs: {err}");
                return had;
            }
        };
        let picks = top::pick(library, &lately, &ever, &had);
        tracing::info!("picked {} top songs", picks.len());
        let mut index = self.index.lock().unwrap();
        // Turned off meanwhile
        if index.top() {
            index.picks = picks.clone();
            index.picked_at = unix_now();
            self.save(&index);
        }
        picks
    }

    /// Its bytes, when it was streamed in full before and is still the same file
    async fn copy_streamed(&self, id: i64, want: &Want) -> Option<u64> {
        let (cache, size) = (self.cache.clone()?, want.size?);
        // As the page asks for it
        let (kind, asset_id) = (kind_name(want.kind), want.asset_id);
        let path = format!("/api/tracks/{id}/stream?prefer={kind}&v={asset_id}");
        let (url, to) = (self.base.join(&path).ok()?, self.track_path(id, want.kind));
        let copied = tokio::task::spawn_blocking(move || cache.copy(&url, size, &to)).await;
        copied.is_ok_and(|copied| copied).then_some(size)
    }

    async fn download_track(&self, id: i64, want: &Want) -> Result<u64, FetchError> {
        let prefer = kind_name(want.kind);
        let path = format!("/api/tracks/{id}/stream?prefer={prefer}");
        self.download(&path, &self.track_path(id, want.kind)).await
    }

    async fn download_cover(&self, id: i64) -> Result<u64, FetchError> {
        let path = format!("/api/assets/{id}?size={COVER_SIZE}");
        self.download(&path, &self.cover_path(id)).await
    }

    /// Into a temporary file first, so a cut off download is never taken for a whole one
    async fn download(&self, path: &str, to: &Path) -> Result<u64, FetchError> {
        let mut res = self.get(path).await?;
        let dir = to.parent().expect("files are in a folder");
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| e.to_string())?;
        let tmp = to.with_extension("part");
        let mut file = tokio::fs::File::create(&tmp)
            .await
            .map_err(|e| e.to_string())?;
        let mut bytes = 0;
        let written = async {
            while let Some(chunk) = res.chunk().await.map_err(|e| transient(describe(&e)))? {
                file.write_all(&chunk).await.map_err(|e| e.to_string())?;
                bytes += chunk.len() as u64;
            }
            file.flush().await.map_err(|e| e.to_string())?;
            Ok::<_, FetchError>(())
        };
        if let Err(err) = written.await {
            tokio::fs::remove_file(&tmp).await.ok();
            return Err(err);
        }
        tokio::fs::rename(&tmp, to)
            .await
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    }
}

/// Tracks the pins cover, and the covers they show
fn resolve(
    library: &Value,
    playlists: &Value,
    pins: &[Pin],
    originals: bool,
) -> (BTreeMap<i64, Want>, BTreeSet<i64>) {
    let tracks: HashMap<i64, &Value> = array(&library["tracks"])
        .filter_map(|t| Some((t["id"].as_i64()?, t)))
        .collect();
    let albums: HashMap<i64, &Value> = array(&library["albums"])
        .filter_map(|a| Some((a["id"].as_i64()?, a)))
        .collect();

    let mut ids = BTreeSet::new();
    for pin in pins {
        match pin {
            Pin::Library => ids.extend(tracks.keys().copied()),
            Pin::Album { id } => ids.extend(
                tracks
                    .iter()
                    .filter(|(_, t)| t["albumId"].as_i64() == Some(*id))
                    .map(|(&id, _)| id),
            ),
            Pin::Track { id } => ids.extend(tracks.contains_key(id).then_some(*id)),
            Pin::Playlist { id } => {
                let playlist = array(playlists).find(|p| p["id"].as_i64() == Some(*id));
                ids.extend(
                    playlist
                        .into_iter()
                        .flat_map(|p| array(&p["trackIds"]))
                        .filter_map(Value::as_i64)
                        .filter(|id| tracks.contains_key(id)),
                );
            }
        }
    }

    let mut wanted = BTreeMap::new();
    let mut covers = BTreeSet::new();
    for id in ids {
        let track = tracks[&id];
        let rendition = |kind: &str| {
            array(&track["renditions"])
                .find(|r| r["kind"] == kind)
                .and_then(|r| Some((r["assetId"].as_i64()?, r["size"].as_u64())))
        };
        let (opus, original) = (rendition("opus"), rendition("original"));
        let pick = if originals {
            original
                .map(|a| (SourceKind::Original, a))
                .or(opus.map(|a| (SourceKind::Opus, a)))
        } else {
            opus.map(|a| (SourceKind::Opus, a))
                .or(original.map(|a| (SourceKind::Original, a)))
        };
        let Some((kind, (asset_id, size))) = pick else {
            continue;
        };
        wanted.insert(
            id,
            Want {
                kind,
                asset_id,
                size,
            },
        );
        let album = track["albumId"].as_i64().and_then(|id| albums.get(&id));
        let cover = track["coverAssetId"]
            .as_i64()
            .or_else(|| album.and_then(|a| a["coverAssetId"].as_i64()));
        covers.extend(cover);
        // The album's own, for its page, even when the track has its own
        covers.extend(album.and_then(|a| a["coverAssetId"].as_i64()));
    }
    (wanted, covers)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// reqwest's own message leaves out why, like the connection being reset
fn transient(message: String) -> FetchError {
    FetchError::new(Failure::Transient, message)
}

fn describe(err: &reqwest::Error) -> String {
    let mut message = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(err) = source {
        message.push_str(&format!(": {err}"));
        source = err.source();
    }
    message
}

fn kind_name(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Original => "original",
        SourceKind::Opus => "opus",
    }
}

/// The songs on the device, each with only the version that's there
fn only_downloaded(library: Value, kinds: &HashMap<i64, SourceKind>) -> Value {
    let mut library = cut_library(library, &kinds.keys().copied().collect());
    for track in library["tracks"].as_array_mut().into_iter().flatten() {
        let kind = track["id"].as_i64().and_then(|id| kinds.get(&id)).copied();
        if let (Some(kind), Some(renditions)) = (kind, track["renditions"].as_array_mut()) {
            renditions.retain(|r| r["kind"] == kind_name(kind));
        }
    }
    library
}

/// The library with only `keep`'s tracks, and the albums and artists they need
fn cut_library(mut library: Value, keep: &HashSet<i64>) -> Value {
    let tracks: Vec<Value> = array(&library["tracks"])
        .filter(|t| t["id"].as_i64().is_some_and(|id| keep.contains(&id)))
        .cloned()
        .collect();
    let album_ids: HashSet<i64> = tracks
        .iter()
        .filter_map(|t| t["albumId"].as_i64())
        .collect();
    let albums: Vec<Value> = array(&library["albums"])
        .filter(|a| a["id"].as_i64().is_some_and(|id| album_ids.contains(&id)))
        .cloned()
        .collect();
    let artist_ids: HashSet<i64> = tracks
        .iter()
        .chain(&albums)
        .flat_map(|v| array(&v["artistIds"]))
        .filter_map(Value::as_i64)
        .collect();
    let artists: Vec<Value> = array(&library["artists"])
        .filter(|a| a["id"].as_i64().is_some_and(|id| artist_ids.contains(&id)))
        .cloned()
        .collect();
    library["tracks"] = json!(tracks);
    library["albums"] = json!(albums);
    library["artists"] = json!(artists);
    library
}

fn cover_id(url: &str) -> Option<i64> {
    let path = url.split(['?', '#']).next()?;
    let (_, id) = path
        .rsplit_once("/api/assets/")
        .or_else(|| path.rsplit_once("/cover/"))?;
    id.parse().ok()
}

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    let write = || {
        std::fs::create_dir_all(path.parent().expect("files are in a folder"))?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(value)?)?;
        std::fs::rename(tmp, path)
    };
    write().map_err(|e: std::io::Error| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> Value {
        json!({
            "tracks": [
                { "id": 1, "albumId": 10, "artistIds": [100], "coverAssetId": null,
                  "renditions": [{ "kind": "original", "assetId": 5 }, { "kind": "opus", "assetId": 6 }] },
                { "id": 2, "albumId": 10, "artistIds": [100], "coverAssetId": 9,
                  "renditions": [{ "kind": "original", "assetId": 7 }] },
                { "id": 3, "albumId": 11, "artistIds": [101], "coverAssetId": null,
                  "renditions": [{ "kind": "opus", "assetId": 8 }] }
            ],
            "albums": [
                { "id": 10, "artistIds": [102], "coverAssetId": 20 },
                { "id": 11, "artistIds": [], "coverAssetId": null }
            ],
            "artists": [{ "id": 100 }, { "id": 101 }, { "id": 102 }, { "id": 103 }],
            "tags": [{ "id": 1 }]
        })
    }

    #[test]
    fn pins_pick_tracks_and_forms() {
        let playlists = json!([{ "id": 5, "trackIds": [3, 99] }]);
        let (wanted, covers) = resolve(&library(), &playlists, &[Pin::Album { id: 10 }], false);
        assert_eq!(wanted.keys().copied().collect::<Vec<_>>(), [1, 2]);
        // Opus when there is one, else the original
        assert_eq!(wanted[&1].kind, SourceKind::Opus);
        assert_eq!(wanted[&2].kind, SourceKind::Original);
        assert_eq!(covers.into_iter().collect::<Vec<_>>(), [9, 20]);

        let (wanted, _) = resolve(&library(), &playlists, &[Pin::Playlist { id: 5 }], true);
        // A deleted track in the playlist is skipped, and it has no original
        assert_eq!(wanted.keys().copied().collect::<Vec<_>>(), [3]);
        assert_eq!(wanted[&3].kind, SourceKind::Opus);

        let (wanted, _) = resolve(
            &library(),
            &playlists,
            &[Pin::Track { id: 2 }, Pin::Track { id: 99 }],
            false,
        );
        assert_eq!(wanted.keys().copied().collect::<Vec<_>>(), [2]);

        let (wanted, _) = resolve(&library(), &playlists, &[Pin::Library], true);
        assert_eq!(wanted.len(), 3);
        assert_eq!(wanted[&1].kind, SourceKind::Original);
    }

    #[test]
    fn cover_urls() {
        assert_eq!(cover_id("http://h/api/assets/4?size=700"), Some(4));
        assert_eq!(cover_id("offline://localhost/cover/9"), Some(9));
        assert_eq!(cover_id("http://h/api/tracks/1/stream"), None);
    }

    #[test]
    fn cut_keeps_what_tracks_need() {
        let cut = only_downloaded(library(), &HashMap::from([(1, SourceKind::Opus)]));
        let ids = |key: &str| {
            array(&cut[key])
                .map(|v| v["id"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("tracks"), [1]);
        assert_eq!(ids("albums"), [10]);
        assert_eq!(ids("artists"), [100, 102]);
        assert_eq!(ids("tags"), [1]);
        // The original isn't on the device
        assert_eq!(
            cut["tracks"][0]["renditions"],
            json!([{ "kind": "opus", "assetId": 6 }])
        );
    }

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use crate::cache::{Parts, Ranges};

    /// Songs 1 to 4, `heard` lately. Every song is 4 bytes, "song"
    struct Server {
        base: Url,
        asked: Arc<Mutex<Vec<String>>>,
        /// Answers stats with a 500
        broken: Arc<AtomicBool>,
        heard: Arc<Mutex<Vec<i64>>>,
    }

    impl Server {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/", listener.local_addr().unwrap());
            let server = Self {
                base: Url::parse(&base).unwrap(),
                asked: Arc::default(),
                broken: Arc::default(),
                heard: Arc::new(Mutex::new(vec![1, 2])),
            };
            let (asked, broken) = (server.asked.clone(), server.broken.clone());
            let heard = server.heard.clone();
            tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = vec![0; 8192];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = request.split(' ').nth(1).unwrap_or("/").to_string();
                    asked.lock().unwrap().push(path.clone());
                    let mut status = "200 OK";
                    let body = if path == "/api/library" {
                        let tracks: Vec<Value> = (1..=4)
                            .map(|id| {
                                json!({ "id": id, "durationMs": 1000, "artistIds": [],
                                    "createdAt": "2026-01-01",
                                    "renditions": [{ "kind": "opus", "assetId": id * 10, "size": 4 }] })
                            })
                            .collect();
                        json!({ "tracks": tracks, "albums": [], "artists": [] }).to_string()
                    } else if path.starts_with("/api/listens/stats") {
                        if broken.load(Ordering::Relaxed) {
                            status = "500 Broken";
                        }
                        let heard = heard.lock().unwrap();
                        let tracks: Vec<Value> = heard
                            .iter()
                            .map(|id| json!({ "trackId": id, "seconds": 100 }))
                            .collect();
                        json!({ "tracks": tracks }).to_string()
                    } else if path.contains("/stream") {
                        "song".into()
                    } else {
                        "[]".into()
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    );
                    socket.write_all((head + &body).as_bytes()).await.ok();
                }
            });
            server
        }

        fn asked(&self, part: &str) -> usize {
            let asked = self.asked.lock().unwrap();
            asked.iter().filter(|a| a.contains(part)).count()
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("downloads-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open(dir: &Path, server: &Server, metered: bool) -> (Arc<Downloads>, Arc<SongCache>) {
        let net = Net::new(reqwest::Client::new);
        net.reach().set_metered(metered);
        let cache = Arc::new(SongCache::new(dir.join("cache"), 1000));
        let downloads = Downloads::open(
            dir.join("downloads"),
            Arc::new(net),
            server.base.clone(),
            Some(cache.clone()),
        );
        (downloads, cache)
    }

    /// As if it was streamed in full
    fn stream(server: &Server, cache: &Arc<SongCache>, id: i64, bytes: &[u8]) {
        let path = format!("/api/tracks/{id}/stream?prefer=opus&v={}", id * 10);
        let parts = Parts {
            len: bytes.len() as u64,
            etag: None,
            ranges: Ranges::default(),
        };
        let song = cache.partial(&server.base.join(&path).unwrap(), parts);
        let song = song.unwrap();
        assert!(song.write(0, bytes));
        song.finish();
    }

    async fn until(downloads: &Downloads, what: &str, ready: impl Fn(&DownloadStatus) -> bool) {
        let mut status = downloads.status();
        let waited =
            tokio::time::timeout(Duration::from_secs(5), status.wait_for(|s| ready(s))).await;
        if waited.is_err() {
            panic!("waited for {what}, have {:?}", downloads.status().borrow());
        }
    }

    #[tokio::test]
    async fn top_songs_wait_for_wifi_except_streamed_ones() {
        let (server, dir) = (Server::start().await, temp("top"));
        let (downloads, cache) = open(&dir, &server, true);
        stream(&server, &cache, 1, b"same");
        // Changed on the server since
        stream(&server, &cache, 2, b"older");
        // Asked for, so it's downloaded whatever the network
        downloads.set_pin(Pin::Track { id: 3 }, true);
        downloads.set_top(true);
        until(&downloads, "the others to wait", |s| {
            !s.syncing && s.waiting == 2
        })
        .await;
        assert_eq!(downloads.tracks(), [1, 3]);
        assert_eq!(server.asked("/stream"), 1);
        let file = downloads.file(1, SourceKind::Opus).unwrap();
        assert_eq!(std::fs::read(file).unwrap(), b"same");

        downloads.net.reach().set_metered(false);
        until(&downloads, "all of them", |s| !s.syncing && s.done == 4).await;
        assert_eq!(downloads.status().borrow().waiting, 0);
        let file = downloads.file(2, SourceKind::Opus).unwrap();
        assert_eq!(std::fs::read(file).unwrap(), b"song");

        // Off, only what was asked for stays
        downloads.set_top(false);
        until(&downloads, "them to go", |s| !s.syncing && s.wanted == 1).await;
        assert_eq!(downloads.tracks(), [3]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn top_songs_are_picked_once_a_day() {
        let (server, dir) = (Server::start().await, temp("daily"));
        let (downloads, _) = open(&dir, &server, false);
        downloads.set_top(true);
        until(&downloads, "all of them", |s| !s.syncing && s.done == 4).await;
        let asked = server.asked("");
        downloads.sync();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(server.asked(""), asked, "nothing to ask till tomorrow");

        // Tomorrow the stats don't come, so what's there stays
        downloads.index.lock().unwrap().picked_at = 1;
        server.broken.store(true, Ordering::Relaxed);
        downloads.sync();
        for _ in 0..100 {
            if server.asked("/api/listens/stats") > 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(server.asked("/api/listens/stats") > 2);
        assert_eq!(downloads.tracks(), [1, 2, 3, 4]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn reads_what_older_builds_kept() {
        let index: Index = serde_json::from_str(
            r#"{"pins":[{"type":"track","id":1}],"originals":true,"tracks":{},"covers":{}}"#,
        )
        .unwrap();
        assert_eq!((index.pins.len(), index.top), (1, None));
    }
}

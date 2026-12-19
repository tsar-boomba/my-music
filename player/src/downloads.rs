//! Songs kept on the device, to play without the server. What to keep is
//! saved as pins (the library, albums, playlists), and syncing turns them into
//! files: opus, or originals when asked for. A copy of the library is kept too,
//! for browsing offline

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use reqwest::{Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use specta::Type;
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, watch},
};

use crate::{
    net::{Net, is_gateway_error},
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
    /// Songs the pins cover, as of the last sync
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
}

impl Index {
    fn bytes(&self) -> u64 {
        self.tracks.values().map(|t| t.bytes).sum::<u64>() + self.covers.values().sum::<u64>()
    }
}

/// A track to have, and in what
struct Want {
    kind: SourceKind,
    asset_id: i64,
}

pub struct Downloads {
    dir: PathBuf,
    net: Arc<Net>,
    base: Url,
    index: Mutex<Index>,
    status: watch::Sender<DownloadStatus>,
    wake: Notify,
    /// Pins changed mid-sync, so it starts over
    changed: AtomicBool,
}

impl Downloads {
    /// Loads what's in `dir` and starts syncing in the background on the
    /// current tokio runtime. `net`'s clients carry the login
    pub fn open(dir: PathBuf, net: Arc<Net>, base: Url) -> Arc<Self> {
        let index: Index = std::fs::read(dir.join("index.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let status = DownloadStatus {
            pins: index.pins.clone(),
            originals: index.originals,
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
            status: watch::channel(status).0,
            wake: Notify::new(),
            changed: AtomicBool::new(false),
        });
        tokio::spawn(downloads.clone().run());
        downloads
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

    fn changed(&self) {
        let index = self.index.lock().unwrap();
        self.save(&index);
        self.status.send_modify(|s| {
            s.pins = index.pins.clone();
            s.originals = index.originals;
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
            let tmp = self.dir.join("index.json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(index)?)?;
            std::fs::rename(tmp, self.dir.join("index.json"))
        };
        if let Err(err) = write() {
            tracing::warn!("couldn't save downloads: {err}");
        }
    }

    async fn run(self: Arc<Self>) {
        let mut online = self.net.reach().subscribe();
        loop {
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(RESYNC) => {}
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
        self.changed.store(false, Ordering::Relaxed);
        let (pins, originals) = {
            let index = self.index.lock().unwrap();
            (index.pins.clone(), index.originals)
        };

        let (wanted, covers) = if pins.is_empty() {
            for file in ["library.json", "playlists.json", "user.json"] {
                std::fs::remove_file(self.dir.join(file)).ok();
            }
            Default::default()
        } else {
            let library = self.get_json("/api/library").await?;
            let playlists = self.get_json("/api/playlists").await?;
            let user = self.get_json("/api/check-auth").await?;
            let (wanted, covers) = resolve(&library, &playlists, &pins, originals);
            let keep = wanted.keys().copied().collect();
            write_json(&self.dir.join("library.json"), &cut_library(library, &keep))?;
            write_json(&self.dir.join("playlists.json"), &playlists)?;
            write_json(&self.dir.join("user.json"), &user)?;
            (wanted, covers)
        };

        self.forget(&wanted, &covers);
        let missing: Vec<i64> = {
            let index = self.index.lock().unwrap();
            wanted
                .iter()
                .filter(|(id, want)| {
                    index
                        .tracks
                        .get(id)
                        .is_none_or(|t| t.kind != want.kind || t.asset_id != want.asset_id)
                })
                .map(|(&id, _)| id)
                .collect()
        };
        self.status.send_modify(|s| {
            s.wanted = wanted.len() as u32;
            s.done = (wanted.len() - missing.len()) as u32;
        });

        let mut failures = 0;
        let mut saved = Instant::now();
        for id in missing {
            if self.changed.load(Ordering::Relaxed) {
                return Ok(());
            }
            let want = &wanted[&id];
            match self.download_track(id, want).await {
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
                    // Cut off midway, the next one starts on new connections
                    self.net.fresh();
                    failures += 1;
                    if failures >= MAX_FAILURES {
                        self.save(&self.index.lock().unwrap());
                        return Err(err);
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
                Err(err) => tracing::warn!("downloading cover {id} failed: {err}"),
            }
        }
        self.save(&self.index.lock().unwrap());
        Ok(())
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
    async fn get(&self, path: &str) -> Result<Response, String> {
        let url = self.base.join(path).map_err(|e| e.to_string())?;
        let res = match self.net.client().get(url.clone()).send().await {
            Ok(res) => Ok(res),
            Err(_) => self.net.fresh().get(url).send().await,
        };
        match res {
            Ok(res) => {
                if !is_gateway_error(res.status()) {
                    self.net.reach().answered();
                }
                res.error_for_status().map_err(|e| describe(&e))
            }
            Err(err) => {
                self.net.reach().check();
                Err(format!("couldn't reach the server: {}", describe(&err)))
            }
        }
    }

    async fn get_json(&self, path: &str) -> Result<Value, String> {
        self.get(path).await?.json().await.map_err(|e| describe(&e))
    }

    async fn download_track(&self, id: i64, want: &Want) -> Result<u64, String> {
        let prefer = kind_name(want.kind);
        let path = format!("/api/tracks/{id}/stream?prefer={prefer}");
        self.download(&path, &self.track_path(id, want.kind)).await
    }

    async fn download_cover(&self, id: i64) -> Result<u64, String> {
        let path = format!("/api/assets/{id}?size={COVER_SIZE}");
        self.download(&path, &self.cover_path(id)).await
    }

    /// Into a temporary file first, so a cut off download is never taken for a whole one
    async fn download(&self, path: &str, to: &Path) -> Result<u64, String> {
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
            while let Some(chunk) = res.chunk().await.map_err(|e| describe(&e))? {
                file.write_all(&chunk).await.map_err(|e| e.to_string())?;
                bytes += chunk.len() as u64;
            }
            file.flush().await.map_err(|e| e.to_string())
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
                .and_then(|r| r["assetId"].as_i64())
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
        let Some((kind, asset_id)) = pick else {
            continue;
        };
        wanted.insert(id, Want { kind, asset_id });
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

/// reqwest's own message leaves out why, like the connection being reset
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
}

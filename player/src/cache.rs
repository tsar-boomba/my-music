//! Streamed songs, kept on disk so they start again with no network. Written
//! as they download, so a song that was skipped or seeked in is picked up
//! where it left off. By their url, which says which file of the song it is.
//! What was played longest ago goes first once past the limit.
//!
//! A whole song is `<hash>`, with its url in `<hash>.url` so what's kept can
//! be listed. One with parts missing is `<hash>.partial`, and which parts it
//! has in `<hash>.ranges`

use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::SystemTime,
};

use reqwest::Url;
use serde::{Deserialize, Serialize};

#[cfg(any(target_os = "ios", target_os = "android"))]
pub const DEFAULT_MAX: u64 = 4_000_000_000;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub const DEFAULT_MAX: u64 = 10_000_000_000;

const URL: &str = "url";
const PARTIAL: &str = "partial";
const RANGES: &str = "ranges";

pub struct SongCache {
    dir: PathBuf,
    max: AtomicU64,
}

impl SongCache {
    pub fn new(dir: PathBuf, max: u64) -> Self {
        fs::create_dir_all(&dir).ok();
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            // Quit before it said which parts it has. "part" is from older versions
            let useless = match path.extension().and_then(|e| e.to_str()) {
                Some("part") => true,
                Some(PARTIAL) => !path.with_extension(RANGES).is_file(),
                Some(RANGES) => !path.with_extension(PARTIAL).is_file(),
                _ => false,
            };
            if useless {
                fs::remove_file(path).ok();
            }
        }
        let cache = Self {
            dir,
            max: AtomicU64::new(max),
        };
        cache.evict();
        cache
    }

    /// Takes effect right away
    pub fn set_max(&self, max: u64) {
        self.max.store(max, Ordering::Relaxed);
        self.evict();
    }

    pub fn used(&self) -> u64 {
        self.songs().iter().map(|(_, len, _)| len).sum()
    }

    /// When each was last used, its size and file, with ones missing parts
    fn songs(&self) -> Vec<(SystemTime, u64, PathBuf)> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_none_or(|e| e == PARTIAL))
            .filter_map(|entry| {
                let meta = entry.metadata().ok().filter(|m| m.is_file())?;
                Some((meta.modified().ok()?, meta.len(), entry.path()))
            })
            .collect()
    }

    /// Oldest played first until it's under the limit
    fn evict(&self) {
        let max = self.max.load(Ordering::Relaxed);
        let mut files = self.songs();
        let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
        files.sort();
        for (_, len, path) in files {
            if total <= max {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                fs::remove_file(path.with_extension(URL)).ok();
                fs::remove_file(path.with_extension(RANGES)).ok();
                total -= len;
            }
        }
    }

    fn path(&self, url: &Url) -> PathBuf {
        // FNV-1a, the same in every build
        let hash = url.as_str().bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
        self.dir.join(format!("{hash:016x}"))
    }

    pub fn has(&self, url: &Url) -> bool {
        self.path(url).is_file()
    }

    /// Like when it doesn't play
    pub fn remove(&self, url: &Url) {
        fs::remove_file(self.path(url)).ok();
    }

    /// The song's file, marked as just played
    pub fn get(&self, url: &Url) -> Option<PathBuf> {
        let path = self.path(url);
        let file = fs::File::options().append(true).open(&path).ok()?;
        file.set_modified(SystemTime::now()).ok();
        Some(path)
    }

    /// Copies a song to `to` if it's kept and `len` long, the length says it's
    /// still the same file. Blocks a little, though the disk may share the bytes
    pub fn copy(&self, url: &Url, len: u64, to: &Path) -> bool {
        let from = self.path(url);
        if !fs::metadata(&from).is_ok_and(|m| m.is_file() && m.len() == len) {
            return false;
        }
        let part = to.with_extension("part");
        let copied = (|| {
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir)?;
            }
            if fs::copy(&from, &part)? != len {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            fs::rename(&part, to)
        })();
        if let Err(err) = &copied {
            tracing::debug!("couldn't copy {url} from the cache: {err}");
            fs::remove_file(&part).ok();
        }
        copied.is_ok()
    }

    /// The urls of songs kept, saved before urls were kept beside them aren't
    pub fn urls(&self) -> Vec<Url> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|e| e == URL))
            .filter(|entry| entry.path().with_extension("").is_file())
            .filter_map(|entry| Url::parse(&fs::read_to_string(entry.path()).ok()?).ok())
            .collect()
    }

    /// What's there of a song with parts missing
    pub fn parts(&self, url: &Url) -> Option<Parts> {
        let path = self.path(url);
        let parts: Parts =
            serde_json::from_slice(&fs::read(path.with_extension(RANGES)).ok()?).ok()?;
        (parts.len > 0 && path.with_extension(PARTIAL).is_file()).then_some(parts)
    }

    /// A song to write as it downloads, going on from `parts`
    pub fn partial(self: &Arc<Self>, url: &Url, parts: Parts) -> Option<Partial> {
        let path = self.path(url);
        let new = parts.ranges.0.is_empty();
        if new {
            // Its parts were of something else
            fs::remove_file(path.with_extension(RANGES)).ok();
        }
        let file = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(new)
            .open(path.with_extension(PARTIAL))
            .inspect_err(|err| tracing::debug!("can't keep {url}: {err}"))
            .ok()?;
        Some(Partial {
            cache: self.clone(),
            path,
            url: url.to_string(),
            len: parts.len,
            etag: parts.etag,
            file: Mutex::new(file),
            ranges: Mutex::new(parts.ranges),
            failed: AtomicBool::new(false),
            whole: AtomicBool::new(false),
        })
    }
}

/// Byte ranges, start to end, sorted with gaps between
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ranges(Vec<(u64, u64)>);

impl Ranges {
    fn add(&mut self, mut from: u64, mut to: u64) {
        self.0.retain(|&(start, end)| {
            let apart = end < from || start > to;
            if !apart {
                from = from.min(start);
                to = to.max(end);
            }
            apart
        });
        let at = self.0.partition_point(|&(start, _)| start < from);
        self.0.insert(at, (from, to));
    }

    /// The end of the range `pos` is in, `pos` when it's in none
    pub fn end_of(&self, pos: u64) -> u64 {
        self.0
            .iter()
            .find(|&&(start, end)| start <= pos && pos < end)
            .map_or(pos, |&(_, end)| end)
    }

    /// Where the first range from `pos` on starts
    fn next_from(&self, pos: u64) -> Option<u64> {
        self.0
            .iter()
            .map(|&(start, _)| start)
            .find(|&start| start >= pos)
    }
}

/// Which parts of a song are there, and of which version of its file
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Parts {
    pub len: u64,
    /// Without one there's no telling if it changed, so parts aren't kept
    pub etag: Option<String>,
    #[serde(default)]
    pub ranges: Ranges,
}

/// A song being written as it downloads
pub struct Partial {
    cache: Arc<SongCache>,
    path: PathBuf,
    url: String,
    len: u64,
    etag: Option<String>,
    file: Mutex<fs::File>,
    ranges: Mutex<Ranges>,
    /// Like a full disk, the song plays from memory alone then
    failed: AtomicBool,
    /// Kept as a whole song
    whole: AtomicBool,
}

impl Partial {
    /// Whether that was the last part missing, it's to be `finish`ed then
    pub fn write(&self, at: u64, bytes: &[u8]) -> bool {
        if bytes.is_empty()
            || self.failed.load(Ordering::Relaxed)
            || self.whole.load(Ordering::Relaxed)
        {
            return false;
        }
        let written = {
            let mut file = self.file.lock().unwrap();
            file.seek(SeekFrom::Start(at))
                .and_then(|_| file.write_all(bytes))
        };
        if let Err(err) = written {
            tracing::warn!("can't keep {}: {err}", self.url);
            self.failed.store(true, Ordering::Relaxed);
            return false;
        }
        let mut ranges = self.ranges.lock().unwrap();
        ranges.add(at, at + bytes.len() as u64);
        ranges.end_of(0) >= self.len
    }

    /// Up to `max` bytes from `at`, if it's there
    pub fn read(&self, at: u64, max: u64) -> Option<Vec<u8>> {
        let end = self.end_of(at).min(at + max);
        if end <= at {
            return None;
        }
        let mut bytes = vec![0; (end - at) as usize];
        let mut file = self.file.lock().unwrap();
        let read = file
            .seek(SeekFrom::Start(at))
            .and_then(|_| file.read_exact(&mut bytes));
        if let Err(err) = read {
            tracing::warn!("can't read what's kept of {}: {err}", self.url);
            // Downloaded instead
            self.failed.store(true, Ordering::Relaxed);
            self.ranges.lock().unwrap().0.clear();
            return None;
        }
        Some(bytes)
    }

    pub fn end_of(&self, pos: u64) -> u64 {
        self.ranges.lock().unwrap().end_of(pos)
    }

    pub fn next_from(&self, pos: u64) -> Option<u64> {
        self.ranges.lock().unwrap().next_from(pos)
    }

    pub fn is_whole(&self) -> bool {
        self.whole.load(Ordering::Relaxed)
    }

    /// Everything's there, it's a song like the others now. Blocks a little
    pub fn finish(&self) {
        let partial = self.path.with_extension(PARTIAL);
        let kept = (|| {
            self.file.lock().unwrap().sync_data()?;
            fs::write(self.path.with_extension(URL), &self.url)?;
            fs::rename(&partial, &self.path)
        })();
        match kept {
            Ok(()) => {
                self.whole.store(true, Ordering::Relaxed);
                fs::remove_file(self.path.with_extension(RANGES)).ok();
                self.cache.evict();
            }
            Err(err) => tracing::debug!("caching {} failed: {err}", self.path.display()),
        }
    }

    /// Says which parts are there, so they're used next time
    pub fn save(&self) {
        if self.etag.is_none() || self.failed.load(Ordering::Relaxed) || self.is_whole() {
            return;
        }
        let parts = Parts {
            len: self.len,
            etag: self.etag.clone(),
            ranges: self.ranges.lock().unwrap().clone(),
        };
        if parts.ranges.0.is_empty() {
            return;
        }
        let to = self.path.with_extension(RANGES);
        let written: io::Result<()> = serde_json::to_vec(&parts)
            .map_err(io::Error::other)
            .and_then(|json| replace(&to, &json));
        if let Err(err) = written {
            tracing::debug!("couldn't save the parts of {}: {err}", self.url);
        }
    }
}

/// Never half written
pub(crate) fn replace(to: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = to.with_extension("part");
    fs::write(&new, bytes)?;
    fs::rename(new, to)
}

impl Drop for Partial {
    /// Left for another song
    fn drop(&mut self) {
        if self.is_whole() {
            return;
        }
        self.save();
        if self.etag.is_none() || self.failed.load(Ordering::Relaxed) {
            fs::remove_file(self.path.with_extension(PARTIAL)).ok();
            fs::remove_file(self.path.with_extension(RANGES)).ok();
        }
        self.cache.evict();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(len: u64) -> Parts {
        Parts {
            len,
            etag: Some("1".into()),
            ranges: Ranges::default(),
        }
    }

    #[test]
    fn ranges_merge() {
        let mut ranges = Ranges::default();
        ranges.add(10, 20);
        ranges.add(30, 40);
        ranges.add(0, 5);
        assert_eq!(ranges.0, [(0, 5), (10, 20), (30, 40)]);
        assert_eq!((ranges.end_of(12), ranges.end_of(20)), (20, 20));
        assert_eq!(
            (ranges.next_from(10), ranges.next_from(31)),
            (Some(10), None)
        );
        ranges.add(20, 30);
        assert_eq!(ranges.0, [(0, 5), (10, 40)]);
        ranges.add(3, 12);
        assert_eq!(ranges.0, [(0, 40)]);
    }

    #[test]
    fn keeps_songs_by_url() {
        let dir = std::env::temp_dir().join(format!("song-cache-{}", std::process::id()));
        let cache = Arc::new(SongCache::new(dir.clone(), 1000));
        let url =
            Url::parse("https://music.example.com/api/tracks/1/stream?prefer=opus&v=3").unwrap();
        let other =
            Url::parse("https://music.example.com/api/tracks/1/stream?prefer=opus&v=4").unwrap();
        assert!(cache.get(&url).is_none());
        let song = cache.partial(&url, parts(8)).unwrap();
        assert!(!song.write(4, b"song"));
        drop(song);
        // Not whole yet
        assert!(!cache.has(&url));
        assert!(cache.urls().is_empty());

        let cache = Arc::new(SongCache::new(dir.clone(), 1000));
        let song = cache.partial(&url, cache.parts(&url).unwrap()).unwrap();
        assert_eq!(song.read(4, 100).unwrap(), b"song");
        assert!(song.read(0, 100).is_none());
        assert!(song.write(0, b"the "));
        song.finish();
        drop(song);
        assert_eq!(fs::read(cache.get(&url).unwrap()).unwrap(), b"the song");
        assert_eq!(cache.urls(), std::slice::from_ref(&url));
        assert!(cache.parts(&url).is_none());
        // A new file of the song isn't the old one
        assert!(!cache.has(&other));

        assert_eq!(cache.used(), 8);
        cache.set_max(7);
        assert!(!cache.has(&url));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(dir).ok();
    }
}

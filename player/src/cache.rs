//! Songs streamed in full, kept on disk so they start again with no network.
//! By their url, which says which file of the song it is. What was played
//! longest ago goes first once past `MAX`

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::SystemTime,
};

use bytes::Bytes;
use reqwest::Url;

#[cfg(any(target_os = "ios", target_os = "android"))]
const MAX: u64 = 1024 * 1024 * 1024;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MAX: u64 = 4 * 1024 * 1024 * 1024;

pub struct SongCache {
    dir: PathBuf,
}

impl SongCache {
    pub fn new(dir: PathBuf) -> Self {
        fs::create_dir_all(&dir).ok();
        // Left by a write the app quit during
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.path().extension().is_some_and(|e| e == "part") {
                fs::remove_file(entry.path()).ok();
            }
        }
        Self { dir }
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

    /// The song's file, marked as just played
    pub fn get(&self, url: &Url) -> Option<PathBuf> {
        let path = self.path(url);
        let file = fs::File::options().append(true).open(&path).ok()?;
        file.set_modified(SystemTime::now()).ok();
        Some(path)
    }

    /// Writes it off the engine's thread, then makes room
    pub fn save(&self, url: &Url, chunks: Vec<Bytes>) {
        let path = self.path(url);
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            let part = path.with_extension("part");
            let written = fs::File::create(&part).and_then(|mut file| {
                for chunk in &chunks {
                    file.write_all(chunk)?;
                }
                file.sync_data()
            });
            match written.and_then(|()| fs::rename(&part, &path)) {
                Ok(()) => evict(&dir),
                Err(err) => {
                    tracing::debug!("caching {} failed: {err}", path.display());
                    fs::remove_file(&part).ok();
                }
            }
        });
    }
}

/// Oldest played first until it's under `MAX`
fn evict(dir: &Path) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|m| m.is_file())?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= MAX {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keeps_songs_by_url() {
        let dir = std::env::temp_dir().join(format!("song-cache-{}", std::process::id()));
        let cache = SongCache::new(dir.clone());
        let url =
            Url::parse("https://music.example.com/api/tracks/1/stream?prefer=opus&v=3").unwrap();
        let other =
            Url::parse("https://music.example.com/api/tracks/1/stream?prefer=opus&v=4").unwrap();
        assert!(cache.get(&url).is_none());
        cache.save(
            &url,
            vec![Bytes::from_static(b"the "), Bytes::from_static(b"song")],
        );
        for _ in 0..100 {
            if cache.has(&url) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(fs::read(cache.get(&url).unwrap()).unwrap(), b"the song");
        // A new file of the song isn't the old one
        assert!(!cache.has(&other));
        fs::remove_dir_all(dir).ok();
    }
}

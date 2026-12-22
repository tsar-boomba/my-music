//! Files kept on disk so jobs don't download them again. Uploads stay until
//! their jobs are done, whatever the limit. The rest is a cache, what was used
//! longest ago goes first

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use color_eyre::eyre::Result;
use futures::TryStreamExt;
use opendal::Operator;
use rustc_hash::{FxHashMap, FxHashSet};
use tokio::io::AsyncWriteExt;

use super::Ctx;
use crate::{config::Config, db::Asset};

/// Too new to drop, its jobs may not be queued yet
const FRESH: Duration = Duration::from_secs(10 * 60);

/// Bytes kept, as of the last prune and what was kept since
static USED: AtomicU64 = AtomicU64::new(0);
static PARTS: AtomicU64 = AtomicU64::new(0);

type Key = (i64, i64);
type Locks = FxHashMap<Key, Arc<tokio::sync::Mutex<()>>>;
/// Files being downloaded, jobs after the same one wait for it
static FETCHING: LazyLock<StdMutex<Locks>> = LazyLock::new(Default::default);

fn dir(config: &Config) -> PathBuf {
    config.data_dir.join("local")
}

fn path(config: &Config, asset_id: i64, rev: i64) -> PathBuf {
    dir(config).join(format!("{asset_id}-{rev}"))
}

fn max_bytes() -> u64 {
    u64::from(crate::settings::get().file_cache_gb) * 1_000_000_000
}

fn has_room(size: u64) -> bool {
    USED.load(Ordering::Relaxed) + size <= max_bytes()
}

/// Keeps a stored file for its jobs, linked when it can be. The original
/// stays, a commit that's cut off can still be tried again
pub async fn keep(config: &Config, asset_id: i64, rev: i64, file: &Path) -> Result<()> {
    tokio::fs::create_dir_all(dir(config)).await?;
    let dest = path(config, asset_id, rev);
    // Renamed into place, so nothing reads half a file
    let part = dir(config).join(format!("{}.part", PARTS.fetch_add(1, Ordering::Relaxed)));
    tokio::fs::remove_file(&part).await.ok();
    if tokio::fs::hard_link(file, &part).await.is_err() {
        tokio::fs::copy(file, &part).await?;
    }
    // Age counts from now, not the upload
    touch(&part)?;
    let size = tokio::fs::metadata(&part).await?.len();
    tokio::fs::rename(&part, &dest).await?;
    // Does nothing when both are links to the same file
    tokio::fs::remove_file(&part).await.ok();
    USED.fetch_add(size, Ordering::Relaxed);
    Ok(())
}

/// Keeps a file a job stored, if there's room. It mustn't change after
pub async fn offer(config: &Config, asset_id: i64, rev: i64, file: &Path) {
    let kept = async {
        if has_room(tokio::fs::metadata(file).await?.len()) {
            keep(config, asset_id, rev, file).await?;
        }
        Ok::<_, color_eyre::eyre::Error>(())
    };
    if let Err(err) = kept.await {
        tracing::warn!("couldn't keep asset {asset_id} on disk: {err:?}");
    }
}

/// `file` was stored as the asset's next rev. Takes the old one's place, an
/// upload's jobs still need it when there's no room
pub async fn replace(config: &Config, asset: &Asset, file: &Path) {
    let old = path(config, asset.id, asset.rev);
    let had = tokio::fs::metadata(&old).await.map(|m| m.len()).ok();
    let rev = asset.rev + 1;
    let Some(size) = had else {
        return offer(config, asset.id, rev, file).await;
    };
    if let Err(err) = keep(config, asset.id, rev, file).await {
        tracing::warn!("couldn't keep asset {} for its jobs: {err:?}", asset.id);
    }
    if tokio::fs::remove_file(&old).await.is_ok() {
        forget(size);
    }
}

fn forget(size: u64) {
    USED.try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
        Some(used.saturating_sub(size))
    })
    .ok();
}

fn touch(path: &Path) -> std::io::Result<()> {
    std::fs::File::options()
        .append(true)
        .open(path)?
        .set_modified(SystemTime::now())
}

/// The asset's file, if it's on disk as it's stored now
pub async fn get(config: &Config, asset: &Asset) -> Option<PathBuf> {
    // Legacy files have the rev their copy in media/ will
    if !asset.path.starts_with("media/") {
        return None;
    }
    let path = path(config, asset.id, asset.rev);
    // Used now, so it goes later
    touch(&path).ok()?;
    Some(path)
}

/// (asset id, rev) of every file kept
pub async fn on_disk(config: &Config) -> FxHashSet<Key> {
    let mut keys = FxHashSet::default();
    if let Ok(mut entries) = tokio::fs::read_dir(dir(config)).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            keys.extend(key_of(&entry));
        }
    }
    keys
}

fn key_of(entry: &tokio::fs::DirEntry) -> Option<Key> {
    let name = entry.file_name();
    let (id, rev) = name.to_str()?.split_once('-')?;
    Some((id.parse().ok()?, rev.parse().ok()?))
}

/// Copies the asset's file to `dest` if that takes no download, else false
pub async fn fetch_if_here(
    config: &Config,
    operator: &Operator,
    asset: &Asset,
    dest: &Path,
) -> Result<bool> {
    if operator.info().scheme() == "fs" {
        fetch(config, operator, asset, dest).await?;
        return Ok(true);
    }
    Ok(match get(config, asset).await {
        Some(local) => tokio::fs::copy(&local, dest).await.is_ok(),
        None => false,
    })
}

/// Copies the asset's file to `dest`, downloading it if it isn't on disk
pub async fn fetch(config: &Config, operator: &Operator, asset: &Asset, dest: &Path) -> Result<()> {
    let key = (asset.id, asset.rev);
    let lock = FETCHING.lock().unwrap().entry(key).or_default().clone();
    let res = {
        let _one = lock.lock().await;
        fetch_locked(config, operator, asset, dest).await
    };
    let mut fetching = FETCHING.lock().unwrap();
    // Only the map's and ours left
    if Arc::strong_count(&lock) == 2 {
        fetching.remove(&key);
    }
    res
}

async fn fetch_locked(
    config: &Config,
    operator: &Operator,
    asset: &Asset,
    dest: &Path,
) -> Result<()> {
    if let Some(local) = get(config, asset).await
        && tokio::fs::copy(&local, dest).await.is_ok()
    {
        return Ok(());
    }
    let reader = operator.reader(&asset.path).await?;
    let mut stream = reader.into_bytes_stream(..).await?;
    let mut file = tokio::fs::File::create(dest).await?;
    while let Some(chunk) = stream.try_next().await? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);

    // No point when storage is a disk already
    if asset.path.starts_with("media/") && operator.info().scheme() != "fs" {
        // The job may change its file, so the one kept is a copy
        let copy = dest.with_extension("keep");
        if has_room(tokio::fs::metadata(dest).await?.len())
            && tokio::fs::copy(dest, &copy).await.is_ok()
        {
            offer(config, asset.id, asset.rev, &copy).await;
        }
        tokio::fs::remove_file(&copy).await.ok();
    }
    Ok(())
}

struct Kept {
    path: PathBuf,
    /// None for leftovers of a write that was cut off
    key: Option<Key>,
    size: u64,
    age: Duration,
}

/// Which files go. Old revs and leftovers, then the ones used longest ago
/// until the rest fit in `max`, but never ones a waiting job reads
fn to_drop(
    mut files: Vec<Kept>,
    current: &FxHashSet<Key>,
    wanted: &FxHashSet<Key>,
    max: u64,
) -> Vec<Kept> {
    let mut total: u64 = files.iter().map(|f| f.size).sum();
    files.sort_by_key(|f| std::cmp::Reverse(f.age));
    files.retain(|f| {
        let useless = f.key.is_none_or(|key| !current.contains(&key));
        let waiting = f.key.is_some_and(|key| wanted.contains(&key));
        let goes = f.age > FRESH && (useless || (total > max && !waiting));
        if goes {
            total -= f.size;
        }
        goes
    });
    files
}

/// Drops old revs, and makes room
pub async fn prune(ctx: &Ctx) -> Result<()> {
    let mut entries = match tokio::fs::read_dir(dir(&ctx.config)).await {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    let mut files = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        // Replaced or renamed meanwhile
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        files.push(Kept {
            path: entry.path(),
            key: key_of(&entry),
            size: meta.len(),
            age: meta.modified()?.elapsed().unwrap_or_default(),
        });
    }
    let total: u64 = files.iter().map(|f| f.size).sum();
    USED.store(total, Ordering::Relaxed);
    if files.is_empty() {
        return Ok(());
    }

    let current: FxHashSet<Key> = sqlx::query_as("SELECT id, rev FROM assets")
        .fetch_all(&ctx.pool)
        .await?
        .into_iter()
        .collect();
    // Asset jobs name the asset, track jobs read the track's files
    let wanted: FxHashSet<Key> = sqlx::query!(
        r#"
        SELECT a.id AS "id!", a.rev AS "rev!" FROM jobs j JOIN assets a ON a.id = (j.payload ->> 'asset_id')
        WHERE j.status IN ('pending', 'running')
        UNION
        SELECT a.id, a.rev FROM jobs j
        JOIN renditions r ON r.track_id = (j.payload ->> 'track_id')
        JOIN assets a ON a.id = r.asset_id
        WHERE j.status IN ('pending', 'running')
        "#
    )
    .fetch_all(&ctx.pool)
    .await?
    .into_iter()
    .map(|r| (r.id, r.rev))
    .collect();

    // Some room for what comes before the next prune
    for file in to_drop(files, &current, &wanted, max_bytes() / 10 * 9) {
        if tokio::fs::remove_file(&file.path).await.is_ok() {
            forget(file.size);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn kept(id: i64, size: u64, age: Duration) -> Kept {
        Kept {
            path: PathBuf::new(),
            key: Some((id, 0)),
            size,
            age,
        }
    }

    fn dropped(files: Vec<Kept>, current: &[i64], wanted: &[i64], max: u64) -> Vec<Option<i64>> {
        let keys = |ids: &[i64]| ids.iter().map(|&id| (id, 0)).collect();
        to_drop(files, &keys(current), &keys(wanted), max)
            .iter()
            .map(|f| f.key.map(|k| k.0))
            .collect()
    }

    #[test]
    fn oldest_used_go_first() {
        let files = || {
            vec![
                kept(1, 10, HOUR),
                kept(2, 10, HOUR * 3),
                kept(3, 10, HOUR * 2),
            ]
        };
        assert_eq!(dropped(files(), &[1, 2, 3], &[], 30), []);
        assert_eq!(dropped(files(), &[1, 2, 3], &[], 20), [Some(2)]);
        assert_eq!(
            dropped(files(), &[1, 2, 3], &[], 0),
            [Some(2), Some(3), Some(1)]
        );
        // A waiting job reads 2
        assert_eq!(dropped(files(), &[1, 2, 3], &[2], 20), [Some(3)]);
        assert_eq!(dropped(files(), &[1, 2, 3], &[1, 2, 3], 0), []);
    }

    #[test]
    fn old_revs_go_but_not_fresh_files() {
        let mut leftover = kept(0, 1, HOUR);
        leftover.key = None;
        let files = vec![kept(1, 1, HOUR), kept(2, 1, Duration::ZERO), leftover];
        assert_eq!(dropped(files, &[], &[], 100).len(), 2);
    }

    #[tokio::test]
    async fn downloads_once() {
        let tmp = std::env::temp_dir().join(format!("my-music-local-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let config =
            Config::from_json(&serde_json::json!({ "web_dir": ".", "data_dir": tmp }).to_string())
                .unwrap();
        let operator = Operator::new(opendal::services::Memory::default()).unwrap();
        let now = jiff::civil::DateTime::default();
        let mut asset = Asset {
            id: 7,
            storage_backend_name: "test".into(),
            path: "media/7-0.flac".into(),
            rev: 0,
            mime_type: "audio/flac".into(),
            size: None,
            upload_sha256: None,
            codec: None,
            container: None,
            bitrate: None,
            sample_rate: None,
            bit_depth: None,
            channels: None,
            created_at: now,
            updated_at: now,
        };
        operator.write(&asset.path, "song").await.unwrap();
        let dest = tmp.join("in");
        let here = fetch_if_here(&config, &operator, &asset, &dest).await;
        assert!(!here.unwrap());
        fetch(&config, &operator, &asset, &dest).await.unwrap();
        let here = fetch_if_here(&config, &operator, &asset, &dest).await;
        assert!(here.unwrap());

        // Only on disk now, and a job changing its file leaves it alone
        operator.delete(&asset.path).await.unwrap();
        std::fs::write(&dest, "changed").unwrap();
        fetch(&config, &operator, &asset, &dest).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"song");

        // An edit's file takes its place
        std::fs::write(&dest, "edited").unwrap();
        replace(&config, &asset, &dest).await;
        assert!(get(&config, &asset).await.is_none());
        asset.rev = 1;
        let next = tmp.join("next");
        fetch(&config, &operator, &asset, &next).await.unwrap();
        assert_eq!(std::fs::read(&next).unwrap(), b"edited");
        std::fs::remove_dir_all(&tmp).ok();
    }
}

//! Backfill jobs that together would download a lot from storage. They're only
//! queued once someone says so, a pass over the library costs as much as
//! streaming all of it

use std::sync::Mutex;

use color_eyre::eyre::Result;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;

use super::{Ctx, Job, local};
use crate::db::{
    StorageBackendConfig,
    track::{OPUS, ORIGINAL},
};

/// For files stored before sizes were
const UNKNOWN_SIZE: u64 = 10_000_000;

/// Jobs of a kind waiting to be run
#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/HeldJobs.ts")]
#[serde(rename_all = "camelCase")]
pub struct HeldJobs {
    pub kind: String,
    #[ts(type = "number")]
    pub count: u64,
    /// What they'd download at most
    #[ts(type = "number")]
    pub bytes: u64,
}

/// As of the last backfill, which runs on every start
static HELD: Mutex<Vec<HeldJobs>> = Mutex::new(Vec::new());

pub fn held() -> Vec<HeldJobs> {
    HELD.lock().unwrap().clone()
}

/// Queues the jobs. When they'd download more than the limit, ones that
/// download anything are held instead, unless it's `all`. Returns how many
pub(super) async fn queue(ctx: &Ctx, jobs: Vec<Job>, all: bool) -> Result<u64> {
    let limit = u64::from(crate::settings::get().ask_before_gb) * 1_000_000_000;
    let (queue, held) = if all {
        (jobs, Vec::new())
    } else {
        split(jobs_with_bytes(ctx, jobs).await?, limit)
    };
    for job in &queue {
        job.enqueue(&ctx.pool).await?;
    }
    let count = held.iter().map(|h| h.count).sum();
    *HELD.lock().unwrap() = held;
    Ok(count)
}

fn split(jobs: Vec<(Job, u64)>, limit: u64) -> (Vec<Job>, Vec<HeldJobs>) {
    let total: u64 = jobs.iter().map(|(_, bytes)| bytes).sum();
    let mut queue = Vec::new();
    let mut held: Vec<HeldJobs> = Vec::new();
    for (job, bytes) in jobs {
        if total <= limit || bytes == 0 {
            queue.push(job);
            continue;
        }
        let kind = job.kind();
        match held.iter_mut().find(|h| h.kind == kind) {
            Some(h) => {
                h.count += 1;
                h.bytes += bytes;
            }
            None => held.push(HeldJobs {
                kind: kind.into(),
                count: 1,
                bytes,
            }),
        }
    }
    (queue, held)
}

/// What each job would download, nothing for files on disk. Ones already
/// queued, or failed for good, are left out
async fn jobs_with_bytes(ctx: &Ctx, jobs: Vec<Job>) -> Result<Vec<(Job, u64)>> {
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let queued: FxHashSet<String> = sqlx::query_scalar(
        "SELECT dedupe_key FROM jobs WHERE status != 'done' AND dedupe_key IS NOT NULL",
    )
    .fetch_all(&ctx.pool)
    .await?
    .into_iter()
    .collect();
    let backends: Vec<(String, String)> =
        sqlx::query_as("SELECT name, config FROM storage_backends")
            .fetch_all(&ctx.pool)
            .await?;
    let on_this_disk: FxHashSet<String> = backends
        .into_iter()
        .filter(|(_, config)| {
            matches!(
                serde_json::from_str(config),
                Ok(StorageBackendConfig::Fs(_))
            )
        })
        .map(|(name, _)| name)
        .collect();
    let kept = local::on_disk(&ctx.config).await;
    let assets: Vec<(i64, i64, Option<i64>, String)> =
        sqlx::query_as("SELECT id, rev, size, storage_backend_name FROM assets")
            .fetch_all(&ctx.pool)
            .await?;
    let bytes: FxHashMap<i64, u64> = assets
        .into_iter()
        .map(|(id, rev, size, backend)| {
            let free = kept.contains(&(id, rev)) || on_this_disk.contains(&backend);
            let size = size.map_or(UNKNOWN_SIZE, |s| s.max(1) as u64);
            (id, if free { 0 } else { size })
        })
        .collect();
    let renditions: Vec<(i64, String, i64)> =
        sqlx::query_as("SELECT track_id, kind, asset_id FROM renditions")
            .fetch_all(&ctx.pool)
            .await?;
    let mut originals = FxHashMap::default();
    let mut opus = FxHashMap::default();
    for (track_id, kind, asset_id) in renditions {
        let bytes = bytes.get(&asset_id).copied().unwrap_or(0);
        match kind.as_str() {
            ORIGINAL => originals.insert(track_id, bytes),
            OPUS => opus.insert(track_id, bytes),
            _ => None,
        };
    }

    Ok(jobs
        .into_iter()
        .filter(|job| !queued.contains(&job.dedupe_key()))
        .map(|job| {
            let read = match &job {
                Job::MigrateCopy { asset_id }
                | Job::Probe { asset_id }
                | Job::CoverVariants { asset_id }
                | Job::LeanCopy { asset_id } => bytes.get(asset_id),
                Job::Transcode { track_id }
                | Job::WriteTags { track_id }
                | Job::TrackCover { track_id } => originals.get(track_id),
                // Whichever is on disk, else the opus
                Job::Loudness { track_id } => match originals.get(track_id) {
                    Some(0) => Some(&0),
                    original => opus.get(track_id).or(original),
                },
                Job::DeleteBlob { .. } => None,
            };
            let read = read.copied().unwrap_or(0);
            (job, read)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::Config;

    #[test]
    fn holds_only_what_downloads() {
        let jobs = || {
            vec![
                (Job::Transcode { track_id: 1 }, 30),
                (Job::Transcode { track_id: 2 }, 20),
                (Job::Loudness { track_id: 1 }, 0),
            ]
        };
        let (queue, held) = split(jobs(), 50);
        assert_eq!((queue.len(), held.len()), (3, 0));
        let (queue, held) = split(jobs(), 49);
        assert_eq!(queue.len(), 1);
        let transcodes = HeldJobs {
            kind: "transcode".into(),
            count: 2,
            bytes: 50,
        };
        assert_eq!(held, [transcodes]);
    }

    #[tokio::test]
    async fn big_backfills_wait_to_be_run() {
        let tmp = std::env::temp_dir().join(format!("my-music-held-{}", std::process::id()));
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        let config =
            Config::from_json(&serde_json::json!({ "web_dir": ".", "data_dir": tmp }).to_string())
                .unwrap();
        let ctx = Ctx {
            pool: pool.clone(),
            config: Arc::new(config),
        };
        let s3 = serde_json::json!({ "s3": {
            "access_key_id": "", "secret_access_key": "", "region": "", "bucket": ""
        } });
        sqlx::query("INSERT INTO storage_backends (name, config) VALUES ('held-test', $1)")
            .bind(s3.to_string())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(
            r#"
            INSERT INTO assets (id, storage_backend_name, path, mime_type, size, codec)
                VALUES (1, 'held-test', 'media/1-0.flac', 'audio/flac', 4000000000, 'flac');
            INSERT INTO tracks (id, title) VALUES (1, 'one');
            INSERT INTO renditions (track_id, asset_id, kind) VALUES (1, 1, 'original');
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();
        let queued = async || {
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs WHERE status = 'pending'")
                .fetch_one(&pool)
                .await
                .unwrap()
        };

        // 4 GB each to transcode and measure, over the 5 GB default
        super::super::backfill(&ctx, false).await.unwrap();
        assert_eq!(queued().await, 0);
        let kinds: Vec<_> = held().into_iter().map(|h| (h.kind, h.bytes)).collect();
        let each = 4_000_000_000;
        assert_eq!(
            kinds,
            [("transcode".into(), each), ("loudness".into(), each)]
        );

        super::super::backfill(&ctx, true).await.unwrap();
        assert_eq!(queued().await, 2);
        assert!(held().is_empty());
        // Already said yes to those, as after a restart
        super::super::backfill(&ctx, false).await.unwrap();
        assert!(held().is_empty());
    }
}

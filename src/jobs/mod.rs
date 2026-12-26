//! Persistent job queue in SQLite, each kind of job with its own limit of how many run at once

mod cover;
pub mod file_tags;
mod handlers;
pub mod held;

pub use handlers::{db_file_tags, write_file_tags};
pub mod local;
pub mod media;

use std::{
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use color_eyre::eyre::{Result, eyre};
use futures::FutureExt;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use sqlx::{Executor, Pool, Sqlite};
use tokio::sync::Notify;

use crate::{config::Config, db};

const MAX_ATTEMPTS: i64 = 5;
const COVER_SIZE_COUNT: i64 = cover::COVER_SIZES.len() as i64;
const IDLE_POLL: Duration = Duration::from_secs(30);
/// Old files outlive presigned urls handed out for them
const BLOB_GRACE: &str = "+7 days";

static READY: Notify = Notify::const_new();

/// Every kind, as the jobs table names them
const KINDS: [&str; 9] = [
    "probe",
    "transcode",
    "lean_copy",
    "write_tags",
    "cover_variants",
    "track_cover",
    "migrate_copy",
    "delete_blob",
    "loudness",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Job {
    /// Copy a legacy file into `media/`
    MigrateCopy { asset_id: i64 },
    /// Fill in codec info, hash and track numbers
    Probe { asset_id: i64 },
    /// Make the opus rendition for a track
    Transcode { track_id: i64 },
    /// Write the DB's tags into every file of a track
    WriteTags { track_id: i64 },
    /// Delete a stored file, only ever under `media/`
    DeleteBlob { backend: String, path: String },
    /// Resized copies of an album cover
    CoverVariants { asset_id: i64 },
    /// Store a track's embedded art if it isn't the album's
    TrackCover { track_id: i64 },
    /// The audio without tags or art in front, streamed so songs start sooner
    LeanCopy { asset_id: i64 },
    /// How loud a track is, to level playback
    Loudness { track_id: i64 },
}

impl Job {
    fn kind(&self) -> &'static str {
        match self {
            Job::MigrateCopy { .. } => "migrate_copy",
            Job::Probe { .. } => "probe",
            Job::Transcode { .. } => "transcode",
            Job::WriteTags { .. } => "write_tags",
            Job::DeleteBlob { .. } => "delete_blob",
            Job::CoverVariants { .. } => "cover_variants",
            Job::TrackCover { .. } => "track_cover",
            Job::LeanCopy { .. } => "lean_copy",
            Job::Loudness { .. } => "loudness",
        }
    }

    fn dedupe_key(&self) -> String {
        match self {
            Job::MigrateCopy { asset_id }
            | Job::Probe { asset_id }
            | Job::CoverVariants { asset_id }
            | Job::LeanCopy { asset_id } => {
                format!("{}:asset:{asset_id}", self.kind())
            }
            Job::Transcode { track_id }
            | Job::WriteTags { track_id }
            | Job::TrackCover { track_id }
            | Job::Loudness { track_id } => {
                format!("{}:track:{track_id}", self.kind())
            }
            Job::DeleteBlob { backend, path } => format!("{}:{backend}:{path}", self.kind()),
        }
    }

    /// Queues the job unless an identical one is already pending
    pub async fn enqueue(
        &self,
        executor: impl Executor<'_, Database = Sqlite>,
    ) -> Result<(), db::Error> {
        self.enqueue_after("+0 seconds", executor).await
    }

    /// Like `enqueue`, delay is an SQLite modifier like "+7 days"
    pub async fn enqueue_after(
        &self,
        delay: &str,
        executor: impl Executor<'_, Database = Sqlite>,
    ) -> Result<(), db::Error> {
        let kind = self.kind();
        let dedupe_key = self.dedupe_key();
        let payload = serde_json::to_string(self).unwrap();
        sqlx::query!(
            "INSERT OR IGNORE INTO jobs (kind, dedupe_key, payload, run_after) VALUES ($1, $2, $3, datetime('now', $4))",
            kind,
            dedupe_key,
            payload,
            delay
        )
        .execute(executor)
        .await
        .map_err(|e| db::Error::Insert("jobs", e))?;

        READY.notify_one();
        Ok(())
    }
}

struct Claimed {
    id: i64,
    job: Job,
    attempts: i64,
}

#[derive(Clone)]
pub struct Ctx {
    pub pool: Pool<Sqlite>,
    pub config: Arc<Config>,
}

impl Ctx {
    fn work_dir(&self, job_id: i64) -> PathBuf {
        self.config.work_dir().join(format!("job-{job_id}"))
    }
}

/// Recovers from a crash, queues backfill and starts the workers
pub async fn start(pool: Pool<Sqlite>, config: Arc<Config>) -> Result<()> {
    let ctx = Ctx { pool, config };

    // Leftovers from a previous run
    tokio::fs::remove_dir_all(ctx.config.work_dir()).await.ok();
    // One that was running on its last try may be what stopped the server
    sqlx::query!(
        "UPDATE OR IGNORE jobs SET status = IIF(attempts < $1, 'pending', 'failed') WHERE status = 'running'",
        MAX_ATTEMPTS
    )
    .execute(&ctx.pool)
    .await?;
    // Ones that clashed with an identical pending job
    sqlx::query!("DELETE FROM jobs WHERE status = 'running'")
        .execute(&ctx.pool)
        .await?;
    sqlx::query!(
        "DELETE FROM jobs WHERE status = 'done' AND updated_at < datetime('now', '-7 days')"
    )
    .execute(&ctx.pool)
    .await?;

    forget_unstored(&ctx).await?;
    backfill(&ctx, false).await?;
    // Counts what's on disk before jobs add to it
    if let Err(err) = local::prune(&ctx).await {
        tracing::error!("error pruning local files: {err:?}");
    }

    tokio::spawn(run_jobs(ctx.clone()));
    let prune_ctx = ctx.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(60));
        loop {
            every.tick().await;
            if let Err(err) = local::prune(&prune_ctx).await {
                tracing::error!("error pruning local files: {err:?}");
            }
        }
    });
    Ok(())
}

/// Deletes a file once nothing could still be reading it
pub async fn delete_blob_later(
    backend: &str,
    path: &str,
    executor: impl Executor<'_, Database = Sqlite>,
) -> Result<(), db::Error> {
    // Legacy files are never touched
    if !path.starts_with("media/") {
        return Ok(());
    }
    Job::DeleteBlob {
        backend: backend.to_string(),
        path: path.to_string(),
    }
    .enqueue_after(BLOB_GRACE, executor)
    .await
}

/// Assets get a path once their file is stored. Ones without one at startup
/// were cut off by a restart, so they go, with whatever of the file landed
async fn forget_unstored(ctx: &Ctx) -> Result<()> {
    let unstored = sqlx::query!(
        r#"
        SELECT id AS "id!", storage_backend_name, mime_type FROM assets a WHERE path = ''
        AND NOT EXISTS (SELECT 1 FROM renditions WHERE asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM asset_variants WHERE asset_id = a.id OR source_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM lean_copies WHERE asset_id = a.id OR source_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM albums WHERE cover_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM tracks WHERE cover_asset_id = a.id)
        AND NOT EXISTS (SELECT 1 FROM artists WHERE image_asset_id = a.id)
        "#
    )
    .fetch_all(&ctx.pool)
    .await?;
    for asset in &unstored {
        let path = db::asset::media_path(asset.id, 0, &asset.mime_type);
        delete_blob_later(&asset.storage_backend_name, &path, &ctx.pool).await?;
        sqlx::query!("DELETE FROM assets WHERE id = $1", asset.id)
            .execute(&ctx.pool)
            .await?;
    }
    if !unstored.is_empty() {
        tracing::info!("forgot {} assets cut off while storing", unstored.len());
    }
    // Copies queued for them, or for files being stored back then
    sqlx::query!(
        r#"
        DELETE FROM jobs WHERE kind = 'migrate_copy' AND status IN ('pending', 'failed')
        AND (payload ->> 'asset_id') NOT IN (SELECT id FROM assets WHERE path NOT LIKE 'media/%' AND path != '')
        "#
    )
    .execute(&ctx.pool)
    .await?;
    Ok(())
}

/// Queues whatever work the library is missing, safe to run any time. Jobs
/// that'd download a lot wait to be asked for, unless it's `all`
pub async fn backfill(ctx: &Ctx, all: bool) -> Result<()> {
    let mut jobs = Vec::new();
    // Not ones still being stored, they have no path yet
    let legacy =
        sqlx::query_scalar!("SELECT id FROM assets WHERE path NOT LIKE 'media/%' AND path != ''")
            .fetch_all(&ctx.pool)
            .await?;
    for asset_id in &legacy {
        jobs.push(Job::MigrateCopy {
            asset_id: *asset_id,
        });
    }

    let unprobed = sqlx::query_scalar!(
        r#"
        SELECT a.id FROM assets a JOIN renditions r ON r.asset_id = a.id
        WHERE r.kind = 'original' AND a.codec IS NULL AND a.path LIKE 'media/%'
        "#
    )
    .fetch_all(&ctx.pool)
    .await?;
    for asset_id in &unprobed {
        jobs.push(Job::Probe {
            asset_id: *asset_id,
        });
    }

    let kbps = i64::from(crate::settings::get().transcode.opus_bitrate_kbps);
    let needs_opus = sqlx::query!(
        r#"
        SELECT r.track_id, a.codec AS "codec!"
        FROM renditions r JOIN assets a ON a.id = r.asset_id
        WHERE r.kind = 'original' AND a.codec IS NOT NULL
        AND NOT EXISTS (
            SELECT 1 FROM renditions o
            WHERE o.track_id = r.track_id AND o.kind = 'opus' AND o.bitrate_kbps = $1
        )
        "#,
        kbps
    )
    .fetch_all(&ctx.pool)
    .await?;
    let mut transcodes = 0;
    for r in needs_opus.iter().filter(|r| media::is_lossless(&r.codec)) {
        jobs.push(Job::Transcode {
            track_id: r.track_id,
        });
        transcodes += 1;
    }

    let covers = sqlx::query_scalar!(
        r#"
        SELECT DISTINCT al.cover_asset_id AS "id!" FROM albums al
        WHERE al.cover_asset_id IS NOT NULL
        AND (SELECT COUNT(*) FROM asset_variants v WHERE v.source_asset_id = al.cover_asset_id) < $1
        "#,
        COVER_SIZE_COUNT
    )
    .fetch_all(&ctx.pool)
    .await?;
    for asset_id in &covers {
        jobs.push(Job::CoverVariants {
            asset_id: *asset_id,
        });
    }

    // Lean copies whose complete file is gone
    let orphans = sqlx::query!(
        r#"
        SELECT a.id, a.storage_backend_name, a.path FROM lean_copies l JOIN assets a ON a.id = l.asset_id
        WHERE l.source_asset_id IS NULL
        "#
    )
    .fetch_all(&ctx.pool)
    .await?;
    for orphan in &orphans {
        let mut tx = db::begin_write(&ctx.pool).await?;
        delete_blob_later(&orphan.storage_backend_name, &orphan.path, &mut *tx).await?;
        sqlx::query!("DELETE FROM assets WHERE id = $1", orphan.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    sqlx::query!("DELETE FROM lean_copies WHERE source_asset_id IS NULL")
        .execute(&ctx.pool)
        .await?;

    let unlean = sqlx::query!(
        r#"
        SELECT a.id, a.mime_type, a.codec FROM renditions r JOIN assets a ON a.id = r.asset_id
        WHERE a.id NOT IN (SELECT source_asset_id FROM lean_copies WHERE source_asset_id IS NOT NULL)
        "#
    )
    .fetch_all(&ctx.pool)
    .await?;
    let unlean: Vec<_> = unlean
        .iter()
        .filter(|a| {
            media::has_lean_copy(&a.mime_type)
                && !a.codec.as_deref().is_some_and(media::is_lossless)
        })
        .collect();
    for asset in &unlean {
        jobs.push(Job::LeanCopy { asset_id: asset.id });
    }

    let unmeasured = sqlx::query_scalar!(
        "SELECT id FROM tracks WHERE loudness_lufs IS NULL AND id IN (SELECT track_id FROM renditions)"
    )
    .fetch_all(&ctx.pool)
    .await?;
    for &track_id in &unmeasured {
        jobs.push(Job::Loudness { track_id });
    }

    let held = held::queue(ctx, jobs, all).await?;
    tracing::info!(
        "backfill found {} copies, {} probes, {transcodes} transcodes, {} cover sizes, {} lean copies, {} loudness, cleaned {} old ones, {held} wait to be run",
        legacy.len(),
        unprobed.len(),
        covers.len(),
        unlean.len(),
        unmeasured.len(),
        orphans.len()
    );
    Ok(())
}

/// Runs failed and retrying jobs now, all of them or just `id`
pub async fn retry(pool: &Pool<Sqlite>, id: Option<i64>) -> Result<(), db::Error> {
    sqlx::query!(
        r#"
        UPDATE OR IGNORE jobs SET status = 'pending', attempts = 0, run_after = CURRENT_TIMESTAMP
        WHERE (status = 'failed' OR (status = 'pending' AND error IS NOT NULL)) AND ($1 IS NULL OR id = $1)
        "#,
        id
    )
    .execute(pool)
    .await
    .map_err(|e| db::Error::Update("jobs", e))?;
    READY.notify_one();
    Ok(())
}

async fn run_jobs(ctx: Ctx) {
    let running = Arc::new(StdMutex::new(FxHashMap::<&'static str, usize>::default()));
    let finished = Arc::new(Notify::new());

    loop {
        // Checked every time so new limits apply right away
        let limits = crate::settings::get().jobs.clone();
        let free: Vec<&str> = {
            let running = running.lock().unwrap();
            KINDS
                .into_iter()
                .filter(|kind| running.get(kind).copied().unwrap_or(0) < limits.get(kind))
                .collect()
        };
        if free.is_empty() {
            tokio::select! {
                _ = finished.notified() => {}
                _ = tokio::time::sleep(IDLE_POLL) => {}
            }
            continue;
        }
        match claim(&ctx.pool, &free).await {
            Ok(Some(claimed)) => {
                let kind = claimed.job.kind();
                *running.lock().unwrap().entry(kind).or_default() += 1;
                let ctx = ctx.clone();
                let (running, finished) = (running.clone(), finished.clone());
                tokio::spawn(async move {
                    run_job(&ctx, claimed).await;
                    *running.lock().unwrap().entry(kind).or_default() -= 1;
                    finished.notify_one();
                });
            }
            // Nothing of the kinds with room, a busy kind may get room
            Ok(None) => {
                tokio::select! {
                    _ = READY.notified() => {}
                    _ = finished.notified() => {}
                    _ = tokio::time::sleep(IDLE_POLL) => {}
                }
            }
            Err(err) => {
                tracing::error!("error claiming job: {err:?}");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

/// The next job of one of these kinds
async fn claim(pool: &Pool<Sqlite>, kinds: &[&str]) -> Result<Option<Claimed>> {
    let kinds = serde_json::to_string(kinds)?;
    let Some(row) = sqlx::query!(
        r#"
        UPDATE jobs SET status = 'running', attempts = attempts + 1
        WHERE id = (
            SELECT id FROM jobs
            WHERE status = 'pending' AND run_after <= CURRENT_TIMESTAMP
            AND kind IN (SELECT value FROM json_each($1))
            -- One at a time per key, e.g. two write_tags on a track would race
            AND (dedupe_key IS NULL OR dedupe_key NOT IN (
                SELECT dedupe_key FROM jobs WHERE status = 'running' AND dedupe_key IS NOT NULL
            ))
            -- Quick ones that fill in the library first, lean copies only start songs sooner
            ORDER BY CASE kind
                WHEN 'probe' THEN 0 WHEN 'cover_variants' THEN 0 WHEN 'track_cover' THEN 0
                WHEN 'lean_copy' THEN 2 WHEN 'delete_blob' THEN 3 ELSE 1 END, id
            LIMIT 1
        )
        RETURNING id AS "id!", payload AS "payload!", attempts AS "attempts!"
        "#,
        kinds
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(Claimed {
        id: row.id,
        job: serde_json::from_str(&row.payload)?,
        attempts: row.attempts,
    }))
}

async fn run_job(ctx: &Ctx, Claimed { id, job, attempts }: Claimed) {
    let work_dir = ctx.work_dir(id);
    let kind = job.kind();
    tracing::debug!("running job {id} {kind} (attempt {attempts}): {job:?}");
    let started = std::time::Instant::now();

    let res = match tokio::fs::create_dir_all(&work_dir).await {
        Ok(()) => {
            let run = handlers::run(ctx, &job, &work_dir);
            AssertUnwindSafe(db::storage_reads::tagged(format!("job {kind}"), run))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Err(eyre!("it panicked")))
        }
        Err(err) => Err(err.into()),
    };
    tokio::fs::remove_dir_all(&work_dir).await.ok();

    let elapsed = started.elapsed();
    let res = match res {
        Ok(outcome) => {
            tracing::info!("job {id} {kind} done in {elapsed:.1?}: {outcome}");
            Ok(())
        }
        Err(err) => Err(err.wrap_err(format!("job {id} {kind} failed after {elapsed:.1?}"))),
    };

    if let Err(err) = finish(&ctx.pool, id, attempts, res).await {
        tracing::error!("error finishing job {id}: {err:?}");
    }
}

async fn finish(pool: &Pool<Sqlite>, id: i64, attempts: i64, res: Result<()>) -> Result<()> {
    let err = match res {
        Ok(()) => {
            sqlx::query!(
                "UPDATE jobs SET status = 'done', error = NULL WHERE id = $1",
                id
            )
            .execute(pool)
            .await?;
            return Ok(());
        }
        Err(err) => {
            tracing::debug!("job {id}: {err:?}");
            // One line, causes after colons
            format!("{err:#}")
        }
    };

    if attempts >= MAX_ATTEMPTS {
        tracing::error!("job {id} failed for good: {err}");
        sqlx::query!(
            "UPDATE jobs SET status = 'failed', error = $1 WHERE id = $2",
            err,
            id
        )
        .execute(pool)
        .await?;
        return Ok(());
    }

    tracing::warn!("job {id} failed, retrying: {err}");
    // 1m, 4m, 16m, 64m
    let delay = format!("+{} seconds", 60 * 4i64.pow(attempts as u32 - 1));
    let retried = sqlx::query!(
        "UPDATE OR IGNORE jobs SET status = 'pending', error = $1, run_after = datetime('now', $2) WHERE id = $3",
        err,
        delay,
        id
    )
    .execute(pool)
    .await?;
    // An identical job got queued meanwhile, let it do the work
    if retried.rows_affected() == 0 {
        sqlx::query!("DELETE FROM jobs WHERE id = $1", id)
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_limit() {
        let jobs = [
            Job::MigrateCopy { asset_id: 1 },
            Job::Probe { asset_id: 1 },
            Job::Transcode { track_id: 1 },
            Job::WriteTags { track_id: 1 },
            Job::DeleteBlob {
                backend: String::new(),
                path: String::new(),
            },
            Job::CoverVariants { asset_id: 1 },
            Job::TrackCover { track_id: 1 },
            Job::LeanCopy { asset_id: 1 },
            Job::Loudness { track_id: 1 },
        ];
        let limits = crate::settings::JobLimits {
            probe: 11,
            transcode: 12,
            lean_copy: 13,
            write_tags: 14,
            cover_variants: 15,
            track_cover: 16,
            migrate_copy: 17,
            delete_blob: 18,
            loudness: 19,
        };
        let mut seen: Vec<usize> = jobs.iter().map(|j| limits.get(j.kind())).collect();
        seen.sort();
        assert_eq!(seen, (11..=19).collect::<Vec<_>>());
        assert!(jobs.iter().all(|j| KINDS.contains(&j.kind())));
    }
}

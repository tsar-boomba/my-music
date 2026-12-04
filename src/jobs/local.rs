//! Uploaded files kept on disk until their jobs are done, so the jobs don't
//! download what the server just stored

use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use color_eyre::eyre::Result;
use rustc_hash::FxHashSet;

use super::Ctx;
use crate::{config::Config, db::Asset};

/// Too new to drop, its jobs may not be queued yet
const FRESH: Duration = Duration::from_secs(10 * 60);
/// Dropped whatever's still waiting on it
const MAX_AGE: Duration = Duration::from_secs(3 * 24 * 60 * 60);

fn dir(config: &Config) -> PathBuf {
    config.data_dir.join("local")
}

fn path(config: &Config, asset_id: i64, rev: i64) -> PathBuf {
    dir(config).join(format!("{asset_id}-{rev}"))
}

/// Keeps a stored file for its jobs, linked when it can be. The original
/// stays, a commit that's cut off can still be tried again
pub async fn keep(config: &Config, asset_id: i64, rev: i64, file: &Path) -> Result<()> {
    tokio::fs::create_dir_all(dir(config)).await?;
    let dest = path(config, asset_id, rev);
    tokio::fs::remove_file(&dest).await.ok();
    if tokio::fs::hard_link(file, &dest).await.is_err() {
        tokio::fs::copy(file, &dest).await?;
    }
    // Age counts from now, not the upload
    let dest_file = std::fs::File::options().write(true).open(&dest)?;
    dest_file.set_modified(SystemTime::now())?;
    Ok(())
}

/// The asset's file, if it's on disk as it's stored now
pub async fn get(config: &Config, asset: &Asset) -> Option<PathBuf> {
    let path = path(config, asset.id, asset.rev);
    tokio::fs::try_exists(&path)
        .await
        .unwrap_or(false)
        .then_some(path)
}

/// Drops files no waiting job reads
pub async fn prune(ctx: &Ctx) -> Result<()> {
    let mut entries = match tokio::fs::read_dir(dir(&ctx.config)).await {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    let mut files = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some((id, rev)) = name.to_str().and_then(|n| n.split_once('-')) else {
            continue;
        };
        let (Ok(id), Ok(rev)) = (id.parse::<i64>(), rev.parse::<i64>()) else {
            continue;
        };
        let age = entry
            .metadata()
            .await?
            .modified()?
            .elapsed()
            .unwrap_or_default();
        files.push((entry.path(), id, rev, age));
    }
    if files.is_empty() {
        return Ok(());
    }

    // Asset jobs name the asset, track jobs read the track's files
    let wanted: FxHashSet<(i64, i64)> = sqlx::query!(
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

    for (path, id, rev, age) in files {
        let stale = age > MAX_AGE || (age > FRESH && !wanted.contains(&(id, rev)));
        if stale {
            tokio::fs::remove_file(&path).await.ok();
        }
    }
    Ok(())
}

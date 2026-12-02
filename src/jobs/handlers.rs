use std::path::Path;

use axum::body::Bytes;
use color_eyre::eyre::{Result, bail};
use futures::TryStreamExt;
use tokio::io::AsyncWriteExt;

use super::{Ctx, Job, media};
use crate::db::{
    Artist, Asset, StorageBackend, Track,
    asset::media_path,
    track::{self, ORIGINAL},
};

/// Returns what the job did, for the logs
pub async fn run(ctx: &Ctx, job: &Job, work_dir: &Path) -> Result<String> {
    match *job {
        Job::MigrateCopy { asset_id } => migrate_copy(ctx, asset_id, work_dir).await,
        Job::Probe { asset_id } => probe(ctx, asset_id, work_dir).await,
        Job::Transcode { track_id } => transcode(ctx, track_id, work_dir).await,
    }
}

/// Copies a legacy file into `media/`, never touching the original
async fn migrate_copy(ctx: &Ctx, asset_id: i64, work_dir: &Path) -> Result<String> {
    let Some(asset) = Asset::get_by_id(asset_id, &ctx.pool).await? else {
        return Ok("skipped, asset is gone".into());
    };
    if asset.path.starts_with("media/") {
        return Ok(format!("skipped, already at {}", asset.path));
    }

    let input = work_dir.join("in");
    download(ctx, &asset, &input).await?;
    let sha256 = media::sha256_file(&input).await?;

    // No ogg in the library, opus gets remuxed to mp4
    let is_ogg_opus = asset.mime_type == "audio/ogg"
        && media::ffprobe(&input).await?.codec.as_deref() == Some("opus");
    let (file, mime_type) = if is_ogg_opus {
        let output = work_dir.join("out.m4a");
        media::remux_opus_to_mp4(&input, &output).await?;
        (output, "audio/mp4".to_string())
    } else {
        (input, asset.mime_type.clone())
    };

    let data = Bytes::from(tokio::fs::read(&file).await?);
    let size = data.len() as i64;
    let path = media_path(asset.id, asset.rev, &mime_type);
    asset.operator(&ctx.pool).await?.write(&path, data).await?;

    sqlx::query!(
        r#"
        UPDATE assets SET path = $1, mime_type = $2, size = $3, upload_sha256 = COALESCE(upload_sha256, $4)
        WHERE id = $5 AND path = $6
        "#,
        path,
        mime_type,
        size,
        sha256,
        asset.id,
        asset.path
    )
    .execute(&ctx.pool)
    .await?;

    if is_original(ctx, asset.id).await? {
        Job::Probe { asset_id }.enqueue(&ctx.pool).await?;
    }
    Ok(format!(
        "copied {} -> {path}{}",
        asset.path,
        if is_ogg_opus { " (remuxed to mp4)" } else { "" }
    ))
}

/// Fills in what's missing from the file, never overwriting
async fn probe(ctx: &Ctx, asset_id: i64, work_dir: &Path) -> Result<String> {
    let Some(asset) = Asset::get_by_id(asset_id, &ctx.pool).await? else {
        return Ok("skipped, asset is gone".into());
    };

    let input = work_dir.join("in");
    download(ctx, &asset, &input).await?;
    let info = media::ffprobe(&input).await?;
    let sha256 = media::sha256_file(&input).await?;
    let size = tokio::fs::metadata(&input).await?.len() as i64;

    sqlx::query!(
        r#"
        UPDATE assets SET
            codec = COALESCE(codec, $1),
            container = COALESCE(container, $2),
            bitrate = COALESCE(bitrate, $3),
            sample_rate = COALESCE(sample_rate, $4),
            bit_depth = COALESCE(bit_depth, $5),
            channels = COALESCE(channels, $6),
            size = COALESCE(size, $7),
            upload_sha256 = COALESCE(upload_sha256, $8)
        WHERE id = $9
        "#,
        info.codec,
        info.container,
        info.bitrate,
        info.sample_rate,
        info.bit_depth,
        info.channels,
        size,
        sha256,
        asset.id
    )
    .execute(&ctx.pool)
    .await?;

    let Some(track_id) = sqlx::query_scalar!(
        "SELECT track_id FROM renditions WHERE asset_id = $1 AND kind = 'original'",
        asset.id
    )
    .fetch_optional(&ctx.pool)
    .await?
    else {
        return Ok(format!("probed {}, not a track original", asset.path));
    };

    let mut tx = ctx.pool.begin().await?;
    sqlx::query!(
        r#"
        UPDATE tracks SET
            duration_ms = COALESCE(duration_ms, $1),
            track_no = COALESCE(track_no, $2),
            disc_no = COALESCE(disc_no, $3)
        WHERE id = $4
        "#,
        info.duration_ms,
        info.track_no,
        info.disc_no,
        track_id
    )
    .execute(&mut *tx)
    .await?;

    // Album artist only if the album has none yet
    if let Some(album_artist) = info
        .album_artist
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        && let Some(album_id) = sqlx::query_scalar!(
            r#"
            SELECT t.album_id AS "album_id!" FROM tracks t
            WHERE t.id = $1 AND t.album_id IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM album_artists aa WHERE aa.album_id = t.album_id)
            "#,
            track_id
        )
        .fetch_optional(&mut *tx)
        .await?
    {
        let (artist_id, _) = Artist::find_or_create(album_artist, &mut tx).await?;
        sqlx::query!(
            "INSERT OR IGNORE INTO album_artists (album_id, artist_id) VALUES ($1, $2)",
            album_id,
            artist_id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    Job::Transcode { track_id }.enqueue(&ctx.pool).await?;
    Ok(format!(
        "probed {} for track {track_id}: {} {}kbps {}Hz, {}ms",
        asset.path,
        info.codec.as_deref().unwrap_or("?"),
        info.bitrate.map_or("?".into(), |b| (b / 1000).to_string()),
        info.sample_rate.map_or("?".into(), |r| r.to_string()),
        info.duration_ms.map_or("?".into(), |d| d.to_string()),
    ))
}

/// Makes the opus rendition for lossless originals
async fn transcode(ctx: &Ctx, track_id: i64, work_dir: &Path) -> Result<String> {
    let Some(original) = Track::original_asset(track_id, &ctx.pool).await? else {
        return Ok(format!("skipped, track {track_id} has no original"));
    };
    let kbps = ctx.config.transcode.opus_bitrate_kbps;
    let renditions = Track::renditions(track_id, &ctx.pool).await?;
    if renditions
        .iter()
        .any(|r| r.kind == track::OPUS && r.bitrate_kbps == Some(i64::from(kbps)))
    {
        return Ok(format!(
            "skipped, track {track_id} already has {kbps}kbps opus"
        ));
    }

    let input = work_dir.join("in");
    download(ctx, &original, &input).await?;
    let codec = match original.codec.clone() {
        Some(codec) => codec,
        None => match media::ffprobe(&input).await?.codec {
            Some(codec) => codec,
            None => bail!("can't tell the codec of asset {}", original.id),
        },
    };
    if !media::is_lossless(&codec) {
        return Ok(format!(
            "skipped, track {track_id} original is lossy {codec}"
        ));
    }

    let output = work_dir.join("out.m4a");
    media::encode_opus_mp4(&input, &output, kbps, work_dir).await?;

    let Some(backend) =
        StorageBackend::get_by_name(&original.storage_backend_name, &ctx.pool).await?
    else {
        bail!("no backend {}", original.storage_backend_name);
    };
    let data = Bytes::from(tokio::fs::read(&output).await?);
    let asset = Asset::store_new(&backend, "audio/mp4", data, &ctx.pool).await?;
    let bitrate = i64::from(kbps) * 1000;
    sqlx::query!(
        "UPDATE assets SET codec = 'opus', container = 'mp4', bitrate = $1 WHERE id = $2",
        bitrate,
        asset.id
    )
    .execute(&ctx.pool)
    .await?;

    let mut tx = ctx.pool.begin().await?;
    let track_exists = sqlx::query_scalar!("SELECT 1 FROM tracks WHERE id = $1", track_id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
    if track_exists {
        // Replace opus made at another bitrate
        sqlx::query!(
            "DELETE FROM assets WHERE id IN (SELECT asset_id FROM renditions WHERE track_id = $1 AND kind = 'opus')",
            track_id
        )
        .execute(&mut *tx)
        .await?;
        Track::add_rendition(
            track_id,
            asset.id,
            track::OPUS,
            Some(i64::from(kbps)),
            &mut tx,
        )
        .await?;
    } else {
        // Deleted while encoding
        sqlx::query!("DELETE FROM assets WHERE id = $1", asset.id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    if !track_exists {
        return Ok(format!(
            "discarded, track {track_id} was deleted while encoding"
        ));
    }
    Ok(format!(
        "encoded track {track_id} {codec} {} -> {kbps}kbps opus {} ({} bytes)",
        original.path,
        asset.path,
        asset.size.unwrap_or_default()
    ))
}

async fn download(ctx: &Ctx, asset: &Asset, dest: &Path) -> Result<()> {
    let reader = asset.operator(&ctx.pool).await?.reader(&asset.path).await?;
    let mut stream = reader.into_bytes_stream(..).await?;
    let mut file = tokio::fs::File::create(dest).await?;
    while let Some(chunk) = stream.try_next().await? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    Ok(())
}

async fn is_original(ctx: &Ctx, asset_id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        "SELECT 1 FROM renditions WHERE asset_id = $1 AND kind = $2",
        asset_id,
        ORIGINAL
    )
    .fetch_optional(&ctx.pool)
    .await?
    .is_some())
}

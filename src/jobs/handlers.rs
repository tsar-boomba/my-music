use std::path::Path;

use axum::body::Bytes;
use color_eyre::eyre::{Result, bail, eyre};
use futures::TryStreamExt;
use tokio::io::AsyncWriteExt;

use super::{
    Ctx, Job, cover, delete_blob_later,
    file_tags::{self, FileTags},
    local, media,
};
use crate::db::{
    Artist, Asset, StorageBackend, Track, artist,
    asset::{self, media_path},
    track::{self, ORIGINAL},
};

/// Returns what the job did, for the logs
pub async fn run(ctx: &Ctx, job: &Job, work_dir: &Path) -> Result<String> {
    match *job {
        Job::MigrateCopy { asset_id } => migrate_copy(ctx, asset_id, work_dir).await,
        Job::Probe { asset_id } => probe(ctx, asset_id, work_dir).await,
        Job::Transcode { track_id } => transcode(ctx, track_id, work_dir).await,
        Job::WriteTags { track_id } => write_tags(ctx, track_id, work_dir).await,
        Job::LeanCopy { asset_id } => lean_copy(ctx, asset_id, work_dir).await,
        Job::Loudness { track_id } => loudness(ctx, track_id, work_dir).await,
        Job::DeleteBlob {
            ref backend,
            ref path,
        } => delete_blob(ctx, backend, path).await,
        Job::CoverVariants { asset_id } => cover_variants(ctx, asset_id).await,
        Job::TrackCover { track_id } => track_cover(ctx, track_id, work_dir).await,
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
    if asset.path.is_empty() {
        return Ok("skipped, still being stored".into());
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

    let mut tx = crate::db::begin_write(&ctx.pool).await?;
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
        for (position, name) in artist::split_names(album_artist).iter().enumerate() {
            let (artist_id, _) = Artist::find_or_create(name, &mut tx).await?;
            let position = position as i64;
            sqlx::query!(
                "INSERT OR IGNORE INTO album_artists (album_id, artist_id, position) VALUES ($1, $2, $3)",
                album_id,
                artist_id,
                position
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;

    Job::Transcode { track_id }.enqueue(&ctx.pool).await?;
    Job::Loudness { track_id }.enqueue(&ctx.pool).await?;
    Ok(format!(
        "probed {} for track {track_id}: {} {}kbps {}Hz, {}ms",
        asset.path,
        info.codec.as_deref().unwrap_or("?"),
        info.bitrate.map_or("?".into(), |b| (b / 1000).to_string()),
        info.sample_rate.map_or("?".into(), |r| r.to_string()),
        info.duration_ms.map_or("?".into(), |d| d.to_string()),
    ))
}

/// Measures a track from the original while it's still on disk, else the
/// smaller opus copy, which is within a fraction of a dB
async fn loudness(ctx: &Ctx, track_id: i64, work_dir: &Path) -> Result<String> {
    let renditions = Track::renditions(track_id, &ctx.pool).await?;
    let mut assets = Vec::new();
    for r in &renditions {
        if let Some(asset) = Asset::get_by_id(r.asset_id, &ctx.pool).await? {
            let local = local::get(&ctx.config, &asset).await.is_some();
            assets.push((asset, &r.kind, local));
        }
    }
    let Some((asset, kind, _)) = assets
        .iter()
        .max_by_key(|(_, kind, local)| (*local, kind.as_str() == track::OPUS))
    else {
        return Ok(format!("skipped, track {track_id} has no files"));
    };
    let input = work_dir.join("in");
    download(ctx, asset, &input).await?;
    let measured = media::loudness(&input).await?;
    sqlx::query!(
        "UPDATE tracks SET loudness_lufs = $1, peak_dbfs = $2 WHERE id = $3",
        measured.lufs,
        measured.peak_dbfs,
        track_id
    )
    .execute(&ctx.pool)
    .await?;
    Ok(format!(
        "track {track_id} from its {kind}: {:.1} LUFS, peak {}",
        measured.lufs,
        measured
            .peak_dbfs
            .map_or("?".into(), |p| format!("{p:.1} dBFS"))
    ))
}

/// Makes the opus rendition for lossless originals
async fn transcode(ctx: &Ctx, track_id: i64, work_dir: &Path) -> Result<String> {
    let Some(original) = Track::original_asset(track_id, &ctx.pool).await? else {
        return Ok(format!("skipped, track {track_id} has no original"));
    };
    let kbps = crate::settings::get().transcode.opus_bitrate_kbps;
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
    media::encode_opus_mp4(&input, &output, kbps).await?;
    // The DB may have been edited since upload
    if let Some(tags) = load_file_tags(ctx, track_id).await? {
        write_file_tags(output.clone(), tags).await?;
    }

    let Some(backend) =
        StorageBackend::get_by_name(&original.storage_backend_name, &ctx.pool).await?
    else {
        bail!("no backend {}", original.storage_backend_name);
    };
    let data = Bytes::from(tokio::fs::read(&output).await?);
    let asset = Asset::store_new(&backend, "audio/mp4", data, &ctx.pool).await?;
    let bitrate = i64::from(kbps) * 1000;
    // Opus always decodes at 48kHz
    sqlx::query!(
        "UPDATE assets SET codec = 'opus', container = 'mp4', bitrate = $1, sample_rate = 48000 WHERE id = $2",
        bitrate,
        asset.id
    )
    .execute(&ctx.pool)
    .await?;

    let mut tx = crate::db::begin_write(&ctx.pool).await?;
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
    // From the file here rather than downloading it again
    let lean = match Asset::get_by_id(asset.id, &ctx.pool).await? {
        Some(stored) => make_lean(ctx, &stored, &output, work_dir).await,
        None => Ok("opus is gone".into()),
    };
    if let Err(err) = &lean {
        tracing::warn!("lean copy of track {track_id} opus failed, queueing it: {err:?}");
        Job::LeanCopy { asset_id: asset.id }
            .enqueue(&ctx.pool)
            .await?;
    }
    Ok(format!(
        "encoded track {track_id} {codec} {} -> {kbps}kbps opus {} ({} bytes)",
        original.path,
        asset.path,
        asset.size.unwrap_or_default()
    ))
}

/// Smaller than this isn't worth a second file
const LEAN_MIN_SAVING: u64 = 32 * 1024;

/// Copies a song without what's in front of its audio. The copy has no tags,
/// so it outlives tag edits, which only change the complete file
async fn lean_copy(ctx: &Ctx, asset_id: i64, work_dir: &Path) -> Result<String> {
    let Some(source) = Asset::get_by_id(asset_id, &ctx.pool).await? else {
        return Ok(format!("skipped, asset {asset_id} is gone"));
    };
    if !media::has_lean_copy(&source.mime_type) {
        return Ok(format!(
            "skipped, nothing to trim from {}",
            source.mime_type
        ));
    }
    if !source.path.starts_with("media/") {
        // Retried once migrate_copy has run
        bail!("asset {} isn't copied to media/ yet", source.id);
    }

    let input = work_dir.join("in");
    download(ctx, &source, &input).await?;
    make_lean(ctx, &source, &input, work_dir).await
}

/// `lean_copy` once the source is on disk
async fn make_lean(ctx: &Ctx, source: &Asset, input: &Path, work_dir: &Path) -> Result<String> {
    // Only lossy songs, a second lossless file is too big. Probing
    // usually runs alongside, so it may not be known yet
    let codec = match source.codec.clone() {
        Some(codec) => codec,
        None => media::ffprobe(input)
            .await?
            .codec
            .ok_or_else(|| eyre!("no codec in asset {}", source.id))?,
    };
    if media::is_lossless(&codec) {
        return Ok(format!("skipped, {codec} is lossless"));
    }
    let output = work_dir.join("lean");
    media::lean_copy(input, &output, &source.mime_type).await?;
    let before = tokio::fs::metadata(input).await?.len();
    let after = tokio::fs::metadata(&output).await?.len();

    let lean = if before.saturating_sub(after) < LEAN_MIN_SAVING {
        None
    } else {
        let Some(backend) =
            StorageBackend::get_by_name(&source.storage_backend_name, &ctx.pool).await?
        else {
            bail!("no backend {}", source.storage_backend_name);
        };
        let data = Bytes::from(tokio::fs::read(&output).await?);
        let lean = Asset::store_new(&backend, &source.mime_type, data, &ctx.pool).await?;
        sqlx::query!(
            r#"
            UPDATE assets SET (codec, container, bitrate, sample_rate, bit_depth, channels) =
                (SELECT codec, container, bitrate, sample_rate, bit_depth, channels FROM assets WHERE id = $2)
            WHERE id = $1
            "#,
            lean.id,
            source.id
        )
        .execute(&ctx.pool)
        .await?;
        Some(lean)
    };

    let lean_id = lean.as_ref().map(|l| l.id);
    let mut tx = crate::db::begin_write(&ctx.pool).await?;
    // Unless it went away, or got one meanwhile
    let linked = sqlx::query!(
        r#"
        INSERT INTO lean_copies (source_asset_id, asset_id)
        SELECT $1, $2 WHERE EXISTS (SELECT 1 FROM assets WHERE id = $1)
        ON CONFLICT DO NOTHING
        "#,
        source.id,
        lean_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if !linked && let Some(lean) = &lean {
        delete_blob_later(&lean.storage_backend_name, &lean.path, &mut *tx).await?;
        sqlx::query!("DELETE FROM assets WHERE id = $1", lean.id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    Ok(match (&lean, linked) {
        (_, false) => format!("discarded, {} is gone or has one", source.path),
        (None, _) => format!("{} has little in front of its audio", source.path),
        (Some(lean), _) => format!(
            "{} -> {}, {} KB smaller",
            source.path,
            lean.path,
            (before - after) / 1000
        ),
    })
}

/// Rewrites tags in each of the track's files, uploading changed ones as a new rev
async fn write_tags(ctx: &Ctx, track_id: i64, work_dir: &Path) -> Result<String> {
    let Some(tags) = load_file_tags(ctx, track_id).await? else {
        return Ok(format!("skipped, track {track_id} is gone"));
    };

    let mut written = Vec::new();
    for rendition in Track::renditions(track_id, &ctx.pool).await? {
        if rendition.kind == ORIGINAL && !crate::settings::get().write_tags_to_originals {
            continue;
        }
        let Some(asset) = Asset::get_by_id(rendition.asset_id, &ctx.pool).await? else {
            continue;
        };
        if !asset.path.starts_with("media/") {
            // Retried once migrate_copy has run
            bail!("asset {} isn't copied to media/ yet", asset.id);
        }

        let file = work_dir.join(format!("{}", asset.id));
        download(ctx, &asset, &file).await?;
        let before = media::sha256_file(&file).await?;
        if !write_file_tags(file.clone(), tags.clone()).await? {
            written.push(format!("{} unsupported", asset.path));
            continue;
        }
        if media::sha256_file(&file).await? == before {
            written.push(format!("{} unchanged", asset.path));
            continue;
        }

        let new_path = replace_data(ctx, &asset, &file).await?;
        // Its other jobs, like the transcode, read the new one
        if local::get(&ctx.config, &asset).await.is_some()
            && let Err(err) = local::keep(&ctx.config, asset.id, asset.rev + 1, &file).await
        {
            tracing::warn!("couldn't keep asset {} for its jobs: {err:?}", asset.id);
        }
        written.push(format!("{} -> {new_path}", asset.path));
    }

    Ok(format!("track {track_id}: {}", written.join(", ")))
}

/// Uploads as the next rev, swaps the row over, then deletes the old file later
async fn replace_data(ctx: &Ctx, asset: &Asset, file: &Path) -> Result<String> {
    let data = Bytes::from(tokio::fs::read(file).await?);
    let size = data.len() as i64;
    let rev = asset.rev + 1;
    let path = media_path(asset.id, rev, &asset.mime_type);
    let operator = asset.operator(&ctx.pool).await?;
    operator.write(&path, data).await?;

    let mut tx = crate::db::begin_write(&ctx.pool).await?;
    let swapped = sqlx::query!(
        "UPDATE assets SET rev = $1, path = $2, size = $3 WHERE id = $4 AND rev = $5",
        rev,
        path,
        size,
        asset.id,
        asset.rev
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if swapped == 0 {
        drop(tx);
        // Someone else's rev could live at this path
        let in_use = sqlx::query_scalar!("SELECT 1 FROM assets WHERE path = $1", path)
            .fetch_optional(&ctx.pool)
            .await?
            .is_some();
        if !in_use {
            operator.delete(&path).await.ok();
        }
        bail!("asset {} changed while writing tags", asset.id);
    }
    delete_blob_later(&asset.storage_backend_name, &asset.path, &mut *tx).await?;
    tx.commit().await?;
    Ok(path)
}

/// Albums without a cover take the first art found, other tracks keep theirs when it differs
async fn track_cover(ctx: &Ctx, track_id: i64, work_dir: &Path) -> Result<String> {
    let Some(track) = sqlx::query!(
        r#"
        SELECT t.cover_asset_id, t.album_id, cover.upload_sha256 AS "album_cover_sha?"
        FROM tracks t
        LEFT JOIN albums al ON al.id = t.album_id
        LEFT JOIN assets cover ON cover.id = al.cover_asset_id
        WHERE t.id = $1
        "#,
        track_id
    )
    .fetch_optional(&ctx.pool)
    .await?
    else {
        return Ok(format!("skipped, track {track_id} is gone"));
    };
    if track.cover_asset_id.is_some() {
        return Ok(format!("skipped, track {track_id} has a cover"));
    }
    let Some(original) = Track::original_asset(track_id, &ctx.pool).await? else {
        return Ok(format!("skipped, track {track_id} has no original"));
    };

    let input = work_dir.join("in");
    download(ctx, &original, &input).await?;
    let Some(data) = media::extract_cover(&input).await? else {
        return Ok(format!("track {track_id} has no art"));
    };
    if track.album_cover_sha.as_deref() == Some(asset::sha256_hex(&data).as_str()) {
        return Ok(format!("track {track_id} art is the album cover"));
    }

    let Some(backend) =
        StorageBackend::get_by_name(&original.storage_backend_name, &ctx.pool).await?
    else {
        bail!("no backend {}", original.storage_backend_name);
    };
    let cover = Asset::find_or_store_cover(&backend, Bytes::from(data), &ctx.pool).await?;

    if let Some(album_id) = track.album_id
        && track.album_cover_sha.is_none()
    {
        // Another track may have set one meanwhile
        let album_cover = sqlx::query_scalar!(
            "UPDATE albums SET cover_asset_id = COALESCE(cover_asset_id, $1) WHERE id = $2 RETURNING cover_asset_id",
            cover.id,
            album_id
        )
        .fetch_one(&ctx.pool)
        .await?;
        if album_cover == cover.id {
            return Ok(format!(
                "track {track_id} art is now album {album_id}'s cover"
            ));
        }
    }

    sqlx::query!(
        "UPDATE tracks SET cover_asset_id = $1 WHERE id = $2",
        cover.id,
        track_id
    )
    .execute(&ctx.pool)
    .await?;
    Ok(format!("track {track_id} has its own cover {}", cover.path))
}

/// Stores each size, or points it at the original when that's small enough
async fn cover_variants(ctx: &Ctx, asset_id: i64) -> Result<String> {
    let Some(asset) = Asset::get_by_id(asset_id, &ctx.pool).await? else {
        return Ok("skipped, asset is gone".into());
    };
    let existing = sqlx::query_scalar!(
        "SELECT max_px FROM asset_variants WHERE source_asset_id = $1",
        asset_id
    )
    .fetch_all(&ctx.pool)
    .await?;
    let sizes: Vec<u32> = cover::COVER_SIZES
        .into_iter()
        .filter(|px| !existing.contains(&i64::from(*px)))
        .collect();
    if sizes.is_empty() {
        return Ok(format!("skipped, asset {asset_id} has every size"));
    }

    let data = asset
        .operator(&ctx.pool)
        .await?
        .read(&asset.path)
        .await?
        .to_vec();
    let rendered = {
        let sizes = sizes.clone();
        tokio::task::spawn_blocking(move || cover::render(&data, &sizes)).await?
    };
    let rendered = match rendered {
        Ok(rendered) => rendered,
        Err(err) => {
            // Can't decode, every size serves the original
            tracing::warn!("can't decode cover {asset_id}: {err}");
            sizes.iter().map(|&px| (px, None)).collect()
        }
    };

    let Some(backend) = StorageBackend::get_by_name(&asset.storage_backend_name, &ctx.pool).await?
    else {
        bail!("no backend {}", asset.storage_backend_name);
    };
    let mut made = Vec::new();
    for (px, data) in rendered {
        let variant_id = match data {
            Some(data) => {
                let variant =
                    Asset::store_new(&backend, "image/jpeg", Bytes::from(data), &ctx.pool).await?;
                made.push(format!("{px}px {}", variant.path));
                variant.id
            }
            None => {
                made.push(format!("{px}px original"));
                asset_id
            }
        };
        let px = i64::from(px);
        sqlx::query!(
            "INSERT OR IGNORE INTO asset_variants (source_asset_id, max_px, asset_id) VALUES ($1, $2, $3)",
            asset_id,
            px,
            variant_id
        )
        .execute(&ctx.pool)
        .await?;
    }
    Ok(format!("cover {asset_id}: {}", made.join(", ")))
}

async fn delete_blob(ctx: &Ctx, backend: &str, path: &str) -> Result<String> {
    if !path.starts_with("media/") {
        bail!("refusing to delete {path}, it's outside media/");
    }
    // Still in use, e.g. a rev that got reverted
    let in_use = sqlx::query_scalar!(
        "SELECT 1 FROM assets WHERE storage_backend_name = $1 AND path = $2",
        backend,
        path
    )
    .fetch_optional(&ctx.pool)
    .await?
    .is_some();
    if in_use {
        return Ok(format!("kept {path}, still in use"));
    }

    let Some(operator) = StorageBackend::operator_by_name(backend, &ctx.pool).await? else {
        return Ok(format!("skipped {path}, backend {backend} is gone"));
    };
    operator.delete(path).await?;
    Ok(format!("deleted {path}"))
}

/// What the DB says the track's files should be tagged with
async fn load_file_tags(ctx: &Ctx, track_id: i64) -> Result<Option<FileTags>> {
    let Some((mut tags, cover_asset_id)) = db_file_tags(&ctx.pool, track_id).await? else {
        return Ok(None);
    };
    tags.cover = match cover_asset_id {
        Some(id) => match Asset::get_by_id(id, &ctx.pool).await? {
            Some(asset) => {
                let data = asset.operator(&ctx.pool).await?.read(&asset.path).await?;
                Some((data.to_vec(), asset.mime_type))
            }
            None => None,
        },
        None => None,
    };
    Ok(Some(tags))
}

/// The track's tags without the cover, and the cover's asset if it has one
pub async fn db_file_tags(
    pool: &sqlx::Pool<sqlx::Sqlite>,
    track_id: i64,
) -> Result<Option<(FileTags, Option<i64>)>> {
    let Some(track) = sqlx::query!(
        r#"
        SELECT t.title, t.track_no, t.disc_no, t.album_id, al.title AS "album?", al.year, COALESCE(t.cover_asset_id, al.cover_asset_id) AS cover_asset_id
        FROM tracks t LEFT JOIN albums al ON al.id = t.album_id
        WHERE t.id = $1
        "#,
        track_id
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };

    let artists = sqlx::query_scalar!(
        "SELECT a.name FROM track_artists ta JOIN artists a ON a.id = ta.artist_id WHERE ta.track_id = $1 ORDER BY ta.position",
        track_id
    )
    .fetch_all(pool)
    .await?;
    let album_artists = sqlx::query_scalar!(
        "SELECT a.name FROM album_artists aa JOIN artists a ON a.id = aa.artist_id WHERE aa.album_id = $1 ORDER BY aa.position",
        track.album_id
    )
    .fetch_all(pool)
    .await?;
    let user_tags = sqlx::query_scalar!(
        "SELECT g.name FROM track_tags tt JOIN tags g ON g.id = tt.tag_id WHERE tt.track_id = $1 ORDER BY g.name",
        track_id
    )
    .fetch_all(pool)
    .await?;

    let tags = FileTags {
        title: track.title,
        album: track.album,
        album_artists,
        artists,
        track_no: track.track_no.and_then(|n| u32::try_from(n).ok()),
        disc_no: track.disc_no.and_then(|n| u32::try_from(n).ok()),
        year: track.year.and_then(|y| u16::try_from(y).ok()),
        cover: None,
        user_tags,
    };
    Ok(Some((tags, track.cover_asset_id)))
}

/// lofty is blocking
pub async fn write_file_tags(file: std::path::PathBuf, tags: FileTags) -> Result<bool> {
    tokio::task::spawn_blocking(move || file_tags::write(&file, &tags)).await?
}

async fn download(ctx: &Ctx, asset: &Asset, dest: &Path) -> Result<()> {
    // Just uploaded, still on disk
    if let Some(local) = local::get(&ctx.config, asset).await {
        tokio::fs::copy(&local, dest).await?;
        return Ok(());
    }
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

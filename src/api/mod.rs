pub mod audio;
mod auth;
mod crud;
mod edit;
mod jobs;
mod listens;
mod playlists;
mod public;
mod ranged;
mod settings;
mod uploads;
mod users;
mod yt_dlp;

use std::{
    io,
    ops::{Bound, RangeBounds},
    sync::Arc,
    time::Duration,
};

use auth::{AUTH_COOKIE, authenticate};
use axum::{
    Json, Router,
    body::Body,
    extract,
    extract::DefaultBodyLimit,
    response::Response,
    routing::{delete, get, patch, post, put},
};
use axum_extra::extract::CookieJar;
use headers::HeaderMapExt;
use http::{
    HeaderMap, StatusCode,
    header::{ACCEPT_RANGES, CACHE_CONTROL, CONTENT_RANGE, CONTENT_TYPE, ETAG, LOCATION},
};
use serde::{Deserialize, Serialize};
use sqlx::{Pool, Sqlite};

use crate::{
    ApiError,
    config::Config,
    db::{Asset, Track, storage_reads, track::pick_rendition},
};

use uploads::DEFAULT_BACKEND;
pub use uploads::spawn_cleanup as spawn_upload_cleanup;

#[derive(Debug, Clone)]
pub struct State {
    config: Arc<Config>,
    sqlite: Pool<Sqlite>,
}

/// The web app's files, for the native app to keep a copy it starts from
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/WebBuild.ts")]
pub struct WebBuild {
    /// Paths from the root, as they're served. Compressed copies under their
    /// own name
    files: Vec<String>,
}

async fn web_build(
    extract::State(state): extract::State<State>,
) -> Result<Json<WebBuild>, ApiError> {
    let root = state.config.web_dir.clone();
    let files = tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if entry.file_type()?.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let Ok(rel) = path.strip_prefix(&root) else {
                    continue;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                files.push(rel.strip_suffix(".gz").unwrap_or(&rel).to_string());
            }
        }
        files.sort();
        files.dedup();
        std::io::Result::Ok(files)
    })
    .await
    .map_err(io::Error::other)??;
    Ok(Json(WebBuild { files }))
}

pub fn api_router(config: Arc<Config>, sqlite: Pool<Sqlite>) -> color_eyre::Result<Router> {
    let state = State { config, sqlite };
    let router = Router::new()
        .route("/login", post(auth::login))
        .route("/check-auth", get(auth::check_auth))
        .route("/web-build", get(web_build))
        .route("/now-playing", post(public::now_playing))
        .route("/me/public-listening", put(public::set_public))
        .route("/public/{username}/playing", get(public::playing))
        .route("/public/{username}/recent", get(public::recent))
        .route("/public/{username}/covers/{asset_id}", get(public::cover))
        .route("/library", get(crud::get_library))
        .route("/uploads", get(uploads::list).post(uploads::create))
        .route("/uploads/{id}", get(uploads::get).delete(uploads::delete))
        .route("/uploads/{id}/commit", post(uploads::commit))
        .route(
            "/uploads/{id}/files/{file_id}",
            // Streamed to disk, no need for a limit
            put(uploads::put_file).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/uploads/{id}/files/{file_id}/cover",
            get(uploads::get_cover),
        )
        .route(
            "/tracks/{id}",
            delete(crud::delete_track).patch(edit::patch_track),
        )
        .route("/tracks/{id}/stream", get(stream_track))
        .route(
            "/albums/{id}",
            patch(edit::patch_album).delete(edit::delete_album),
        )
        .route("/albums", post(edit::create_album))
        .route("/albums/{id}/find-cover", post(edit::find_album_cover))
        .route(
            "/albums/{id}/cover",
            put(edit::upload_album_cover).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        // POST so a cross-site link can't trigger it
        .route(
            "/albums/populate-covers",
            post(audio::try_populate_album_covers),
        )
        .route("/tags", post(edit::create_tag))
        .route(
            "/tags/{id}",
            patch(edit::patch_tag).delete(edit::delete_tag),
        )
        .route("/assets", get(crud::get_assets))
        .route("/assets/{id}", get(get_asset))
        .route("/settings", get(settings::get).put(settings::put))
        .route("/yt-dlp", get(yt_dlp::status))
        .route("/yt-dlp/update", post(yt_dlp::update))
        .route(
            "/yt-dlp/cookies",
            put(yt_dlp::set_cookies).delete(yt_dlp::remove_cookies),
        )
        .route("/jobs", get(jobs::status))
        .route("/storage-reads", get(storage_reads))
        .route("/jobs/backfill", post(jobs::backfill))
        .route("/jobs/run-held", post(jobs::run_held))
        .route("/jobs/retry-failed", post(jobs::retry_failed))
        .route("/jobs/{id}/retry", post(jobs::retry))
        .route("/playlists", get(playlists::list).post(playlists::create))
        .route(
            "/playlists/{id}",
            patch(playlists::patch).delete(playlists::delete),
        )
        .route("/playlists/{id}/tracks", post(playlists::add_tracks))
        .route("/plays", post(playlists::record_play))
        .route("/listens", post(listens::record))
        .route("/listens/stats", get(listens::stats))
        .route("/plays/recent", get(playlists::recent_plays))
        .route("/users", get(users::list).post(users::create))
        .route(
            "/users/{username}",
            patch(users::update).delete(users::delete),
        )
        .route("/users/{username}/sign-out", post(users::sign_out))
        .route_layer(axum::middleware::from_fn(storage_reads::tag_request))
        .with_state(state);

    Ok(router)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamQuery {
    #[serde(default)]
    prefer: Option<String>,
}

async fn stream_track(
    extract::State(state): extract::State<State>,
    extract::Path(track_id): extract::Path<i64>,
    extract::Query(query): extract::Query<StreamQuery>,
    headers: HeaderMap,
    cookies: CookieJar,
) -> Result<Response, ApiError> {
    let _user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;

    let renditions = Track::renditions(track_id, &state.sqlite).await?;
    let prefer_original = query.prefer.as_deref() == Some("original");
    let rendition = pick_rendition(&renditions, prefer_original).ok_or(ApiError::NotFound)?;
    // The same audio without the tags and art in front, so it starts sooner
    let asset_id = sqlx::query_scalar!(
        r#"SELECT asset_id AS "asset_id!" FROM lean_copies WHERE source_asset_id = $1 AND asset_id IS NOT NULL"#,
        rendition.asset_id
    )
    .fetch_optional(&state.sqlite)
    .await
    .map_err(|e| crate::db::Error::Select("lean_copies", e))?
    .unwrap_or(rendition.asset_id);
    let asset = Asset::get_by_id(asset_id, &state.sqlite)
        .await?
        .ok_or(ApiError::NotFound)?;

    serve_asset(&state, asset, &headers).await
}

#[derive(Debug, Deserialize)]
struct AssetQuery {
    /// Max pixels per side, for images with resized copies
    size: Option<i64>,
}

async fn get_asset(
    extract::State(state): extract::State<State>,
    extract::Path(asset_id): extract::Path<i64>,
    extract::Query(query): extract::Query<AssetQuery>,
    headers: HeaderMap,
    cookies: CookieJar,
) -> Result<Response, ApiError> {
    let _user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let asset = sized_asset(&state, asset_id, query.size)
        .await?
        .ok_or(ApiError::NotFound)?;
    serve_asset(&state, asset, &headers).await
}

/// The smallest copy that's at least `size`, else the original
async fn sized_asset(
    state: &State,
    asset_id: i64,
    size: Option<i64>,
) -> Result<Option<Asset>, ApiError> {
    let asset_id = match size {
        Some(size) => sqlx::query_scalar!(
            "SELECT asset_id FROM asset_variants WHERE source_asset_id = $1 AND max_px >= $2 ORDER BY max_px LIMIT 1",
            asset_id,
            size
        )
        .fetch_optional(&state.sqlite)
        .await
        .map_err(|e| crate::db::Error::Select("asset_variants", e))?
        .unwrap_or(asset_id),
        None => asset_id,
    };
    Ok(Asset::get_by_id(asset_id, &state.sqlite).await?)
}

/// Redirects to a presigned url if the backend has them, otherwise serves the bytes
async fn serve_asset(
    state: &State,
    asset: Asset,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(uri) = asset.presigned_url(&state.sqlite).await? {
        count_redirect(&asset, headers);
        return Ok(Response::builder()
            .status(StatusCode::FOUND)
            .header(LOCATION, uri.to_string())
            .header(CACHE_CONTROL, "private, max-age=86400")
            .body(Body::empty())
            .unwrap());
    }

    let operator = asset.operator(&state.sqlite).await?;
    let meta = operator.stat(&asset.path).await?;
    let mut status = StatusCode::OK;
    let range = match headers
        .typed_get::<headers::Range>()
        .and_then(|range| range.satisfiable_ranges(meta.content_length()).next())
        // An end past the file means up to its end
        .map(|(start, end)| match end {
            Bound::Included(end) if end >= meta.content_length() => (start, Bound::Unbounded),
            end => (start, end),
        }) {
        Some(range) => {
            status = StatusCode::PARTIAL_CONTENT;
            range
        }
        None => (Bound::Included(0), Bound::Unbounded),
    };

    let reader = match operator.reader(&asset.path).await {
        Ok(reader) => reader,
        Err(err) => match err.kind() {
            opendal::ErrorKind::NotFound => return Err(ApiError::NotFound),
            _ => return Err(err.into()),
        },
    };

    // Read as the response goes out, after the handler's done
    let body = Body::from_stream(storage_reads::tag_stream(
        reader.into_bytes_stream(range).await?,
    ));
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, &asset.mime_type)
        // So clients can go on with a file they have part of
        .header(ETAG, format!("\"{}-{}\"", asset.id, asset.rev))
        .header(ACCEPT_RANGES, "bytes");

    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            CONTENT_RANGE,
            format_content_range_header(range, meta.content_length()),
        )
    }

    let mut res = builder.body(body).unwrap();
    res.headers_mut().typed_insert(
        headers::CacheControl::new()
            .with_immutable()
            .with_private()
            .with_max_age(Duration::from_secs(7 * 24 * 60 * 60)),
    );

    Ok(res)
}

/// What a client sent to storage asks for: the range, else the whole file
fn count_redirect(asset: &Asset, headers: &HeaderMap) {
    let size = asset.size.unwrap_or_default().max(0) as u64;
    let bytes = headers
        .typed_get::<headers::Range>()
        .and_then(|range| range.satisfiable_ranges(size).next())
        .map(|(start, end)| {
            let start = match start {
                Bound::Included(s) => s,
                Bound::Excluded(s) => s + 1,
                Bound::Unbounded => 0,
            };
            let end = match end {
                Bound::Included(e) => (e + 1).min(size),
                Bound::Excluded(e) => e.min(size),
                Bound::Unbounded => size,
            };
            end.saturating_sub(start)
        })
        .unwrap_or(size);
    let what = match asset.mime_type.split('/').next() {
        Some("audio") => "song",
        Some("image") => "cover",
        _ => "other",
    };
    storage_reads::redirected(what, bytes as i64);
}

#[derive(Debug, Deserialize)]
struct StorageReadsQuery {
    days: Option<i64>,
}

async fn storage_reads(
    extract::State(state): extract::State<State>,
    extract::Query(query): extract::Query<StorageReadsQuery>,
    cookies: CookieJar,
) -> Result<Json<Vec<storage_reads::StorageReads>>, ApiError> {
    auth::authenticate_admin(&state, &cookies).await?;
    let days = query.days.unwrap_or(30).clamp(1, 366);
    let rows = storage_reads::recent(&state.sqlite, days)
        .await
        .map_err(|e| crate::db::Error::Select("storage_reads", e))?;
    Ok(Json(rows))
}

fn format_content_range_header(bounds: impl RangeBounds<u64>, size: u64) -> String {
    match (bounds.start_bound(), bounds.end_bound()) {
        (Bound::Included(start), Bound::Included(end)) => format!("bytes {start}-{end}/{size}"),
        (Bound::Included(start), Bound::Excluded(end)) => {
            format!("bytes {start}-{}/{size}", *end - 1)
        }
        (Bound::Included(start), Bound::Unbounded) => format!("bytes {start}-{}/{size}", size - 1),
        _ => unreachable!("invalid range for content-range header"),
    }
}

use std::{
    hash::{Hash, Hasher},
    io::{self, Write},
    sync::Arc,
};

use axum::{
    Json,
    body::Bytes,
    extract,
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{
        ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, ETAG, IF_NONE_MATCH, VARY,
    },
};
use rustc_hash::FxHasher;
use serde::Deserialize;
use sqlx::{Pool, Sqlite};
use tokio::sync::{Mutex, OnceCell};

use crate::{
    ApiError,
    db::{Asset, Library, Track, User},
};

use super::{
    State,
    auth::{AUTH_COOKIE, authenticate},
};

pub async fn get_library(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let _user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let cached = cached_library(&state.sqlite).await?;
    let headers_out = [
        (ETAG, cached.etag.clone()),
        (CACHE_CONTROL, HeaderValue::from_static("private, no-cache")),
        (VARY, HeaderValue::from_static("accept-encoding")),
    ];

    if headers
        .get(IF_NONE_MATCH)
        .is_some_and(|v| v.as_bytes() == cached.etag.as_bytes())
    {
        return Ok((StatusCode::NOT_MODIFIED, headers_out).into_response());
    }

    let json = [(CONTENT_TYPE, HeaderValue::from_static("application/json"))];
    let (encoding, body) = if accepts(&headers, "zstd") {
        ("zstd", compressed(&cached.zstd, &cached.body, zstd).await?)
    } else if accepts(&headers, "br") {
        ("br", compressed(&cached.br, &cached.body, brotli).await?)
    } else if accepts(&headers, "gzip") {
        ("gzip", compressed(&cached.gzip, &cached.body, gzip).await?)
    } else {
        return Ok((headers_out, json, cached.body.clone()).into_response());
    };
    Ok((
        headers_out,
        json,
        [(CONTENT_ENCODING, HeaderValue::from_static(encoding))],
        body,
    )
        .into_response())
}

/// The last library sent and its compressed copies, good until the library changes
struct CachedLibrary {
    version: i64,
    etag: HeaderValue,
    body: Bytes,
    gzip: OnceCell<Bytes>,
    br: OnceCell<Bytes>,
    zstd: OnceCell<Bytes>,
}

/// Compressed on first use, on a blocking thread, then reused
async fn compressed(
    cell: &OnceCell<Bytes>,
    body: &Bytes,
    compress: fn(&[u8]) -> io::Result<Vec<u8>>,
) -> Result<Bytes, ApiError> {
    let body = body.clone();
    cell.get_or_try_init(|| async move {
        let out = tokio::task::spawn_blocking(move || compress(&body))
            .await
            .map_err(io::Error::other)??;
        Ok::<_, ApiError>(Bytes::from(out))
    })
    .await
    .cloned()
}

fn gzip(body: &[u8]) -> io::Result<Vec<u8>> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    enc.write_all(body)?;
    enc.finish()
}

fn brotli(mut body: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let params = brotli::enc::BrotliEncoderParams {
        quality: 5,
        ..Default::default()
    };
    brotli::BrotliCompress(&mut body, &mut out, &params)?;
    Ok(out)
}

/// The smallest copy, 40 ms for a 150 KB library but once per change
fn zstd(body: &[u8]) -> io::Result<Vec<u8>> {
    zstd::bulk::compress(body, 19)
}

static LIBRARY_CACHE: Mutex<Option<Arc<CachedLibrary>>> = Mutex::const_new(None);

/// Builds the library only when a trigger bumped its version since the last one
async fn cached_library(sqlite: &Pool<Sqlite>) -> Result<Arc<CachedLibrary>, ApiError> {
    // Held while building, so requests at once build it once
    let mut cache = LIBRARY_CACHE.lock().await;
    // Read first: a change during the build bumps it again, so the next request rebuilds
    let version = sqlx::query_scalar!("SELECT version FROM library_version")
        .fetch_one(sqlite)
        .await
        .map_err(|e| crate::db::Error::Select("library_version", e))?;
    if let Some(cached) = &*cache
        && cached.version == version
    {
        return Ok(cached.clone());
    }

    let body = serde_json::to_vec(&Library::load(sqlite).await?)?;
    let mut hasher = FxHasher::default();
    body.hash(&mut hasher);
    let cached = Arc::new(CachedLibrary {
        version,
        etag: HeaderValue::from_str(&format!("\"{:016x}\"", hasher.finish())).unwrap(),
        body: Bytes::from(body),
        gzip: OnceCell::new(),
        br: OnceCell::new(),
        zstd: OnceCell::new(),
    });
    *cache = Some(cached.clone());
    Ok(cached)
}

/// Browsers only offer br over https
fn accepts(headers: &HeaderMap, encoding: &str) -> bool {
    headers
        .get_all(ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|item| {
            let mut parts = item.split(';').map(str::trim);
            parts
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(encoding))
                && !parts.any(|p| {
                    p.strip_prefix("q=")
                        .and_then(|q| q.parse::<f32>().ok())
                        .is_some_and(|q| q == 0.0)
                })
        })
}

pub async fn get_assets(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<Asset>>, ApiError> {
    // Storage paths, only the admin's sources page needs them
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }
    Ok(Json(Asset::get_all(&state.sqlite).await?))
}

pub async fn delete_track(
    extract::Path(track_id): extract::Path<i64>,
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }

    Track::delete_w_assets(track_id, &state.sqlite).await?;
    Ok(())
}

pub async fn get_users(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<User>>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }

    Ok(Json(User::get_all(&state.sqlite).await?))
}

#[derive(Debug, Deserialize)]
pub struct NewUser {
    username: String,
    password: String,
    #[serde(default)]
    admin: bool,
}

pub async fn create_user(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(new_user): Json<NewUser>,
) -> Result<(), ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }

    User::insert_new(
        &new_user.username,
        &new_user.password,
        new_user.admin,
        &state.sqlite,
    )
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn with(accept: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_str(accept).unwrap());
        headers
    }

    #[test]
    fn accepts_encodings() {
        let headers = with("gzip, deflate, br;q=1.0, zstd");
        assert!(accepts(&headers, "br"));
        assert!(accepts(&headers, "gzip"));
        assert!(!accepts(&with("gzip, br;q=0"), "br"));
        assert!(!accepts(&with("identity"), "gzip"));
        assert!(!accepts(&HeaderMap::new(), "gzip"));
    }

    #[test]
    fn compressed_copies_round_trip() {
        let body = br#"{"tracks":[1,2,3],"albums":[]}"#.repeat(100);
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&gzip(&body).unwrap()[..])
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!(out, body);
        out.clear();
        brotli::BrotliDecompress(&mut &brotli(&body).unwrap()[..], &mut out).unwrap();
        assert_eq!(out, body);
        let out = zstd::bulk::decompress(&zstd(&body).unwrap(), body.len()).unwrap();
        assert_eq!(out, body);
    }
}

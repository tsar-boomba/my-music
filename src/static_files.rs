use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use axum::body::Bytes;
use axum_extra::extract::cookie::Cookie;
use http::{
    HeaderValue, Response, StatusCode,
    header::{CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, SET_COOKIE},
};
use http_body::Frame;
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use tokio::{
    fs::{OpenOptions, canonicalize},
    io::BufReader,
};
use tokio_stream::StreamExt;
use tokio_util::io::ReaderStream;

use crate::config::Config;

pub async fn handle_static(
    config: &Config,
    path: &str,
) -> Result<Response<BoxBody<Bytes, io::Error>>, crate::ApiError> {
    let root_path = &config.web_dir;
    let raw_file_path = root_path.join(path.trim_start_matches('/'));
    let raw_file_path = if raw_file_path.extension().is_none() {
        // Convenience for serving SPA sites, remap non-resource paths to serve index.html
        let new_file_path = root_path.join("index.html");
        tracing::debug!(
            "Remapped `{}` to `{}`",
            raw_file_path.display(),
            new_file_path.display()
        );
        new_file_path
    } else {
        raw_file_path
    };

    let gzip_path = canonicalize(add_extension(&raw_file_path, "gz")).await.ok();
    let have_gz_version = gzip_path.is_some();
    let file_path = match canonicalize(&raw_file_path).await {
        Ok(file_path) => file_path,
        Err(err) => match err.kind() {
            ErrorKind::NotFound if have_gz_version => gzip_path.clone().unwrap(),
            ErrorKind::NotFound => return Ok(not_found(path)),
            _ => return Err(err.into()),
        },
    };

    if !file_path.starts_with(root_path.as_ref()) {
        // Someone is trying to access files outside of the root directory
        tracing::warn!("Malicious request path: {}", path);
        return Ok(not_found(path));
    }

    let mut final_path = &file_path;
    let is_gz_ext = file_path.ends_with("gz");
    let is_gzip = have_gz_version || is_gz_ext;

    if have_gz_version && !is_gz_ext {
        // We have a compressed version available, use that instead
        tracing::debug!("Using gzip version for {}", file_path.display());
        final_path = gzip_path.as_ref().unwrap();
    }

    let file = match OpenOptions::new().read(true).open(final_path).await {
        Ok(file) => file,
        Err(err) => match err.kind() {
            ErrorKind::NotFound => return Ok(not_found(path)),
            _ => return Err(err.into()),
        },
    };

    let stream = ReaderStream::with_capacity(BufReader::new(file), 128 * 1024)
        .map(|read_res| read_res.map(Frame::data));
    // Use original path without gz for mime type
    let mime = mime_guess::from_path(&raw_file_path).first_or_octet_stream();

    let cookie = Cookie::build(("domain", config.domain.to_string()))
        .domain(config.domain.host().unwrap_or_default())
        .path("/")
        .http_only(false)
        .secure(false)
        .build();

    // Vite's bundles have a hash in the name so never change, the rest is checked each time
    let hashed = path.starts_with("/assets/") && Path::new(path).extension().is_some();
    let cache_control = if hashed {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    let mut response = Response::builder()
        .header(CONTENT_TYPE, mime.essence_str())
        .header(CACHE_CONTROL, cache_control)
        .body(StreamBody::new(stream).boxed())
        .expect("values provided to the builder should be valid");

    // Pages set it, bundles anyone may cache shouldn't carry it
    if !hashed {
        response.headers_mut().insert(
            SET_COOKIE,
            HeaderValue::from_str(&cookie.encoded().to_string())
                .expect("cookie should be a valid header"),
        );
    }

    if is_gzip {
        response
            .headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }

    Ok(response)
}

fn not_found<E>(path: &str) -> Response<BoxBody<Bytes, E>> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(CONTENT_TYPE, "text/plain")
        .body(
            Full::new(Bytes::from(format!("Not found: {path}")))
                .map_err(|_| unreachable!("Creating not found body cannot fail."))
                .boxed(),
        )
        .unwrap()
}

fn add_extension(path: &Path, extension: impl AsRef<std::path::Path>) -> PathBuf {
    match path.extension() {
        Some(ext) => {
            let mut ext = ext.to_os_string();
            ext.push(".");
            ext.push(extension.as_ref());
            path.with_extension(ext)
        }
        None => path.with_extension(extension.as_ref()),
    }
}

use std::hash::{Hash, Hasher};

use axum::{
    Json, extract,
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH},
};
use rustc_hash::FxHasher;
use serde::Deserialize;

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
    let body = serde_json::to_vec(&Library::load(&state.sqlite).await?)?;

    let mut hasher = FxHasher::default();
    body.hash(&mut hasher);
    let etag = format!("\"{:016x}\"", hasher.finish());
    let headers_out = [
        (ETAG, HeaderValue::from_str(&etag).unwrap()),
        (CACHE_CONTROL, HeaderValue::from_static("private, no-cache")),
    ];

    if headers
        .get(IF_NONE_MATCH)
        .is_some_and(|v| v.as_bytes() == etag.as_bytes())
    {
        return Ok((StatusCode::NOT_MODIFIED, headers_out).into_response());
    }

    Ok((
        headers_out,
        [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
        body,
    )
        .into_response())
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

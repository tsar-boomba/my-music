//! Admins managing who can sign in

use axum::{
    Json, extract,
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use http::header::SET_COOKIE;
use serde::{Deserialize, Serialize};

use crate::{
    ApiError,
    db::{self, User},
};

use super::{
    State,
    auth::{authenticate_admin, sign_in},
};

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/UserSummary.ts")]
#[serde(rename_all = "camelCase")]
pub struct UserSummary {
    username: String,
    admin: bool,
    /// Times are unix seconds
    created_at: i64,
    last_login_at: Option<i64>,
    last_seen_at: Option<i64>,
    last_listen_at: Option<i64>,
    listened_seconds: i64,
    songs: i64,
    playlists: i64,
    /// From the server's config, it's made again on restart
    config: bool,
}

pub async fn list(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<UserSummary>>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let rows = sqlx::query!(
        r#"
        SELECT u.username, u.admin, CAST(strftime('%s', u.created_at) AS INTEGER) AS "created_at!: i64",
            u.last_login_at, u.last_seen_at,
            (SELECT MAX(started_at + heard) FROM listens l WHERE l.listener_id = li.id) AS "last_listen_at: i64",
            (SELECT COALESCE(SUM(heard), 0) FROM listens l WHERE l.listener_id = li.id) AS "listened_seconds!: i64",
            (SELECT COUNT(DISTINCT track_id) FROM listens l WHERE l.listener_id = li.id) AS "songs!: i64",
            (SELECT COUNT(*) FROM playlists p WHERE p.username = u.username) AS "playlists!: i64"
        FROM users u LEFT JOIN listeners li ON li.username = u.username
        ORDER BY u.username
        "#
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("users", e))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| UserSummary {
                config: *r.username == *state.config.init_username,
                username: r.username,
                admin: r.admin,
                created_at: r.created_at,
                last_login_at: r.last_login_at,
                last_seen_at: r.last_seen_at,
                last_listen_at: r.last_listen_at,
                listened_seconds: r.listened_seconds,
                songs: r.songs,
                playlists: r.playlists,
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
pub struct NewUser {
    username: String,
    password: String,
    #[serde(default)]
    admin: bool,
}

pub async fn create(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(new_user): Json<NewUser>,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let username = new_user.username.trim();
    if username.is_empty() || new_user.password.is_empty() {
        return Err(ApiError::BadRequest(
            "a username and password are needed".into(),
        ));
    }
    if User::get_by_username(username, &state.sqlite)
        .await?
        .is_some()
    {
        return Err(ApiError::BadRequest(format!("{username} is taken")));
    }
    User::insert_new(username, &new_user.password, new_user.admin, &state.sqlite).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct Change {
    admin: Option<bool>,
    /// Signs them out everywhere
    password: Option<String>,
}

pub async fn update(
    extract::State(state): extract::State<State>,
    extract::Path(username): extract::Path<String>,
    cookies: CookieJar,
    Json(change): Json<Change>,
) -> Result<Response, ApiError> {
    let me = authenticate_admin(&state, &cookies).await?;
    let user = User::get_by_username(&username, &state.sqlite)
        .await?
        .ok_or(ApiError::NotFound)?;
    let mine = user.username == me.username;
    // So there's always an admin
    if change.admin == Some(false) && mine {
        return Err(ApiError::BadRequest(
            "you can't take away your own admin".into(),
        ));
    }
    if change.password.as_deref() == Some("") {
        return Err(ApiError::BadRequest("the password can't be empty".into()));
    }

    if let Some(admin) = change.admin {
        sqlx::query!(
            "UPDATE users SET admin = ?1 WHERE username = ?2",
            admin,
            username
        )
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Update("users", e))?;
    }
    let Some(password) = change.password else {
        return Ok(().into_response());
    };
    let hashed = User::hash_password(&password).await;
    let now = jiff::Timestamp::now().as_millisecond();
    sqlx::query!(
        "UPDATE users SET hashed_pass = ?1, signed_out_at = ?2 WHERE username = ?3",
        hashed,
        now,
        username
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Update("users", e))?;
    // Stay signed in here
    Ok(if mine {
        [(
            SET_COOKIE,
            sign_in(&state.config, &me).encoded().to_string(),
        )]
        .into_response()
    } else {
        ().into_response()
    })
}

pub async fn sign_out(
    extract::State(state): extract::State<State>,
    extract::Path(username): extract::Path<String>,
    cookies: CookieJar,
) -> Result<Response, ApiError> {
    let me = authenticate_admin(&state, &cookies).await?;
    let now = jiff::Timestamp::now().as_millisecond();
    let done = sqlx::query!(
        "UPDATE users SET signed_out_at = ?1 WHERE username = ?2",
        now,
        username
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Update("users", e))?;
    if done.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    // Everywhere else
    Ok(if username == me.username {
        [(
            SET_COOKIE,
            sign_in(&state.config, &me).encoded().to_string(),
        )]
        .into_response()
    } else {
        ().into_response()
    })
}

/// Their playlists, plays and listening go with them
pub async fn delete(
    extract::State(state): extract::State<State>,
    extract::Path(username): extract::Path<String>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    let me = authenticate_admin(&state, &cookies).await?;
    if username == me.username {
        return Err(ApiError::BadRequest("you can't delete yourself".into()));
    }
    if *username == *state.config.init_username {
        return Err(ApiError::BadRequest(
            "this user is in the server's config, it'd be made again on restart".into(),
        ));
    }
    let done = sqlx::query!("DELETE FROM users WHERE username = ?1", username)
        .execute(&state.sqlite)
        .await
        .map_err(|e| db::Error::Delete("users", e))?;
    if done.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

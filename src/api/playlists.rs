//! Each user's own playlists and play history

use axum::{Json, extract};
use axum_extra::extract::CookieJar;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::{ApiError, db};

use super::{
    State,
    auth::{AUTH_COOKIE, authenticate},
};

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Playlist.ts")]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    /// In order, may repeat
    pub track_ids: Vec<i64>,
    /// Has its own radio station
    pub radio: bool,
    pub radio_shuffle: bool,
    /// Where its station is or would be, unset when the server has no radio
    pub radio_path: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/PlaylistInput.ts")]
#[serde(rename_all = "camelCase")]
pub struct PlaylistInput {
    #[ts(optional)]
    name: Option<String>,
    /// Replaces the tracks, unknown ids are dropped
    #[ts(optional)]
    track_ids: Option<Vec<i64>>,
    #[ts(optional)]
    radio: Option<bool>,
    #[ts(optional)]
    radio_shuffle: Option<bool>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/AddToPlaylist.ts")]
#[serde(rename_all = "camelCase")]
pub struct AddToPlaylist {
    track_ids: Vec<i64>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewPlay.ts")]
#[serde(rename_all = "camelCase")]
pub struct NewPlay {
    track_id: i64,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/RecentPlay.ts")]
#[serde(rename_all = "camelCase")]
pub struct RecentPlay {
    pub track_id: i64,
    pub played_at: String,
}

const RECENT_PLAYS: i64 = 30;

fn sql(table: &'static str) -> impl FnOnce(sqlx::Error) -> db::Error {
    move |e| db::Error::Select(table, e)
}

fn name(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ApiError::BadRequest("name can't be empty".into()));
    }
    Ok(value.to_string())
}

pub async fn list(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<Playlist>>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    Ok(Json(load(&user.username, None, &state).await?))
}

pub async fn create(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(input): Json<PlaylistInput>,
) -> Result<Json<Playlist>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let name = name(input.name.as_deref().unwrap_or_default())?;
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    let id = sqlx::query_scalar!(
        r#"INSERT INTO playlists (username, name) VALUES ($1, $2) RETURNING id AS "id!""#,
        user.username,
        name
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| db::Error::Insert("playlists", e))?;
    if let Some(track_ids) = input.track_ids {
        insert_tracks(id, 0, &track_ids, &mut tx).await?;
    }
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    get_one(&user.username, id, &state).await.map(Json)
}

pub async fn patch(
    extract::State(state): extract::State<State>,
    extract::Path(id): extract::Path<i64>,
    cookies: CookieJar,
    Json(input): Json<PlaylistInput>,
) -> Result<Json<Playlist>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    check_owner(&user.username, id, &mut tx).await?;

    if let Some(new_name) = input.name {
        let new_name = name(&new_name)?;
        sqlx::query!("UPDATE playlists SET name = $1 WHERE id = $2", new_name, id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Update("playlists", e))?;
    }
    if let Some(radio) = input.radio {
        sqlx::query!("UPDATE playlists SET radio = $1 WHERE id = $2", radio, id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Update("playlists", e))?;
    }
    if let Some(shuffle) = input.radio_shuffle {
        sqlx::query!(
            "UPDATE playlists SET radio_shuffle = $1 WHERE id = $2",
            shuffle,
            id
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Update("playlists", e))?;
    }
    if let Some(track_ids) = input.track_ids {
        sqlx::query!("DELETE FROM playlist_tracks WHERE playlist_id = $1", id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Delete("playlist_tracks", e))?;
        insert_tracks(id, 0, &track_ids, &mut tx).await?;
        touch(id, &mut tx).await?;
    }
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    get_one(&user.username, id, &state).await.map(Json)
}

/// Appends to the end
pub async fn add_tracks(
    extract::State(state): extract::State<State>,
    extract::Path(id): extract::Path<i64>,
    cookies: CookieJar,
    Json(input): Json<AddToPlaylist>,
) -> Result<Json<Playlist>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    check_owner(&user.username, id, &mut tx).await?;
    let next = sqlx::query_scalar!(
        r#"SELECT COALESCE(MAX(position) + 1, 0) AS "next!: i64" FROM playlist_tracks WHERE playlist_id = $1"#,
        id
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(sql("playlist_tracks"))?;
    insert_tracks(id, next, &input.track_ids, &mut tx).await?;
    touch(id, &mut tx).await?;
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("playlists", e))?;
    get_one(&user.username, id, &state).await.map(Json)
}

pub async fn delete(
    extract::State(state): extract::State<State>,
    extract::Path(id): extract::Path<i64>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let deleted = sqlx::query!(
        "DELETE FROM playlists WHERE id = $1 AND username = $2",
        id,
        user.username
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Delete("playlists", e))?
    .rows_affected();
    if deleted == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// The player calls this once a song has played for a while
pub async fn record_play(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(play): Json<NewPlay>,
) -> Result<(), ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let inserted = sqlx::query!(
        "INSERT INTO plays (username, track_id) SELECT $1, id FROM tracks WHERE id = $2",
        user.username,
        play.track_id
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Insert("plays", e))?
    .rows_affected();
    if inserted == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Latest play of each track, newest first
pub async fn recent_plays(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<RecentPlay>>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let plays = sqlx::query_as!(
        RecentPlay,
        r#"
        SELECT track_id AS "track_id!", MAX(played_at) AS "played_at!: String"
        FROM plays WHERE username = $1
        GROUP BY track_id
        ORDER BY 2 DESC
        LIMIT $2
        "#,
        user.username,
        RECENT_PLAYS
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(sql("plays"))?;
    Ok(Json(plays))
}

/// Positions follow the given order, from `start`
async fn insert_tracks(
    playlist_id: i64,
    start: i64,
    track_ids: &[i64],
    conn: &mut db::Conn,
) -> Result<(), ApiError> {
    let ids = serde_json::to_string(track_ids)?;
    sqlx::query!(
        r#"
        INSERT INTO playlist_tracks (playlist_id, position, track_id)
        SELECT $1, $2 + j.key, j.value FROM json_each($3) j
        WHERE j.value IN (SELECT id FROM tracks)
        "#,
        playlist_id,
        start,
        ids
    )
    .execute(&mut *conn)
    .await
    .map_err(|e| db::Error::Insert("playlist_tracks", e))?;
    Ok(())
}

async fn touch(id: i64, conn: &mut db::Conn) -> Result<(), ApiError> {
    sqlx::query!("UPDATE playlists SET name = name WHERE id = $1", id)
        .execute(&mut *conn)
        .await
        .map_err(|e| db::Error::Update("playlists", e))?;
    Ok(())
}

/// Someone else's playlist looks missing
async fn check_owner(username: &str, id: i64, conn: &mut db::Conn) -> Result<(), ApiError> {
    let owned = sqlx::query_scalar!(
        "SELECT id FROM playlists WHERE id = $1 AND username = $2",
        id,
        username
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(sql("playlists"))?;
    owned.map(|_| ()).ok_or(ApiError::NotFound)
}

async fn get_one(username: &str, id: i64, state: &State) -> Result<Playlist, ApiError> {
    load(username, Some(id), state)
        .await?
        .pop()
        .ok_or(ApiError::NotFound)
}

/// Newest changed first
async fn load(username: &str, id: Option<i64>, state: &State) -> Result<Vec<Playlist>, ApiError> {
    let rows = sqlx::query!(
        r#"
        SELECT id, name, radio, radio_shuffle, created_at AS "created_at!: String", updated_at AS "updated_at!: String"
        FROM playlists
        WHERE username = $1 AND ($2 IS NULL OR id = $2)
        ORDER BY updated_at DESC, id DESC
        "#,
        username,
        id
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(sql("playlists"))?;

    let mut tracks = FxHashMap::<i64, Vec<i64>>::default();
    for r in sqlx::query!(
        r#"
        SELECT pt.playlist_id, pt.track_id FROM playlist_tracks pt
        JOIN playlists p ON p.id = pt.playlist_id
        WHERE p.username = $1 AND ($2 IS NULL OR p.id = $2)
        ORDER BY pt.playlist_id, pt.position
        "#,
        username,
        id
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(sql("playlist_tracks"))?
    {
        tracks.entry(r.playlist_id).or_default().push(r.track_id);
    }

    Ok(rows
        .into_iter()
        .map(|r| Playlist {
            radio_path: crate::radio::playlist_path(&state.config, username, &r.name),
            track_ids: tracks.remove(&r.id).unwrap_or_default(),
            id: r.id,
            name: r.name,
            radio: r.radio,
            radio_shuffle: r.radio_shuffle,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
        .collect())
}

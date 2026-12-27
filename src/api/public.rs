//! What a user plays, for anyone, once they opt in. Shaped like the Spotify
//! now playing api a portfolio site reads, so it can point here instead

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, extract,
    http::{HeaderMap, HeaderValue},
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};

use crate::{ApiError, db};

use super::{
    State,
    auth::{AUTH_COOKIE, authenticate},
};

/// What a player last said it's playing
struct Now {
    track_id: i64,
    /// Seconds into the song when said
    position: f64,
    playing: bool,
    kind: &'static str,
    at: Instant,
}

/// Each opted in user's players, by the id each picked. A user can play on
/// several at once, one pausing doesn't hide another
static NOW: LazyLock<Mutex<HashMap<String, HashMap<String, Now>>>> =
    LazyLock::new(Default::default);

/// Players not heard from in this long are forgotten
const FORGET: Duration = Duration::from_secs(12 * 60 * 60);

/// Sent by players as a song starts, pauses or seeks
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NowPlaying.ts")]
#[serde(rename_all = "camelCase")]
pub struct NowPlaying {
    /// Nothing when stopped
    #[ts(optional)]
    track_id: Option<i64>,
    #[serde(default)]
    position: f64,
    #[serde(default)]
    playing: bool,
    /// Picked by the player, the same while it runs
    #[ts(optional)]
    device: Option<String>,
    /// "Laptop", "Desktop", "Computer", "Phone", "Tablet" or "Browser"
    #[ts(optional)]
    kind: Option<String>,
}

/// Whether it's wanted, players stop telling users who don't share
pub async fn now_playing(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(now): Json<NowPlaying>,
) -> Result<Json<bool>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let mut all = NOW.lock().unwrap();
    if !user.public_listening {
        all.remove(&user.username);
        return Ok(Json(false));
    }
    let players = all.entry(user.username).or_default();
    players.retain(|_, now| now.at.elapsed() < FORGET);
    let device: String = now.device.unwrap_or_default().chars().take(64).collect();
    match now.track_id {
        Some(track_id) => {
            let kind = match now.kind.as_deref() {
                Some("Laptop") => "Laptop",
                Some("Desktop") => "Desktop",
                Some("Computer") => "Computer",
                Some("Phone") => "Phone",
                Some("Tablet") => "Tablet",
                Some("Browser") => "Browser",
                _ => "Unknown",
            };
            players.insert(
                device,
                Now {
                    track_id,
                    position: now.position.max(0.0),
                    playing: now.playing,
                    kind,
                    at: Instant::now(),
                },
            );
        }
        None => {
            players.remove(&device);
        }
    }
    Ok(Json(true))
}

/// Opts in or out
pub async fn set_public(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(public): Json<bool>,
) -> Result<(), ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    sqlx::query!(
        "UPDATE users SET public_listening = $1 WHERE username = $2",
        public,
        user.username
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Update("users", e))?;
    if !public {
        NOW.lock().unwrap().remove(&user.username);
    }
    Ok(())
}

// ---- For anyone

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Artist {
    name: String,
    url: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Track {
    name: String,
    artists: Vec<Artist>,
    image_url: Option<String>,
    url: Option<String>,
    /// Seconds
    duration: f64,
}

#[derive(Debug, Serialize)]
struct Device {
    id: Option<String>,
    is_active: bool,
    is_private_session: bool,
    is_restricted: bool,
    name: String,
    r#type: &'static str,
    volume_percent: Option<u8>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Playing {
    device: Device,
    context: Option<()>,
    repeat: &'static str,
    shuffled: bool,
    playing: Track,
    progress_secs: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecentlyPlayed {
    track: Track,
    context: Option<()>,
    played_at: String,
}

/// Users who haven't opted in look like no one
async fn sharing(state: &State, username: &str) -> Result<(), ApiError> {
    let public = sqlx::query_scalar!(
        "SELECT public_listening FROM users WHERE username = $1",
        username
    )
    .fetch_optional(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("users", e))?;
    match public {
        Some(true) => Ok(()),
        _ => Err(ApiError::NotFound),
    }
}

/// A song as the portfolio shows it. Artists link to their own link, else a
/// MusicBrainz search
async fn track(state: &State, username: &str, track_id: i64) -> Result<Option<Track>, ApiError> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT tracks.title, tracks.duration_ms,
            COALESCE(tracks.cover_asset_id, albums.cover_asset_id) AS cover
        FROM tracks LEFT JOIN albums ON albums.id = tracks.album_id
        WHERE tracks.id = $1
        "#,
        track_id
    )
    .fetch_optional(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("tracks", e))?
    else {
        return Ok(None);
    };
    let artists = sqlx::query!(
        r#"
        SELECT artists.name, artists.link
        FROM track_artists JOIN artists ON artists.id = track_artists.artist_id
        WHERE track_artists.track_id = $1
        ORDER BY track_artists.role != 'main', track_artists.position
        "#,
        track_id
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("track_artists", e))?
    .into_iter()
    .map(|a| Artist {
        url: Some(
            a.link
                .filter(|link| public_link(state, link))
                .unwrap_or_else(|| {
                    let mut url = reqwest::Url::parse("https://musicbrainz.org/search?type=artist")
                        .expect("a fixed url");
                    url.query_pairs_mut().append_pair("query", &a.name);
                    url.to_string()
                }),
        ),
        name: a.name,
    })
    .collect();
    Ok(Some(Track {
        name: row.title,
        artists,
        image_url: row.cover.and_then(|id| cover_url(state, username, id)),
        url: None,
        duration: row.duration_ms.unwrap_or_default() as f64 / 1000.0,
    }))
}

/// Only to pages anyone can open: a whole http(s) url, not one of this
/// server's, which need a login
fn public_link(state: &State, link: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(link) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url
            .host_str()
            .is_some_and(|host| Some(host) != state.config.domain.host())
}

fn cover_url(state: &State, username: &str, asset_id: i64) -> Option<String> {
    let mut url = reqwest::Url::parse(&state.config.domain.to_string()).ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().extend([
        "api",
        "public",
        username,
        "covers",
        &asset_id.to_string(),
    ]);
    url.set_query(Some("size=300"));
    Some(url.to_string())
}

/// What they're playing, or null when nothing is
pub async fn playing(
    extract::State(state): extract::State<State>,
    extract::Path(username): extract::Path<String>,
) -> Result<Response, ApiError> {
    sharing(&state, &username).await?;
    // Players playing, the one that started or seeked last first
    let mut playing: Vec<(i64, f64, &'static str, Instant)> = NOW
        .lock()
        .unwrap()
        .get(&username)
        .into_iter()
        .flat_map(|players| players.values())
        .filter(|now| now.playing)
        .map(|now| {
            let progress = now.position + now.at.elapsed().as_secs_f64();
            (now.track_id, progress, now.kind, now.at)
        })
        .collect();
    playing.sort_by_key(|(.., at)| std::cmp::Reverse(*at));
    let mut found = None;
    for (track_id, progress, kind, _) in playing {
        let Some(track) = track(&state, &username, track_id).await? else {
            continue;
        };
        // Its player went quiet past the song's end, like an app that was closed
        if track.duration > 0.0 && progress > track.duration + 30.0 {
            continue;
        }
        found = Some((track, progress, kind));
        break;
    }
    let Some((track, progress, kind)) = found else {
        return Ok(Json(None::<Playing>).into_response());
    };
    let progress_secs = if track.duration > 0.0 {
        progress.min(track.duration)
    } else {
        progress
    };
    Ok(Json(Some(Playing {
        device: Device {
            id: None,
            is_active: true,
            is_private_session: false,
            is_restricted: false,
            name: kind.into(),
            // Spotify's own kinds, the closest one
            r#type: match kind {
                "Laptop" | "Desktop" | "Computer" | "Browser" => "Computer",
                "Phone" => "Smartphone",
                "Tablet" => "Tablet",
                _ => "Unknown",
            },
            volume_percent: None,
        },
        context: None,
        repeat: "off",
        shuffled: false,
        playing: track,
        progress_secs,
    }))
    .into_response())
}

/// Most recent songs heard for a while, newest first
pub async fn recent(
    extract::State(state): extract::State<State>,
    extract::Path(username): extract::Path<String>,
) -> Result<Response, ApiError> {
    sharing(&state, &username).await?;
    // Spans, so a song paused and played on counts once
    let rows = sqlx::query!(
        r#"
        SELECT listens.track_id, listens.started_at + listens.heard AS "ended_at!: i64"
        FROM listens JOIN listeners ON listeners.id = listens.listener_id
        WHERE listeners.username = $1 AND listens.heard >= 30
        ORDER BY listens.started_at DESC
        LIMIT 100
        "#,
        username
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("listens", e))?;
    let mut recent = Vec::new();
    let mut last = None;
    for row in rows {
        if last == Some(row.track_id) {
            continue;
        }
        last = Some(row.track_id);
        let Some(track) = track(&state, &username, row.track_id).await? else {
            continue;
        };
        let played_at = jiff::Timestamp::from_second(row.ended_at)
            .map(|t| t.to_string())
            .unwrap_or_default();
        recent.push(RecentlyPlayed {
            track,
            context: None,
            played_at,
        });
        if recent.len() == 20 {
            break;
        }
    }
    Ok(Json(recent).into_response())
}

#[derive(Debug, Deserialize)]
pub struct CoverQuery {
    size: Option<i64>,
}

/// Covers of songs they've listened to, not the rest of the library
pub async fn cover(
    extract::State(state): extract::State<State>,
    extract::Path((username, asset_id)): extract::Path<(String, i64)>,
    extract::Query(query): extract::Query<CoverQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    sharing(&state, &username).await?;
    let heard = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM listens
            JOIN listeners ON listeners.id = listens.listener_id
            JOIN tracks ON tracks.id = listens.track_id
            LEFT JOIN albums ON albums.id = tracks.album_id
            WHERE listeners.username = $1
                AND (tracks.cover_asset_id = $2 OR albums.cover_asset_id = $2)
        ) AS "heard!: bool"
        "#,
        username,
        asset_id
    )
    .fetch_one(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("listens", e))?;
    let playing: Vec<i64> = NOW
        .lock()
        .unwrap()
        .get(&username)
        .into_iter()
        .flat_map(|players| players.values().map(|now| now.track_id))
        .collect();
    let mut now_playing = false;
    for track_id in playing {
        now_playing |= sqlx::query_scalar!(
            r#"
            SELECT EXISTS (
                SELECT 1 FROM tracks LEFT JOIN albums ON albums.id = tracks.album_id
                WHERE tracks.id = $1
                    AND (tracks.cover_asset_id = $2 OR albums.cover_asset_id = $2)
            ) AS "is!: bool"
            "#,
            track_id,
            asset_id
        )
        .fetch_one(&state.sqlite)
        .await
        .map_err(|e| db::Error::Select("tracks", e))?;
    }
    if !heard && !now_playing {
        return Err(ApiError::NotFound);
    }
    let (asset, made) = super::sized_asset(&state, asset_id, query.size).await?;
    let mut res = super::serve_asset(&state, asset, &headers).await?;
    // Anyone may keep it, it's public
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        if made {
            HeaderValue::from_static("public, max-age=86400")
        } else {
            super::NO_STORE
        },
    );
    Ok(res)
}

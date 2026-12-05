//! What each user listens to, as spans of songs heard straight through

use axum::{Json, extract};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};

use crate::{ApiError, db};

use super::{
    State,
    auth::{AUTH_COOKIE, authenticate},
};

/// Players resend a span as it grows, the longest one is kept
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewListen.ts")]
#[serde(rename_all = "camelCase")]
pub struct NewListen {
    track_id: i64,
    /// Unix seconds
    started_at: i64,
    /// Seconds into the song
    position: i64,
    /// Seconds heard
    heard: i64,
}

/// Most a batch holds, players send far fewer
const MAX_BATCH: usize = 1000;
/// Players hold spans they couldn't send, but not for longer than this
const MAX_AGE_SECS: i64 = 30 * 24 * 60 * 60;
/// Leeway for clocks that are a little off
const SKEW_SECS: i64 = 5 * 60;

impl NewListen {
    fn valid(&self, now: i64) -> bool {
        self.started_at > now - MAX_AGE_SECS
            && self.started_at < now + SKEW_SECS
            && self.position >= 0
            && self.heard >= 1
            // Can't have heard more than has passed
            && self.heard <= now - self.started_at + SKEW_SECS
    }
}

/// Spans that don't make sense, like ones from a clock far off, are dropped
/// rather than refused, so players don't resend them forever
pub async fn record(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(listens): Json<Vec<NewListen>>,
) -> Result<(), ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if listens.len() > MAX_BATCH {
        return Err(ApiError::BadRequest("too many listens at once".into()));
    }
    let now = jiff::Timestamp::now().as_second();
    let sql = |e| db::Error::Insert("listens", e);

    let mut tx = db::begin_write(&state.sqlite).await.map_err(sql)?;
    sqlx::query!(
        "INSERT INTO listeners (username) VALUES ($1) ON CONFLICT DO NOTHING",
        user.username
    )
    .execute(&mut *tx)
    .await
    .map_err(sql)?;
    let listener_id = sqlx::query_scalar!(
        "SELECT id FROM listeners WHERE username = $1",
        user.username
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(sql)?;

    for listen in listens.iter().filter(|l| l.valid(now)) {
        sqlx::query!(
            r#"
            INSERT INTO listens (listener_id, started_at, track_id, position, heard)
            SELECT $1, $2, $3, $4, $5 WHERE EXISTS (SELECT 1 FROM tracks WHERE id = $3)
            ON CONFLICT DO UPDATE SET heard = max(heard, excluded.heard)
            "#,
            listener_id,
            listen.started_at,
            listen.track_id,
            listen.position,
            listen.heard
        )
        .execute(&mut *tx)
        .await
        .map_err(sql)?;
    }
    tx.commit().await.map_err(sql)?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    /// Back this far, else all time
    days: Option<i64>,
    /// Someone else's, for admins
    user: Option<String>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/ListenStats.ts")]
#[serde(rename_all = "camelCase")]
pub struct ListenStats {
    /// Most listened first, songs since removed included
    tracks: Vec<TrackListening>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/TrackListening.ts")]
#[serde(rename_all = "camelCase")]
pub struct TrackListening {
    track_id: i64,
    seconds: i64,
}

/// Your own listening, per song
pub async fn stats(
    extract::State(state): extract::State<State>,
    extract::Query(query): extract::Query<StatsQuery>,
    cookies: CookieJar,
) -> Result<Json<ListenStats>, ApiError> {
    let mut user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if let Some(other) = query.user.filter(|u| *u != user.username) {
        if !user.admin {
            return Err(ApiError::Unauthorized);
        }
        user = db::User::get_by_username(&other, &state.sqlite)
            .await?
            .ok_or(ApiError::NotFound)?;
    }
    let since = query.days.map_or(0, |days| {
        jiff::Timestamp::now().as_second() - days * 24 * 60 * 60
    });
    let tracks = sqlx::query_as!(
        TrackListening,
        r#"
        SELECT track_id, SUM(heard) AS "seconds!: i64"
        FROM listens
        WHERE listener_id = (SELECT id FROM listeners WHERE username = $1) AND started_at >= $2
        GROUP BY track_id
        ORDER BY 2 DESC
        "#,
        user.username,
        since
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("listens", e))?;
    Ok(Json(ListenStats { tracks }))
}

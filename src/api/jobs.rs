use axum::{Json, extract};
use axum_extra::extract::CookieJar;
use serde::Serialize;

use crate::{
    ApiError, db,
    jobs::{
        self,
        held::{HeldJobs, held},
    },
};

use super::{State, auth::authenticate_admin};

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/JobsStatus.ts")]
#[serde(rename_all = "camelCase")]
pub struct JobsStatus {
    pub counts: Vec<JobCount>,
    /// Failed for good or retrying, newest first
    pub problems: Vec<JobProblem>,
    /// Would download a lot, so they wait to be run by hand
    pub held: Vec<HeldJobs>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/JobCount.ts")]
#[serde(rename_all = "camelCase")]
pub struct JobCount {
    pub kind: String,
    pub status: String,
    pub count: i64,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/JobProblem.ts")]
#[serde(rename_all = "camelCase")]
pub struct JobProblem {
    pub id: i64,
    pub kind: String,
    /// failed, or pending while it waits to retry
    pub status: String,
    /// The song or album it's for, else the file
    pub subject: Option<String>,
    pub attempts: i64,
    pub error: String,
    /// When it tries again, UTC
    pub run_after: String,
}

pub async fn status(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<JobsStatus>, ApiError> {
    authenticate_admin(&state, &cookies).await?;

    let counts = sqlx::query_as!(
        JobCount,
        // Waiting for a time, like deletes a week out, aren't stuck
        r#"
        SELECT kind,
            CASE WHEN status = 'pending' AND error IS NULL AND run_after > CURRENT_TIMESTAMP
                THEN 'scheduled' ELSE status END AS "status!: String",
            COUNT(*) AS "count!: i64"
        FROM jobs GROUP BY 1, 2 ORDER BY 1, 2
        "#
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("jobs", e))?;

    let problems = sqlx::query_as!(
        JobProblem,
        r#"
        SELECT j.id, j.kind, j.status, j.attempts, j.error AS "error!", j.run_after AS "run_after!: String",
            COALESCE(
                (SELECT title FROM tracks WHERE id = j.payload ->> 'track_id'),
                (SELECT t.title FROM renditions r JOIN tracks t ON t.id = r.track_id
                    WHERE r.asset_id = j.payload ->> 'asset_id' LIMIT 1),
                (SELECT title FROM albums WHERE cover_asset_id = j.payload ->> 'asset_id' LIMIT 1),
                (SELECT title FROM tracks WHERE cover_asset_id = j.payload ->> 'asset_id' LIMIT 1),
                j.payload ->> 'path'
            ) AS "subject: String"
        FROM jobs j
        WHERE j.error IS NOT NULL AND j.status IN ('failed', 'pending')
        ORDER BY j.id DESC LIMIT 100
        "#
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("jobs", e))?;

    Ok(Json(JobsStatus {
        counts,
        problems,
        held: held(),
    }))
}

/// Queues whatever the library is missing, big downloads wait for `run_held`
pub async fn backfill(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    queue_missing(&state, false).await
}

/// Queues what backfill held back
pub async fn run_held(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    queue_missing(&state, true).await
}

async fn queue_missing(state: &State, all: bool) -> Result<(), ApiError> {
    let ctx = jobs::Ctx {
        pool: state.sqlite.clone(),
        config: state.config.clone(),
    };
    jobs::backfill(&ctx, all)
        .await
        .map_err(|err| std::io::Error::other(format!("{err:?}")))?;
    Ok(())
}

pub async fn retry_failed(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    jobs::retry(&state.sqlite, None).await?;
    Ok(())
}

pub async fn retry(
    extract::State(state): extract::State<State>,
    extract::Path(id): extract::Path<i64>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    jobs::retry(&state.sqlite, Some(id)).await?;
    Ok(())
}

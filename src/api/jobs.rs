use axum::{Json, extract};
use axum_extra::extract::CookieJar;
use serde::Serialize;

use crate::{ApiError, db, jobs};

use super::{
    State,
    auth::{AUTH_COOKIE, authenticate},
};

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/JobsStatus.ts")]
#[serde(rename_all = "camelCase")]
pub struct JobsStatus {
    pub counts: Vec<JobCount>,
    pub failed: Vec<FailedJob>,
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
#[ts(export, export_to = "../web/src/types/FailedJob.ts")]
#[serde(rename_all = "camelCase")]
pub struct FailedJob {
    pub id: i64,
    pub kind: String,
    pub payload: String,
    pub attempts: i64,
    pub error: Option<String>,
}

async fn admin(state: &State, cookies: &CookieJar) -> Result<(), ApiError> {
    let user = authenticate(state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }
    Ok(())
}

pub async fn status(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<JobsStatus>, ApiError> {
    admin(&state, &cookies).await?;

    let counts = sqlx::query_as!(
        JobCount,
        r#"SELECT kind, status, COUNT(*) AS "count!: i64" FROM jobs GROUP BY kind, status ORDER BY kind, status"#
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("jobs", e))?;

    let failed = sqlx::query_as!(
        FailedJob,
        "SELECT id, kind, payload, attempts, error FROM jobs WHERE status = 'failed' ORDER BY id DESC LIMIT 50"
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(|e| db::Error::Select("jobs", e))?;

    Ok(Json(JobsStatus { counts, failed }))
}

/// Queues whatever the library is missing
pub async fn backfill(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    admin(&state, &cookies).await?;
    let ctx = jobs::Ctx {
        pool: state.sqlite.clone(),
        config: state.config.clone(),
    };
    jobs::backfill(&ctx)
        .await
        .map_err(|err| std::io::Error::other(format!("{err:?}")))?;
    Ok(())
}

pub async fn retry_failed(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    admin(&state, &cookies).await?;
    jobs::retry_failed(&state.sqlite).await?;
    Ok(())
}

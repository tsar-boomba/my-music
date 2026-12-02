//! Admin settings for the whole server

use axum::{Json, extract};
use axum_extra::extract::CookieJar;

use crate::{
    ApiError,
    settings::{self, Settings},
};

use super::{State, auth::authenticate_admin};

pub async fn get(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Settings>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    Ok(Json((*settings::get()).clone()))
}

pub async fn put(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(input): Json<Settings>,
) -> Result<Json<Settings>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let saved = settings::save(input, &state.sqlite)
        .await
        .map_err(ApiError::BadRequest)?;
    Ok(Json((*saved).clone()))
}

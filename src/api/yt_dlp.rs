//! yt-dlp's version, updates and cookies, for the settings page

use axum::{Json, extract};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};

use crate::{
    ApiError,
    yt_dlp::{self, Site},
};

use super::{State, auth::authenticate_admin};

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/YtDlpStatus.ts")]
#[serde(rename_all = "camelCase")]
pub struct YtDlpStatus {
    /// `None` when it won't run
    version: Option<String>,
    cookies: Option<CookiesInfo>,
    soundcloud_cookies: Option<CookiesInfo>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/CookiesInfo.ts")]
#[serde(rename_all = "camelCase")]
pub struct CookiesInfo {
    /// Set from the settings page, otherwise the config's file
    from_settings: bool,
    #[ts(type = "number")]
    updated_at_ms: u64,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewCookies.ts")]
pub struct NewCookies {
    /// A cookies.txt export
    cookies: String,
    site: Site,
}

#[derive(Debug, Deserialize)]
pub struct OfSite {
    site: Site,
}

async fn load_status(state: &State) -> YtDlpStatus {
    YtDlpStatus {
        version: yt_dlp::version(&yt_dlp::bin(&state.config).await).await,
        cookies: cookies_info(state, Site::YouTube).await,
        soundcloud_cookies: cookies_info(state, Site::SoundCloud).await,
    }
}

async fn cookies_info(state: &State, site: Site) -> Option<CookiesInfo> {
    let path = yt_dlp::cookies_path(&state.config, site).await?;
    let updated_at_ms = tokio::fs::metadata(&path)
        .await
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    Some(CookiesInfo {
        from_settings: path == yt_dlp::ui_cookies_path(&state.config, site),
        updated_at_ms,
    })
}

pub async fn status(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<YtDlpStatus>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    Ok(Json(load_status(&state).await))
}

pub async fn update(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<YtDlpStatus>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    yt_dlp::update(&state.config)
        .await
        .map_err(ApiError::BadRequest)?;
    Ok(Json(load_status(&state).await))
}

/// Takes effect on the next download
pub async fn set_cookies(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(new): Json<NewCookies>,
) -> Result<Json<YtDlpStatus>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let text = yt_dlp::clean_cookies(&new.cookies, new.site).map_err(ApiError::BadRequest)?;
    tokio::fs::write(yt_dlp::ui_cookies_path(&state.config, new.site), text).await?;
    Ok(Json(load_status(&state).await))
}

pub async fn remove_cookies(
    extract::State(state): extract::State<State>,
    extract::Query(of): extract::Query<OfSite>,
    cookies: CookieJar,
) -> Result<Json<YtDlpStatus>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    match tokio::fs::remove_file(yt_dlp::ui_cookies_path(&state.config, of.site)).await {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
        _ => {}
    }
    Ok(Json(load_status(&state).await))
}

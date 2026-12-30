//! Links to a song, album or playlist that anyone can open, until they expire
//! or are turned off. What each opens is the share_tracks view

use std::{io::Read, path::Path};

use axum::{
    Json, extract,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use http::header::{CACHE_CONTROL, REFERRER_POLICY};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{Pool, Sqlite};

use crate::{ApiError, db};

use super::{
    AssetQuery, State,
    auth::{AUTH_COOKIE, authenticate},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/ShareKind.ts")]
#[serde(rename_all = "camelCase")]
pub enum ShareKind {
    Track,
    Album,
    Playlist,
}

/// A link, for who made it
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Share.ts")]
#[serde(rename_all = "camelCase")]
pub struct Share {
    /// Opens at /share/{token}
    pub token: String,
    pub username: String,
    pub kind: ShareKind,
    /// Of the song, album or playlist
    pub item_id: i64,
    pub title: String,
    /// Unix seconds
    pub created_at: i64,
    /// Unix seconds, permanent without
    pub expires_at: Option<i64>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewShare.ts")]
#[serde(rename_all = "camelCase")]
pub struct NewShare {
    kind: ShareKind,
    item_id: i64,
    /// Seconds from now, null for permanent
    #[serde(deserialize_with = "required")]
    expires_in: Option<i64>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/SharePatch.ts")]
#[serde(rename_all = "camelCase")]
pub struct SharePatch {
    /// Seconds from now, null for permanent
    #[serde(deserialize_with = "required")]
    expires_in: Option<i64>,
}

/// Null has to be said, so leaving it out can't make a permanent link
fn required<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    /// Everyone's, for admins
    #[serde(default)]
    all: bool,
}

/// What a link opens, for anyone
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/PublicShare.ts")]
#[serde(rename_all = "camelCase")]
pub struct PublicShare {
    pub kind: ShareKind,
    pub title: String,
    /// Where it is in the web app, for users who'd rather have that
    pub app_path: Option<String>,
    /// Empty for playlists
    pub artist: String,
    pub year: Option<i64>,
    pub cover_id: Option<i64>,
    pub tracks: Vec<SharedTrack>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/SharedTrack.ts")]
#[serde(rename_all = "camelCase")]
pub struct SharedTrack {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album_id: Option<i64>,
    pub album: Option<String>,
    pub cover_id: Option<i64>,
    pub duration_ms: Option<i64>,
    /// Changes with its file, null when it has none to play
    pub version: Option<i64>,
    pub loudness_lufs: Option<f64>,
    pub peak_dbfs: Option<f64>,
}

const MAX_SECS: i64 = 10 * 365 * 24 * 60 * 60;

fn sql(table: &'static str) -> impl FnOnce(sqlx::Error) -> db::Error {
    move |e| db::Error::Select(table, e)
}

fn check_expiry(expires_in: Option<i64>) -> Result<(), ApiError> {
    match expires_in {
        Some(secs) if !(1..=MAX_SECS).contains(&secs) => Err(ApiError::BadRequest(
            "links last up to 10 years, or are permanent".into(),
        )),
        _ => Ok(()),
    }
}

// ---- For users

pub async fn list(
    extract::State(state): extract::State<State>,
    extract::Query(query): extract::Query<ListQuery>,
    cookies: CookieJar,
) -> Result<Json<Vec<Share>>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if query.all && !user.admin {
        return Err(ApiError::Unauthorized);
    }
    let username = (!query.all).then_some(&*user.username);
    Ok(Json(load(username, None, &state.sqlite).await?))
}

pub async fn create(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(new): Json<NewShare>,
) -> Result<Json<Share>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    insert(&user.username, &new, &state.sqlite).await.map(Json)
}

/// The new expiry counts from now
pub async fn patch(
    extract::State(state): extract::State<State>,
    extract::Path(token): extract::Path<String>,
    cookies: CookieJar,
    Json(patch): Json<SharePatch>,
) -> Result<Json<Share>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    check_expiry(patch.expires_in)?;
    // Null stays null when added to
    sqlx::query!(
        "UPDATE shares SET expires_at = unixepoch() + $1 WHERE token = $2 AND username = $3",
        patch.expires_in,
        token,
        user.username
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Update("shares", e))?;
    get_one(&user.username, &token, &state.sqlite)
        .await
        .map(Json)
}

/// One's own, or anyone's for admins
pub async fn delete(
    extract::State(state): extract::State<State>,
    extract::Path(token): extract::Path<String>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    let deleted = sqlx::query!(
        "DELETE FROM shares WHERE token = $1 AND (username = $2 OR $3)",
        token,
        user.username,
        user.admin
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| db::Error::Delete("shares", e))?
    .rows_affected();
    if deleted == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

async fn insert(username: &str, new: &NewShare, pool: &Pool<Sqlite>) -> Result<Share, ApiError> {
    check_expiry(new.expires_in)?;
    let id = |kind| (new.kind == kind).then_some(new.item_id);
    let (track, album, playlist) = (
        id(ShareKind::Track),
        id(ShareKind::Album),
        id(ShareKind::Playlist),
    );
    // Not enough to guess at
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the os has randomness");
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();

    // Nothing shows expired ones anymore
    sqlx::query!("DELETE FROM shares WHERE expires_at <= unixepoch()")
        .execute(pool)
        .await
        .map_err(|e| db::Error::Delete("shares", e))?;
    // The library is everyone's, playlists are only their user's
    let inserted = sqlx::query!(
        r#"
        INSERT INTO shares (token, username, track_id, album_id, playlist_id, expires_at)
        SELECT $1, $2, $3, $4, $5, unixepoch() + $6
        WHERE EXISTS (SELECT 1 FROM tracks WHERE id = $3)
            OR EXISTS (SELECT 1 FROM albums WHERE id = $4)
            OR EXISTS (SELECT 1 FROM playlists WHERE id = $5 AND username = $2)
        "#,
        token,
        username,
        track,
        album,
        playlist,
        new.expires_in
    )
    .execute(pool)
    .await
    .map_err(|e| db::Error::Insert("shares", e))?
    .rows_affected();
    if inserted == 0 {
        return Err(ApiError::NotFound);
    }
    get_one(username, &token, pool).await
}

async fn get_one(username: &str, token: &str, pool: &Pool<Sqlite>) -> Result<Share, ApiError> {
    load(Some(username), Some(token), pool)
        .await?
        .pop()
        .ok_or(ApiError::NotFound)
}

fn kind(track: Option<i64>, album: Option<i64>, playlist: Option<i64>) -> Option<(ShareKind, i64)> {
    track
        .map(|id| (ShareKind::Track, id))
        .or(album.map(|id| (ShareKind::Album, id)))
        .or(playlist.map(|id| (ShareKind::Playlist, id)))
}

/// Ones that still open, newest first
async fn load(
    username: Option<&str>,
    token: Option<&str>,
    pool: &Pool<Sqlite>,
) -> Result<Vec<Share>, ApiError> {
    let rows = sqlx::query!(
        r#"
        SELECT s.token AS "token!", s.username AS "username!", s.track_id, s.album_id, s.playlist_id,
            s.created_at AS "created_at!", s.expires_at,
            COALESCE(t.title, a.title, p.name) AS "title!: String"
        FROM live_shares s
        LEFT JOIN tracks t ON t.id = s.track_id
        LEFT JOIN albums a ON a.id = s.album_id
        LEFT JOIN playlists p ON p.id = s.playlist_id
        WHERE ($1 IS NULL OR s.username = $1) AND ($2 IS NULL OR s.token = $2)
        ORDER BY s.created_at DESC, s.token
        "#,
        username,
        token
    )
    .fetch_all(pool)
    .await
    .map_err(sql("shares"))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let (kind, item_id) = kind(r.track_id, r.album_id, r.playlist_id)?;
            Some(Share {
                token: r.token,
                username: r.username,
                kind,
                item_id,
                title: r.title,
                created_at: r.created_at,
                expires_at: r.expires_at,
            })
        })
        .collect())
}

// ---- For anyone. Links that expired, were turned off or never were look the same

pub async fn public(
    extract::State(state): extract::State<State>,
    extract::Path(token): extract::Path<String>,
    cookies: CookieJar,
) -> Result<Response, ApiError> {
    let mut share = open(&token, &state.sqlite).await?;
    let is_user = cookies.get(AUTH_COOKIE).is_some()
        && authenticate(&state, cookies.get(AUTH_COOKIE)).await.is_ok();
    if !is_user {
        share.app_path = None;
    }
    let mut res = Json(share).into_response();
    res.headers_mut().insert(CACHE_CONTROL, super::NO_STORE);
    Ok(res)
}

/// The smaller copy when there is one
pub async fn stream(
    extract::State(state): extract::State<State>,
    extract::Path((token, track_id)): extract::Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !has_track(&token, track_id, &state.sqlite).await? {
        return Err(ApiError::NotFound);
    }
    super::serve_track(&state, track_id, false, &headers).await
}

pub async fn cover(
    extract::State(state): extract::State<State>,
    extract::Path((token, asset_id)): extract::Path<(String, i64)>,
    extract::Query(query): extract::Query<AssetQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !has_cover(&token, asset_id, &state.sqlite).await? {
        return Err(ApiError::NotFound);
    }
    super::serve_image(&state, asset_id, query.size, &headers).await
}

/// Where users find it in the web app. Playlists are only their user's, so
/// others only have the link
fn app_path(kind: ShareKind, item_id: i64) -> Option<String> {
    match kind {
        ShareKind::Track => Some(format!("/songs/{item_id}")),
        ShareKind::Album => Some(format!("/albums/{item_id}")),
        ShareKind::Playlist => None,
    }
}

async fn has_track(token: &str, track_id: i64, pool: &Pool<Sqlite>) -> Result<bool, ApiError> {
    let has = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM share_tracks WHERE token = $1 AND track_id = $2) AS "has!: bool""#,
        token,
        track_id
    )
    .fetch_one(pool)
    .await
    .map_err(sql("share_tracks"))?;
    Ok(has)
}

/// Whether it's the art of the album or a song in it
async fn has_cover(token: &str, asset_id: i64, pool: &Pool<Sqlite>) -> Result<bool, ApiError> {
    let has = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM share_tracks s
            JOIN tracks t ON t.id = s.track_id
            LEFT JOIN albums a ON a.id = t.album_id
            WHERE s.token = $1 AND (t.cover_asset_id = $2 OR a.cover_asset_id = $2)
        ) OR EXISTS (
            SELECT 1 FROM live_shares s JOIN albums a ON a.id = s.album_id
            WHERE s.token = $1 AND a.cover_asset_id = $2
        ) AS "has!: bool"
        "#,
        token,
        asset_id
    )
    .fetch_one(pool)
    .await
    .map_err(sql("share_tracks"))?;
    Ok(has)
}

async fn open(token: &str, pool: &Pool<Sqlite>) -> Result<PublicShare, ApiError> {
    let share = load(None, Some(token), pool)
        .await?
        .pop()
        .ok_or(ApiError::NotFound)?;

    let mut artists = FxHashMap::<i64, Vec<String>>::default();
    for r in sqlx::query!(
        r#"
        SELECT ta.track_id, ar.name
        FROM track_artists ta JOIN artists ar ON ar.id = ta.artist_id
        WHERE ta.track_id IN (SELECT track_id FROM share_tracks WHERE token = $1)
        ORDER BY ta.track_id, ta.position
        "#,
        token
    )
    .fetch_all(pool)
    .await
    .map_err(sql("track_artists"))?
    {
        artists.entry(r.track_id).or_default().push(r.name);
    }

    // In the order the playlist or album has them
    let tracks: Vec<_> = sqlx::query!(
        r#"
        SELECT t.id, t.title, t.album_id, a.title AS "album?", t.duration_ms, t.loudness_lufs, t.peak_dbfs,
            COALESCE(t.cover_asset_id, a.cover_asset_id) AS "cover_id: i64",
            (SELECT r.asset_id FROM renditions r WHERE r.track_id = t.id
                ORDER BY r.kind = 'opus' DESC, r.kind = 'original' DESC LIMIT 1) AS "version: i64"
        FROM share_tracks s
        JOIN tracks t ON t.id = s.track_id
        LEFT JOIN albums a ON a.id = t.album_id
        WHERE s.token = $1
        ORDER BY s.position, COALESCE(t.disc_no, 0), t.track_no IS NULL, t.track_no, t.title
        "#,
        token
    )
    .fetch_all(pool)
    .await
    .map_err(sql("share_tracks"))?
    .into_iter()
    .map(|r| SharedTrack {
        id: r.id,
        title: r.title,
        artist: artists.get(&r.id).map(|a| a.join(", ")).unwrap_or_default(),
        album_id: r.album_id,
        album: r.album,
        cover_id: r.cover_id,
        duration_ms: r.duration_ms,
        version: r.version,
        loudness_lufs: r.loudness_lufs,
        peak_dbfs: r.peak_dbfs,
    })
    .collect();

    let mut opened = PublicShare {
        app_path: app_path(share.kind, share.item_id),
        kind: share.kind,
        title: share.title,
        artist: String::new(),
        year: None,
        cover_id: tracks.iter().find_map(|t| t.cover_id),
        tracks,
    };
    match share.kind {
        ShareKind::Track => {
            opened.artist = opened
                .tracks
                .first()
                .map(|t| t.artist.clone())
                .unwrap_or_default();
        }
        ShareKind::Album => {
            let album = sqlx::query!(
                "SELECT year, cover_asset_id FROM albums WHERE id = $1",
                share.item_id
            )
            .fetch_one(pool)
            .await
            .map_err(sql("albums"))?;
            opened.year = album.year;
            opened.cover_id = album.cover_asset_id.or(opened.cover_id);
            opened.artist = sqlx::query_scalar!(
                r#"
                SELECT ar.name FROM album_artists aa JOIN artists ar ON ar.id = aa.artist_id
                WHERE aa.album_id = $1 ORDER BY aa.position
                "#,
                share.item_id
            )
            .fetch_all(pool)
            .await
            .map_err(sql("album_artists"))?
            .join(", ");
        }
        ShareKind::Playlist => {}
    }
    Ok(opened)
}

// ---- The page

/// Replaced with what's shared, for the previews chats make of links
const TITLE: &str = "<title>Shared music</title>";

pub async fn page(
    extract::State(state): extract::State<State>,
    extract::Path(token): extract::Path<String>,
) -> Result<Response, ApiError> {
    let web_dir = state.config.web_dir.clone();
    let html = tokio::task::spawn_blocking(move || read_page(&web_dir))
        .await
        .map_err(std::io::Error::other)??;
    let mut res = match open(&token, &state.sqlite).await {
        Ok(share) => {
            let cover = share.cover_id.and_then(|id| cover_url(&state, &token, id));
            Html(html.replacen(TITLE, &preview(&share, cover.as_deref()), 1)).into_response()
        }
        // The page says so
        Err(ApiError::NotFound) => (StatusCode::NOT_FOUND, Html(html)).into_response(),
        Err(err) => return Err(err),
    };
    let headers = res.headers_mut();
    headers.insert(CACHE_CONTROL, super::NO_STORE);
    headers.insert("x-robots-tag", HeaderValue::from_static("noindex"));
    // The link is the key, other sites shouldn't be told it
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    Ok(res)
}

/// Builds only have it compressed
fn read_page(web_dir: &Path) -> std::io::Result<String> {
    let mut html = String::new();
    match std::fs::File::open(web_dir.join("share.html.gz")) {
        Ok(file) => flate2::read::GzDecoder::new(file).read_to_string(&mut html)?,
        Err(_) => std::fs::File::open(web_dir.join("share.html"))?.read_to_string(&mut html)?,
    };
    Ok(html)
}

fn cover_url(state: &State, token: &str, asset_id: i64) -> Option<String> {
    let mut url = reqwest::Url::parse(&state.config.domain.to_string()).ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().extend([
        "api",
        "public",
        "shares",
        token,
        "covers",
        &asset_id.to_string(),
    ]);
    url.set_query(Some("size=700"));
    Some(url.to_string())
}

fn preview(share: &PublicShare, cover: Option<&str>) -> String {
    let songs = match share.tracks.len() {
        1 => "1 song".to_string(),
        n => format!("{n} songs"),
    };
    let (kind, about) = match share.kind {
        ShareKind::Track => ("music.song", vec![share.artist.clone()]),
        ShareKind::Album => ("music.album", vec![share.artist.clone(), songs]),
        ShareKind::Playlist => ("music.playlist", vec!["Playlist".into(), songs]),
    };
    let about: Vec<_> = about.into_iter().filter(|s| !s.is_empty()).collect();
    let title = escape(&share.title);
    let mut head = format!("<title>{title}</title>");
    let mut meta = |name: &str, content: &str| {
        head += &format!(r#"<meta property="{name}" content="{content}">"#);
    };
    meta("og:title", &title);
    meta("og:type", kind);
    meta("og:description", &escape(&about.join(" · ")));
    if let Some(cover) = cover {
        meta("og:image", &escape(cover));
    }
    head
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two users, an album of songs 1 and 2 with art 1, song 3 alone with art
    /// 2, and ana's playlist of 3 then 1
    async fn library() -> Pool<Sqlite> {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        // Each connection would be another database
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        sqlx::raw_sql(
            r#"
            INSERT INTO users (username, hashed_pass) VALUES ('ana', ''), ('ben', '');
            INSERT INTO storage_backends (name, config) VALUES ('s', '{}');
            INSERT INTO assets (id, storage_backend_name, path, mime_type)
                VALUES (1, 's', 'a', 'image/png'), (2, 's', 'b', 'image/png'), (3, 's', 'c', 'audio/ogg');
            INSERT INTO artists (id, name) VALUES (1, 'Artist');
            INSERT INTO albums (id, title, cover_asset_id) VALUES (1, 'Album', 1);
            INSERT INTO album_artists (album_id, artist_id) VALUES (1, 1);
            INSERT INTO tracks (id, title, album_id, track_no, cover_asset_id)
                VALUES (1, 'Second', 1, 2, NULL), (2, 'First', 1, 1, NULL), (3, 'Alone', NULL, NULL, 2);
            INSERT INTO track_artists (track_id, artist_id) VALUES (3, 1);
            INSERT INTO renditions (track_id, asset_id, kind) VALUES (3, 3, 'opus');
            INSERT INTO playlists (id, username, name) VALUES (1, 'ana', 'Mix');
            INSERT INTO playlist_tracks (playlist_id, position, track_id) VALUES (1, 0, 3), (1, 1, 1);
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    async fn share(pool: &Pool<Sqlite>, user: &str, kind: ShareKind, item_id: i64) -> String {
        let new = NewShare {
            kind,
            item_id,
            expires_in: Some(60),
        };
        insert(user, &new, pool).await.unwrap().token
    }

    /// Which songs and art it lets anyone have
    async fn opens(pool: &Pool<Sqlite>, token: &str) -> (Vec<i64>, Vec<i64>) {
        let (mut tracks, mut covers) = (Vec::new(), Vec::new());
        for id in 1..=3 {
            if has_track(token, id, pool).await.unwrap() {
                tracks.push(id);
            }
            if has_cover(token, id, pool).await.unwrap() {
                covers.push(id);
            }
        }
        (tracks, covers)
    }

    async fn titles(pool: &Pool<Sqlite>, token: &str) -> Vec<String> {
        let share = open(token, pool).await.unwrap();
        share.tracks.into_iter().map(|t| t.title).collect()
    }

    #[tokio::test]
    async fn links_open_only_what_was_shared() {
        let pool = library().await;
        let track = share(&pool, "ben", ShareKind::Track, 3).await;
        assert_eq!(opens(&pool, &track).await, (vec![3], vec![2]));
        let album = share(&pool, "ben", ShareKind::Album, 1).await;
        assert_eq!(opens(&pool, &album).await, (vec![1, 2], vec![1]));
        assert_eq!(titles(&pool, &album).await, ["First", "Second"]);
        let playlist = share(&pool, "ana", ShareKind::Playlist, 1).await;
        assert_eq!(opens(&pool, &playlist).await, (vec![1, 3], vec![1, 2]));
        assert_eq!(titles(&pool, &playlist).await, ["Alone", "Second"]);
        // Users stay on the link's page, it isn't in their library
        assert_eq!(open(&playlist, &pool).await.unwrap().app_path, None);
        assert_eq!(opens(&pool, "nope").await, (vec![], vec![]));

        let opened = open(&track, &pool).await.unwrap();
        assert_eq!((&*opened.artist, opened.cover_id), ("Artist", Some(2)));
        assert_eq!(opened.tracks[0].version, Some(3));
        assert_eq!(opened.app_path.as_deref(), Some("/songs/3"));
        let opened = open(&album, &pool).await.unwrap();
        assert_eq!((&*opened.artist, opened.cover_id), ("Artist", Some(1)));
    }

    #[tokio::test]
    async fn links_follow_playlists() {
        let pool = library().await;
        let token = share(&pool, "ana", ShareKind::Playlist, 1).await;
        sqlx::raw_sql("UPDATE playlist_tracks SET track_id = 2 WHERE track_id = 3")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(opens(&pool, &token).await, (vec![1, 2], vec![1]));
        sqlx::raw_sql("DELETE FROM playlists")
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(open(&token, &pool).await, Err(ApiError::NotFound)));
        assert_eq!(opens(&pool, &token).await, (vec![], vec![]));
    }

    #[tokio::test]
    async fn links_end() {
        let pool = library().await;
        for end in [
            "UPDATE shares SET expires_at = unixepoch()",
            "DELETE FROM shares",
        ] {
            for (kind, id) in [
                (ShareKind::Track, 1),
                (ShareKind::Album, 1),
                (ShareKind::Playlist, 1),
            ] {
                let token = share(&pool, "ana", kind, id).await;
                assert!(!opens(&pool, &token).await.0.is_empty());
                sqlx::raw_sql(end).execute(&pool).await.unwrap();
                assert_eq!(opens(&pool, &token).await, (vec![], vec![]));
                assert!(matches!(open(&token, &pool).await, Err(ApiError::NotFound)));
                assert!(load(Some("ana"), None, &pool).await.unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn only_what_exists_and_is_theirs_is_shared() {
        let pool = library().await;
        for (kind, item_id) in [
            // Ana's
            (ShareKind::Playlist, 1),
            (ShareKind::Track, 9),
            (ShareKind::Album, 9),
        ] {
            let new = NewShare {
                kind,
                item_id,
                expires_in: None,
            };
            let made = insert("ben", &new, &pool).await;
            assert!(matches!(made, Err(ApiError::NotFound)));
        }
        let new = NewShare {
            kind: ShareKind::Track,
            item_id: 1,
            expires_in: None,
        };
        let made = insert("ben", &new, &pool).await.unwrap();
        assert_eq!((made.expires_at, made.token.len()), (None, 32));
        assert!(load(Some("ana"), None, &pool).await.unwrap().is_empty());
        assert_eq!(load(None, None, &pool).await.unwrap().len(), 1);
    }

    #[test]
    fn permanent_has_to_be_said() {
        let parse = |s| serde_json::from_str::<SharePatch>(s).map(|p| p.expires_in);
        assert!(parse("{}").is_err());
        assert_eq!(parse(r#"{"expiresIn": null}"#).unwrap(), None);
        assert_eq!(parse(r#"{"expiresIn": 5}"#).unwrap(), Some(5));
        assert!(check_expiry(Some(0)).is_err() && check_expiry(Some(i64::MAX)).is_err());
    }

    #[test]
    fn previews_are_escaped() {
        let share = PublicShare {
            kind: ShareKind::Album,
            title: r#""><script>"#.into(),
            app_path: None,
            artist: "A & B".into(),
            year: None,
            cover_id: None,
            tracks: Vec::new(),
        };
        let head = preview(&share, None);
        assert!(!head.contains("<script>") && head.contains("&quot;&gt;&lt;script&gt;"));
        assert!(head.contains("A &amp; B · 0 songs"));
    }
}

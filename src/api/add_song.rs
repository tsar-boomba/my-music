use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{self, ws::WebSocket},
    response::Response,
};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};

use crate::{
    ApiError,
    api::audio::{InitSongInfo, YtInitSongInfo, get_metadata, store_album_cover},
    db::{self, Album, Artist, Asset, StorageBackend, Track, User, track},
    jobs::{Job, media},
};

use super::{
    State,
    audio::AlbumCover,
    auth::{self, AUTH_COOKIE},
};

pub async fn handler(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    ws: extract::WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let user = auth::authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }

    Ok(ws
        .max_write_buffer_size(128 * 1024)
        .write_buffer_size(16 * 1024)
        .max_message_size(128 * 1024 * 1024)
        .max_frame_size(128 * 1024 * 1024)
        .on_upgrade(move |ws| async move {
            let state = state;
            let user = user;
            tokio::spawn(async move {
                if let Err(err) = handle_ws(ws, state, user).await {
                    tracing::error!("error handling WS: {err:?}");
                }
            });
        }))
}

const ALLOWED_MIME_TYPES: [&str; 6] = [
    "audio/flac",
    "audio/mp3",
    "audio/mpeg",
    "audio/mp4",
    "audio/ogg",
    "audio/x-m4a",
];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClientMetadata {
    title: Option<Arc<str>>,
    album: Option<Arc<str>>,
    artists: Vec<Arc<str>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalMetadata {
    title: Arc<str>,
    album: Option<Arc<str>>,
    artists: Arc<[Box<str>]>,
    #[serde(default = "default_storage_backend_name")]
    storage_backend: Arc<str>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct AddSongResult {
    created_album: Option<bool>,
    added_album: Option<bool>,
    created_artists: Option<bool>,
    added_artists: Option<bool>,
}

#[derive(Debug, Serialize)]
struct Error {
    error: String,
}

/// 1. Client sends metadata on songs they want to upload
/// 2. We verify the metadata
/// 3. For each song to be uploaded
///     1. The client sends the file
///     2. We parse metadata in the file and send back to client
///     3. Client sends back final metadata for file
///     4. We save the file in a storage backend and in the database
/// 4. Done
async fn handle_ws(mut ws: WebSocket, state: State, _user: User) -> Result<(), ApiError> {
    let info_str = ws
        .recv()
        .await
        .ok_or(ApiError::InvalidWSMessage)??
        .into_text()?;
    let info: Box<[Arc<InitSongInfo>]> = serde_json::from_str(&info_str)?;

    tracing::debug!("Uploading: {info:#?}");

    for info in &info {
        if let Some(mime_type) = info.mime_type()
            && !ALLOWED_MIME_TYPES.contains(&mime_type)
        {
            return close_with_error(ws, format!("Invalid mime type: {}", mime_type)).await;
        }
    }

    for song in info {
        // Client sends song data up or we get it from yt-dlp
        let (song_data, mime_type) = match &*song {
            InitSongInfo::Yt(yt_init_song_info) => yt_dlp_song(&yt_init_song_info, &*state.config.yt_dlp_cookies_path).await?,
            InitSongInfo::Uploaded(uploaded_init_song_info) => (
                ws.recv()
                    .await
                    .ok_or(ApiError::InvalidWSMessage)??
                    .into_data(),
                uploaded_init_song_info.mime_type.clone(),
            ),
        };

        // We parse metadata from song and send back to client
        let parsed_meta = get_metadata(song_data.clone(), &song).await?;
        tracing::debug!(
            "Parsed meta from song: {:?} from {:?} by {:?}. album_cover? {}",
            parsed_meta.title.as_deref().unwrap_or_default(),
            parsed_meta.album.as_deref().unwrap_or_default(),
            parsed_meta.artists,
            parsed_meta.album_cover.is_some()
        );
        ws.send(extract::ws::Message::Text(
            serde_json::to_string(&ClientMetadata {
                album: parsed_meta.album.clone(),
                artists: parsed_meta.artists.clone(),
                title: parsed_meta.title.clone(),
            })?
            .into(),
        ))
        .await?;

        // Client sends back final data for saving song, allow redoing this until successful
        loop {
            let final_meta_str = ws
                .recv()
                .await
                .ok_or(ApiError::InvalidWSMessage)??
                .into_text()?;
            let final_meta: FinalMetadata = serde_json::from_str(&final_meta_str)?;
            tracing::debug!("Got final meta: {final_meta:#?}");

            let res = match add_song(
                state.clone(),
                song_data.clone(),
                mime_type.clone(),
                final_meta,
                parsed_meta.album_cover.clone(),
            )
            .await
            {
                Ok(res) => res,
                Err(err) => {
                    // Failed to add song, inform client and let them send final meta again
                    ws.send(extract::ws::Message::Text(
                        serde_json::to_string(&Error {
                            error: format!("{err:?}"),
                        })?
                        .into(),
                    ))
                    .await?;
                    continue;
                }
            };

            // We added the song successfully, break this loop and move onto next song
            ws.send(extract::ws::Message::Text(
                serde_json::to_string(&res).unwrap().into(),
            ))
            .await?;
            break;
        }
    }

    ws.send(extract::ws::Message::Close(None)).await?;
    Ok(())
}

async fn add_song(
    state: State,
    song_data: Bytes,
    mime_type: Arc<str>,
    final_meta: FinalMetadata,
    album_cover: Option<AlbumCover>,
) -> Result<AddSongResult, ApiError> {
    let backend = StorageBackend::get_by_name(&final_meta.storage_backend, &state.sqlite)
        .await?
        .ok_or(ApiError::NotFound)?;

    // Write to storage backend first since its waaaaaay more likely to fail
    let asset = Asset::store_new(&backend, &mime_type, song_data, &state.sqlite).await?;
    let mut res = AddSongResult::default();
    let mut tx = state
        .sqlite
        .begin()
        .await
        .map_err(|e| db::Error::Transaction("tracks", e))?;

    let album_id = match final_meta.album.as_deref() {
        Some(title) => {
            let (id, created) = Album::find_or_create(title, &mut tx).await?;
            res.created_album = Some(created);
            res.added_album = Some(true);
            Some(id)
        }
        None => None,
    };

    let track_id = Track::insert(&final_meta.title, album_id, &mut tx).await?;
    Track::add_rendition(track_id, asset.id, track::ORIGINAL, None, &mut tx).await?;

    if !final_meta.artists.is_empty() {
        let mut artist_ids = Vec::with_capacity(final_meta.artists.len());
        let mut created_any = false;
        for name in final_meta.artists.iter() {
            let (id, created) = Artist::find_or_create(name, &mut tx).await?;
            created_any |= created;
            artist_ids.push(id);
        }
        Track::add_artists(track_id, &artist_ids, &mut tx).await?;
        res.created_artists = Some(created_any);
        res.added_artists = Some(true);
    }

    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("tracks", e))?;

    Job::Probe { asset_id: asset.id }.enqueue(&state.sqlite).await?;

    if let (Some(album_id), Some(album_cover)) = (album_id, album_cover)
        && let Err(err) = store_album_cover(&backend, album_id, album_cover, &state.sqlite).await
    {
        tracing::error!("Error storing album cover: {err:?}");
    }

    Ok(res)
}

async fn close_with_error(mut ws: WebSocket, error: String) -> Result<(), ApiError> {
    ws.send(extract::ws::Message::Text(
        serde_json::to_string(&Error { error })?.into(),
    ))
    .await?;
    ws.send(extract::ws::Message::Close(None))
        .await
        .map_err(Into::into)
}

fn default_storage_backend_name() -> Arc<str> {
    Arc::from("init")
}

/// Uses yt-dlp to download the song and returns its raw bytes and (guessed) mime type
async fn yt_dlp_song(info: &YtInitSongInfo, cookies_path: &str) -> Result<(Bytes, Arc<str>), ApiError> {
    tracing::debug!("using yt-dlp for {info:?}");
    tokio::fs::remove_file("/tmp/tmp.opus").await.ok();
    tokio::fs::remove_file("/tmp/tmp.m4a").await.ok();
    let has_cookies_file = tokio::fs::try_exists(cookies_path).await?;
    let mut command = tokio::process::Command::new("yt-dlp");
    command.args([
        "-x",
        "--audio-format",
        "opus", // Consider making this configurable (I only care about opus honestly)
        "--audio-quality",
        "0",
        "--embed-metadata",
        "--embed-thumbnail",
        "--sleep-requests",
        "0.75",
        "-o",
        "/tmp/tmp.opus",
    ]);

    if has_cookies_file {
        command.args(["--cookies", cookies_path]);
    }

    let output = command
        .arg(&*info.url)
        .output()
        .await?;

    if !output.status.success() {
        tracing::error!(
            "Failed to download audio for \"{}\": {}",
            info.url,
            String::from_utf8_lossy(&output.stderr)
        );
        return Err(ApiError::InvalidWSMessage);
    }

    // No ogg in the library
    media::remux_opus_to_mp4("/tmp/tmp.opus".as_ref(), "/tmp/tmp.m4a".as_ref())
        .await
        .map_err(|err| std::io::Error::other(format!("{err:?}")))?;
    let data = tokio::fs::read("/tmp/tmp.m4a").await?;

    Ok((Bytes::from(data), Arc::from("audio/mp4")))
}

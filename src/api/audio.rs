use std::sync::Arc;

use axum::{Json, body::Bytes, extract};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use symphonia::core::{
    formats::{FormatOptions, probe::Hint},
    io::{Cursor, MediaSourceStream},
    meta::{MetadataContainer, MetadataOptions, RawValue, StandardTag, StandardVisualKey, Tag},
};

use crate::{
    ApiError,
    db::{Album, Song, Source, StorageBackend},
};

use super::{
    State,
    auth::{AUTH_COOKIE, authenticate},
};

pub const ALLOWED_COVER_IMAGE_MIME_TYPES: [&str; 3] = ["image/jpeg", "image/jpg", "image/png"];

#[derive(Debug)]
pub struct ParsedMetadata {
    pub title: Option<Arc<str>>,
    pub album: Option<Arc<str>>,
    pub artists: Vec<Arc<str>>,
    pub album_cover: Option<AlbumCover>,
}

#[derive(Debug, Clone)]
pub struct AlbumCover {
    pub data: Bytes,
    pub mime_type: Arc<str>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InitSongInfo {
    Yt(YtInitSongInfo),
    Uploaded(UploadedInitSongInfo),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YtInitSongInfo {
    pub url: Arc<str>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedInitSongInfo {
    pub name: Arc<str>,
    #[allow(unused)]
    pub size: usize,
    #[serde(rename = "type")]
    pub mime_type: Arc<str>,
}

impl InitSongInfo {
    pub fn name(&self) -> Option<&str> {
        match self {
            InitSongInfo::Yt(_) => None,
            InitSongInfo::Uploaded(uploaded_init_song_info) => {
                Some(&*uploaded_init_song_info.name)
            }
        }
    }

    pub fn mime_type(&self) -> Option<&str> {
        match self {
            InitSongInfo::Yt(_) => None,
            InitSongInfo::Uploaded(uploaded_init_song_info) => {
                Some(&*uploaded_init_song_info.mime_type)
            }
        }
    }
}

/// Returns the albums that had their cover populated
pub async fn try_populate_album_covers(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<Vec<String>>, ApiError> {
    let user = authenticate(&state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }

    let albums = Album::get_all(&state.sqlite).await?;
    let songs = Song::get_all_with_tags(&state.sqlite).await?;
    let mut populated = Vec::with_capacity(albums.len());

    for album in albums {
        // get song from op
        let Some(song) = songs.iter().find(|s| s.tags.contains(&album.title)) else {
            tracing::debug!("No song for album {}", album.title);
            continue;
        };
        let Ok(sources) = Source::for_song(song.song.id, &state.sqlite).await else {
            continue;
        };
        let Some(source) = sources.first().cloned() else {
            tracing::debug!("song has no sources {}", song.song.title);
            continue;
        };
        let Some(backend) =
            StorageBackend::get_by_name(&source.storage_backend_name, &state.sqlite).await?
        else {
            continue;
        };
        let Ok(operator) = backend.operator().await else {
            continue;
        };
        let song = operator.read(&source.path).await?;
        let Ok(meta) = get_metadata(
            song.to_bytes(),
            &InitSongInfo::Uploaded(UploadedInitSongInfo {
                name: Arc::from(""),
                size: 0,
                mime_type: Arc::from(source.mime_type.as_str()),
            }),
        )
        .await
        else {
            continue;
        };

        let Some(album_cover) = meta.album_cover else {
            tracing::debug!("No cover for {}", album.title);
            continue;
        };
        let cover_image_mime_type = &*album_cover.mime_type;
        let cover_image_path = format!(
            "images/{}.{}",
            album.title.replace("/", "~slash~"),
            cover_image_mime_type.split_once("/").unwrap().1
        );
        let write_image_res = operator.write(&cover_image_path, album_cover.data).await;
        if let Err(err) = write_image_res {
            tracing::error!("Error writing album cover to backend: {err:?}");
            continue;
        } else {
            let Ok(_) = Album::insert_w_source_and_tag(
                &album.title,
                &cover_image_path,
                cover_image_mime_type,
                &source.storage_backend_name,
                &state.sqlite,
            )
            .await
            else {
                tracing::error!("Error writing new source to DB");
                continue;
            };
        }

        populated.push(album.title);
    }

    Ok(Json(populated))
}

pub async fn get_metadata(
    song: Bytes,
    info: &InitSongInfo,
) -> Result<ParsedMetadata, ApiError> {
    let src = MediaSourceStream::new(Box::new(Cursor::new(song)), Default::default());
    let mut hint = Hint::new();
    if let Some(mime_type) = info.mime_type() {
        hint.mime_type(mime_type);
    }

    // Use the default options for metadata and format readers.
    let meta_opts: MetadataOptions = Default::default();
    let fmt_opts: FormatOptions = Default::default();

    // Probe the media source.
    // Probed metadata (e.g. ID3v2) ends up in the format's log
    let mut format = symphonia::default::get_probe()
        .probe(&hint, src, fmt_opts, meta_opts)
        .await?;

    let mut meta = ParsedMetadata {
        title: info.name().map(Arc::from),
        album: None,
        artists: vec![],
        album_cover: None,
    };

    tracing::debug!("tracks: {:?}", format.tracks());
    if let Some(metadata_rev) = format.metadata().current() {
        populate_from_meta(&mut meta, &metadata_rev.media);
    }

    Ok(meta)
}

pub fn populate_from_meta(meta: &mut ParsedMetadata, parsed_meta: &MetadataContainer) {
    meta.title = get_string_tag(&parsed_meta.tags, |t| matches!(t, StandardTag::TrackTitle(_)))
        .map(Arc::from);
    meta.album =
        get_string_tag(&parsed_meta.tags, |t| matches!(t, StandardTag::Album(_))).map(Arc::from);
    meta.album_cover = parsed_meta
        .visuals
        .iter()
        .find_map(|v| {
            let media_type = v.media_type.as_deref().unwrap_or_default();
            tracing::debug!("Found visual: {}", media_type);
            (v.usage
                .is_some_and(|usage| usage == StandardVisualKey::FrontCover)
                && ALLOWED_COVER_IMAGE_MIME_TYPES.contains(&media_type)
                && media_type.contains("/"))
            .then(|| AlbumCover {
                data: Bytes::copy_from_slice(&v.data),
                mime_type: Arc::from(media_type),
            })
        });

    if let Some(artist) =
        get_string_tag(&parsed_meta.tags, |t| matches!(t, StandardTag::Artist(_))).map(Arc::from)
    {
        meta.artists.push(artist);
    }
}

pub fn get_string_tag(tags: &[Tag], is_key: impl Fn(&StandardTag) -> bool) -> Option<&str> {
    tags.iter()
        .find(|t| t.std.as_ref().is_some_and(&is_key))
        .and_then(|t| match &t.raw.value {
            RawValue::String(v) => Some(v.as_str()),
            _ => None,
        })
}

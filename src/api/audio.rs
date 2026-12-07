use std::sync::Arc;

use axum::{Json, body::Bytes, extract};
use axum_extra::extract::CookieJar;
use sqlx::{Pool, Sqlite};
use symphonia::core::{
    formats::{FormatOptions, probe::Hint},
    io::{Cursor, MediaSourceStream},
    meta::{MetadataContainer, MetadataOptions, RawValue, StandardTag, StandardVisualKey, Tag},
};

use crate::{
    ApiError,
    db::{Album, Asset, StorageBackend, Track, artist},
};

use super::{
    State,
    auth::{AUTH_COOKIE, authenticate},
};

pub const ALLOWED_COVER_IMAGE_MIME_TYPES: [&str; 3] = ["image/jpeg", "image/jpg", "image/png"];

#[derive(Debug, Default)]
pub struct ParsedMetadata {
    pub title: Option<Arc<str>>,
    pub album: Option<Arc<str>>,
    pub album_artists: Vec<String>,
    pub artists: Vec<Arc<str>>,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub year: Option<i64>,
    pub album_cover: Option<AlbumCover>,
}

#[derive(Debug, Clone)]
pub struct AlbumCover {
    pub data: Bytes,
    pub mime_type: Arc<str>,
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
    let tracks = Track::get_all(&state.sqlite).await?;
    let mut populated = Vec::with_capacity(albums.len());

    for album in albums.into_iter().filter(|a| a.cover_asset_id.is_none()) {
        let Some(track) = tracks.iter().find(|t| t.album_id == Some(album.id)) else {
            tracing::debug!("No track for album {}", album.title);
            continue;
        };
        let Some(asset) = Track::original_asset(track.id, &state.sqlite).await? else {
            tracing::debug!("track has no original {}", track.title);
            continue;
        };
        let Some(backend) =
            StorageBackend::get_by_name(&asset.storage_backend_name, &state.sqlite).await?
        else {
            continue;
        };
        let Ok(operator) = backend.operator().await else {
            continue;
        };
        let data = operator.read(&asset.path).await?;
        let Ok(meta) = get_metadata(data.to_bytes(), None, Some(&asset.mime_type)).await else {
            continue;
        };

        let Some(album_cover) = meta.album_cover else {
            tracing::debug!("No cover for {}", album.title);
            continue;
        };
        match store_album_cover(&backend, album.id, album_cover, &state.sqlite).await {
            Ok(true) => populated.push(album.title),
            Ok(false) => {}
            Err(err) => tracing::error!("Error storing album cover: {err:?}"),
        }
    }

    Ok(Json(populated))
}

/// Stores the cover if the album doesn't have one yet, returns whether it did
pub async fn store_album_cover(
    backend: &StorageBackend,
    album_id: i64,
    cover: AlbumCover,
    executor: &Pool<Sqlite>,
) -> Result<bool, ApiError> {
    let Some(album) = Album::get_by_id(album_id, executor).await? else {
        return Ok(false);
    };
    if album.cover_asset_id.is_some() {
        return Ok(false);
    }

    let asset = Asset::find_or_store_cover(backend, cover.data, executor).await?;
    Album::set_cover(album_id, asset.id, executor).await?;
    Ok(true)
}

/// `name` is the title when the file has none
pub async fn get_metadata(
    song: Bytes,
    name: Option<&str>,
    mime_type: Option<&str>,
) -> Result<ParsedMetadata, ApiError> {
    let src = MediaSourceStream::new(Box::new(Cursor::new(song)), Default::default());
    let mut hint = Hint::new();
    if let Some(mime_type) = mime_type {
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

    let mut meta = ParsedMetadata::default();

    tracing::debug!("tracks: {:?}", format.tracks());
    if let Some(metadata_rev) = format.metadata().current() {
        populate_from_meta(&mut meta, &metadata_rev.media);
    }
    if meta.title.is_none() {
        meta.title = name.map(Arc::from);
    }

    Ok(meta)
}

pub fn populate_from_meta(meta: &mut ParsedMetadata, parsed_meta: &MetadataContainer) {
    meta.title = get_string_tag(&parsed_meta.tags, |t| {
        matches!(t, StandardTag::TrackTitle(_))
    })
    .map(Arc::from);
    let album =
        get_string_tag(&parsed_meta.tags, |t| matches!(t, StandardTag::Album(_))).map(album_name);
    meta.album = album.as_ref().map(|(name, _)| Arc::from(name.as_str()));
    meta.album_cover = parsed_meta.visuals.iter().find_map(|v| {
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

    if let Some(album_artist) = get_string_tag(&parsed_meta.tags, |t| {
        matches!(t, StandardTag::AlbumArtist(_))
    }) {
        meta.album_artists = artist::split_names(album_artist);
    }
    let number = |is: fn(&StandardTag) -> Option<u64>| {
        parsed_meta
            .tags
            .iter()
            .find_map(|t| t.std.as_ref().and_then(is))
            .and_then(|n| i64::try_from(n).ok())
            .filter(|n| *n > 0)
    };
    meta.track_no = number(|t| match t {
        StandardTag::TrackNumber(n) => Some(*n),
        _ => None,
    });
    // A disc in the album's name wins: each disc tagged as its own album
    // says it's disc 1
    meta.disc_no = album.and_then(|(_, disc)| disc).or(number(|t| match t {
        StandardTag::DiscNumber(n) => Some(*n),
        _ => None,
    }));
    // Years and dates like "2024-05-01" or "20240501"
    meta.year = parsed_meta.tags.iter().find_map(|t| match t.std.as_ref()? {
        StandardTag::ReleaseYear(y) | StandardTag::RecordingYear(y) => Some(i64::from(*y)),
        StandardTag::ReleaseDate(d) | StandardTag::RecordingDate(d) => d.get(..4)?.parse().ok(),
        _ => None,
    });

    meta.artists = parse_artists(&parsed_meta.tags, meta.title.as_deref())
        .into_iter()
        .map(Arc::from)
        .collect();
}

/// ARTISTS lists one name per value, else ARTIST gets split up. Featured ones in the title go last
fn parse_artists(tags: &[Tag], title: Option<&str>) -> Vec<String> {
    let strings = |is: &dyn Fn(&Tag) -> bool| -> Vec<&str> {
        tags.iter()
            .filter(|t| is(t))
            .filter_map(|t| match &t.raw.value {
                RawValue::String(v) => Some(v.as_str()),
                _ => None,
            })
            .collect()
    };

    // Picard's multi-value tag, e.g. TXXX:ARTISTS or ----:com.apple.iTunes:ARTISTS
    let listed = strings(&|t| {
        t.raw
            .key
            .rsplit(':')
            .next()
            .is_some_and(|k| k.eq_ignore_ascii_case("ARTISTS"))
            || t.raw.sub_fields.iter().flatten().any(
                |f| matches!(&f.value, RawValue::String(v) if v.eq_ignore_ascii_case("ARTISTS")),
            )
    });

    let mut names = Vec::new();
    if listed.is_empty() {
        for raw in strings(&|t| matches!(t.std, Some(StandardTag::Artist(_)))) {
            artist::merge_names(&mut names, artist::split_names(raw));
        }
    } else {
        artist::merge_names(
            &mut names,
            listed
                .iter()
                .flat_map(|v| v.split('\0'))
                .map(str::to_string)
                .collect(),
        );
    }
    if let Some(title) = title {
        artist::merge_names(&mut names, artist::featured_in_title(title));
    }
    names
}

/// Each disc's songs tagged as their own album, like "Name Disc 01" or
/// "Name [CD 2]", land in one with the disc number. Of names joined by ";",
/// one without a disc is the whole release's
fn album_name(raw: &str) -> (String, Option<i64>) {
    let parts: Vec<&str> = raw.split(';').map(str::trim).collect();
    let discs: Vec<Option<(&str, i64)>> = parts.iter().map(|p| without_disc(p)).collect();
    let Some(disc) = discs.iter().flatten().map(|(_, d)| *d).next() else {
        return (raw.trim().to_string(), None);
    };
    let name = parts
        .iter()
        .zip(&discs)
        .find(|(p, d)| d.is_none() && !p.is_empty())
        .map(|(p, _)| *p)
        .or_else(|| discs.iter().flatten().map(|(name, _)| *name).next())
        .unwrap_or(raw);
    (name.to_string(), Some(disc))
}

/// The name before a disc at its end, and the disc's number
fn without_disc(name: &str) -> Option<(&str, i64)> {
    let name = name.trim_end();
    let (base, disc) = match name.chars().last()? {
        close @ (')' | ']' | '}') => {
            let open = match close {
                ')' => '(',
                ']' => '[',
                _ => '{',
            };
            let start = name.rfind(open)?;
            let (at, disc) = disc_at_end(name[start + 1..name.len() - 1].trim())?;
            (at == 0).then_some((&name[..start], disc))?
        }
        _ => {
            let (at, disc) = disc_at_end(name)?;
            (&name[..at], disc)
        }
    };
    let base = base.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '-' | '–' | '—' | ':' | ',' | '_' | '/' | '|' | '~')
    });
    (!base.trim().is_empty() && disc > 0).then_some((base.trim(), disc))
}

/// Where "Disc 2", "CD1" or "Disk 1 of 3" starts at the end, and its number
fn disc_at_end(s: &str) -> Option<(usize, i64)> {
    fn digits_at_end(s: &str) -> Option<(&str, i64)> {
        let rest = s.trim_end_matches(|c: char| c.is_ascii_digit());
        let n = s[rest.len()..].parse().ok()?;
        Some((rest, n))
    }
    let (mut rest, mut disc) = digits_at_end(s.trim_end())?;
    // "1 of 3", "1/3"
    let before = rest.trim_end();
    let lower = before.to_ascii_lowercase();
    let of = if lower.ends_with(" of") {
        Some(&before[..before.len() - 2])
    } else {
        before.strip_suffix('/')
    };
    if let Some(of) = of
        && let Some((r, d)) = digits_at_end(of.trim_end())
        && r.len() < of.trim_end().len()
    {
        (rest, disc) = (r, d);
    }
    let rest = rest.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '#'));
    let lower = rest.to_ascii_lowercase();
    let keyword = ["disc", "disk", "cd"]
        .into_iter()
        .find(|k| lower.ends_with(k))?;
    let at = rest.len() - keyword.len();
    // A word of its own, not the end of one like "ABCD1"
    if rest[..at].chars().last().is_some_and(char::is_alphanumeric) {
        return None;
    }
    Some((at, disc))
}

pub fn get_string_tag(tags: &[Tag], is_key: impl Fn(&StandardTag) -> bool) -> Option<&str> {
    tags.iter()
        .find(|t| t.std.as_ref().is_some_and(&is_key))
        .and_then(|t| match &t.raw.value {
            RawValue::String(v) => Some(v.as_str()),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::album_name;

    #[test]
    fn album_names_without_discs() {
        let name = |raw| album_name(raw);
        assert_eq!(
            name(
                "Dragon Quest Symphonic Suite I - IX Disc 01;Dragon Quest Symphonic Suite Scene-Separated I~IX"
            ),
            (
                "Dragon Quest Symphonic Suite Scene-Separated I~IX".into(),
                Some(1)
            )
        );
        assert_eq!(name("Name Disc 10"), ("Name".into(), Some(10)));
        assert_eq!(name("Name - Disc 2"), ("Name".into(), Some(2)));
        assert_eq!(name("Name CD1"), ("Name".into(), Some(1)));
        assert_eq!(name("Name (Disc 2)"), ("Name".into(), Some(2)));
        assert_eq!(name("Name [CD 3]"), ("Name".into(), Some(3)));
        assert_eq!(name("Name: disk 2 of 3"), ("Name".into(), Some(2)));
        assert_eq!(name("Name, Disc #2"), ("Name".into(), Some(2)));
        assert_eq!(name("Name (Disc 1/2)"), ("Name".into(), Some(1)));
        assert_eq!(name("Name Disc 01;Name Disc 01"), ("Name".into(), Some(1)));
        // Not a disc
        assert_eq!(name("ABCD1"), ("ABCD1".into(), None));
        assert_eq!(name("Disc 2"), ("Disc 2".into(), None));
        assert_eq!(name("Greatest Hits CD"), ("Greatest Hits CD".into(), None));
        assert_eq!(name("Live (2011)"), ("Live (2011)".into(), None));
        assert_eq!(name("Love; Hate"), ("Love; Hate".into(), None));
        assert_eq!(name("Vol. 2"), ("Vol. 2".into(), None));
    }
}

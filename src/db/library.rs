use rustc_hash::FxHashMap;
use serde::Serialize;
use sqlx::Pool;

use super::{Album, Artist, Error, Tag, Track, track::Rendition};

/// Everything the client needs to browse the library
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Library.ts")]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub tracks: Vec<LibraryTrack>,
    pub albums: Vec<LibraryAlbum>,
    pub artists: Vec<Artist>,
    pub tags: Vec<Tag>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/LibraryTrack.ts")]
#[serde(rename_all = "camelCase")]
pub struct LibraryTrack {
    #[serde(flatten)]
    #[ts(flatten)]
    pub track: Track,
    pub artist_ids: Vec<i64>,
    pub tag_ids: Vec<i64>,
    pub renditions: Vec<Rendition>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/LibraryAlbum.ts")]
#[serde(rename_all = "camelCase")]
pub struct LibraryAlbum {
    #[serde(flatten)]
    #[ts(flatten)]
    pub album: Album,
    pub artist_ids: Vec<i64>,
}

impl Library {
    pub async fn load(executor: &Pool<super::DB>) -> Result<Self, Error> {
        let mut track_artists = FxHashMap::<i64, Vec<i64>>::default();
        for r in sqlx::query!(
            "SELECT track_id, artist_id FROM track_artists ORDER BY track_id, position"
        )
        .fetch_all(executor)
        .await
        .map_err(|e| Error::Select("track_artists", e))?
        {
            track_artists
                .entry(r.track_id)
                .or_default()
                .push(r.artist_id);
        }

        let mut track_tags = FxHashMap::<i64, Vec<i64>>::default();
        for r in sqlx::query!("SELECT track_id, tag_id FROM track_tags")
            .fetch_all(executor)
            .await
            .map_err(|e| Error::Select("track_tags", e))?
        {
            track_tags.entry(r.track_id).or_default().push(r.tag_id);
        }

        let mut renditions = FxHashMap::<i64, Vec<Rendition>>::default();
        for r in sqlx::query!(
            r#"
            SELECT r.track_id, r.asset_id, r.kind, a.mime_type, a.codec, a.container,
                COALESCE(r.bitrate_kbps, a.bitrate / 1000) AS bitrate_kbps,
                a.sample_rate, a.bit_depth,
                -- Of the file that's streamed
                COALESCE(lean.size, a.size) AS "size: i64"
            FROM renditions r JOIN assets a ON a.id = r.asset_id
            LEFT JOIN lean_copies l ON l.source_asset_id = a.id
            LEFT JOIN assets lean ON lean.id = l.asset_id
            "#
        )
        .fetch_all(executor)
        .await
        .map_err(|e| Error::Select("renditions", e))?
        {
            renditions.entry(r.track_id).or_default().push(Rendition {
                asset_id: r.asset_id,
                kind: r.kind,
                mime_type: r.mime_type,
                codec: r.codec,
                container: r.container,
                bitrate_kbps: r.bitrate_kbps,
                sample_rate: r.sample_rate,
                bit_depth: r.bit_depth,
                size: r.size,
            });
        }

        let mut album_artists = FxHashMap::<i64, Vec<i64>>::default();
        for r in sqlx::query!(
            "SELECT album_id, artist_id FROM album_artists ORDER BY album_id, position"
        )
        .fetch_all(executor)
        .await
        .map_err(|e| Error::Select("album_artists", e))?
        {
            album_artists
                .entry(r.album_id)
                .or_default()
                .push(r.artist_id);
        }

        let tracks = Track::get_all(executor)
            .await?
            .into_iter()
            .map(|track| LibraryTrack {
                artist_ids: track_artists.remove(&track.id).unwrap_or_default(),
                tag_ids: track_tags.remove(&track.id).unwrap_or_default(),
                renditions: renditions.remove(&track.id).unwrap_or_default(),
                track,
            })
            .collect();

        let albums = Album::get_all(executor)
            .await?
            .into_iter()
            .map(|album| LibraryAlbum {
                artist_ids: album_artists.remove(&album.id).unwrap_or_default(),
                album,
            })
            .collect();

        Ok(Self {
            tracks,
            albums,
            artists: Artist::get_all(executor).await?,
            tags: Tag::get_all(executor).await?,
        })
    }
}

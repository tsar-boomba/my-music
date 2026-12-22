//! Library edits, each queues `write_tags` for the tracks whose files change

use axum::{Json, body::Bytes, extract};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    ApiError,
    db::{self, Album, Artist, Asset, Conn, StorageBackend, Tag, Track},
    jobs::{Job, media},
};

use super::{State, auth::authenticate_admin};

/// Missing -> None, null -> Some(None)
fn nullable<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

fn non_empty(field: &str, value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ApiError::BadRequest(format!("{field} can't be empty")));
    }
    Ok(value.to_string())
}

fn select(table: &'static str) -> impl FnOnce(sqlx::Error) -> db::Error {
    move |e| db::Error::Select(table, e)
}

fn update(table: &'static str) -> impl FnOnce(sqlx::Error) -> db::Error {
    move |e| db::Error::Update(table, e)
}

/// Names to ids in order, creating missing artists
async fn artist_ids(names: &[String], conn: &mut Conn) -> Result<Vec<i64>, ApiError> {
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        let name = non_empty("artist", name)?;
        let (id, _) = Artist::find_or_create(&name, conn).await?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Edits come in bursts, files are only rewritten once they've settled. Ones
/// already waiting cover what's changed since
const WRITE_TAGS_AFTER: &str = "+10 minutes";

async fn write_tags_for(track_ids: &[i64], conn: &mut Conn) -> Result<(), ApiError> {
    for &track_id in track_ids {
        Job::WriteTags { track_id }
            .enqueue_after(WRITE_TAGS_AFTER, &mut *conn)
            .await?;
    }
    Ok(())
}

async fn tracks_with_tag(tag_id: i64, conn: &mut Conn) -> Result<Vec<i64>, ApiError> {
    Ok(
        sqlx::query_scalar!("SELECT track_id FROM track_tags WHERE tag_id = $1", tag_id)
            .fetch_all(conn)
            .await
            .map_err(select("track_tags"))?,
    )
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/TrackPatch.ts")]
#[serde(rename_all = "camelCase")]
pub struct TrackPatch {
    #[ts(optional)]
    title: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(optional)]
    track_no: Option<Option<i64>>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(optional)]
    disc_no: Option<Option<i64>>,
    /// Album title, found or created; null removes it
    #[serde(default, deserialize_with = "nullable")]
    #[ts(optional)]
    album: Option<Option<String>>,
    #[ts(optional)]
    artists: Option<Vec<String>>,
    #[ts(optional)]
    tag_ids: Option<Vec<i64>>,
}

pub async fn patch_track(
    extract::State(state): extract::State<State>,
    extract::Path(track_id): extract::Path<i64>,
    cookies: CookieJar,
    Json(patch): Json<TrackPatch>,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("tracks", e))?;

    let exists = sqlx::query_scalar!("SELECT 1 FROM tracks WHERE id = $1", track_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(select("tracks"))?
        .is_some();
    if !exists {
        return Err(ApiError::NotFound);
    }

    if let Some(title) = patch.title {
        let title = non_empty("title", &title)?;
        sqlx::query!(
            "UPDATE tracks SET title = $1 WHERE id = $2",
            title,
            track_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("tracks"))?;
    }
    if let Some(track_no) = patch.track_no {
        sqlx::query!(
            "UPDATE tracks SET track_no = $1 WHERE id = $2",
            track_no,
            track_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("tracks"))?;
    }
    if let Some(disc_no) = patch.disc_no {
        sqlx::query!(
            "UPDATE tracks SET disc_no = $1 WHERE id = $2",
            disc_no,
            track_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("tracks"))?;
    }
    if let Some(album) = patch.album {
        let album_id = match album.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            Some(title) => Some(Album::find_or_create(title, &mut tx).await?.0),
            None => None,
        };
        sqlx::query!(
            "UPDATE tracks SET album_id = $1 WHERE id = $2",
            album_id,
            track_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("tracks"))?;
    }
    if let Some(artists) = patch.artists {
        let ids = artist_ids(&artists, &mut tx).await?;
        sqlx::query!("DELETE FROM track_artists WHERE track_id = $1", track_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Delete("track_artists", e))?;
        Track::add_artists(track_id, &ids, &mut tx).await?;
    }
    if let Some(tag_ids) = patch.tag_ids {
        sqlx::query!("DELETE FROM track_tags WHERE track_id = $1", track_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Delete("track_tags", e))?;
        for tag_id in tag_ids {
            // Unknown tags are ignored
            sqlx::query!(
                "INSERT OR IGNORE INTO track_tags (track_id, tag_id) SELECT $1, id FROM tags WHERE id = $2",
                track_id,
                tag_id
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Insert("track_tags", e))?;
        }
    }

    write_tags_for(&[track_id], &mut tx).await?;
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("tracks", e))?;
    Ok(())
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/AlbumPatch.ts")]
#[serde(rename_all = "camelCase")]
pub struct AlbumPatch {
    #[ts(optional)]
    title: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(optional)]
    year: Option<Option<i64>>,
    #[ts(optional)]
    artists: Option<Vec<String>>,
    /// Put on every track, unknown tags are ignored
    #[ts(optional)]
    add_tag_ids: Option<Vec<i64>>,
    /// Taken off every track
    #[ts(optional)]
    remove_tag_ids: Option<Vec<i64>>,
}

pub async fn patch_album(
    extract::State(state): extract::State<State>,
    extract::Path(album_id): extract::Path<i64>,
    cookies: CookieJar,
    Json(patch): Json<AlbumPatch>,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;

    if Album::get_by_id(album_id, &mut *tx).await?.is_none() {
        return Err(ApiError::NotFound);
    }

    if let Some(title) = patch.title {
        let title = non_empty("title", &title)?;
        sqlx::query!(
            "UPDATE albums SET title = $1 WHERE id = $2",
            title,
            album_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("albums"))?;
    }
    if let Some(year) = patch.year {
        sqlx::query!("UPDATE albums SET year = $1 WHERE id = $2", year, album_id)
            .execute(&mut *tx)
            .await
            .map_err(update("albums"))?;
    }
    if let Some(artists) = patch.artists {
        let ids = artist_ids(&artists, &mut tx).await?;
        sqlx::query!("DELETE FROM album_artists WHERE album_id = $1", album_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Delete("album_artists", e))?;
        for (position, artist_id) in ids.into_iter().enumerate() {
            let position = position as i64;
            sqlx::query!(
                "INSERT INTO album_artists (album_id, artist_id, position) VALUES ($1, $2, $3)",
                album_id,
                artist_id,
                position
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Insert("album_artists", e))?;
        }
    }

    let track_ids = sqlx::query_scalar!("SELECT id FROM tracks WHERE album_id = $1", album_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(select("tracks"))?;
    for tag_id in patch.add_tag_ids.unwrap_or_default() {
        sqlx::query!(
            r#"
            INSERT OR IGNORE INTO track_tags (track_id, tag_id)
            SELECT t.id, tag.id FROM tracks t JOIN tags tag ON tag.id = $2
            WHERE t.album_id = $1
            "#,
            album_id,
            tag_id
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Insert("track_tags", e))?;
    }
    for tag_id in patch.remove_tag_ids.unwrap_or_default() {
        sqlx::query!(
            "DELETE FROM track_tags WHERE tag_id = $1 AND track_id IN (SELECT id FROM tracks WHERE album_id = $2)",
            tag_id,
            album_id
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Delete("track_tags", e))?;
    }

    write_tags_for(&track_ids, &mut tx).await?;
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;
    Ok(())
}

/// Its tracks stay, without an album. Ones without their own art keep the album's cover
#[derive(Debug, Deserialize)]
pub struct DeleteAlbumQuery {
    /// Its songs and their files too, not only left without an album
    #[serde(default)]
    tracks: bool,
}

pub async fn delete_album(
    extract::State(state): extract::State<State>,
    extract::Path(album_id): extract::Path<i64>,
    extract::Query(query): extract::Query<DeleteAlbumQuery>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    if query.tracks {
        let track_ids = sqlx::query_scalar!("SELECT id FROM tracks WHERE album_id = $1", album_id)
            .fetch_all(&state.sqlite)
            .await
            .map_err(select("tracks"))?;
        for id in track_ids {
            Track::delete_w_assets(id, &state.sqlite).await?;
        }
    }
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;

    let Some(album) = Album::get_by_id(album_id, &mut *tx).await? else {
        return Err(ApiError::NotFound);
    };
    let track_ids = sqlx::query_scalar!("SELECT id FROM tracks WHERE album_id = $1", album_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(select("tracks"))?;

    sqlx::query!(
        "UPDATE tracks SET album_id = NULL, cover_asset_id = COALESCE(cover_asset_id, $1) WHERE album_id = $2",
        album.cover_asset_id,
        album_id
    )
    .execute(&mut *tx)
    .await
    .map_err(update("tracks"))?;
    sqlx::query!("DELETE FROM album_artists WHERE album_id = $1", album_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Delete("album_artists", e))?;
    sqlx::query!("DELETE FROM albums WHERE id = $1", album_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Delete("albums", e))?;

    if let Some(cover_id) = album.cover_asset_id {
        forget_unused_cover(cover_id, &mut tx).await?;
    }
    write_tags_for(&track_ids, &mut tx).await?;
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;
    Ok(())
}

/// Takes the album's cover from its songs again, the first embedded art in
/// track order, whatever it's marked as. False when none of them have any
pub async fn find_album_cover(
    extract::State(state): extract::State<State>,
    extract::Path(album_id): extract::Path<i64>,
    cookies: CookieJar,
) -> Result<Json<bool>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let Some(album) = Album::get_by_id(album_id, &state.sqlite).await? else {
        return Err(ApiError::NotFound);
    };
    let track_ids = sqlx::query_scalar!(
        "SELECT id FROM tracks WHERE album_id = $1 ORDER BY disc_no, track_no, id",
        album_id
    )
    .fetch_all(&state.sqlite)
    .await
    .map_err(select("tracks"))?;

    let dir = state.config.work_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let path = dir.join(format!("album-cover-{album_id}"));
    let mut found = None;
    for &track_id in &track_ids {
        let Some(original) = Track::original_asset(track_id, &state.sqlite).await? else {
            continue;
        };
        let art = async {
            let data = original
                .operator(&state.sqlite)
                .await?
                .read(&original.path)
                .await?;
            tokio::fs::write(&path, data.to_bytes()).await?;
            media::extract_cover(&path)
                .await
                .map_err(|e| ApiError::BadRequest(format!("reading the art: {e}")))
        }
        .await;
        tokio::fs::remove_file(&path).await.ok();
        match art {
            Ok(Some(data)) => {
                found = Some((original, data));
                break;
            }
            Ok(None) => {}
            Err(err) => tracing::warn!("no art from track {track_id}: {}", err.describe()),
        }
    }
    let Some((original, data)) = found else {
        return Ok(Json(false));
    };
    set_album_cover(&state, &album, &original.storage_backend_name, data.into()).await?;
    Ok(Json(true))
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/NewAlbum.ts")]
#[serde(rename_all = "camelCase")]
pub struct NewAlbum {
    title: String,
    #[serde(default)]
    artists: Vec<String>,
    #[ts(optional)]
    year: Option<i64>,
    /// The MusicBrainz release, another disc of it joins its album
    #[ts(optional)]
    release_id: Option<String>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/CreatedAlbum.ts")]
#[serde(rename_all = "camelCase")]
pub struct CreatedAlbum {
    id: i64,
    /// Another disc of the release made it before
    existed: bool,
}

/// An album with no release yet, this title and exactly these artists
async fn same_album(
    title: &str,
    artists: &[String],
    conn: &mut Conn,
) -> Result<Option<i64>, ApiError> {
    let names = |names: &mut dyn Iterator<Item = &str>| {
        let mut names: Vec<String> = names.map(|n| n.trim().to_lowercase()).collect();
        names.sort();
        names.dedup();
        names
    };
    let wanted = names(&mut artists.iter().map(String::as_str));
    let ids = sqlx::query_scalar!(
        "SELECT id FROM albums WHERE title = $1 COLLATE NOCASE AND musicbrainz_release_id IS NULL ORDER BY id",
        title
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| db::Error::Select("albums", e))?;
    for id in ids {
        let theirs = sqlx::query_scalar!(
            "SELECT artists.name FROM album_artists JOIN artists ON artists.id = album_artists.artist_id WHERE album_artists.album_id = $1",
            id
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| db::Error::Select("album_artists", e))?;
        if names(&mut theirs.iter().map(String::as_str)) == wanted {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// A new album, even with a title another has, so songs added to it one at a
/// time land together. One of the same release is used instead, for its other
/// discs
pub async fn create_album(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(new): Json<NewAlbum>,
) -> Result<Json<CreatedAlbum>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let title = non_empty("title", &new.title)?;
    let release_id = new
        .release_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;
    if let Some(release_id) = release_id {
        if let Some(id) = sqlx::query_scalar!(
            "SELECT id FROM albums WHERE musicbrainz_release_id = $1 LIMIT 1",
            release_id
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| db::Error::Select("albums", e))?
        {
            return Ok(Json(CreatedAlbum { id, existed: true }));
        }
        // Imported before albums kept their release: the same title and
        // artists, then it's this release from now on
        if let Some(id) = same_album(&title, &new.artists, &mut tx).await? {
            sqlx::query!(
                "UPDATE albums SET musicbrainz_release_id = $1 WHERE id = $2",
                release_id,
                id
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| db::Error::Update("albums", e))?;
            tx.commit()
                .await
                .map_err(|e| db::Error::Transaction("albums", e))?;
            return Ok(Json(CreatedAlbum { id, existed: true }));
        }
    }
    let album_id = sqlx::query!(
        "INSERT INTO albums (title, year, musicbrainz_release_id) VALUES ($1, $2, $3)",
        title,
        new.year,
        release_id
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| db::Error::Insert("albums", e))?
    .last_insert_rowid();
    for (position, artist_id) in artist_ids(&new.artists, &mut tx)
        .await?
        .into_iter()
        .enumerate()
    {
        let position = position as i64;
        sqlx::query!(
            "INSERT INTO album_artists (album_id, artist_id, position) VALUES ($1, $2, $3)",
            album_id,
            artist_id,
            position
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Insert("album_artists", e))?;
    }
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;
    Ok(Json(CreatedAlbum {
        id: album_id,
        existed: false,
    }))
}

/// An image as the album's cover, replacing what it had
pub async fn upload_album_cover(
    extract::State(state): extract::State<State>,
    extract::Path(album_id): extract::Path<i64>,
    cookies: CookieJar,
    body: Bytes,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let Some(album) = Album::get_by_id(album_id, &state.sqlite).await? else {
        return Err(ApiError::NotFound);
    };
    if !matches!(
        image::guess_format(&body),
        Ok(image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP)
    ) {
        return Err(ApiError::BadRequest(
            "covers can be jpeg, png or webp".into(),
        ));
    }
    set_album_cover(&state, &album, super::DEFAULT_BACKEND, body).await
}

/// Stores the art, unless it's stored already, and makes it the album's.
/// Its songs with the same art show the album's from then on
async fn set_album_cover(
    state: &State,
    album: &Album,
    backend: &str,
    data: Bytes,
) -> Result<(), ApiError> {
    let album_id = album.id;
    let Some(backend) = StorageBackend::get_by_name(backend, &state.sqlite).await? else {
        return Err(ApiError::BadRequest(format!("no storage named {backend}")));
    };
    let cover = Asset::find_or_store_cover(&backend, data, &state.sqlite).await?;
    if album.cover_asset_id == Some(cover.id) {
        return Ok(());
    }
    let track_ids = sqlx::query_scalar!("SELECT id FROM tracks WHERE album_id = $1", album_id)
        .fetch_all(&state.sqlite)
        .await
        .map_err(select("tracks"))?;

    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;
    Album::set_cover(album_id, cover.id, &mut *tx).await?;
    // Songs with this art show the album's now
    sqlx::query!(
        "UPDATE tracks SET cover_asset_id = NULL WHERE album_id = $1 AND cover_asset_id = $2",
        album_id,
        cover.id
    )
    .execute(&mut *tx)
    .await
    .map_err(update("tracks"))?;
    if let Some(old) = album.cover_asset_id {
        forget_unused_cover(old, &mut tx).await?;
    }
    write_tags_for(&track_ids, &mut tx).await?;
    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("albums", e))?;
    Ok(())
}

/// Deletes a cover and its sizes once nothing shows it
async fn forget_unused_cover(cover_id: i64, conn: &mut Conn) -> Result<(), ApiError> {
    let in_use = sqlx::query_scalar!(
        r#"SELECT EXISTS (
            SELECT 1 FROM albums WHERE cover_asset_id = $1
            UNION ALL SELECT 1 FROM tracks WHERE cover_asset_id = $1
        ) AS "in_use!: bool""#,
        cover_id
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(select("assets"))?;
    if in_use {
        return Ok(());
    }

    let files = sqlx::query!(
        r#"
        SELECT id, storage_backend_name, path FROM assets
        WHERE id = $1 OR id IN (SELECT asset_id FROM asset_variants WHERE source_asset_id = $1)
        "#,
        cover_id
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(select("assets"))?;
    for file in &files {
        crate::jobs::delete_blob_later(&file.storage_backend_name, &file.path, &mut *conn).await?;
    }
    // Variants first, they reference the cover
    for file in files
        .iter()
        .filter(|f| f.id != cover_id)
        .chain(files.iter().filter(|f| f.id == cover_id))
    {
        sqlx::query!("DELETE FROM assets WHERE id = $1", file.id)
            .execute(&mut *conn)
            .await
            .map_err(|e| db::Error::Delete("assets", e))?;
    }
    Ok(())
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/TagInput.ts")]
#[serde(rename_all = "camelCase")]
pub struct TagInput {
    #[ts(optional)]
    name: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(optional)]
    background_color: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(optional)]
    text_color: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(optional)]
    border_color: Option<Option<String>>,
}

/// Names are unique ignoring case
async fn check_tag_name(name: &str, tag_id: i64, conn: &mut Conn) -> Result<(), ApiError> {
    let taken = sqlx::query_scalar!(
        "SELECT 1 FROM tags WHERE name = $1 COLLATE NOCASE AND id != $2",
        name,
        tag_id
    )
    .fetch_optional(conn)
    .await
    .map_err(select("tags"))?
    .is_some();
    if taken {
        return Err(ApiError::BadRequest(
            "a tag with that name already exists".into(),
        ));
    }
    Ok(())
}

fn tag_name_taken(e: sqlx::Error) -> ApiError {
    if e.as_database_error()
        .is_some_and(|d| d.is_unique_violation())
    {
        return ApiError::BadRequest("a tag with that name already exists".into());
    }
    db::Error::Update("tags", e).into()
}

pub async fn create_tag(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
    Json(input): Json<TagInput>,
) -> Result<Json<Tag>, ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let name = non_empty("name", input.name.as_deref().unwrap_or_default())?;
    let mut conn = state
        .sqlite
        .acquire()
        .await
        .map_err(|e| db::Error::Transaction("tags", e))?;
    check_tag_name(&name, 0, &mut conn).await?;
    let (background, text, border) = (
        input.background_color.flatten(),
        input.text_color.flatten(),
        input.border_color.flatten(),
    );
    let tag = sqlx::query_as!(
        Tag,
        "INSERT INTO tags (name, background_color, text_color, border_color) VALUES ($1, $2, $3, $4) RETURNING *",
        name,
        background,
        text,
        border
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(tag_name_taken)?;
    Ok(Json(tag))
}

pub async fn patch_tag(
    extract::State(state): extract::State<State>,
    extract::Path(tag_id): extract::Path<i64>,
    cookies: CookieJar,
    Json(input): Json<TagInput>,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("tags", e))?;

    let Some(old_name) = sqlx::query_scalar!("SELECT name FROM tags WHERE id = $1", tag_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(select("tags"))?
    else {
        return Err(ApiError::NotFound);
    };

    if let Some(name) = input.name {
        let name = non_empty("name", &name)?;
        check_tag_name(&name, tag_id, &mut tx).await?;
        sqlx::query!("UPDATE tags SET name = $1 WHERE id = $2", name, tag_id)
            .execute(&mut *tx)
            .await
            .map_err(tag_name_taken)?;
        // Only the name ends up in files
        if name != old_name {
            let track_ids = tracks_with_tag(tag_id, &mut tx).await?;
            write_tags_for(&track_ids, &mut tx).await?;
        }
    }
    if let Some(color) = input.background_color {
        sqlx::query!(
            "UPDATE tags SET background_color = $1 WHERE id = $2",
            color,
            tag_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("tags"))?;
    }
    if let Some(color) = input.text_color {
        sqlx::query!(
            "UPDATE tags SET text_color = $1 WHERE id = $2",
            color,
            tag_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("tags"))?;
    }
    if let Some(color) = input.border_color {
        sqlx::query!(
            "UPDATE tags SET border_color = $1 WHERE id = $2",
            color,
            tag_id
        )
        .execute(&mut *tx)
        .await
        .map_err(update("tags"))?;
    }

    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("tags", e))?;
    Ok(())
}

pub async fn delete_tag(
    extract::State(state): extract::State<State>,
    extract::Path(tag_id): extract::Path<i64>,
    cookies: CookieJar,
) -> Result<(), ApiError> {
    authenticate_admin(&state, &cookies).await?;
    let mut tx = db::begin_write(&state.sqlite)
        .await
        .map_err(|e| db::Error::Transaction("tags", e))?;

    let track_ids = tracks_with_tag(tag_id, &mut tx).await?;
    let deleted = sqlx::query!("DELETE FROM tags WHERE id = $1", tag_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db::Error::Delete("tags", e))?
        .rows_affected();
    if deleted == 0 {
        return Err(ApiError::NotFound);
    }
    write_tags_for(&track_ids, &mut tx).await?;

    tx.commit()
        .await
        .map_err(|e| db::Error::Transaction("tags", e))?;
    Ok(())
}

use serde::Serialize;
use sqlx::prelude::*;

use super::Error;

#[derive(Debug, FromRow, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Album.ts")]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: i64,
    pub title: String,
    pub sort_title: Option<String>,
    pub year: Option<i64>,
    pub link: Option<String>,
    pub cover_asset_id: Option<i64>,
    /// Only to find it again, not sent
    #[allow(dead_code)]
    #[serde(skip)]
    #[ts(skip)]
    pub musicbrainz_release_id: Option<String>,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub created_at: jiff::civil::DateTime,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub updated_at: jiff::civil::DateTime,
}

impl Album {
    pub async fn get_all(
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Vec<Self>, Error> {
        sqlx::query_as!(Album, "SELECT * FROM albums")
            .fetch_all(executor)
            .await
            .map_err(|e| Error::Select("albums", e))
    }

    pub async fn get_by_id(
        id: i64,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Option<Self>, Error> {
        sqlx::query_as!(Album, "SELECT * FROM albums WHERE id = $1", id)
            .fetch_optional(executor)
            .await
            .map_err(|e| Error::Select("albums", e))
    }

    /// Returns the id of the album with this title ignoring case, creating it if needed
    pub async fn find_or_create(title: &str, conn: &mut super::Conn) -> Result<(i64, bool), Error> {
        if let Some(id) = sqlx::query_scalar!(
            "SELECT id FROM albums WHERE title = $1 COLLATE NOCASE ORDER BY id LIMIT 1",
            title
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| Error::Select("albums", e))?
        {
            return Ok((id, false));
        }

        let id = sqlx::query!("INSERT INTO albums (title) VALUES ($1)", title)
            .execute(&mut *conn)
            .await
            .map_err(|e| Error::Insert("albums", e))?
            .last_insert_rowid();
        Ok((id, true))
    }

    pub async fn set_cover(
        id: i64,
        asset_id: i64,
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<(), Error> {
        sqlx::query!(
            "UPDATE albums SET cover_asset_id = $1 WHERE id = $2",
            asset_id,
            id
        )
        .execute(executor)
        .await
        .map_err(|e| Error::Update("albums", e))
        .map(|_| ())
    }
}

use serde::Serialize;
use sqlx::prelude::*;

use super::Error;

#[derive(Debug, FromRow, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Artist.ts")]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub id: i64,
    pub name: String,
    pub sort_name: Option<String>,
    pub link: Option<String>,
    pub image_asset_id: Option<i64>,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub created_at: jiff::civil::DateTime,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub updated_at: jiff::civil::DateTime,
}

impl Artist {
    pub async fn get_all(
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Vec<Self>, Error> {
        sqlx::query_as!(Artist, "SELECT * FROM artists")
            .fetch_all(executor)
            .await
            .map_err(|e| Error::Select("artists", e))
    }

    /// Returns the id of the artist with this exact name, creating it if needed
    pub async fn find_or_create(name: &str, conn: &mut super::Conn) -> Result<(i64, bool), Error> {
        if let Some(id) = sqlx::query_scalar!(
            "SELECT id FROM artists WHERE name = $1 ORDER BY id LIMIT 1",
            name
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| Error::Select("artists", e))?
        {
            return Ok((id, false));
        }

        let id = sqlx::query!("INSERT INTO artists (name) VALUES ($1)", name)
            .execute(&mut *conn)
            .await
            .map_err(|e| Error::Insert("artists", e))?
            .last_insert_rowid();
        Ok((id, true))
    }
}

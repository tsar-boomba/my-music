use serde::Serialize;
use sqlx::prelude::*;

use super::Error;

/// User tag for loose grouping (series, genre, vibe)
#[derive(Debug, FromRow, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Tag.ts")]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    pub id: i64,
    pub name: String,
    pub background_color: Option<String>,
    pub text_color: Option<String>,
    pub border_color: Option<String>,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub created_at: jiff::civil::DateTime,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub updated_at: jiff::civil::DateTime,
}

impl Tag {
    pub async fn get_all(
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Vec<Self>, Error> {
        sqlx::query_as!(Tag, "SELECT * FROM tags")
            .fetch_all(executor)
            .await
            .map_err(|e| Error::Select("tags", e))
    }
}

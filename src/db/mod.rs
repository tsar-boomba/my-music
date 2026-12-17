use sqlx::Sqlite;
use thiserror::Error;

pub mod album;
pub mod artist;
pub mod asset;
pub mod library;
pub mod storage_backend;
pub mod storage_reads;
pub mod tag;
pub mod track;
pub mod upload_progress;
pub mod user;

pub use album::Album;
pub use artist::Artist;
pub use asset::Asset;
pub use library::Library;
pub use storage_backend::{FsConfig, StorageBackend, StorageBackendConfig};
pub use tag::Tag;
pub use track::Track;
pub use user::User;

type DB = Sqlite;

/// Takes the write lock up front. A deferred transaction that reads first
/// fails with SQLITE_BUSY_SNAPSHOT if someone else writes before it does
pub async fn begin_write(
    pool: &sqlx::Pool<Sqlite>,
) -> Result<sqlx::Transaction<'static, Sqlite>, sqlx::Error> {
    pool.begin_with("BEGIN IMMEDIATE").await
}
pub type Conn = sqlx::SqliteConnection;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Error inserting row into {0}: {1:?}")]
    Insert(&'static str, sqlx::Error),
    #[error("Error updating row in {0}: {1:?}")]
    Update(&'static str, sqlx::Error),
    #[error("Error selecting rows from {0}: {1:?}")]
    Select(&'static str, sqlx::Error),
    #[error("Error deleting rows in {0}: {1:?}")]
    Delete(&'static str, sqlx::Error),
    #[error("Row for {0} is invalid because \"{1}\"")]
    InvalidRow(&'static str, String),
    #[error("Error for transaction on {0}: {1:?}")]
    Transaction(&'static str, sqlx::Error),
    #[error("Error deserializing JSON for {0}: {1:?}")]
    Deserialize(&'static str, serde_json::Error),
    #[error("Storage error: {0:?}")]
    Storage(Box<opendal::Error>),
    #[error("IO error: {0:?}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Panics if this is an invalid row error
    pub fn into_sqlx_error(self) -> sqlx::Error {
        match self {
            Error::Insert(_, error) => error,
            Error::Update(_, error) => error,
            Error::Select(_, error) => error,
            Error::Delete(_, error) => error,
            Error::Transaction(_, error) => error,
            Error::InvalidRow(_, _)
            | Error::Deserialize(_, _)
            | Error::Storage(_)
            | Error::Io(_) => {
                panic!("No sqlx error")
            }
        }
    }
}

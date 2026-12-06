#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("drive: {0}")]
    Drive(#[from] cd_da_reader::CdReaderError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("no audio CD in any drive")]
    NoDisc,
    #[error("track {0} isn't an audio track on this disc")]
    NoTrack(u8),
    #[error("flac: {0}")]
    Flac(String),
    #[error("cancelled")]
    Cancelled,
    #[error("couldn't eject: {0}")]
    Eject(String),
    #[cfg(feature = "lookup")]
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

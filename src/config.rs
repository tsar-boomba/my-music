use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use http::Uri;
use serde::Deserialize;

use crate::db::{FsConfig, StorageBackendConfig};

#[derive(Debug, Deserialize)]
pub struct Config {
    #[cfg_attr(debug_assertions, serde(default = "dev_domain"))]
    #[serde(with = "http_serde::uri")]
    pub domain: Uri,

    #[serde(default = "default_listen_addr")]
    pub listen_addr: SocketAddr,

    #[serde(default = "default_true")]
    pub multi_thread_runtime: bool,

    #[serde(default)]
    pub runtime_workers: Option<usize>,

    #[serde(default = "default_env_filter")]
    pub tracing_filter: Arc<str>,

    #[serde(default = "default_web_dir")]
    pub web_dir: Arc<Path>,

    #[serde(default = "default_data_dir")]
    pub data_dir: Arc<Path>,

    #[cfg_attr(debug_assertions, serde(default = "default_storage_backend"))]
    pub init_storage_backend: Arc<StorageBackendConfig>,

    #[cfg_attr(debug_assertions, serde(default = "default_username"))]
    pub init_username: Arc<str>,

    #[cfg_attr(debug_assertions, serde(default = "default_password"))]
    pub init_password: Arc<str>,

    #[cfg_attr(debug_assertions, serde(default = "default_jwt_secret"))]
    pub jwt_secret: Arc<str>,

    #[serde(default = "default_yt_dlp_cookies_path")]
    pub yt_dlp_cookies_path: Arc<str>,

    /// Only seeds the settings on first start, they're changed in the ui after
    #[serde(default)]
    pub transcode: TranscodeConfig,

    /// Only seeds the settings on first start
    #[serde(default = "default_true")]
    pub write_tags_to_originals: bool,

    /// Only seeds the settings on first start
    #[serde(default = "default_radio_config")]
    pub radio: Option<RadioConfig>,
}

#[derive(Debug, Deserialize)]
pub struct RadioConfig {
    /// Relay to publish to
    pub relay: url::Url,
    /// Broadcast path of the top station, tags and playlists go under it
    #[serde(default = "default_radio_path")]
    pub path: String,
    /// Shown for the top station
    #[serde(default = "default_radio_name")]
    pub name: String,
}

fn default_radio_path() -> String {
    "my-music".into()
}

fn default_radio_name() -> String {
    "My Music".into()
}

#[derive(Debug, Deserialize)]
pub struct TranscodeConfig {
    /// 6-510, 192 should be transparent to pretty much anyone
    #[serde(default = "default_opus_bitrate_kbps")]
    pub opus_bitrate_kbps: u32,

    /// Max transcodes running at once
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent: usize,
}

impl Default for TranscodeConfig {
    fn default() -> Self {
        Self {
            opus_bitrate_kbps: default_opus_bitrate_kbps(),
            max_concurrent: default_max_concurrent(),
        }
    }
}

impl Config {
    pub fn from_json(json: &str) -> color_eyre::Result<Self> {
        let mut config: Self = serde_json::from_str(json)?;
        // Static files are canonicalized before checking they're under web_dir,
        // so web_dir has to be canonical too or a symlink in it 404s everything
        config.web_dir = config
            .web_dir
            .canonicalize()
            .map_err(|e| {
                color_eyre::eyre::eyre!("web_dir {} is unusable: {e}", config.web_dir.display())
            })?
            .into();
        let kbps = config.transcode.opus_bitrate_kbps;
        if !(6..=510).contains(&kbps) {
            color_eyre::eyre::bail!("transcode.opus_bitrate_kbps must be 6-510, got {kbps}");
        }
        if config.transcode.max_concurrent == 0 {
            color_eyre::eyre::bail!("transcode.max_concurrent must be at least 1");
        }
        Ok(config)
    }

    pub fn work_dir(&self) -> PathBuf {
        self.data_dir.join("work")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.data_dir.join("staging")
    }
}

fn default_opus_bitrate_kbps() -> u32 {
    192
}

fn default_true() -> bool {
    true
}

fn default_max_concurrent() -> usize {
    4
}

fn dev_domain() -> Uri {
    "localhost".parse().unwrap()
}

fn default_env_filter() -> Arc<str> {
    if cfg!(debug_assertions) {
        Arc::from("info,my_music=debug,axum=debug,axum-core=debug,tower_http=debug")
    } else {
        Arc::from("info,my_music=debug,tower_http=debug")
    }
}

/// 0.0.0.0:8080
fn default_listen_addr() -> SocketAddr {
    if cfg!(debug_assertions) {
        "127.0.0.1:8013".parse().unwrap()
    } else {
        "0.0.0.0:8013".parse().unwrap()
    }
}

fn default_web_dir() -> Arc<Path> {
    if cfg!(debug_assertions) {
        Arc::from(Path::new("./web/dist").canonicalize().unwrap())
    } else {
        Arc::from(Path::new("/my-music-web").canonicalize().unwrap())
    }
}

fn default_data_dir() -> Arc<Path> {
    if cfg!(debug_assertions) {
        fs::create_dir("./my-music-data").ok();
        Arc::from(Path::new("./my-music-data").canonicalize().unwrap())
    } else {
        Arc::from(Path::new("/my-music-data").canonicalize().unwrap())
    }
}

fn default_username() -> Arc<str> {
    if cfg!(debug_assertions) {
        Arc::from("admin")
    } else {
        panic!("Must set INIT_USERNAME variable for production.")
    }
}

fn default_password() -> Arc<str> {
    if cfg!(debug_assertions) {
        Arc::from("password")
    } else {
        panic!("Must set INIT_PASSWORD variable for production.")
    }
}

fn default_jwt_secret() -> Arc<str> {
    if cfg!(debug_assertions) {
        Arc::from("secret")
    } else {
        panic!("Must set JWT_SECRET variable for production.")
    }
}

fn default_storage_backend() -> Arc<StorageBackendConfig> {
    if cfg!(debug_assertions) {
        fs::create_dir("./my-music-data/storage").ok();
        Arc::new(StorageBackendConfig::Fs(FsConfig {
            root: Arc::from(
                PathBuf::from("./my-music-data/storage")
                    .canonicalize()
                    .unwrap()
                    .to_str()
                    .unwrap(),
            ),
        }))
    } else {
        panic!("Must set INIT_PASSWORD env variable for production.")
    }
}

fn default_yt_dlp_cookies_path() -> Arc<str> {
    Arc::from("cookies.txt")
}

fn default_radio_config() -> Option<RadioConfig> {
    if cfg!(debug_assertions) {
        Some(RadioConfig {
            name: default_radio_name(),
            path: "my-music-dev".into(),
            relay: "https://cdn.moq.dev/anon/moq-radio/test".parse().unwrap(),
        })
    } else {
        None
    }
}

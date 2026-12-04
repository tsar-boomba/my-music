//! Server settings changed from the ui, stored in the db. Changes apply live

use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use sqlx::{Pool, Sqlite};
use tokio::sync::watch;

use crate::{config::Config, db};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../web/src/types/ServerSettings.ts",
    rename = "ServerSettings"
)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub radio: RadioSettings,
    pub transcode: TranscodeSettings,
    /// Rewrite tags in originals too, not just transcodes
    pub write_tags_to_originals: bool,
    /// Other background jobs running at once, mostly reading and writing storage
    #[ts(type = "number")]
    pub jobs_at_once: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/RadioSettings.ts")]
#[serde(rename_all = "camelCase", default)]
pub struct RadioSettings {
    /// Broadcast the library as moq-radio stations
    pub enabled: bool,
    /// Relay to publish to
    pub relay: String,
    /// Broadcast path of the top station, tags and playlists go under it
    pub path: String,
    /// Shown for the top station
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/TranscodeSettings.ts")]
#[serde(rename_all = "camelCase", default)]
pub struct TranscodeSettings {
    /// 6-510, 192 should be transparent to pretty much anyone
    pub opus_bitrate_kbps: u32,
    /// Max transcodes running at once
    #[ts(type = "number")]
    pub max_concurrent: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            radio: Default::default(),
            transcode: Default::default(),
            write_tags_to_originals: true,
            jobs_at_once: 4,
        }
    }
}

impl Default for RadioSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            relay: String::new(),
            path: "my-music".into(),
            name: "My Music".into(),
        }
    }
}

impl Default for TranscodeSettings {
    fn default() -> Self {
        Self {
            opus_bitrate_kbps: 192,
            max_concurrent: 4,
        }
    }
}

impl Settings {
    /// Old config files had these, they only seed the db now
    fn from_config(config: &Config) -> Self {
        Self {
            radio: config
                .radio
                .as_ref()
                .map(|r| RadioSettings {
                    enabled: true,
                    relay: r.relay.to_string(),
                    path: r.path.clone(),
                    name: r.name.clone(),
                })
                .unwrap_or_default(),
            transcode: TranscodeSettings {
                opus_bitrate_kbps: config.transcode.opus_bitrate_kbps,
                max_concurrent: config.transcode.max_concurrent,
            },
            write_tags_to_originals: config.write_tags_to_originals,
            ..Default::default()
        }
    }

    pub fn validate(&mut self) -> Result<(), String> {
        let kbps = self.transcode.opus_bitrate_kbps;
        if !(6..=510).contains(&kbps) {
            return Err(format!("opus bitrate must be 6-510, got {kbps}"));
        }
        if !(1..=64).contains(&self.transcode.max_concurrent) {
            return Err("transcodes at once must be 1-64".into());
        }
        if !(1..=64).contains(&self.jobs_at_once) {
            return Err("other jobs at once must be 1-64".into());
        }
        let radio = &mut self.radio;
        radio.relay = radio.relay.trim().to_string();
        radio.path = radio.path.trim().trim_matches('/').to_string();
        radio.name = radio.name.trim().to_string();
        if radio.enabled {
            radio
                .relay
                .parse::<url::Url>()
                .map_err(|e| format!("relay isn't a url: {e}"))?;
            if radio.path.is_empty() {
                return Err("radio path can't be empty".into());
            }
            if radio.name.is_empty() {
                return Err("radio name can't be empty".into());
            }
        }
        Ok(())
    }
}

static SETTINGS: OnceLock<watch::Sender<Arc<Settings>>> = OnceLock::new();

/// Loads the settings, seeding them from the config file the first time
pub async fn init(pool: &Pool<Sqlite>, config: &Config) -> Result<(), db::Error> {
    let stored = sqlx::query_scalar!("SELECT value FROM settings WHERE id = 1")
        .fetch_optional(pool)
        .await
        .map_err(|e| db::Error::Select("settings", e))?;
    let settings = match stored {
        Some(json) => serde_json::from_str(&json).unwrap_or_else(|err| {
            tracing::error!("stored settings are broken, using defaults: {err:?}");
            Settings::default()
        }),
        None => {
            let settings = Settings::from_config(config);
            store(&settings, pool).await?;
            settings
        }
    };
    SETTINGS
        .set(watch::Sender::new(Arc::new(settings)))
        .expect("settings loaded twice");
    Ok(())
}

/// Defaults before `init`, e.g. in tests
pub fn get() -> Arc<Settings> {
    SETTINGS
        .get()
        .map(|s| s.borrow().clone())
        .unwrap_or_default()
}

pub fn subscribe() -> watch::Receiver<Arc<Settings>> {
    SETTINGS
        .get_or_init(|| watch::Sender::new(Default::default()))
        .subscribe()
}

pub async fn save(mut settings: Settings, pool: &Pool<Sqlite>) -> Result<Arc<Settings>, String> {
    settings.validate()?;
    store(&settings, pool).await.map_err(|e| {
        tracing::error!("couldn't save settings: {e:?}");
        "couldn't save settings".to_string()
    })?;
    let settings = Arc::new(settings);
    if let Some(sender) = SETTINGS.get() {
        sender.send_replace(settings.clone());
    }
    Ok(settings)
}

async fn store(settings: &Settings, pool: &Pool<Sqlite>) -> Result<(), db::Error> {
    let json = serde_json::to_string(settings).expect("settings serialize");
    sqlx::query!(
        "INSERT INTO settings (id, value) VALUES (1, $1) ON CONFLICT (id) DO UPDATE SET value = excluded.value",
        json
    )
    .execute(pool)
    .await
    .map_err(|e| db::Error::Update("settings", e))?;
    Ok(())
}

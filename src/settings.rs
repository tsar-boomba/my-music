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
    /// Disk for files jobs may read again, uploads waiting on jobs can go over
    pub file_cache_gb: u32,
    /// Backfills that'd download more than this wait to be run by hand
    pub ask_before_gb: u32,
    pub jobs: JobLimits,
}

/// How many of each background job run at once
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/JobLimits.ts")]
#[serde(rename_all = "camelCase", default)]
pub struct JobLimits {
    #[ts(type = "number")]
    pub probe: usize,
    #[ts(type = "number")]
    pub transcode: usize,
    #[ts(type = "number")]
    pub lean_copy: usize,
    #[ts(type = "number")]
    pub write_tags: usize,
    #[ts(type = "number")]
    pub cover_variants: usize,
    #[ts(type = "number")]
    pub track_cover: usize,
    #[ts(type = "number")]
    pub migrate_copy: usize,
    #[ts(type = "number")]
    pub delete_blob: usize,
    #[ts(type = "number")]
    pub loudness: usize,
}

impl Default for JobLimits {
    fn default() -> Self {
        // Ones uploading whole originals share the uplink, the rest mostly download
        Self {
            probe: 4,
            transcode: 4,
            lean_copy: 8,
            write_tags: 2,
            cover_variants: 4,
            track_cover: 4,
            migrate_copy: 2,
            delete_blob: 8,
            loudness: 4,
        }
    }
}

impl JobLimits {
    /// By the job's kind, as the jobs table has it
    pub fn get(&self, kind: &str) -> usize {
        match kind {
            "probe" => self.probe,
            "transcode" => self.transcode,
            "lean_copy" => self.lean_copy,
            "write_tags" => self.write_tags,
            "cover_variants" => self.cover_variants,
            "track_cover" => self.track_cover,
            "migrate_copy" => self.migrate_copy,
            "delete_blob" => self.delete_blob,
            "loudness" => self.loudness,
            _ => 1,
        }
    }

    fn all(&self) -> [usize; 9] {
        [
            self.probe,
            self.transcode,
            self.lean_copy,
            self.write_tags,
            self.cover_variants,
            self.track_cover,
            self.migrate_copy,
            self.delete_blob,
            self.loudness,
        ]
    }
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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            radio: Default::default(),
            transcode: Default::default(),
            write_tags_to_originals: true,
            file_cache_gb: 10,
            ask_before_gb: 5,
            jobs: Default::default(),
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
            },
            write_tags_to_originals: config.write_tags_to_originals,
            file_cache_gb: Settings::default().file_cache_gb,
            ask_before_gb: Settings::default().ask_before_gb,
            jobs: JobLimits {
                transcode: config.transcode.max_concurrent,
                ..Default::default()
            },
        }
    }

    pub fn validate(&mut self) -> Result<(), String> {
        let kbps = self.transcode.opus_bitrate_kbps;
        if !(6..=510).contains(&kbps) {
            return Err(format!("opus bitrate must be 6-510, got {kbps}"));
        }
        if !self.jobs.all().iter().all(|n| (1..=64).contains(n)) {
            return Err("jobs at once must be 1-64".into());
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

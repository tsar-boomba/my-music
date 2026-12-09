//! What the ui sends and gets back, the same for the web and native players.
//! Exported to TypeScript with the app's commands

use serde::{Deserialize, Serialize};
use specta::Type;

/// A song in the queue, with what the OS shows for it
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
    pub track_id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    #[specta(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artwork: Option<String>,
    pub sources: Sources,
    /// Songs next to each other from the same album are leveled as one
    #[specta(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<i64>,
    /// Once the song's loudness is measured
    #[specta(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<Gain>,
}

/// dB to bring a song to the same loudness as others, already kept from clipping
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Gain {
    /// The song on its own
    pub track: f32,
    /// Its album as a whole, so quiet songs on it stay quiet
    pub album: f32,
}

/// A song the user queued, `id` tells repeats apart
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct QueuedItem {
    pub id: u32,
    pub item: QueueItem,
}

/// What plays after the current song, sent when it changes
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct QueueView {
    /// Queued by the user, these play first
    pub queued: Vec<QueuedItem>,
    /// Then the loaded songs left, by index, in the order they'll play
    pub next: Vec<usize>,
    /// The first of `next` and which songs they are, enough to show them.
    /// Older apps don't send it
    #[specta(optional)]
    #[serde(default)]
    pub upcoming: Vec<Upcoming>,
}

/// A loaded song still to play
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Upcoming {
    /// Its index in the loaded songs, which commands find it by
    pub id: u32,
    pub track_id: i64,
}

/// Stream urls, relative ones are against the server
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, Type)]
pub struct Sources {
    #[specta(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    #[specta(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opus: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    Original,
    Opus,
}

impl Sources {
    /// Like the web's pickRendition
    pub fn pick(&self, prefer_original: bool) -> Option<(SourceKind, &str)> {
        let original = self
            .original
            .as_deref()
            .map(|url| (SourceKind::Original, url));
        let opus = self.opus.as_deref().map(|url| (SourceKind::Opus, url));
        if prefer_original {
            original.or(opus)
        } else {
            opus.or(original)
        }
    }

    pub fn get(&self, kind: SourceKind) -> Option<&str> {
        match kind {
            SourceKind::Original => self.original.as_deref(),
            SourceKind::Opus => self.opus.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PlayerStatus {
    #[default]
    Idle,
    /// Wants to play, waiting on audio
    Loading,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LoopMode {
    #[default]
    Queue,
    Song,
}

/// Everything the ui shows, sent whenever it changes
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSnapshot {
    /// Into the loaded queue, the song playing or the last one before queued ones
    pub index: Option<usize>,
    /// What's playing, loaded or queued
    pub track_id: Option<i64>,
    /// Playing a song the user queued
    pub queued: bool,
    pub status: PlayerStatus,
    /// Seconds
    pub position: f64,
    /// Seconds, once it's known
    pub duration: Option<f64>,
    /// Seconds ready past the position
    pub buffered: f64,
    pub volume: f32,
    pub muted: bool,
    pub loop_mode: LoopMode,
    pub shuffle: bool,
    pub prefer_original: bool,
    /// Songs play at about the same loudness
    pub leveling: bool,
    /// Which file is playing
    pub source: Option<SourceKind>,
    /// Changes every time a song starts, even the same one again
    pub play_id: u32,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            index: None,
            track_id: None,
            queued: false,
            status: PlayerStatus::Idle,
            position: 0.0,
            duration: None,
            buffered: 0.0,
            volume: 1.0,
            muted: false,
            loop_mode: LoopMode::Queue,
            shuffle: false,
            prefer_original: false,
            leveling: true,
            source: None,
            play_id: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PlayerCommand {
    /// Replaces the queue and starts `index`. An empty queue stops
    Load {
        queue: Vec<QueueItem>,
        index: usize,
        /// Seconds into the song
        position: f64,
        autoplay: bool,
    },
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Seek {
        seconds: f64,
    },
    SetVolume {
        volume: f32,
    },
    SetMuted {
        muted: bool,
    },
    SetLoop {
        mode: LoopMode,
    },
    SetShuffle {
        shuffle: bool,
    },
    /// Swaps the playing file, keeping the position
    SetSource {
        kind: SourceKind,
    },
    /// For songs that start after this
    SetPreferOriginal {
        prefer: bool,
    },
    /// For songs that start after this
    SetLeveling {
        on: bool,
    },
    /// To the back of the user's queue
    Enqueue {
        items: Vec<QueueItem>,
    },
    /// Within the user's queue or the loaded songs left, as `QueueView`
    /// lists them. Never between the two
    MoveQueued {
        queued: bool,
        from: usize,
        to: usize,
        /// The song's `QueuedItem` id, or its index in the loaded songs. Found
        /// by it if given, the list may have moved on since it was shown
        #[specta(optional)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        /// Likewise the song at `to`, which it takes the place of
        #[specta(optional)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_id: Option<u32>,
    },
    RemoveQueued {
        queued: bool,
        index: usize,
        /// As in `MoveQueued`
        #[specta(optional)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
    },
    /// Plays one from `QueueView`, skipping the user's songs before it
    PlayQueued {
        queued: bool,
        index: usize,
        /// As in `MoveQueued`
        #[specta(optional)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
    },
    /// Empties the user's queue
    ClearQueued,
    /// Likely to be played next, like a song being pressed. Starts
    /// downloading it so playing starts sooner
    Prepare {
        item: QueueItem,
    },
    /// A request is likely soon, like when the page is touched. Opens a
    /// connection to the server if there's none
    Warm,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PlayerEvent {
    /// Heard for 30s or half the song, seeks don't count. Once per play
    Listened {
        track_id: i64,
        /// The player told the server itself
        #[serde(default)]
        recorded: bool,
    },
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_match_the_web() {
        let json = r#"{"type":"load","queue":[],"index":0,"position":1.5,"autoplay":true}"#;
        let command: PlayerCommand = serde_json::from_str(json).unwrap();
        assert!(matches!(command, PlayerCommand::Load { index: 0, .. }));
        let json = r#"{"type":"setLoop","mode":"song"}"#;
        assert_eq!(
            serde_json::from_str::<PlayerCommand>(json).unwrap(),
            PlayerCommand::SetLoop {
                mode: LoopMode::Song
            }
        );
        assert_eq!(
            serde_json::to_string(&PlayerEvent::Listened {
                track_id: 3,
                recorded: false
            })
            .unwrap(),
            r#"{"type":"listened","trackId":3,"recorded":false}"#
        );
    }

    #[test]
    fn picks_like_the_web() {
        let sources = Sources {
            original: Some("o".into()),
            opus: Some("p".into()),
        };
        assert_eq!(sources.pick(false), Some((SourceKind::Opus, "p")));
        assert_eq!(sources.pick(true), Some((SourceKind::Original, "o")));
        let only_original = Sources {
            original: Some("o".into()),
            opus: None,
        };
        assert_eq!(only_original.pick(false), Some((SourceKind::Original, "o")));
    }
}

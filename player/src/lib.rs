//! Native playback for my-music. The same commands, snapshots and events as
//! the web player, so the ui doesn't care which one it talks to

pub mod downloads;
mod engine;
mod listens;
mod media;
mod output;
pub mod queue;
mod source;
pub mod types;

use std::sync::Arc;

use reqwest::{Client, Url};
use tokio::sync::{broadcast, mpsc, watch};

pub use types::*;

/// Handle to a player running on the tokio runtime it was made on. Dropping
/// it stops playback
pub struct Player {
    commands: mpsc::UnboundedSender<PlayerCommand>,
    snapshots: watch::Receiver<PlayerSnapshot>,
    events: broadcast::Sender<PlayerEvent>,
}

impl Player {
    /// `client` carries the login, relative stream urls resolve against
    /// `base`. Songs in `downloads` play from their files
    pub fn spawn(client: Client, base: Url, downloads: Option<Arc<downloads::Downloads>>) -> Self {
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let (snapshots_tx, snapshots) = watch::channel(PlayerSnapshot::default());
        let (events, _) = broadcast::channel(32);
        let media = media::controls(commands.downgrade());
        let engine = engine::Engine::new(
            client,
            base,
            downloads,
            commands_rx,
            snapshots_tx,
            events.clone(),
            media,
        );
        tokio::spawn(engine.run());
        Self {
            commands,
            snapshots,
            events,
        }
    }

    pub fn send(&self, command: PlayerCommand) {
        self.commands.send(command).ok();
    }

    pub fn snapshots(&self) -> watch::Receiver<PlayerSnapshot> {
        self.snapshots.clone()
    }

    pub fn events(&self) -> broadcast::Receiver<PlayerEvent> {
        self.events.subscribe()
    }
}

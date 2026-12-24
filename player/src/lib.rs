//! Native playback for my-music. The same commands, snapshots and events as
//! the web player, so the ui doesn't care which one it talks to

pub mod cache;
pub mod downloads;
mod engine;
mod listens;
mod media;
pub mod net;
mod output;
pub mod queue;
mod quiet;
mod resample;
mod source;
mod top;
pub mod types;

use std::sync::Arc;

use reqwest::Url;
use tokio::sync::{broadcast, mpsc, watch};

pub use types::*;

/// Handle to a player running on the tokio runtime it was made on. Dropping
/// it stops playback
pub struct Player {
    commands: mpsc::UnboundedSender<PlayerCommand>,
    snapshots: watch::Receiver<PlayerSnapshot>,
    queue: watch::Receiver<Arc<Vec<QueueItem>>>,
    view: watch::Receiver<QueueView>,
    events: broadcast::Sender<PlayerEvent>,
}

impl Player {
    /// `net`'s clients carry the login, relative stream urls resolve against
    /// `base`. Songs in `downloads` play from their files
    /// Songs streamed in full are kept in `cache`. Not `visible`, the position
    /// is told less often
    pub fn spawn(
        net: net::Net,
        base: Url,
        downloads: Option<Arc<downloads::Downloads>>,
        cache: Option<Arc<cache::SongCache>>,
        visible: watch::Receiver<bool>,
    ) -> Self {
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let (snapshots_tx, snapshots) = watch::channel(PlayerSnapshot::default());
        let (queue_tx, queue) = watch::channel(Arc::default());
        let (view_tx, view) = watch::channel(QueueView::default());
        let (events, _) = broadcast::channel(32);
        let media = media::controls(commands.downgrade());
        let mut engine = engine::Engine::new(
            Arc::new(net),
            base,
            downloads,
            cache,
            commands_rx,
            snapshots_tx,
            queue_tx,
            view_tx,
            events.clone(),
            media,
        );
        engine.visible = visible;
        tokio::spawn(engine.run());
        Self {
            commands,
            snapshots,
            queue,
            view,
            events,
        }
    }

    pub fn send(&self, command: PlayerCommand) {
        self.commands.send(command).ok();
    }

    pub fn snapshots(&self) -> watch::Receiver<PlayerSnapshot> {
        self.snapshots.clone()
    }

    /// What's loaded, for a page that didn't load it
    pub fn queue(&self) -> Arc<Vec<QueueItem>> {
        self.queue.borrow().clone()
    }

    /// What plays next, changes as songs play
    pub fn queue_view(&self) -> watch::Receiver<QueueView> {
        self.view.clone()
    }

    pub fn events(&self) -> broadcast::Receiver<PlayerEvent> {
        self.events.subscribe()
    }
}

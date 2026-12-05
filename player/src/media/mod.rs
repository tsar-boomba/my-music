//! The OS's now playing display and media keys. Each platform implements
//! `MediaControls`, sending what the user presses back as player commands

use bytes::Bytes;
use tokio::sync::mpsc::WeakUnboundedSender;

use crate::{PlayerCommand, QueueItem};

#[cfg(target_vendor = "apple")]
mod apple;

/// What's playing, for the OS to show
pub(crate) struct NowPlaying<'a> {
    pub item: &'a QueueItem,
    pub artwork: Option<&'a Bytes>,
    pub duration: Option<f64>,
    pub position: f64,
    /// Wants to play, buffering included, so play/pause and resuming after a call do the right thing
    pub playing: bool,
    /// Sound is coming out, the OS moves the time along
    pub moving: bool,
}

pub(crate) trait MediaControls: Send {
    /// Called when something shown changes, the OS keeps time between.
    /// `None` when nothing's loaded
    fn update(&mut self, now: Option<&NowPlaying>);
}

/// Weak so the player still stops once its handle is dropped
pub(crate) type Commands = WeakUnboundedSender<PlayerCommand>;

pub(crate) fn controls(commands: Commands) -> Box<dyn MediaControls> {
    #[cfg(target_vendor = "apple")]
    return Box::new(apple::Apple::new(commands));
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = commands;
        Box::new(Unsupported)
    }
}

#[cfg(not(target_vendor = "apple"))]
struct Unsupported;

#[cfg(not(target_vendor = "apple"))]
impl MediaControls for Unsupported {
    fn update(&mut self, _: Option<&NowPlaying>) {}
}

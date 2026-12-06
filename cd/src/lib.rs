//! Audio CDs for my-music: drives, TOC and disc ids, MusicBrainz metadata
//! with English names next to the originals, and FLAC rips

pub mod drive;
mod error;
pub mod flac;
#[cfg(feature = "lookup")]
pub mod lookup;
pub mod metadata;
pub mod names;
pub mod rip;
pub mod toc;

pub use drive::{Drive, DriveInfo, eject, list_drives};
pub use error::{Error, Result};
pub use toc::{Toc, TocTrack};

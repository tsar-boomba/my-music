//! Drives and raw reads, on top of cd-da-reader's per-OS ioctls
//!
//! - macOS: IOKit lists IOCDMedia, `/dev/rdiskN` with DKIOCCDREADTOC and
//!   DKIOCCDREAD. Opened read only, so it works while cddafs has it mounted
//!   and the console user owns the node, no root needed
//! - Linux: `/dev/srN` with SG_IO (READ TOC, READ CD). Needs rw on the node,
//!   usually the `cdrom`/`optical` group
//! - Windows: `\\.\D:` with SCSI pass through (READ TOC, READ CD)

use cd_da_reader::{CdReader, ReadOptions, RetryConfig};
use serde::Serialize;

use crate::{Error, Result, toc::Toc};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveInfo {
    /// `disk6` on macOS, `/dev/sr0` on Linux, `\\.\D:` on Windows
    pub path: String,
    pub has_audio_cd: bool,
}

/// Drives the OS knows, with whether an audio disc is in each
pub fn list_drives() -> Result<Vec<DriveInfo>> {
    Ok(CdReader::list_drives()?
        .into_iter()
        .map(|d| DriveInfo {
            path: d.path,
            has_audio_cd: d.has_audio_cd,
        })
        .collect())
}

pub struct Drive {
    path: String,
    reader: CdReader,
}

impl Drive {
    pub fn open(path: &str) -> Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            reader: CdReader::open_path(path)?,
        })
    }

    /// First drive with an audio disc
    pub fn open_first() -> Result<Self> {
        let drive = list_drives()?
            .into_iter()
            .find(|d| d.has_audio_cd)
            .ok_or(Error::NoDisc)?;
        Self::open(&drive.path)
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn read_toc(&self) -> Result<Toc> {
        Ok(Toc::from(&self.reader.read_toc()?))
    }

    /// Raw PCM of `sectors` sectors from `lba`, with retries per chunk
    pub fn read_sectors(&self, lba: u32, sectors: u32, retries: u8) -> Result<Vec<u8>> {
        let options = ReadOptions::default()
            .with_retry(RetryConfig::default().with_max_attempts(retries.max(1)));
        Ok(self.reader.read_sector_range(lba, sectors, &options)?)
    }
}

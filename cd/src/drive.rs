//! Drives and raw reads, on top of cd-da-reader's per-OS ioctls
//!
//! - macOS: IOKit lists IOCDMedia, `/dev/rdiskN` with DKIOCCDREADTOC and
//!   DKIOCCDREAD. Opened read only, so it works while cddafs has it mounted
//!   and the console user owns the node, no root needed
//! - Linux: `/dev/srN` with SG_IO (READ TOC, READ CD). Needs rw on the node,
//!   usually the `cdrom`/`optical` group
//! - Windows: `\\.\D:` with SCSI pass through (READ TOC, READ CD)

use cd_da_reader::{CdReader, ReadOptions, ReadSpeed, RetryConfig};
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

/// Opens the tray or pushes the disc out, with the OS's own tool, which also
/// unmounts it first
pub fn eject(path: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut c = std::process::Command::new("diskutil");
        c.args(["eject", path]);
        c
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        use std::os::windows::process::CommandExt;
        // `\\.\D:` to `D:`
        let letter = path.trim_start_matches(r"\\.\").trim_end_matches('\\');
        if letter.len() != 2
            || !letter.ends_with(':')
            || !letter.as_bytes()[0].is_ascii_alphabetic()
        {
            return Err(Error::Eject(format!("{path} isn't a drive letter")));
        }
        let mut c = std::process::Command::new("powershell");
        c.args([
            "-NoProfile",
            "-Command",
            &format!(
                "(New-Object -ComObject Shell.Application).Namespace(17).ParseName('{letter}').InvokeVerb('Eject')"
            ),
        ]);
        // No console window flashing
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = {
        let mut c = std::process::Command::new("eject");
        c.arg(path);
        c
    };
    let out = command.output()?;
    if out.status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(Error::Eject(if text.is_empty() {
            out.status.to_string()
        } else {
            text
        }))
    }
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

    /// Asks the drive to read at `times` the 1x rate, a sector at `lba` going
    /// with the request. Drives pick the nearest speed they have, or refuse,
    /// then they keep their own. True when it took
    pub fn request_speed(&self, lba: u32, times: u8) -> bool {
        let options = ReadOptions::default().with_read_speed(ReadSpeed::CustomMultiplier(times));
        self.reader.read_sector_range(lba, 1, &options).is_ok()
    }

    /// Raw PCM of `sectors` sectors from `lba`, with retries per chunk
    pub fn read_sectors(&self, lba: u32, sectors: u32, retries: u8) -> Result<Vec<u8>> {
        let options = ReadOptions::default()
            .with_retry(RetryConfig::default().with_max_attempts(retries.max(1)));
        Ok(self.reader.read_sector_range(lba, sectors, &options)?)
    }
}

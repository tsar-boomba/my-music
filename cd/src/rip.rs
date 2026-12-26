//! Ripping a track: streamed in chunks with per-chunk retries, optionally
//! read a second time to check the copy (EAC style test and copy).
//!
//! Not done: drive read offset correction, AccurateRip lookups, cache
//! defeating and paranoia style jitter repair

use std::{fs::File, io::BufWriter, path::Path, time::Instant};

use serde::Serialize;

use crate::{
    Drive, Error, Result,
    flac::{FlacWriter, Picture},
    toc::{BYTES_PER_SECTOR, SAMPLES_PER_SECTOR, TocTrack},
};

/// Chunks read but not yet encoded, a few seconds of audio
const ENCODE_AHEAD: usize = 8;

#[derive(Debug, Clone)]
pub struct RipOptions {
    /// Tries per chunk before giving up
    pub retries: u8,
    /// Read the track again and compare checksums
    pub verify: bool,
    /// Sectors per read, 75 is a second
    pub sectors_per_read: u32,
    /// Only this many sectors from the start, for previews and tests
    pub limit_sectors: Option<u32>,
    /// Times the 1x rate asked of the drive, None leaves it be
    pub speed: Option<u8>,
}

impl Default for RipOptions {
    fn default() -> Self {
        Self {
            retries: 8,
            verify: false,
            sectors_per_read: 75,
            limit_sectors: None,
            speed: Some(24),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Pass {
    Copy,
    Verify,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RipProgress {
    pub track: u8,
    pub pass: Pass,
    pub sectors_done: u32,
    pub sectors_total: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RipReport {
    pub track: u8,
    pub sectors: u32,
    pub samples: u64,
    /// CRC32 of the PCM, like EAC's copy CRC
    pub crc32: u32,
    pub verify_crc32: Option<u32>,
    pub seconds: f64,
}

impl RipReport {
    /// None when not verified
    pub fn verified(&self) -> Option<bool> {
        self.verify_crc32.map(|c| c == self.crc32)
    }
}

impl Drive {
    /// Reads a track's PCM into `sink` a chunk at a time. `progress` returns
    /// false to cancel
    pub fn rip(
        &self,
        track: &TocTrack,
        opts: &RipOptions,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
        mut progress: impl FnMut(RipProgress) -> bool,
    ) -> Result<RipReport> {
        if !track.is_audio || track.sectors == 0 {
            return Err(Error::NoTrack(track.number));
        }
        let started = Instant::now();
        let total = opts
            .limit_sectors
            .map_or(track.sectors, |l| l.min(track.sectors));
        let crc32 = self.pass(track, total, opts, Pass::Copy, &mut sink, &mut progress)?;
        let verify_crc32 = match opts.verify {
            true => Some(self.pass(
                track,
                total,
                opts,
                Pass::Verify,
                &mut |_| Ok(()),
                &mut progress,
            )?),
            false => None,
        };
        Ok(RipReport {
            track: track.number,
            sectors: total,
            samples: total as u64 * SAMPLES_PER_SECTOR as u64,
            crc32,
            verify_crc32,
            seconds: started.elapsed().as_secs_f64(),
        })
    }

    fn pass(
        &self,
        track: &TocTrack,
        total: u32,
        opts: &RipOptions,
        pass: Pass,
        sink: &mut impl FnMut(&[u8]) -> Result<()>,
        progress: &mut impl FnMut(RipProgress) -> bool,
    ) -> Result<u32> {
        // Each pass, drives slow down again on their own. One that won't
        // reads at its own speed
        if let Some(times) = opts.speed {
            self.request_speed(track.start_lba, times);
        }
        let mut crc = crc32fast::Hasher::new();
        let mut done = 0;
        let step = opts.sectors_per_read.max(1);
        while done < total {
            let n = step.min(total - done);
            let pcm = self.read_sectors(track.start_lba + done, n, opts.retries)?;
            if pcm.len() != (n * BYTES_PER_SECTOR) as usize {
                return Err(Error::Io(std::io::Error::other("short read")));
            }
            crc.update(&pcm);
            sink(&pcm)?;
            done += n;
            let go_on = progress(RipProgress {
                track: track.number,
                pass,
                sectors_done: done,
                sectors_total: total,
            });
            if !go_on {
                return Err(Error::Cancelled);
            }
        }
        Ok(crc.finalize())
    }

    /// Rips a track straight to a FLAC file with tags and cover. Written next
    /// to `path` first, so a cancelled or failed rip leaves nothing behind
    pub fn rip_to_flac(
        &self,
        track: &TocTrack,
        path: &Path,
        comments: &[(String, String)],
        cover: Option<&Picture>,
        opts: &RipOptions,
        progress: impl FnMut(RipProgress) -> bool,
    ) -> Result<RipReport> {
        let part = path.with_extension("flac.part");
        let res = (|| {
            let file = BufWriter::with_capacity(1 << 20, File::create(&part)?);
            let mut flac = FlacWriter::new(file, comments, cover)?;
            // Encoded on another thread, so the drive never waits on it
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(ENCODE_AHEAD);
            std::thread::scope(|scope| {
                let encoder = scope.spawn(move || -> Result<_> {
                    for pcm in rx {
                        flac.write_pcm(&pcm)?;
                    }
                    flac.finish()?
                        .into_inner()
                        .map_err(|e| e.into_error())?
                        .sync_all()?;
                    Ok(())
                });
                let report = self.rip(
                    track,
                    opts,
                    // Gone means the encoder failed, it says why below
                    |pcm| {
                        tx.send(pcm.to_vec())
                            .map_err(|_| Error::Io(std::io::Error::other("encoding stopped")))
                    },
                    progress,
                );
                drop(tx);
                encoder.join().expect("the encoder panicked")?;
                report
            })
        })();
        match res {
            Ok(report) => {
                std::fs::rename(&part, path)?;
                Ok(report)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                Err(e)
            }
        }
    }
}

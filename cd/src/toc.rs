//! Table of contents and the ids computed from it

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

/// Sectors before LBA 0 (the 2 second pregap)
pub const PREGAP: u32 = 150;
/// Gap between an audio session and a following data session (CD-Extra)
pub const SESSION_GAP: u32 = 11_400;
pub const SECTORS_PER_SECOND: u32 = 75;
pub const BYTES_PER_SECTOR: u32 = 2352;
/// Stereo 16 bit frames in a sector
pub const SAMPLES_PER_SECTOR: u32 = 588;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TocTrack {
    pub number: u8,
    pub start_lba: u32,
    /// Up to the next track, or the lead-out
    pub sectors: u32,
    pub is_audio: bool,
}

impl TocTrack {
    pub fn seconds(&self) -> f64 {
        self.sectors as f64 / SECTORS_PER_SECOND as f64
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Toc {
    pub first_track: u8,
    pub last_track: u8,
    pub tracks: Vec<TocTrack>,
    pub leadout_lba: u32,
}

impl Toc {
    /// From track starts (LBA, no pregap) and the lead-out. All audio
    pub fn from_lbas(first_track: u8, starts: &[u32], leadout_lba: u32) -> Self {
        let tracks = starts
            .iter()
            .enumerate()
            .map(|(i, &start)| {
                let end = starts.get(i + 1).copied().unwrap_or(leadout_lba);
                TocTrack {
                    number: first_track + i as u8,
                    start_lba: start,
                    sectors: end.saturating_sub(start),
                    is_audio: true,
                }
            })
            .collect::<Vec<_>>();
        Self {
            first_track,
            last_track: first_track + starts.len().saturating_sub(1) as u8,
            tracks,
            leadout_lba,
        }
    }

    pub fn track(&self, number: u8) -> Option<&TocTrack> {
        self.tracks.iter().find(|t| t.number == number)
    }

    pub fn audio_tracks(&self) -> impl Iterator<Item = &TocTrack> {
        self.tracks.iter().filter(|t| t.is_audio)
    }

    /// The audio session as MusicBrainz sees it: its tracks, up to the last
    /// audio one, and the lead-out, which for CD-Extra is the data track minus
    /// the gap. Data tracks before that count, releases start with track 1
    pub fn audio_session(&self) -> Option<(&[TocTrack], u32)> {
        let last_idx = self.tracks.iter().rposition(|t| t.is_audio)?;
        let leadout = match self.tracks.get(last_idx + 1) {
            Some(data) => data.start_lba.saturating_sub(SESSION_GAP),
            None => self.leadout_lba,
        };
        Some((&self.tracks[..=last_idx], leadout))
    }

    /// MusicBrainz disc id, as libdiscid computes it
    pub fn musicbrainz_id(&self) -> Option<String> {
        let (tracks, leadout) = self.audio_session()?;
        let (first, last) = (tracks[0].number, tracks[tracks.len() - 1].number);
        if last > 99 {
            return None;
        }
        let mut offsets = [0u32; 100];
        offsets[0] = leadout + PREGAP;
        for t in tracks {
            offsets[t.number as usize] = t.start_lba + PREGAP;
        }

        let mut sha = Sha1::new();
        sha.update(format!("{first:02X}{last:02X}"));
        for o in offsets {
            sha.update(format!("{o:08X}"));
        }
        Some(mb_base64(&sha.finalize()))
    }

    /// `toc` param for MusicBrainz fuzzy lookups:
    /// first, last, lead-out, then each track's offset
    pub fn musicbrainz_toc(&self) -> Option<String> {
        let (tracks, leadout) = self.audio_session()?;
        let mut parts = vec![
            tracks[0].number.to_string(),
            tracks[tracks.len() - 1].number.to_string(),
            (leadout + PREGAP).to_string(),
        ];
        parts.extend(tracks.iter().map(|t| (t.start_lba + PREGAP).to_string()));
        Some(parts.join("+"))
    }

    /// Old FreeDB / CDDB id. Counts every track, data ones too
    pub fn freedb_id(&self) -> u32 {
        let digit_sum = |mut n: u32| {
            let mut s = 0;
            while n > 0 {
                s += n % 10;
                n /= 10;
            }
            s
        };
        let n: u32 = self
            .tracks
            .iter()
            .map(|t| digit_sum((t.start_lba + PREGAP) / SECTORS_PER_SECOND))
            .sum();
        let first = self.tracks.first().map_or(0, |t| t.start_lba + PREGAP);
        let total = (self.leadout_lba + PREGAP) / SECTORS_PER_SECOND - first / SECTORS_PER_SECOND;
        ((n % 0xff) << 24) | (total << 8) | self.tracks.len() as u32
    }
}

impl From<&cd_da_reader::Toc> for Toc {
    fn from(toc: &cd_da_reader::Toc) -> Self {
        let tracks = toc
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                // CD-Extra: the last audio track ends at the session gap
                let end = match toc.tracks.get(i + 1) {
                    Some(next) if t.is_audio && !toc.tracks[i + 1..].iter().any(|t| t.is_audio) => {
                        next.start_lba.saturating_sub(SESSION_GAP)
                    }
                    Some(next) => next.start_lba,
                    None => toc.leadout_lba,
                };
                TocTrack {
                    number: t.number,
                    start_lba: t.start_lba,
                    sectors: end.saturating_sub(t.start_lba),
                    is_audio: t.is_audio,
                }
            })
            .collect();
        Self {
            first_track: toc.first_track,
            last_track: toc.last_track,
            tracks,
            leadout_lba: toc.leadout_lba,
        }
    }
}

impl From<&Toc> for cd_da_reader::Toc {
    fn from(toc: &Toc) -> Self {
        Self {
            first_track: toc.first_track,
            last_track: toc.last_track,
            tracks: toc
                .tracks
                .iter()
                .map(|t| cd_da_reader::Track {
                    number: t.number,
                    start_lba: t.start_lba,
                    start_msf: cd_da_reader::lba_to_msf(t.start_lba),
                    is_audio: t.is_audio,
                })
                .collect(),
            leadout_lba: toc.leadout_lba,
        }
    }
}

/// Base64 with MusicBrainz's url safe alphabet: `.` `_` and `-` padding
fn mb_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('-');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_padding() {
        assert_eq!(mb_base64(b"a"), "YQ--");
        assert_eq!(mb_base64(b"ab"), "YWI-");
        assert_eq!(mb_base64(&[0xfb, 0xff]), "._8-");
    }

    /// libdiscid's own test vector (test/test_put.c)
    #[test]
    fn libdiscid_vector() {
        let offsets = [
            150, 9700, 25887, 39297, 53795, 63735, 77517, 94877, 107270, 123552, 135522, 148422,
            161197, 174790, 192022, 205545, 218010, 228700, 239590, 255470, 266932, 288750,
        ];
        let starts: Vec<u32> = offsets.iter().map(|o| o - PREGAP).collect();
        let toc = Toc::from_lbas(1, &starts, 303602 - PREGAP);
        assert_eq!(
            toc.musicbrainz_id().unwrap(),
            "xUp1F2NkfP8s8jaeFn_Av3jNEI4-"
        );
        assert_eq!(format!("{:08x}", toc.freedb_id()), "370fce16");
        assert_eq!(
            toc.musicbrainz_toc().unwrap(),
            "1+22+303602+150+9700+25887+39297+53795+63735+77517+94877+107270+123552+135522+148422+161197+174790+192022+205545+218010+228700+239590+255470+266932+288750"
        );
    }

    #[test]
    fn cd_extra_uses_audio_session() {
        let mut toc = Toc::from_lbas(1, &[0, 10_000, 40_000], 60_000);
        toc.tracks[2].is_audio = false;
        assert_eq!(
            toc.audio_session(),
            Some((&toc.tracks[..2], 40_000 - SESSION_GAP))
        );
    }

    /// Like libdiscid, which keeps data tracks at the front
    #[test]
    fn data_track_first() {
        let mut toc = Toc::from_lbas(1, &[0, 20_000, 40_000, 60_000], 80_000);
        toc.tracks[0].is_audio = false;
        assert_eq!(
            toc.musicbrainz_id().unwrap(),
            "1.gsOZ5qyZ5fc.ndDamWCFHJ368-"
        );
    }
}

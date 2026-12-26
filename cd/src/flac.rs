//! Streaming FLAC for CD audio: frames are encoded and written as PCM comes
//! in, STREAMINFO is patched at the end. flacenc does the encoding

use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};

use flacenc::{
    bitsink::ByteSink,
    component::{BitRepr, StreamInfo},
    config,
    error::Verify,
    source::{Context, Fill, FrameBuf},
};

use crate::{Error, Result};

const SAMPLE_RATE: usize = 44_100;
const CHANNELS: usize = 2;
const BITS: usize = 16;
const BLOCK: usize = 4096;
const BLOCK_BYTES: usize = BLOCK * CHANNELS * 2;
/// Kept free after the tags so `retag` rarely rewrites the file
const PADDING: usize = 16 * 1024;
/// Metadata block lengths are 24 bits
const MAX_BLOCK_LEN: usize = (1 << 24) - 1;
/// A cover's data, with room for what describes it
pub const MAX_PICTURE: usize = MAX_BLOCK_LEN - 1024;

/// A front cover for the PICTURE block
#[derive(Debug, Clone)]
pub struct Picture {
    pub mime: String,
    pub data: Vec<u8>,
}

pub struct FlacWriter<W: Write + Seek> {
    out: W,
    config: flacenc::error::Verified<config::Encoder>,
    buf: FrameBuf,
    ctx: Context,
    info: StreamInfo,
    pending: Vec<u8>,
    info_at: u64,
}

impl<W: Write + Seek> FlacWriter<W> {
    /// Writes the header, tags and cover. `comments` are Vorbis KEY, value pairs
    pub fn new(
        mut out: W,
        comments: &[(String, String)],
        picture: Option<&Picture>,
    ) -> Result<Self> {
        let flac_err = |e: &dyn std::fmt::Debug| Error::Flac(format!("{e:?}"));
        let mut cfg = config::Encoder::default();
        cfg.block_size = BLOCK;
        let config = cfg.into_verified().map_err(|e| flac_err(&e))?;
        let mut info = StreamInfo::new(SAMPLE_RATE, CHANNELS, BITS).map_err(|e| flac_err(&e))?;
        info.set_block_sizes(BLOCK, BLOCK)
            .map_err(|e| flac_err(&e))?;

        out.write_all(b"fLaC")?;
        let info_at = out.stream_position()?;
        write_block(&mut out, 0, false, &stream_info_bytes(&info)?)?;
        let comment = vorbis_comment(comments);
        write_block(&mut out, 4, false, &comment)?;
        if let Some(p) = picture {
            write_block(&mut out, 6, false, &picture_block(p)?)?;
        }
        // Room for `retag` once names are settled
        write_block(&mut out, 1, true, &[0; PADDING])?;

        Ok(Self {
            out,
            config,
            buf: FrameBuf::with_size(CHANNELS, BLOCK).map_err(|e| flac_err(&e))?,
            ctx: Context::new(BITS, CHANNELS),
            info,
            pending: Vec::with_capacity(BLOCK_BYTES),
            info_at,
        })
    }

    /// 16 bit little endian interleaved stereo, any length
    pub fn write_pcm(&mut self, mut pcm: &[u8]) -> Result<()> {
        while !pcm.is_empty() {
            let take = (BLOCK_BYTES - self.pending.len()).min(pcm.len());
            self.pending.extend_from_slice(&pcm[..take]);
            pcm = &pcm[take..];
            if self.pending.len() == BLOCK_BYTES {
                self.encode_pending()?;
            }
        }
        Ok(())
    }

    fn encode_pending(&mut self) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        // Whole sample frames only
        let len = self.pending.len() / 4 * 4;
        let mut fill = (&mut self.buf, &mut self.ctx);
        fill.fill_le_bytes(&self.pending[..len], 2)
            .map_err(|e| Error::Flac(format!("{e:?}")))?;
        let n = self.ctx.current_frame_number().unwrap_or(0);
        let frame = flacenc::encode_fixed_size_frame(&self.config, &self.buf, n, &self.info)
            .map_err(|e| Error::Flac(format!("{e:?}")))?;
        self.info.update_frame_info(&frame);
        let mut sink = ByteSink::new();
        frame
            .write(&mut sink)
            .map_err(|e| Error::Flac(format!("{e:?}")))?;
        self.out.write_all(sink.as_slice())?;
        self.pending.clear();
        Ok(())
    }

    /// Encodes what's left and fills in STREAMINFO
    pub fn finish(mut self) -> Result<W> {
        self.encode_pending()?;
        self.info.set_md5_digest(&self.ctx.md5_digest());
        self.info.set_total_samples(self.ctx.total_samples());
        // The short last block doesn't count, or decoders take it for variable blocking
        self.info
            .set_block_sizes(BLOCK, BLOCK)
            .map_err(|e| Error::Flac(format!("{e:?}")))?;
        let end = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(self.info_at))?;
        write_block(&mut self.out, 0, false, &stream_info_bytes(&self.info)?)?;
        self.out.seek(SeekFrom::Start(end))?;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// Replaces a FLAC's Vorbis comments, and its pictures when `picture` is
/// given. In place when it fits in the old tags and padding, else the file
/// is rewritten next to itself and renamed over
pub fn retag(path: &Path, comments: &[(String, String)], picture: Option<&Picture>) -> Result<()> {
    let mut f = BufReader::new(File::open(path)?);
    let mut magic = [0; 4];
    f.read_exact(&mut magic)?;
    if &magic != b"fLaC" {
        return Err(Error::Flac("not a flac file".into()));
    }
    let mut kept = Vec::new();
    let mut old_len = 4;
    loop {
        let mut h = [0; 4];
        f.read_exact(&mut h)?;
        let len = u32::from_be_bytes([0, h[1], h[2], h[3]]) as usize;
        let mut body = vec![0; len];
        f.read_exact(&mut body)?;
        old_len += 4 + len;
        let kind = h[0] & 0x7F;
        let drop = kind == 1 || kind == 4 || (kind == 6 && picture.is_some());
        if !drop {
            kept.push((kind, body));
        }
        if h[0] & 0x80 != 0 {
            break;
        }
    }
    if kept.first().map(|(k, _)| *k) != Some(0) {
        return Err(Error::Flac("no STREAMINFO first".into()));
    }
    kept.insert(1, (4, vorbis_comment(comments)));
    if let Some(p) = picture {
        kept.push((6, picture_block(p)?));
    }

    let new_len: usize = 4 + kept.iter().map(|(_, b)| 4 + b.len()).sum::<usize>();
    let write_meta = |out: &mut dyn Write, padding: Option<usize>| -> Result<()> {
        out.write_all(b"fLaC")?;
        let n = kept.len();
        for (i, (kind, body)) in kept.iter().enumerate() {
            write_block(out, *kind, i + 1 == n && padding.is_none(), body)?;
        }
        if let Some(p) = padding {
            write_block(out, 1, true, &vec![0; p])?;
        }
        Ok(())
    };

    // In place: the new blocks plus a padding block fill the old space exactly
    if new_len + 4 <= old_len {
        drop(f);
        let mut meta = Vec::with_capacity(old_len);
        write_meta(&mut meta, Some(old_len - new_len - 4))?;
        let mut out = File::options().write(true).open(path)?;
        out.write_all(&meta)?;
        out.sync_all()?;
        return Ok(());
    }

    let tmp = path.with_extension("flac.retag");
    let res = (|| {
        let mut out = BufWriter::new(File::create(&tmp)?);
        write_meta(&mut out, Some(PADDING))?;
        std::io::copy(&mut f, &mut out)?;
        out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn stream_info_bytes(info: &StreamInfo) -> Result<Vec<u8>> {
    let mut sink = ByteSink::new();
    info.write(&mut sink)
        .map_err(|e| Error::Flac(format!("{e:?}")))?;
    Ok(sink.as_slice().to_vec())
}

fn write_block(out: &mut (impl Write + ?Sized), kind: u8, last: bool, body: &[u8]) -> Result<()> {
    if body.len() > MAX_BLOCK_LEN {
        return Err(Error::Flac("metadata block over 16 MiB".into()));
    }
    let len = body.len() as u32;
    out.write_all(&[
        (last as u8) << 7 | kind,
        (len >> 16) as u8,
        (len >> 8) as u8,
        len as u8,
    ])?;
    out.write_all(body)?;
    Ok(())
}

fn vorbis_comment(comments: &[(String, String)]) -> Vec<u8> {
    let vendor = concat!("my-music-cd ", env!("CARGO_PKG_VERSION"));
    let mut b = Vec::new();
    b.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    b.extend_from_slice(vendor.as_bytes());
    b.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for (k, v) in comments {
        let entry = format!("{k}={v}");
        b.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        b.extend_from_slice(entry.as_bytes());
    }
    b
}

fn picture_block(p: &Picture) -> Result<Vec<u8>> {
    let (w, h) = image_size(&p.data).unwrap_or((0, 0));
    let mut b = Vec::with_capacity(p.data.len() + 64);
    let u32be = |b: &mut Vec<u8>, n: u32| b.extend_from_slice(&n.to_be_bytes());
    u32be(&mut b, 3); // front cover
    u32be(&mut b, p.mime.len() as u32);
    b.extend_from_slice(p.mime.as_bytes());
    u32be(&mut b, 0); // description
    u32be(&mut b, w);
    u32be(&mut b, h);
    u32be(&mut b, 24);
    u32be(&mut b, 0);
    u32be(&mut b, p.data.len() as u32);
    b.extend_from_slice(&p.data);
    if b.len() > MAX_BLOCK_LEN {
        return Err(Error::Flac("cover over 16 MiB".into()));
    }
    Ok(b)
}

/// Width and height of a PNG or JPEG, without decoding it
fn image_size(d: &[u8]) -> Option<(u32, u32)> {
    if d.starts_with(b"\x89PNG\r\n\x1a\n") && d.len() >= 24 {
        let n = |i: usize| u32::from_be_bytes(d[i..i + 4].try_into().unwrap());
        return Some((n(16), n(20)));
    }
    if !d.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    while i + 9 < d.len() {
        if d[i] != 0xFF {
            return None;
        }
        let marker = d[i + 1];
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        // Start of frame markers, not DHT/JPG/DAC
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let h = u16::from_be_bytes([d[i + 5], d[i + 6]]) as u32;
            let w = u16::from_be_bytes([d[i + 7], d[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn writes_a_valid_header() {
        let comments = vec![("TITLE".to_string(), "カナリア".to_string())];
        let mut w = FlacWriter::new(Cursor::new(Vec::new()), &comments, None).unwrap();
        // 1.5 blocks of a ramp, in odd sized writes
        let pcm: Vec<u8> = (0..BLOCK * 3 / 2)
            .flat_map(|i| {
                let s = (i as i16).wrapping_mul(7);
                [s.to_le_bytes(), (-s).to_le_bytes()].concat()
            })
            .collect();
        for chunk in pcm.chunks(1000) {
            w.write_pcm(chunk).unwrap();
        }
        let out = w.finish().unwrap().into_inner();
        assert_eq!(&out[..4], b"fLaC");
        // STREAMINFO: not last, type 0, 34 bytes
        assert_eq!(&out[4..8], &[0, 0, 0, 34]);
        let si = &out[8..42];
        // Fixed 4096 blocks, the short last one aside
        assert_eq!(&si[..4], &[0x10, 0, 0x10, 0]);
        let rate = (si[10] as u32) << 12 | (si[11] as u32) << 4 | (si[12] as u32) >> 4;
        assert_eq!(rate, 44_100);
        let total = ((si[13] & 0x0F) as u64) << 32
            | u32::from_be_bytes(si[14..18].try_into().unwrap()) as u64;
        assert_eq!(total, (BLOCK * 3 / 2) as u64);
        // md5 of the pcm
        use md5::{Digest, Md5};
        assert_eq!(&si[18..34], Md5::digest(&pcm).as_slice());
        // Then the comments, then padding, last
        assert_eq!(out[42], 0x04);
    }

    #[test]
    fn retags_in_place_and_by_rewrite() {
        let dir = std::env::temp_dir().join(format!("my-music-cd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.flac");
        let comments = vec![("TITLE".to_string(), "カナリア".to_string())];
        let mut w = FlacWriter::new(File::create(&path).unwrap(), &comments, None).unwrap();
        w.write_pcm(&[1u8; 4 * 5000]).unwrap();
        w.finish().unwrap();
        let before = std::fs::read(&path).unwrap();

        let small = vec![("TITLE".to_string(), "KANARIA".to_string())];
        retag(&path, &small, None).unwrap();
        let after = std::fs::read(&path).unwrap();
        assert_eq!(after.len(), before.len());
        assert!(after.windows(13).any(|w| w == b"TITLE=KANARIA"));
        // Audio untouched
        assert_eq!(after[after.len() - 500..], before[before.len() - 500..]);

        let cover = Picture {
            mime: "image/png".into(),
            data: vec![7; 40_000],
        };
        retag(&path, &small, Some(&cover)).unwrap();
        let grown = std::fs::read(&path).unwrap();
        assert!(grown.len() > before.len() + 40_000);
        assert_eq!(grown[grown.len() - 500..], before[before.len() - 500..]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

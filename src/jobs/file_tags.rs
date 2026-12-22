//! Writes the DB's view of a track into the file with lofty

use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use color_eyre::eyre::Result;
use lofty::{
    config::{ParseOptions, WriteOptions},
    file::{AudioFile, FileType},
    flac::FlacFile,
    mp4::{Atom, AtomData, AtomIdent, Mp4File},
    mpeg::MpegFile,
    ogg::{OggPictureStorage, OpusFile, VorbisFile, tag::VorbisComments},
    picture::{MimeType, Picture, PictureType},
    probe::Probe,
    tag::{Accessor, ItemKey, ItemValue, MergeTag, SplitTag, Tag, TagItem, items::Timestamp},
};
use serde::Serialize;

/// User tags field, one value per tag
const VORBIS_KEY: &str = "MY_MUSIC_TAGS";
const ID3_KEY: &str = "MY_MUSIC_TAGS";
const MP4_MEAN: &str = "com.my-music";
const MP4_NAME: &str = "tags";

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct FileTags {
    pub title: String,
    pub album: Option<String>,
    pub album_artists: Vec<String>,
    pub artists: Vec<String>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    /// None leaves the file's date alone
    pub year: Option<u16>,
    /// (data, mime), only added to files without a cover. Tracks can have their own art
    #[serde(skip)]
    pub cover: Option<(Vec<u8>, String)>,
    pub user_tags: Vec<String>,
}

/// Bump when `write` puts something else in files for the same tags
const WRITER: u32 = 1;

/// The same as long as `write` would do the same
pub fn hash(tags: &FileTags, cover_asset_id: Option<i64>) -> String {
    let json = serde_json::to_vec(&(WRITER, tags, cover_asset_id)).expect("tags serialize");
    crate::db::asset::sha256_hex(&json)
}

/// Rewrites the file in place, false if the format isn't supported
pub fn write(path: &Path, tags: &FileTags) -> Result<bool> {
    let file_type = Probe::new(BufReader::new(File::open(path)?))
        .guess_file_type()?
        .file_type();
    let mut file = File::options().read(true).write(true).open(path)?;
    let parse = ParseOptions::new();

    match file_type {
        Some(FileType::Flac) => {
            if strip_id3v2(path)? {
                file = File::options().read(true).write(true).open(path)?;
            }
            let mut f = FlacFile::read_from(&mut file, parse)?;
            // Flac keeps covers outside the comments
            let has_cover = !f.pictures().is_empty();
            let vc = f.remove_vorbis_comments().unwrap_or_default();
            f.set_vorbis_comments(vorbis(vc, tags, has_cover));
            save(f, &mut file)?;
        }
        Some(FileType::Vorbis) => {
            let mut f = VorbisFile::read_from(&mut file, parse)?;
            let vc = std::mem::take(f.vorbis_comments_mut());
            f.set_vorbis_comments(vorbis(vc, tags, false));
            save(f, &mut file)?;
        }
        Some(FileType::Opus) => {
            let mut f = OpusFile::read_from(&mut file, parse)?;
            let vc = std::mem::take(f.vorbis_comments_mut());
            f.set_vorbis_comments(vorbis(vc, tags, false));
            save(f, &mut file)?;
        }
        Some(FileType::Mpeg) => {
            let mut f = MpegFile::read_from(&mut file, parse)?;
            let mut id3 = merge(f.remove_id3v2().unwrap_or_default(), tags, false);
            id3.remove_user_text(ID3_KEY);
            if !tags.user_tags.is_empty() {
                // v2.4 multiple values are null separated
                id3.insert_user_text(ID3_KEY.into(), tags.user_tags.join("\0"));
            }
            f.set_id3v2(id3);
            save(f, &mut file)?;
        }
        Some(FileType::Mp4) => {
            let mut f = Mp4File::read_from(&mut file, parse)?;
            let ilst = f.remove_ilst().unwrap_or_default();
            let mut ilst = merge(ilst, tags, false);
            let ident = AtomIdent::Freeform {
                mean: MP4_MEAN.into(),
                name: MP4_NAME.into(),
            };
            ilst.remove(&ident).for_each(drop);
            let data = tags
                .user_tags
                .iter()
                .map(|t| AtomData::UTF8(t.clone()))
                .collect();
            if let Some(atom) = Atom::from_collection(ident, data) {
                ilst.insert(atom);
            }
            f.set_ilst(ilst);
            save(f, &mut file)?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Drops an ID3v2 tag in front of FLAC, which lofty reads but can't write back.
/// It isn't part of FLAC, the vorbis comments get everything. False if there's
/// none, or what follows isn't FLAC
fn strip_id3v2(path: &Path) -> Result<bool> {
    let mut src = File::open(path)?;
    let mut header = [0u8; 10];
    if src.read_exact(&mut header).is_err() || &header[..3] != b"ID3" {
        return Ok(false);
    }
    // Sizes are 7 bits a byte, plus a footer when flagged
    let size = header[6..10]
        .iter()
        .fold(0u64, |n, b| (n << 7) | u64::from(b & 0x7f));
    let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
    src.seek(SeekFrom::Start(10 + size + footer))?;
    let mut magic = [0u8; 4];
    if src.read_exact(&mut magic).is_err() || &magic != b"fLaC" {
        return Ok(false);
    }
    src.seek(SeekFrom::Current(-4))?;

    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".flac-only");
    let stripped = path.with_file_name(name);
    std::io::copy(&mut src, &mut File::create(&stripped)?)?;
    std::fs::rename(&stripped, path)?;
    Ok(true)
}

fn vorbis(vc: VorbisComments, tags: &FileTags, has_cover: bool) -> VorbisComments {
    let mut vc = merge(vc, tags, has_cover);
    vc.remove(VORBIS_KEY).for_each(drop);
    for tag in &tags.user_tags {
        vc.push(VORBIS_KEY.into(), tag.clone());
    }
    vc
}

/// Edits the standard fields through lofty's generic tag, keeping everything else
/// `has_cover` is for covers kept outside the tag
fn merge<T>(concrete: T, tags: &FileTags, has_cover: bool) -> <T::Remainder as MergeTag>::Merged
where
    T: SplitTag,
{
    let (rest, mut tag) = concrete.split_tag();
    apply(&mut tag, tags, has_cover);
    rest.merge_tag(tag)
}

fn apply(tag: &mut Tag, tags: &FileTags, has_cover: bool) {
    tag.set_title(tags.title.clone());
    match &tags.album {
        Some(album) => tag.set_album(album.clone()),
        None => tag.remove_album(),
    }

    tag.remove_key(ItemKey::TrackArtist);
    tag.remove_key(ItemKey::TrackArtists);
    if !tags.artists.is_empty() {
        tag.set_artist(tags.artists.join(", "));
    }
    if tags.artists.len() > 1 {
        for artist in &tags.artists {
            tag.push(TagItem::new(
                ItemKey::TrackArtists,
                ItemValue::Text(artist.clone()),
            ));
        }
    }

    tag.remove_key(ItemKey::AlbumArtist);
    if !tags.album_artists.is_empty() {
        tag.insert_text(ItemKey::AlbumArtist, tags.album_artists.join(", "));
    }

    match tags.track_no {
        Some(n) => tag.set_track(n),
        None => tag.remove_track(),
    }
    match tags.disc_no {
        Some(n) => tag.set_disk(n),
        None => tag.remove_disk(),
    }
    if let Some(year) = tags.year {
        tag.set_date(Timestamp {
            year,
            ..Default::default()
        });
    }

    // Never replaces art, each track can have its own
    if let Some((data, mime)) = &tags.cover
        && !has_cover
        && tag.picture_count() == 0
    {
        tag.push_picture(
            Picture::unchecked(data.clone())
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::from_str(mime))
                .build(),
        );
    }
}

fn save(f: impl AudioFile, file: &mut File) -> Result<()> {
    file.rewind()?;
    f.save_to(file, WriteOptions::default())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, data: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("my-music-{}-{name}", std::process::id()));
        std::fs::write(&path, data).unwrap();
        path
    }

    #[test]
    fn strips_id3v2_only_in_front_of_flac() {
        // 5 bytes of tag, size 7 bits a byte
        let tagged = [
            b"ID3\x03\x00\x00\x00\x00\x00\x05".as_slice(),
            b"abcde",
            b"fLaCrest",
        ]
        .concat();
        let path = temp("tagged", &tagged);
        assert!(strip_id3v2(&path).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"fLaCrest");
        assert!(!strip_id3v2(&path).unwrap());

        let other = [b"ID3\x03\x00\x00\x00\x00\x00\x01".as_slice(), b"x", b"OggS"].concat();
        let path = temp("other", &other);
        assert!(!strip_id3v2(&path).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), other);
    }
}

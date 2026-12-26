//! MusicBrainz releases as a disc's metadata, each name with its Latin version.
//! Pure, the http is in `lookup`

use serde::{Deserialize, Serialize};

use crate::{
    names::{self, Alias, Latin, LatinSource, Name},
    toc::Toc,
};

// MusicBrainz json, only what's used

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MbRelease {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub barcode: Option<String>,
    #[serde(default)]
    pub text_representation: Option<MbTextRepresentation>,
    #[serde(default)]
    pub artist_credit: Vec<MbCredit>,
    #[serde(default)]
    pub release_group: Option<MbReleaseGroup>,
    #[serde(default)]
    pub media: Vec<MbMedium>,
    #[serde(default)]
    pub relations: Vec<MbRelation>,
    #[serde(default)]
    pub cover_art_archive: Option<MbCoverArt>,
    #[serde(default)]
    pub label_info: Vec<MbLabelInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbTextRepresentation {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub script: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MbCredit {
    /// As credited
    pub name: String,
    #[serde(default)]
    pub joinphrase: String,
    pub artist: MbArtist,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MbArtist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub sort_name: String,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub aliases: Vec<Alias>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MbReleaseGroup {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub aliases: Vec<Alias>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MbMedium {
    #[serde(default)]
    pub position: u32,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub discs: Vec<MbDisc>,
    #[serde(default)]
    pub tracks: Vec<MbTrack>,
    #[serde(default)]
    pub track_count: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbDisc {
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MbTrack {
    pub id: String,
    #[serde(default)]
    pub position: u32,
    pub title: String,
    #[serde(default)]
    pub length: Option<u64>,
    #[serde(default)]
    pub artist_credit: Vec<MbCredit>,
    #[serde(default)]
    pub recording: Option<MbRecording>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbRecording {
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbRelation {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub release: Option<MbRelatedRelease>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbRelatedRelease {
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbCoverArt {
    #[serde(default)]
    pub front: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MbLabelInfo {
    #[serde(default)]
    pub catalog_number: Option<String>,
    #[serde(default)]
    pub label: Option<MbLabel>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbLabel {
    pub name: String,
}

/// `/discid/<id>` answer, also the fuzzy `?toc=` one
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MbDiscLookup {
    #[serde(default)]
    pub releases: Vec<MbRelease>,
}

impl MbRelease {
    pub fn is_pseudo(&self) -> bool {
        self.status.as_deref() == Some("Pseudo-Release")
    }

    pub fn is_latin_script(&self) -> bool {
        self.text_representation
            .as_ref()
            .and_then(|t| t.script.as_deref())
            .is_some_and(|s| s == "Latn")
            || names::is_latin(&self.title)
    }

    /// Pseudo-releases this one links to as its translation or transliteration
    pub fn translation_ids(&self) -> impl Iterator<Item = &str> {
        self.relations
            .iter()
            .filter(|r| r.kind == "transl-tracklisting" && r.direction == "forward")
            .filter_map(|r| r.release.as_ref().map(|r| r.id.as_str()))
    }

    /// The medium this disc is: by disc id, else by track count and lengths
    pub fn medium_for(&self, toc: &Toc) -> Option<&MbMedium> {
        let id = toc.musicbrainz_id();
        let (tracks, _) = toc.audio_session()?;
        let count = tracks.len();
        let off_by = |m: &MbMedium| -> u64 {
            let lengths = m.tracks.iter().map(|t| t.length.unwrap_or_default());
            let ms = tracks.iter().map(|t| (t.seconds() * 1000.0) as u64);
            lengths.zip(ms).map(|(a, b)| a.abs_diff(b)).sum()
        };
        self.media
            .iter()
            .find(|m| id.is_some() && m.discs.iter().any(|d| Some(&d.id) == id.as_ref()))
            .or_else(|| {
                self.media
                    .iter()
                    .filter(|m| m.track_count as usize == count || m.tracks.len() == count)
                    .min_by_key(|m| off_by(m))
            })
    }
}

// What the UI gets

/// One candidate release for the disc, for picking
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidate {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub date: Option<String>,
    pub country: Option<String>,
    pub label: Option<String>,
    pub catalog_number: Option<String>,
    pub barcode: Option<String>,
    pub disc_number: u32,
    pub disc_count: u32,
    /// The disc id matched, not just a similar TOC
    pub exact: bool,
}

impl ReleaseCandidate {
    pub fn from_release(r: &MbRelease, toc: &Toc) -> Option<Self> {
        let medium = r.medium_for(toc)?;
        let id = toc.musicbrainz_id();
        Some(Self {
            id: r.id.clone(),
            title: r.title.clone(),
            artist: joined(&r.artist_credit),
            date: r.date.clone().filter(|d| !d.is_empty()),
            country: r.country.clone(),
            label: r
                .label_info
                .iter()
                .find_map(|l| l.label.as_ref().map(|l| l.name.clone())),
            catalog_number: r.label_info.iter().find_map(|l| l.catalog_number.clone()),
            barcode: r.barcode.clone().filter(|b| !b.is_empty()),
            disc_number: medium.position,
            disc_count: r.media.len() as u32,
            exact: medium.discs.iter().any(|d| Some(&d.id) == id.as_ref()),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditedArtist {
    pub id: String,
    pub name: Name,
    /// For ARTISTSORT
    pub sort_name: String,
    /// What follows this artist, like " feat. "
    pub join_phrase: String,
    /// The same in ASCII, from the pseudo-release when it has one
    pub latin_join_phrase: String,
}

/// Artists of a track or release, each with their Latin version
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Credit {
    /// The whole credit as one string
    pub name: Name,
    pub artists: Vec<CreditedArtist>,
}

impl Credit {
    fn new(credits: &[MbCredit], pseudo: Option<&[MbCredit]>) -> Self {
        // Pseudo-release credits line up only when they're the same artists
        let pseudo = pseudo.filter(|p| {
            p.len() == credits.len()
                && p.iter()
                    .zip(credits)
                    .all(|(p, c)| p.artist.id == c.artist.id)
        });
        let artists: Vec<CreditedArtist> = credits
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let pseudo = pseudo.map(|p| &p[i]);
                let a = &c.artist;
                let person = matches!(a.kind.as_deref(), Some("Person" | "Character"));
                let latin = names::artist_latin(
                    &c.name,
                    names::ArtistNames {
                        name: &a.name,
                        sort_name: &a.sort_name,
                        person,
                        aliases: &a.aliases,
                    },
                    pseudo.map(|p| p.name.as_str()),
                );
                let join = pseudo.map_or(c.joinphrase.as_str(), |p| p.joinphrase.as_str());
                CreditedArtist {
                    id: a.id.clone(),
                    name: Name {
                        original: c.name.clone(),
                        latin,
                    },
                    sort_name: a.sort_name.clone(),
                    join_phrase: c.joinphrase.clone(),
                    latin_join_phrase: names::latin_join_phrase(join),
                }
            })
            .collect();

        let original = joined(credits);
        let latin = artists.iter().any(|a| a.name.latin.is_some()).then(|| {
            let value = artists
                .iter()
                .map(|a| format!("{}{}", a.name.pick(true), a.latin_join_phrase))
                .collect::<String>();
            // As trusted as its least trusted part
            let source = artists
                .iter()
                .filter_map(|a| a.name.latin.as_ref().map(|l| l.source))
                .max()
                .unwrap_or(LatinSource::Alias);
            let guess = artists
                .iter()
                .any(|a| a.name.latin.as_ref().is_some_and(|l| l.guess))
                || !artists
                    .iter()
                    .all(|a| a.name.latin.is_some() || names::is_latin(&a.name.original));
            Latin {
                value,
                source,
                guess,
            }
        });
        Self {
            name: Name { original, latin },
            artists,
        }
    }

    /// Each artist's name, Latin ones if wanted
    pub fn names(&self, latin: bool) -> Vec<String> {
        self.artists
            .iter()
            .map(|a| a.name.pick(latin).to_owned())
            .collect()
    }
}

fn joined(credits: &[MbCredit]) -> String {
    credits
        .iter()
        .map(|c| format!("{}{}", c.name, c.joinphrase))
        .collect()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMetadata {
    /// On the disc
    pub number: u8,
    pub title: Name,
    pub artist: Credit,
    pub length_ms: Option<u64>,
    pub recording_id: Option<String>,
    pub track_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscMetadata {
    pub release_id: String,
    pub release_group_id: Option<String>,
    /// Where Latin titles came from
    pub pseudo_release_id: Option<String>,
    pub disc_id: Option<String>,
    pub album: Name,
    pub album_artist: Credit,
    pub date: Option<String>,
    pub country: Option<String>,
    pub label: Option<String>,
    pub catalog_number: Option<String>,
    pub barcode: Option<String>,
    pub disc_number: u32,
    pub disc_count: u32,
    /// Cover Art Archive has a front for the release
    pub has_front_cover: bool,
    pub tracks: Vec<TrackMetadata>,
}

impl DiscMetadata {
    /// The release, and its Latin pseudo-release if there is one
    pub fn new(release: &MbRelease, pseudo: Option<&MbRelease>, toc: &Toc) -> Option<Self> {
        let medium = release.medium_for(toc)?;
        let pseudo_medium = pseudo.and_then(|p| {
            p.media
                .iter()
                .find(|m| m.position == medium.position && m.tracks.len() == medium.tracks.len())
        });

        let album_latin = names::title_latin(&release.title, pseudo.map(|p| p.title.as_str()))
            .or_else(|| {
                let rg = release.release_group.as_ref()?;
                if names::is_latin(&release.title) {
                    return None;
                }
                names::english_alias(&rg.aliases)
                    .map(|a| Latin::new(a, LatinSource::ReleaseGroupAlias))
            });

        // Disc tracks line up with the medium's by order
        let tracks = medium
            .tracks
            .iter()
            .zip(&toc.tracks)
            .enumerate()
            .filter(|(_, (_, disc))| disc.is_audio)
            .map(|(i, (t, disc))| {
                // Same recording, else same place
                let pt = pseudo_medium.and_then(|m| {
                    let rec = t.recording.as_ref().map(|r| &r.id);
                    m.tracks
                        .iter()
                        .find(|p| rec.is_some() && p.recording.as_ref().map(|r| &r.id) == rec)
                        .or_else(|| m.tracks.get(i))
                });
                let credits = if t.artist_credit.is_empty() {
                    &release.artist_credit
                } else {
                    &t.artist_credit
                };
                let pseudo_credits = pt
                    .map(|pt| pt.artist_credit.as_slice())
                    .filter(|c| !c.is_empty());
                TrackMetadata {
                    number: disc.number,
                    title: Name {
                        original: t.title.clone(),
                        latin: names::title_latin(&t.title, pt.map(|p| p.title.as_str())),
                    },
                    artist: Credit::new(credits, pseudo_credits),
                    length_ms: t.length,
                    recording_id: t.recording.as_ref().map(|r| r.id.clone()),
                    track_id: t.id.clone(),
                }
            })
            .collect();

        let candidate = ReleaseCandidate::from_release(release, toc)?;
        Some(Self {
            release_id: release.id.clone(),
            release_group_id: release.release_group.as_ref().map(|g| g.id.clone()),
            pseudo_release_id: pseudo.map(|p| p.id.clone()),
            disc_id: toc.musicbrainz_id(),
            album: Name {
                original: release.title.clone(),
                latin: album_latin,
            },
            album_artist: Credit::new(
                &release.artist_credit,
                pseudo.map(|p| p.artist_credit.as_slice()),
            ),
            date: candidate.date,
            country: candidate.country,
            label: candidate.label,
            catalog_number: candidate.catalog_number,
            barcode: candidate.barcode,
            disc_number: medium.position,
            disc_count: release.media.len() as u32,
            has_front_cover: release.cover_art_archive.as_ref().is_some_and(|c| c.front),
            tracks,
        })
    }

    /// Tags for one track with every name in Latin or original script.
    /// A starting point, the UI edits per field
    pub fn track_tags(&self, index: usize, latin: bool) -> Option<TrackTags> {
        let t = self.tracks.get(index)?;
        let pick_latin = |n: &Name| latin && n.latin.is_some();
        Some(TrackTags {
            title: t.title.pick(latin).to_owned(),
            original_title: pick_latin(&t.title).then(|| t.title.original.clone()),
            artists: t.artist.names(latin),
            artist: t.artist.name.pick(latin).to_owned(),
            original_artist: pick_latin(&t.artist.name).then(|| t.artist.name.original.clone()),
            album: self.album.pick(latin).to_owned(),
            original_album: pick_latin(&self.album).then(|| self.album.original.clone()),
            album_artist: self.album_artist.name.pick(latin).to_owned(),
            album_artists: self.album_artist.names(latin),
            artist_sort: t
                .artist
                .artists
                .iter()
                .map(|a| a.sort_name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            track_number: u32::from(t.number),
            track_total: self.tracks.len() as u32,
            disc_number: self.disc_number,
            disc_total: self.disc_count,
            date: self.date.clone(),
            label: self.label.clone(),
            catalog_number: self.catalog_number.clone(),
            barcode: self.barcode.clone(),
            release_id: Some(self.release_id.clone()),
            release_group_id: self.release_group_id.clone(),
            recording_id: t.recording_id.clone(),
            release_track_id: Some(t.track_id.clone()),
            artist_ids: t.artist.artists.iter().map(|a| a.id.clone()).collect(),
            album_artist_ids: self
                .album_artist
                .artists
                .iter()
                .map(|a| a.id.clone())
                .collect(),
            disc_id: self.disc_id.clone(),
        })
    }
}

/// What goes into a rip's FLAC, after the user's edits
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackTags {
    pub title: String,
    /// Set when `title` isn't the disc's own
    pub original_title: Option<String>,
    /// The whole credit
    pub artist: String,
    pub original_artist: Option<String>,
    /// One per artist
    pub artists: Vec<String>,
    pub album: String,
    pub original_album: Option<String>,
    pub album_artist: String,
    pub album_artists: Vec<String>,
    pub artist_sort: String,
    pub track_number: u32,
    pub track_total: u32,
    pub disc_number: u32,
    pub disc_total: u32,
    pub date: Option<String>,
    pub label: Option<String>,
    pub catalog_number: Option<String>,
    pub barcode: Option<String>,
    pub release_id: Option<String>,
    pub release_group_id: Option<String>,
    pub recording_id: Option<String>,
    pub release_track_id: Option<String>,
    pub artist_ids: Vec<String>,
    pub album_artist_ids: Vec<String>,
    pub disc_id: Option<String>,
}

impl TrackTags {
    /// Vorbis comments, Picard's names for the MusicBrainz ones
    pub fn vorbis_comments(&self) -> Vec<(String, String)> {
        let mut c: Vec<(String, String)> = Vec::new();
        let mut add = |k: &str, v: &str| {
            if !v.trim().is_empty() {
                c.push((k.to_owned(), v.to_owned()));
            }
        };
        add("TITLE", &self.title);
        add("ARTIST", &self.artist);
        if self.artists.len() > 1 {
            for a in &self.artists {
                add("ARTISTS", a);
            }
        }
        add("ARTISTSORT", &self.artist_sort);
        add("ALBUM", &self.album);
        add("ALBUMARTIST", &self.album_artist);
        add("TRACKNUMBER", &self.track_number.to_string());
        add("TRACKTOTAL", &self.track_total.to_string());
        add("DISCNUMBER", &self.disc_number.to_string());
        add("DISCTOTAL", &self.disc_total.to_string());
        let opt = |v: &Option<String>| v.clone().unwrap_or_default();
        add("DATE", &opt(&self.date));
        add("LABEL", &opt(&self.label));
        add("CATALOGNUMBER", &opt(&self.catalog_number));
        add("BARCODE", &opt(&self.barcode));
        // Not standard, kept so the disc's own names aren't lost
        add("ORIGINAL_TITLE", &opt(&self.original_title));
        add("ORIGINAL_ARTIST", &opt(&self.original_artist));
        add("ORIGINAL_ALBUM", &opt(&self.original_album));
        add("MUSICBRAINZ_ALBUMID", &opt(&self.release_id));
        add("MUSICBRAINZ_RELEASEGROUPID", &opt(&self.release_group_id));
        add("MUSICBRAINZ_TRACKID", &opt(&self.recording_id));
        add("MUSICBRAINZ_RELEASETRACKID", &opt(&self.release_track_id));
        for id in &self.artist_ids {
            add("MUSICBRAINZ_ARTISTID", id);
        }
        for id in &self.album_artist_ids {
            add("MUSICBRAINZ_ALBUMARTISTID", id);
        }
        add("MUSICBRAINZ_DISCID", &opt(&self.disc_id));
        c
    }
}

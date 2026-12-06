//! Names and releases from real MusicBrainz answers in tests/fixtures

use my_music_cd::{
    Toc,
    metadata::{DiscMetadata, MbDiscLookup, MbRelease, ReleaseCandidate},
    names::LatinSource,
};

fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// Toc of a release's medium from its track lengths, offsets made up
fn toc_for(release: &MbRelease) -> Toc {
    let m = &release.media[0];
    let mut starts = Vec::new();
    let mut at = 0;
    for t in &m.tracks {
        starts.push(at);
        at += (t.length.unwrap_or(180_000) * 75 / 1000) as u32;
    }
    Toc::from_lbas(1, &starts, at)
}

/// The CD in the drive when this was written: disc 2 of a CD+DVD set
#[test]
fn real_disc_matches_its_medium() {
    let toc = Toc::from_lbas(
        1,
        &[
            0, 13386, 37733, 58708, 76742, 89612, 133820, 153901, 169996, 194299, 217482, 231952,
            266997, 302042,
        ],
        335043,
    );
    assert_eq!(
        toc.musicbrainz_id().as_deref(),
        Some("dDUiSwOHKh3PFp1jCBS8iJVGHwY-")
    );
    let lookup: MbDiscLookup = fixture("qotsa-discid.json");
    let c = ReleaseCandidate::from_release(&lookup.releases[0], &toc).unwrap();
    assert!(c.exact);
    assert_eq!((c.disc_number, c.disc_count), (2, 2));

    let meta = DiscMetadata::new(&lookup.releases[0], None, &toc).unwrap();
    assert_eq!(meta.tracks.len(), 14);
    assert_eq!(meta.tracks[0].title.original, "Go With the Flow");
    // Latin already, nothing to add
    assert!(meta.album.latin.is_none());
    assert!(meta.album_artist.name.latin.is_none());
}

/// Linked pseudo-release: track titles from it, artist from the English alias
/// since the pseudo-release credits her in Japanese
#[test]
fn shimokawa_pseudo_release_and_alias() {
    let release: MbRelease = fixture("shimokawa-release.json");
    let pseudo: MbRelease = fixture("shimokawa-pseudo.json");
    assert_eq!(
        release.translation_ids().collect::<Vec<_>>(),
        ["43d0d30c-e1c1-404e-9bea-632dae7bc0b8"]
    );
    let toc = toc_for(&release);
    let meta = DiscMetadata::new(&release, Some(&pseudo), &toc).unwrap();

    let artist = meta.album_artist.name.latin.as_ref().unwrap();
    assert_eq!(meta.album_artist.name.original, "下川みくに");
    assert_eq!(artist.value, "Mikuni Shimokawa");
    assert_eq!(artist.source, LatinSource::Alias);
    assert!(!artist.guess);

    let kanaria = &meta.tracks[2].title;
    assert_eq!(kanaria.original, "カナリア");
    assert_eq!(kanaria.latin.as_ref().unwrap().value, "KANARIA");
    assert_eq!(
        kanaria.latin.as_ref().unwrap().source,
        LatinSource::PseudoRelease
    );
    // Latin on the disc already
    assert!(meta.tracks[1].title.latin.is_none());

    let tags = meta.track_tags(2, true).unwrap();
    assert_eq!(tags.title, "KANARIA");
    assert_eq!(tags.original_title.as_deref(), Some("カナリア"));
    assert_eq!(tags.artist, "Mikuni Shimokawa");
    let c = tags.vorbis_comments();
    assert!(c.contains(&("MUSICBRAINZ_ALBUMID".into(), release.id.clone())));
    assert!(c.contains(&("ORIGINAL_ARTIST".into(), "下川みくに".into())));

    let original = meta.track_tags(2, false).unwrap();
    assert_eq!(original.title, "カナリア");
    assert!(original.original_title.is_none());
}

/// Unlinked pseudo-release found through the release group
#[test]
fn solitiba_group_pseudo_release() {
    let release: MbRelease = fixture("solitiba-release.json");
    #[derive(serde::Deserialize)]
    struct Browse {
        releases: Vec<MbRelease>,
    }
    let browse: Browse = fixture("solitiba-rg-pseudo.json");
    assert_eq!(release.translation_ids().count(), 0);
    let pseudo = &browse.releases[0];
    assert!(pseudo.is_pseudo() && pseudo.is_latin_script());

    let toc = Toc::from_lbas(1, &(0..30).map(|i| i * 10_000).collect::<Vec<_>>(), 300_000);
    // No disc id match, the medium is found by track count
    let meta = DiscMetadata::new(&release, Some(pseudo), &toc).unwrap();
    assert_eq!(meta.album.original, "ソリティ馬 オリジナルサウンドトラック");
    assert_eq!(
        meta.album.latin.as_ref().unwrap().value,
        "Pocket Card Jockey (Original Soundtrack)"
    );
    assert_eq!(meta.tracks[0].title.pick(true), "Title");
    assert_eq!(meta.tracks[0].title.pick(false), "タイトル");
    let go = meta.tracks[0].artist.name.latin.as_ref().unwrap();
    assert_eq!(go.value, "Go Ichinose");
    assert_eq!(go.source, LatinSource::Alias);
    assert!(meta.has_front_cover);

    // Without the pseudo-release titles stay as they are, the alias still works
    let bare = DiscMetadata::new(&release, None, &toc).unwrap();
    assert!(bare.tracks[2].title.latin.is_none());
    assert_eq!(bare.album_artist.name.pick(true), "Go Ichinose");
}

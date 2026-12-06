//! The whole flow against the disc in the drive:
//!   cargo run --example import_disc -- <out dir> [seconds of track 1, 0 for all] [--verify]
//! Or only the names of any release, no disc needed:
//!   cargo run --example import_disc -- --release <mbid>

use std::{path::PathBuf, time::Instant};

use my_music_cd::{
    Drive, Toc, list_drives,
    lookup::MusicBrainz,
    metadata::DiscMetadata,
    names::Name,
    rip::{Pass, RipOptions},
    toc::SECTORS_PER_SECOND,
};

const UA: &str = "my-music-cd/0.1 ( https://github.com/tsar-boomba/my-music )";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mb = MusicBrainz::new(UA)?;

    if args.first().map(String::as_str) == Some("--release") {
        let release = mb.release(&args[1]).await?.ok_or("no such release")?;
        // A TOC shaped like the first medium, so it matches by track count
        let m = &release.media[0];
        let starts: Vec<u32> = (0..m.tracks.len().min(99) as u32)
            .map(|i| i * 15_000)
            .collect();
        let toc = Toc::from_lbas(1, &starts, starts.len() as u32 * 15_000);
        let pseudo = mb.pseudo_release(&release, &toc).await?;
        let meta = DiscMetadata::new(&release, pseudo.as_ref(), &toc).ok_or("no medium")?;
        print_meta(&meta);
        return Ok(());
    }

    let out = PathBuf::from(args.first().ok_or("give an output dir")?);
    let seconds: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    let verify = args.iter().any(|a| a == "--verify");

    let drives = list_drives()?;
    println!("drives: {drives:?}");
    let drive = Drive::open_first()?;
    let toc = drive.read_toc()?;
    println!(
        "\n{} tracks, lead-out {}",
        toc.tracks.len(),
        toc.leadout_lba
    );
    for t in &toc.tracks {
        let s = t.seconds();
        println!(
            "  {:2} lba {:6} {:2}:{:02} {}",
            t.number,
            t.start_lba,
            s as u32 / 60,
            s as u32 % 60,
            if t.is_audio { "audio" } else { "data" }
        );
    }
    println!(
        "musicbrainz disc id {}",
        toc.musicbrainz_id().unwrap_or_default()
    );
    println!("freedb id {:08x}", toc.freedb_id());

    let candidates = mb.candidates(&toc).await?;
    println!("\n{} releases:", candidates.len());
    for c in &candidates {
        println!(
            "  {} {} - {} ({} {}) disc {}/{} exact={}",
            c.id,
            c.artist,
            c.title,
            c.date.as_deref().unwrap_or("?"),
            c.country.as_deref().unwrap_or("?"),
            c.disc_number,
            c.disc_count,
            c.exact
        );
    }

    let meta = match candidates.first() {
        Some(c) => mb.disc_metadata(&c.id, &toc).await?,
        None => None,
    };
    let cover = match &meta {
        Some(meta) => {
            print_meta(meta);
            mb.front_cover(meta).await?
        }
        None => None,
    };
    if let Some(c) = &cover {
        println!("cover {} {} bytes", c.mime, c.data.len());
    }

    // Track 1, or a few seconds of it
    let first = toc.audio_tracks().next().ok_or("no audio")?.clone();
    let tags = meta
        .as_ref()
        .and_then(|m| m.track_tags(0, false))
        .map(|t| t.vorbis_comments())
        .unwrap_or_default();
    std::fs::create_dir_all(&out)?;
    let path = out.join(format!("track{:02}.flac", first.number));
    let opts = RipOptions {
        verify,
        limit_sectors: (seconds > 0).then_some(seconds * SECTORS_PER_SECOND),
        ..Default::default()
    };
    let started = Instant::now();
    let mut last = 0;
    let report = drive.rip_to_flac(&first, &path, &tags, cover.as_ref(), &opts, |p| {
        let pct = p.sectors_done * 100 / p.sectors_total;
        if pct / 10 != last / 10 || p.sectors_done == p.sectors_total {
            let pass = if p.pass == Pass::Copy {
                "copy"
            } else {
                "verify"
            };
            println!("  {pass} {pct}%");
        }
        last = pct;
        true
    })?;
    // Names settled while it ripped: retag, in place thanks to the padding
    if let Some(t) = meta.as_ref().and_then(|m| m.track_tags(0, true)) {
        my_music_cd::flac::retag(&path, &t.vorbis_comments(), None)?;
        println!("retagged with Latin names");
    }
    let size = std::fs::metadata(&path)?.len();
    let audio_secs = report.sectors as f64 / SECTORS_PER_SECOND as f64;
    println!(
        "\nripped {} ({:.1}s of audio in {:.1}s, {:.1}x) crc32 {:08x} verified {:?}, {} bytes ({:.0}% of pcm)",
        path.display(),
        audio_secs,
        started.elapsed().as_secs_f64(),
        audio_secs / report.seconds,
        report.crc32,
        report.verified(),
        size,
        size as f64 * 100.0 / (report.sectors as f64 * 2352.0)
    );
    Ok(())
}

fn show(label: &str, n: &Name) {
    match &n.latin {
        Some(l) => println!(
            "  {label}: {} -> {} [{:?}{}]",
            n.original,
            l.value,
            l.source,
            if l.guess { ", guess" } else { "" }
        ),
        None => println!("  {label}: {}", n.original),
    }
}

fn print_meta(meta: &DiscMetadata) {
    println!(
        "\nrelease {} (pseudo {:?}) disc {}/{} {} {}",
        meta.release_id,
        meta.pseudo_release_id,
        meta.disc_number,
        meta.disc_count,
        meta.date.as_deref().unwrap_or("?"),
        meta.label.as_deref().unwrap_or("")
    );
    show("album", &meta.album);
    show("album artist", &meta.album_artist.name);
    for t in &meta.tracks {
        show(&format!("{:2}", t.number), &t.title);
        if t.artist.name.original != meta.album_artist.name.original {
            show("     by", &t.artist.name);
        }
    }
}

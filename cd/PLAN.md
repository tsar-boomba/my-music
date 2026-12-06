# CD import: crate and integration plan

## What's here

`my-music-cd` is a standalone crate for now. Its own `[workspace]` table keeps it
out of the root workspace, so it has its own `Cargo.lock` and `target/`.

| module | what |
| --- | --- |
| `drive` | list drives (with "audio disc in it"), open, read the TOC, raw sector reads. Wraps `cd-da-reader` |
| `toc` | TOC type, MusicBrainz disc id (libdiscid's algorithm, tested with its vector), `toc=` string for fuzzy lookups, FreeDB id, CD-Extra lead-out handling |
| `rip` | streams a track in 1 s chunks with per-chunk retries, CRC32, optional second "test" pass compared against the copy pass, cancel from the progress callback, writes `*.flac.part` and renames it at the end |
| `flac` | streaming FLAC writer on top of `flacenc` (frames are encoded as PCM comes in and STREAMINFO is patched at the end), Vorbis comments, front cover PICTURE, 16 KiB padding, and `retag()` to replace tags in place later |
| `metadata` | MusicBrainz JSON types, `ReleaseCandidate` (for picking a release), `DiscMetadata` (every name as a `Name { original, latin }`), `TrackTags` and their Vorbis comments (Picard's `MUSICBRAINZ_*` names, plus `ORIGINAL_TITLE/ARTIST/ALBUM`) |
| `names` | picks the Latin version of a name. Pure code, unit tested |
| `lookup` (feature `lookup`, on by default) | MusicBrainz client (at most 1 request a second, retries 503s), pseudo-release discovery, Cover Art Archive front cover |

Feature `kana-romaji` (off by default) adds `wana_kana` and only romanizes names
written entirely in kana. Kanji readings need a dictionary, which isn't included.

### Name choice (Japanese to English)

Each `Name` has `original` plus an optional `latin: { value, source, guess }`.
The Latin version is only set when the original has letters that aren't Latin
script. `source` is the reason it was picked. In order of trust:

1. **Titles** (album and tracks): the title from a Latin-script **pseudo-release**.
   It's found through the release's `transl-tracklisting` relationship. When there
   isn't one (often), the crate looks in the release group for a pseudo-release
   with script Latn and the same track count. English translations come before
   romaji transliterations. Tracks are matched by recording id, then by position.
   For the album only, the release group's `en` alias comes next.
2. **Artists**: the artist's `en` alias, primary first (search hints are skipped),
   then the pseudo-release's credit if it's Latin, then the artist's own name when
   they're credited under another name (ガゼット is credited for "the GazettE"),
   then the **sort name turned around** ("Ichinose, Go" becomes "Go Ichinose" for
   people, "Gazette, The" becomes "The Gazette"). That last one is flagged
   `guess: true`. Join phrases like `、` are converted to ASCII.
3. Romaji (feature only), flagged as a guess.
4. Otherwise `latin: None`, and the UI shows only the original.

A whole credit's `latin` is joined from its parts. It counts as a guess if any
part is a guess or still has no Latin version. `DiscMetadata::track_tags(i, latin)`
gives a starting set of tags with everything in one script. The UI then edits it
field by field.

## Crates looked at

| crate | verdict |
| --- | --- |
| **cd-da-reader** 1.0 (MIT, 2026-08, CI on mac/linux/windows) | **Used** for drive access. Per-OS code is already split: macOS uses IOKit IOCDMedia enumeration plus `DKIOCCDREADTOC`/`DKIOCCDREAD` on `/dev/rdiskN`, opened read only so it works while cddafs has the disc mounted. Linux uses `SG_IO` READ TOC/READ CD on `/dev/srN`. Windows uses SPTI on `\\.\D:`. It has retries with chunk shrinking and streaming. Its only C is a small shim built with `cc` against system frameworks, with no third-party C library. Missing: pre-emphasis/control bits, CD-Text, ISRC/MCN, C2, read offset. |
| discid (libdiscid bindings, LGPL) | Rejected. It needs libdiscid installed or bundled on 3 OSes, and the disc id is about 30 lines of SHA-1 plus base64 (here in `toc.rs`, checked against libdiscid's test vector and the real disc). |
| libcdio-sys / cdio, cdparanoia bindings | Rejected. They're GPL C libraries and painful to bundle with a Tauri app on 3 OSes. Paranoia-level jitter repair matters little on modern drives with accurate stream. |
| musicbrainz_rs 0.15 | Rejected for now. It brings its own HTTP stack (`api_bindium`), `chrono`, `snafu`, `bon` and so on. We need 3 endpoints and exact control over `aliases`, `relations` and pseudo-release fields, so about 150 lines of serde types on the app's `reqwest` 0.13 is leaner. |
| flacenc 0.5 (Apache-2.0, pure Rust) | **Used** with default features off (no threads, serde or log), driven frame by frame so a track is never all in memory. Output passes `flac -t`. |
| wana_kana 5 (MIT) | Optional. Only does kana. |
| kakasi (GPL-3, unmaintained since 2022), lindera (large dictionaries) | Rejected for romanizing kanji: license or size. Data from MusicBrainz is better than machine readings anyway. |

## Real disc test (this Mac, HP CDDVDW TS-L633R over USB)

The `cargo run --release --example import_disc -- <dir> 0 --verify` path works
without sudo. The console user owns `/dev/disk6` and `/dev/rdisk6`, and raw
reads work while Finder has the disc mounted. Nothing has to be unmounted.
Reading through the cddafs mount instead (`/Volumes/Audio CD/*.aiff` and
`.TOC.plist`) also works but stalled about 2 minutes on first access. The raw
path is used, and cddafs isn't needed as a fallback.

- 14 tracks, lead-out LBA 335043. Disc id `dDUiSwOHKh3PFp1jCBS8iJVGHwY-` (an exact
  match on MusicBrainz), FreeDB `c011730e`.
- 2 releases: Queens of the Stone Age, *Over the Years and Through the Woods*
  (GB and US), disc 2 of 2 (CD + DVD).
- Track 1 (2:58) became 22.3 MB of FLAC (71% of the PCM) in 40 s, 4.4x, drive
  bound. With the verify pass it took 85 s in a debug build, and CRCs matched
  (`ee150275`, the same on every run). The decoded PCM's MD5 equals the FLAC's
  STREAMINFO MD5, which also equals the MD5 of the cddafs AIFF of the same track.
- Japanese naming checked live with `--release <mbid>`, for example ソリティ馬 by
  一之瀬剛 became "Pocket Card Jockey (Original Soundtrack)" by "Go Ichinose".

## Integration

### Tauri app (`app/src`), desktop only

Add `my-music-cd` as a path dependency under `[target.'cfg(not(target_os = "ios"))'.dependencies]`
and gate commands with `#[cfg(desktop)]`. Bump `NATIVE_API` and add a capability
flag (for example `NativeInfo { cd: bool }`) so the page only offers "Import CD" when
the app can do it. Drive I/O blocks, so run each call on `spawn_blocking` or a
dedicated thread. Only one rip per drive at a time.

Commands (tauri-specta, so TS bindings come for free):

- `cd_drives() -> Vec<DriveInfo>`
- `cd_disc(path) -> CdDisc { toc, discId, freedbId, candidates: Vec<ReleaseCandidate> }`.
  Uses `MusicBrainz::with_client(...)` with the app's reqwest client and a UA like
  `my-music/<version> ( https://github.com/tsar-boomba/my-music )`.
- `cd_release(path, releaseId) -> DiscMetadata`. The cover is shown in the page
  straight from `https://coverartarchive.org/release/<id>/front-500`.
- `cd_rip(path, tracks: Vec<u8>, verify) -> ripId`. It starts right after the
  release is picked, into `<app cache>/cd/<discId>/NN.flac`, with the disc's
  original names and MB ids. Events: `CdRipProgress { ripId, track, pass, sectorsDone, sectorsTotal }`
  and `CdRipTrackDone { ripId, track, report }`. `cd_cancel(ripId)` flips an
  `AtomicBool` that the progress callback checks.
- `cd_upload(ripId, tracks: Vec<TrackTags>, cover: bool) -> sessionId`. It
  `retag`s each file with the names the user settled on (in place, thanks to the
  padding) and embeds the CAA front cover (1200 px). Then it creates the upload
  session (`POST /api/uploads` with name, real size and `audio/flac`) and PUTs each
  file through the player's cookie-authed `Net` client, emitting
  `CdUploadProgress`. The webview page can't read local files, so the native side
  uploads. After a successful commit, or on the next start, the cache dir is
  deleted.

### Web (`web/`)

An "Import CD" page, shown only when `nativeInfo().cd`:

1. **Pick a drive.** Auto-pick when exactly one drive has an audio disc. Poll
   `cd_drives` every few seconds while the page is open, for disc insert and eject.
2. **Pick a release** from the candidates: date, country, label, catalog number,
   "disc 2 of 2", and an exact or fuzzy match flag. If nothing matches, use empty
   fields with "Track N" names, plus a link to MusicBrainz's submit URL
   (`https://musicbrainz.org/cdtoc/attach?id=<discId>&tracks=N&toc=<toc>`).
3. **Names.** A global "Original / English" switch, plus a toggle per field
   (album, album artist, and each track's title and artists). Each field is an
   editable text input pre-filled from `Name.pick()`. Fields whose Latin version
   is a guess (sort name or romaji) get a "guessed" badge. Show `source` as a
   tooltip ("from the English pseudo-release", "artist's English alias").
   Checkboxes choose which tracks to import. Ripping already runs during this
   step, with progress per track.
4. **Import.** `cd_upload` with the final `TrackTags`, then commit with
   `POST /uploads/{id}/commit` built from the same fields, so the existing
   review step can be skipped. Or open the existing review step on that session;
   this needs `useAddSongs` to accept a session id.

### Getting tags and metadata to the server

Recommendation: **embed everything in the FLAC**, and commit with the same values.

- The server keeps originals. Staging reads tags from the file to pre-fill
  `UploadMeta`. `commit` writes the reviewed values to the DB, and `write_tags`
  rewrites standard fields only when they were edited and the
  `write_tags_to_originals` setting is on. Embedding the user's final choices
  makes the stored original agree with the DB even with that setting off. No
  server changes are needed for v1.
- Extra Vorbis comments survive `file_tags::write`: lofty's split and merge
  keeps unknown keys. They include `MUSICBRAINZ_ALBUMID`, `_RELEASEGROUPID`,
  `_TRACKID`, `_RELEASETRACKID`, `_ARTISTID`, `_ALBUMARTISTID` and `_DISCID`, plus
  `ARTISTSORT`, `LABEL`, `CATALOGNUMBER`, `BARCODE` and `ORIGINAL_TITLE`, `ORIGINAL_ARTIST`,
  `ORIGINAL_ALBUM` (the disc's own script when Latin was chosen). The
  information isn't lost, and a later server feature can read it.
- Sending metadata alongside the upload instead would need new API fields and DB
  columns now. Embedding works with today's API, and the file keeps the data if
  it leaves the library.
- Cover: the PICTURE block in every track. Staging extracts it, and
  commit/album-cover logic already dedupes identical art by sha. Alternatively
  upload it once as an image file in the session with `albumCovers`. Either works.

### Japanese names, end to end

MusicBrainz data provides `Name { original, latin, source, guess }`. The user
chooses per field in the Import CD page. The chosen value goes in
TITLE/ARTIST/ALBUM, which the DB uses. The other script stays in `ORIGINAL_*`
in the file. Later, on the server: store `title_original` / artist aliases in the
DB so search matches either script (searching 一之瀬 finds "Go Ichinose"), and
offer an "original names" display toggle. That's a schema change, so it's not in v1.

### Web without the app

- Browsers can't read CD audio. There's no Web API for CD-DA. WebUSB can't claim
  USB mass-storage or optical devices (a protected class, and the OS driver owns
  them), and Web Serial and WebHID don't apply. So the browser can't do this alone.
- **Feasible: the desktop app as the ripper.** The web UI drives it as above.
- **Feasible: drive on the server machine.** The same crate works on Linux
  (`/dev/sr0`, user in the `cdrom` group, `--device /dev/sr0` for Docker). Add
  server endpoints (list drives, read disc, rip to a staging upload) and the same
  Import CD page backed by HTTP instead of Tauri commands. Rips go straight into
  staging, with no upload step. This is good for a home server with a drive attached.
- **Partly feasible, macOS only:** Finder shows audio CDs as `.aiff` files that a
  browser can pick. Track lengths from the file sizes give the TOC (assuming no
  data track or hidden pregap), and from that the disc id and lookup could run in
  the browser. This needs AIFF accepted by the server and the lookup ported to TS.
  It's fragile, so only as a fallback. Windows shows 44-byte `.cda` stubs with no
  audio, and Linux shows nothing.

## Not done or known gaps

- Read offset correction, AccurateRip lookup and submission, C2 error pointers,
  cache defeating. The verify pass is test-and-copy: a whole track is far larger
  than drive cache, so the second pass really rereads the disc.
- CD-Text (often on Japanese discs, useful when MusicBrainz has no entry; READ TOC
  format 5, which cd-da-reader doesn't do), ISRC/MCN, pre-emphasis flag, hidden
  track one audio (HTOA) before track 1.
- Data-track (CD-Extra) discs are handled for disc ids and track bounds but
  weren't tested on a real disc.
- Windows and Linux: tested only by cd-da-reader's own CI. This crate adds no
  OS-specific code and wasn't cross-checked here (no Windows or Linux targets are
  installed). Linux needs rw on `/dev/srN`. On Windows, SPTI on `\\.\D:` normally
  works for non-admin users.
- cd-da-reader's macOS shim `fprintf`s read errors to stderr.

## Open questions

1. When MusicBrainz has both an English translation and a romaji
   transliteration pseudo-release, which should win for track titles? Currently
   English wins ("Heck of a Deal" over "Yomigaerasete").
2. Should the server store original-script names and MB ids in the DB (search in
   both scripts), or are the tags in the file enough for now?
3. Rip all tracks then upload, or upload each track as it finishes? The session
   API wants every file at create time, so per-track upload means one session per
   track or a server change.
4. Is a server-attached drive (rip on the server) worth adding next to the
   desktop app?
5. Should the user's MusicBrainz account be supported, to submit disc ids for
   discs that aren't matched? That needs OAuth. Today only the submit URL is offered.

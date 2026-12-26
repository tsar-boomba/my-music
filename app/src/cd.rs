//! Importing audio CDs on desktop: read the disc, find it on MusicBrainz with
//! English names next to the originals, then make the album on the server and
//! add each song to it as it's read off the disc

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use my_music_cd::{
    Drive, Toc,
    flac::Picture,
    lookup::MusicBrainz,
    metadata::{Credit, DiscMetadata, TrackTags},
    names::{LatinSource, Name},
    rip::RipOptions,
    toc::SECTORS_PER_SECOND,
};

/// How often reading progress is told
const SHOW_EVERY: Duration = Duration::from_millis(250);
/// The speed shown is over this long, steady enough to read
const SPEED_OVER: Duration = Duration::from_secs(2);
use my_music_player::net::Net;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

const CAA: &str = "https://coverartarchive.org";

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdDrive {
    path: String,
    has_audio_cd: bool,
}

/// A name as on the disc, and its English or romanized version if there's one
#[derive(Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdName {
    original: String,
    latin: Option<String>,
    /// Made up from the sort name or kana, not from MusicBrainz's data
    guess: bool,
    /// Where the Latin version came from
    source: Option<String>,
}

impl From<&Name> for CdName {
    fn from(name: &Name) -> Self {
        Self {
            original: name.original.clone(),
            latin: name.latin.as_ref().map(|l| l.value.clone()),
            guess: name.latin.as_ref().is_some_and(|l| l.guess),
            source: name.latin.as_ref().map(|l| source(l.source).into()),
        }
    }
}

fn source(source: LatinSource) -> &'static str {
    match source {
        LatinSource::PseudoRelease => "the English track list",
        LatinSource::Alias => "the artist's English name",
        LatinSource::PseudoCredit => "the English track list's credit",
        LatinSource::ArtistName => "the artist's own name",
        LatinSource::ReleaseGroupAlias => "the album's English name",
        LatinSource::SortName => "the artist's sort name, a guess",
        LatinSource::Romaji => "read out as romaji, a guess",
    }
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdCredit {
    name: CdName,
    artists: Vec<CdName>,
}

impl From<&Credit> for CdCredit {
    fn from(credit: &Credit) -> Self {
        Self {
            name: (&credit.name).into(),
            artists: credit.artists.iter().map(|a| (&a.name).into()).collect(),
        }
    }
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdTocTrack {
    number: u8,
    seconds: f64,
}

/// A release the disc could be
#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdRelease {
    id: String,
    title: String,
    artist: String,
    date: Option<String>,
    country: Option<String>,
    label: Option<String>,
    catalog_number: Option<String>,
    disc_number: u32,
    disc_count: u32,
    /// Matched by disc id, not just a similar track list
    exact: bool,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdDisc {
    drive: String,
    disc_id: Option<String>,
    tracks: Vec<CdTocTrack>,
    releases: Vec<CdRelease>,
    /// Why MusicBrainz couldn't be asked. Older apps fail instead
    #[specta(optional)]
    lookup_error: Option<String>,
    /// Adds the disc to MusicBrainz, for when it isn't there
    submit_url: Option<String>,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdTrack {
    number: u8,
    seconds: f64,
    title: CdName,
    artist: CdCredit,
}

/// A release's names for the disc
#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdAlbum {
    release_id: String,
    title: CdName,
    artist: CdCredit,
    year: Option<i32>,
    disc_number: u32,
    disc_count: u32,
    cover_url: Option<String>,
    tracks: Vec<CdTrack>,
}

/// What to import, as the user settled it
#[derive(Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdImport {
    release_id: Option<String>,
    title: String,
    artists: Vec<String>,
    year: Option<i32>,
    /// MusicBrainz's cover, into the album and every file
    cover: bool,
    tracks: Vec<CdImportTrack>,
}

#[derive(Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdImportTrack {
    number: u8,
    title: String,
    artists: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum CdStage {
    Waiting,
    Ripping,
    Uploading,
    Added,
    Failed,
}

#[derive(Clone, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdTrackStatus {
    number: u8,
    title: String,
    stage: CdStage,
    /// Of ripping, 0 to 1
    progress: f64,
    /// Of audio, once reading starts. Older apps don't say
    #[specta(optional)]
    #[serde(default)]
    seconds: Option<f64>,
    /// Seconds of audio read so far
    #[specta(optional)]
    #[serde(default)]
    read: Option<f64>,
    /// Times real time it's reading at, over the last moment
    #[specta(optional)]
    #[serde(default)]
    speed: Option<f64>,
    /// Seconds reading it took, once done
    #[specta(optional)]
    #[serde(default)]
    took: Option<f64>,
    error: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CdImportStatus {
    running: bool,
    /// Once it's made
    album_id: Option<i64>,
    /// The album was made by another disc of the release
    joined: bool,
    title: String,
    tracks: Vec<CdTrackStatus>,
    /// Why it stopped early
    error: Option<String>,
}

/// How an import is going, whenever that changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct CdImportUpdate(CdImportStatus);

/// The disc read last and the release picked for it
#[derive(Default)]
pub struct CdState {
    disc: Mutex<Option<(String, Toc)>>,
    meta: Mutex<Option<DiscMetadata>>,
    status: Mutex<CdImportStatus>,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
    mb: tokio::sync::OnceCell<Arc<MusicBrainz>>,
}

impl CdState {
    async fn mb(&self, app: &AppHandle) -> Result<Arc<MusicBrainz>, String> {
        let agent = format!("my-music/{}", app.package_info().version);
        self.mb
            .get_or_try_init(|| async { MusicBrainz::new(&agent).map(Arc::new) })
            .await
            .cloned()
            .map_err(|e| e.to_string())
    }

    fn update(&self, app: &AppHandle, change: impl FnOnce(&mut CdImportStatus)) {
        let status = {
            let mut status = self.status.lock().unwrap();
            change(&mut status);
            status.clone()
        };
        CdImportUpdate(status).emit(app).ok();
    }

    fn track(&self, app: &AppHandle, number: u8, change: impl FnOnce(&mut CdTrackStatus)) {
        self.update(app, |s| {
            if let Some(t) = s.tracks.iter_mut().find(|t| t.number == number) {
                change(t);
            }
        });
    }
}

/// Drive I/O blocks
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> my_music_cd::Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

fn seconds(sectors: u32) -> f64 {
    f64::from(sectors) / 75.0
}

#[tauri::command]
#[specta::specta]
pub async fn cd_drives() -> Result<Vec<CdDrive>, String> {
    let drives = blocking(my_music_cd::list_drives).await?;
    Ok(drives
        .into_iter()
        .map(|d| CdDrive {
            path: d.path,
            has_audio_cd: d.has_audio_cd,
        })
        .collect())
}

/// Out of the drive, for the next one
#[tauri::command]
#[specta::specta]
pub async fn cd_eject(state: tauri::State<'_, CdState>, drive: String) -> Result<(), String> {
    if state.status.lock().unwrap().running {
        return Err("a disc is being imported".into());
    }
    // Nothing else, like another disk
    if !cd_drives().await?.iter().any(|d| d.path == drive) {
        return Err("that isn't a CD drive".into());
    }
    blocking(move || my_music_cd::eject(&drive)).await?;
    *state.disc.lock().unwrap() = None;
    Ok(())
}

/// Reads the disc's track list and finds the releases it could be
#[tauri::command]
#[specta::specta]
pub async fn cd_disc(
    app: AppHandle,
    state: tauri::State<'_, CdState>,
    drive: String,
) -> Result<CdDisc, String> {
    let path = drive.clone();
    let toc = blocking(move || Drive::open(&path)?.read_toc()).await?;
    // It can still be filled in by hand
    let (releases, lookup_error) = match state.mb(&app).await?.candidates(&toc).await {
        Ok(releases) => (releases, None),
        Err(err) => (Vec::new(), Some(err.to_string())),
    };
    let disc = CdDisc {
        drive: drive.clone(),
        disc_id: toc.musicbrainz_id(),
        tracks: toc
            .audio_tracks()
            .map(|t| CdTocTrack {
                number: t.number,
                seconds: seconds(t.sectors),
            })
            .collect(),
        releases: releases
            .into_iter()
            .map(|r| CdRelease {
                id: r.id,
                title: r.title,
                artist: r.artist,
                date: r.date,
                country: r.country,
                label: r.label,
                catalog_number: r.catalog_number,
                disc_number: r.disc_number,
                disc_count: r.disc_count,
                exact: r.exact,
            })
            .collect(),
        lookup_error,
        submit_url: submit_url(&toc),
    };
    *state.disc.lock().unwrap() = Some((drive, toc));
    *state.meta.lock().unwrap() = None;
    Ok(disc)
}

fn submit_url(toc: &Toc) -> Option<String> {
    let id = toc.musicbrainz_id()?;
    let toc_param = toc.musicbrainz_toc()?;
    let tracks = toc.audio_session()?.0.len();
    Some(format!(
        "https://musicbrainz.org/cdtoc/attach?id={id}&tracks={tracks}&toc={toc_param}"
    ))
}

/// A release's names for the disc read last
#[tauri::command]
#[specta::specta]
pub async fn cd_release(
    app: AppHandle,
    state: tauri::State<'_, CdState>,
    release_id: String,
) -> Result<CdAlbum, String> {
    let toc = state
        .disc
        .lock()
        .unwrap()
        .as_ref()
        .map(|(_, toc)| toc.clone())
        .ok_or("read the disc first")?;
    let meta = state
        .mb(&app)
        .await?
        .disc_metadata(&release_id, &toc)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("that release doesn't have this disc")?;
    let lengths: Vec<f64> = toc.audio_tracks().map(|t| seconds(t.sectors)).collect();
    let album = CdAlbum {
        release_id: meta.release_id.clone(),
        title: (&meta.album).into(),
        artist: (&meta.album_artist).into(),
        year: year(meta.date.as_deref()),
        disc_number: meta.disc_number,
        disc_count: meta.disc_count,
        cover_url: meta
            .has_front_cover
            .then(|| format!("{CAA}/release/{}/front-500", meta.release_id)),
        tracks: meta
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| CdTrack {
                number: t.number,
                seconds: lengths.get(i).copied().unwrap_or_default(),
                title: (&t.title).into(),
                artist: (&t.artist).into(),
            })
            .collect(),
    };
    *state.meta.lock().unwrap() = Some(meta);
    Ok(album)
}

fn year(date: Option<&str>) -> Option<i32> {
    date?.get(..4)?.parse().ok()
}

#[tauri::command]
#[specta::specta]
pub fn cd_import_status(state: tauri::State<'_, CdState>) -> CdImportStatus {
    state.status.lock().unwrap().clone()
}

/// Stops after the song being read
#[tauri::command]
#[specta::specta]
pub fn cd_cancel(state: tauri::State<'_, CdState>) {
    if let Some(cancel) = &*state.cancel.lock().unwrap() {
        cancel.store(true, Ordering::Relaxed);
    }
}

/// Makes the album, then reads each song off the disc and adds it, reading
/// the next while the last uploads. Goes on in the background, see
/// `CdImportUpdate`
#[tauri::command]
#[specta::specta]
pub async fn cd_import(
    app: AppHandle,
    window: tauri::WebviewWindow,
    player: tauri::State<'_, crate::PlayerState>,
    state: tauri::State<'_, CdState>,
    request: CdImport,
) -> Result<(), String> {
    if state.status.lock().unwrap().running {
        return Err("a disc is already being imported".into());
    }
    // Claimed before anything waits, so a second press can't start another
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut claimed = state.cancel.lock().unwrap();
        if claimed.is_some() {
            return Err("a disc is already being imported".into());
        }
        *claimed = Some(cancel.clone());
    }
    let prepared = prepare_import(&app, &window, &player, &state, &request).await;
    let Ok((drive, toc, meta, server, dir, mb)) = prepared else {
        *state.cancel.lock().unwrap() = None;
        return prepared.map(|_| ());
    };
    state.update(&app, |s| {
        *s = CdImportStatus {
            running: true,
            album_id: None,
            joined: false,
            title: request.title.trim().to_string(),
            tracks: request
                .tracks
                .iter()
                .map(|t| CdTrackStatus {
                    number: t.number,
                    title: t.title.clone(),
                    stage: CdStage::Waiting,
                    progress: 0.0,
                    seconds: None,
                    read: None,
                    speed: None,
                    took: None,
                    error: None,
                })
                .collect(),
            error: None,
        }
    });

    tauri::async_runtime::spawn(async move {
        let job = Job {
            app: app.clone(),
            server,
            drive,
            toc,
            meta,
            import: request,
            dir: dir.clone(),
            cancel,
        };
        let res = job.run(&mb).await;
        let state = app.state::<CdState>();
        let failed = state
            .status
            .lock()
            .unwrap()
            .tracks
            .iter()
            .any(|t| t.stage != CdStage::Added);
        // Kept to look into when something went wrong
        if res.is_ok() && !failed {
            std::fs::remove_dir_all(&dir).ok();
        }
        state.update(&app, |s| {
            s.running = false;
            s.error = res.err();
            // Stopped or failed partway, what wasn't added isn't going to be
            for t in &mut s.tracks {
                if !matches!(t.stage, CdStage::Added | CdStage::Failed) {
                    t.stage = CdStage::Failed;
                    t.error = Some("not imported".into());
                }
            }
        });
        *state.cancel.lock().unwrap() = None;
    });
    Ok(())
}

/// What an import needs, found before it starts
type Prepared = (
    String,
    Toc,
    Option<DiscMetadata>,
    Server,
    PathBuf,
    Arc<MusicBrainz>,
);

async fn prepare_import(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    player: &tauri::State<'_, crate::PlayerState>,
    state: &tauri::State<'_, CdState>,
    request: &CdImport,
) -> Result<Prepared, String> {
    let (drive, toc) = state
        .disc
        .lock()
        .unwrap()
        .clone()
        .ok_or("read the disc first")?;
    let meta = state
        .meta
        .lock()
        .unwrap()
        .clone()
        .filter(|m| Some(&m.release_id) == request.release_id.as_ref());
    if request.title.trim().is_empty()
        || request.tracks.is_empty()
        || request.tracks.iter().any(|t| t.title.trim().is_empty())
    {
        return Err("pick some songs and give them and the album a title".into());
    }
    let server = {
        let native = crate::native(app, window, player, true).await?;
        let remote = &native.remote;
        Server {
            net: remote.net.clone(),
            changes: remote.changes.clone(),
            base: remote.server.clone(),
        }
    };
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("cd")
        .join(toc.musicbrainz_id().unwrap_or_else(|| "disc".into()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let mb = state.mb(app).await?;
    Ok((drive, toc, meta, server, dir, mb))
}

struct Job {
    app: AppHandle,
    server: Server,
    drive: String,
    toc: Toc,
    meta: Option<DiscMetadata>,
    import: CdImport,
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
}

/// A song read off the disc, ready to add
struct Ripped {
    number: u8,
    path: PathBuf,
    tags: TrackTags,
}

impl Job {
    async fn run(self, mb: &MusicBrainz) -> Result<(), String> {
        let state = self.app.state::<CdState>();
        let cover = match (&self.meta, self.import.cover) {
            (Some(meta), true) => mb.front_cover(meta).await.unwrap_or_else(|err| {
                tracing::warn!("couldn't get the cover: {err}");
                None
            }),
            _ => None,
        };
        // It may have been swapped since
        let drive = self.drive.clone();
        if blocking(move || Drive::open(&drive)?.read_toc()).await? != self.toc {
            return Err("this isn't the disc that was read, read it again".into());
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let (album_id, existed) = self.server.create_album(&self.import).await?;
        state.update(&self.app, |s| {
            s.album_id = Some(album_id);
            s.joined = existed;
        });
        // Another disc's album keeps the cover it has
        if !existed
            && let Some(cover) = &cover
            && let Err(err) = self.server.album_cover(album_id, cover).await
        {
            tracing::warn!("couldn't set the album's cover: {err}");
        }

        // One read ahead of what's uploading
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Ripped>(1);
        let ripping = {
            let tracks: Vec<(u8, TrackTags)> = self
                .import
                .tracks
                .iter()
                .map(|t| (t.number, self.tags(t)))
                .collect();
            let (app, drive, toc, dir, cancel) = (
                self.app.clone(),
                self.drive.clone(),
                self.toc.clone(),
                self.dir.clone(),
                self.cancel.clone(),
            );
            tokio::task::spawn_blocking(move || {
                rip_all(
                    &app,
                    &drive,
                    &toc,
                    &dir,
                    tracks,
                    cover.as_ref(),
                    &cancel,
                    tx,
                )
            })
        };

        while let Some(ripped) = rx.recv().await {
            let number = ripped.number;
            state.track(&self.app, number, |t| t.stage = CdStage::Uploading);
            let added = self.server.add_song(album_id, &ripped, &self.import).await;
            if added.is_ok() {
                std::fs::remove_file(&ripped.path).ok();
            }
            state.track(&self.app, number, |t| match added {
                Ok(()) => t.stage = CdStage::Added,
                Err(err) => {
                    t.stage = CdStage::Failed;
                    t.error = Some(err);
                }
            });
        }
        ripping.await.map_err(|e| e.to_string())?
    }

    /// The release's tags with the user's names in place, the disc's own
    /// names kept in ORIGINAL_* when they were changed
    fn tags(&self, track: &CdImportTrack) -> TrackTags {
        let index = self
            .meta
            .as_ref()
            .and_then(|m| m.tracks.iter().position(|t| t.number == track.number));
        let mut tags = match (&self.meta, index) {
            (Some(meta), Some(i)) => meta.track_tags(i, false).unwrap_or_default(),
            _ => TrackTags {
                track_number: u32::from(track.number),
                track_total: self.toc.audio_tracks().count() as u32,
                disc_number: 1,
                disc_total: 1,
                ..Default::default()
            },
        };
        let differs = |chosen: &str, original: &str| (chosen != original).then(|| original.into());
        let title = track.title.trim().to_string();
        // As credited, like "A feat. B", unless they were changed
        let credit = |chosen: &[String], names: &[String], credit: &str| {
            if chosen == names {
                credit.to_string()
            } else {
                chosen.join(", ")
            }
        };
        let artist = credit(&track.artists, &tags.artists, &tags.artist);
        let album = self.import.title.trim().to_string();
        tags.original_title = differs(&title, &tags.title).filter(|o: &String| !o.is_empty());
        tags.original_artist = differs(&artist, &tags.artist).filter(|o: &String| !o.is_empty());
        tags.original_album = differs(&album, &tags.album).filter(|o: &String| !o.is_empty());
        tags.title = title;
        tags.artist = artist;
        tags.artists = track.artists.clone();
        tags.album = album;
        tags.album_artist = credit(
            &self.import.artists,
            &tags.album_artists,
            &tags.album_artist,
        );
        tags.album_artists = self.import.artists.clone();
        // A full date stays when it's the same year
        let year = self.import.year.map(|y| y.to_string());
        if tags.date.as_deref().and_then(|d| d.get(..4)) != year.as_deref() {
            tags.date = year;
        }
        tags
    }
}

#[allow(clippy::too_many_arguments)]
fn rip_all(
    app: &AppHandle,
    drive: &str,
    toc: &Toc,
    dir: &Path,
    tracks: Vec<(u8, TrackTags)>,
    cover: Option<&Picture>,
    cancel: &AtomicBool,
    tx: tokio::sync::mpsc::Sender<Ripped>,
) -> Result<(), String> {
    let state = app.state::<CdState>();
    let drive = Drive::open(drive).map_err(|e| e.to_string())?;
    let options = RipOptions::default();
    for (number, tags) in tracks {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let Some(track) = toc.tracks.iter().find(|t| t.number == number) else {
            state.track(app, number, |t| {
                t.stage = CdStage::Failed;
                t.error = Some("not on this disc".into());
            });
            continue;
        };
        state.track(app, number, |t| {
            t.stage = CdStage::Ripping;
            t.seconds = Some(track.seconds());
        });
        let name: String = tags
            .title
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == ' ' {
                    c
                } else {
                    '_'
                }
            })
            .take(60)
            .collect();
        let path = dir.join(format!("{number:02} {}.flac", name.trim()));
        // Where it was at moments since, for the speed lately
        let mut since: VecDeque<(Instant, u32)> = VecDeque::from([(Instant::now(), 0)]);
        let ripped = drive.rip_to_flac(
            track,
            &path,
            &tags.vorbis_comments(),
            cover,
            &options,
            |p| {
                let now = Instant::now();
                let finished = p.sectors_done >= p.sectors_total;
                // A few updates a second is plenty
                if finished || now - since.back().expect("never empty").0 >= SHOW_EVERY {
                    while since.len() > 1 && now - since[1].0 >= SPEED_OVER {
                        since.pop_front();
                    }
                    let (then, done_then) = since[0];
                    let read =
                        f64::from(p.sectors_done - done_then) / f64::from(SECTORS_PER_SECOND);
                    let speed = read / (now - then).as_secs_f64().max(0.001);
                    since.push_back((now, p.sectors_done));
                    state.track(app, number, |t| {
                        t.progress = f64::from(p.sectors_done) / f64::from(p.sectors_total.max(1));
                        t.read = Some(f64::from(p.sectors_done) / f64::from(SECTORS_PER_SECOND));
                        t.speed = Some(speed);
                    });
                }
                !cancel.load(Ordering::Relaxed)
            },
        );
        match ripped {
            Ok(report) => {
                state.track(app, number, |t| {
                    t.took = Some(report.seconds);
                    t.speed = None;
                });
                let ripped = Ripped { number, path, tags };
                if tx.blocking_send(ripped).is_err() {
                    return Ok(());
                }
            }
            Err(my_music_cd::Error::Cancelled) => return Err("cancelled".into()),
            Err(err) => state.track(app, number, |t| {
                t.stage = CdStage::Failed;
                t.error = Some(err.to_string());
            }),
        }
    }
    Ok(())
}

/// The server's api, logged in as the page is
struct Server {
    net: Arc<Net>,
    changes: Client,
    base: Url,
}

/// With what's under it, reqwest's own says little
fn describe(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(err) = source {
        text = format!("{text}: {err}");
        source = err.source();
    }
    text
}

#[derive(Deserialize)]
struct Session {
    id: i64,
    files: Vec<SessionFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionFile {
    id: i64,
    status: String,
    error: Option<String>,
}

#[derive(Deserialize)]
struct CreatedAlbum {
    id: i64,
    existed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitState {
    commit_error: Option<String>,
}

impl Server {
    fn url(&self, path: &str) -> Result<Url, String> {
        self.base
            .join(&format!("/api{path}"))
            .map_err(|e| e.to_string())
    }

    /// The server's message when it says no. Connecting again while it fails,
    /// like through a server restarting. Never when the request may have
    /// reached the server, so nothing's made twice
    async fn send(
        &self,
        req: impl Fn(&Client) -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, String> {
        let mut res = req(&self.changes).send().await;
        // About half a minute
        for wait in [0, 1, 2, 4, 8, 15] {
            match &res {
                Err(err) if err.is_connect() => {
                    tracing::debug!("connecting failed, again in {wait}s: {}", describe(err));
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    res = req(&self.changes).send().await;
                }
                _ => break,
            }
        }
        let res = res.map_err(|e| describe(&e))?;
        if res.status().is_success() {
            return Ok(res);
        }
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        Err(if text.is_empty() {
            status.to_string()
        } else {
            text
        })
    }

    /// Its id, and whether another disc of the release made it before
    async fn create_album(&self, import: &CdImport) -> Result<(i64, bool), String> {
        let body = serde_json::json!({
            "title": import.title.trim(),
            "artists": import.artists,
            "year": import.year,
            "releaseId": import.release_id,
        });
        let url = self.url("/albums")?;
        let res = self.send(|c| c.post(url.clone()).json(&body)).await?;
        let created: CreatedAlbum = res.json().await.map_err(|e| e.to_string())?;
        Ok((created.id, created.existed))
    }

    async fn album_cover(&self, album_id: i64, cover: &Picture) -> Result<(), String> {
        let url = self.url(&format!("/albums/{album_id}/cover"))?;
        self.send(|c| c.put(url.clone()).body(cover.data.clone()))
            .await
            .map(|_| ())
    }

    /// One upload per song, added straight into the album. Discarded if it
    /// can't be
    async fn add_song(
        &self,
        album_id: i64,
        song: &Ripped,
        import: &CdImport,
    ) -> Result<(), String> {
        let data = tokio::fs::read(&song.path)
            .await
            .map_err(|e| e.to_string())?;
        let name = song
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let new = serde_json::json!({
            "files": [{ "name": name, "size": data.len(), "mimeType": "audio/flac" }],
        });
        let uploads = self.url("/uploads")?;
        let session: Session = self
            .send(|c| c.post(uploads.clone()).json(&new))
            .await?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        let added = self
            .add_upload(&session, album_id, song, import, data)
            .await;
        if added.is_err() {
            let session = self.url(&format!("/uploads/{}", session.id))?;
            self.send(|c| c.delete(session.clone())).await.ok();
        }
        added
    }

    async fn add_upload(
        &self,
        session: &Session,
        album_id: i64,
        song: &Ripped,
        import: &CdImport,
        data: Vec<u8>,
    ) -> Result<(), String> {
        let file_id = session.files.first().ok_or("the upload has no file")?.id;
        let url = self.url(&format!("/uploads/{}/files/{file_id}", session.id))?;
        let landed: Session = self
            .send(|c| c.put(url.clone()).body(data.clone()))
            .await?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        let file = landed.files.first().ok_or("the upload has no file")?;
        if file.status != "ready" {
            return Err(match file.status.as_str() {
                "duplicate" => {
                    std::fs::remove_file(&song.path).ok();
                    "already in the library".into()
                }
                _ => file.error.clone().unwrap_or(file.status.clone()),
            });
        }

        let tags = &song.tags;
        let commit = serde_json::json!({
            "tracks": [{
                "fileId": file_id,
                "title": tags.title,
                "album": import.title.trim(),
                "albumId": album_id,
                "albumArtists": import.artists,
                "artists": tags.artists,
                "trackNo": tags.track_number,
                "discNo": tags.disc_number,
                "year": import.year,
                "tagIds": [],
            }],
        });
        let url = self.url(&format!("/uploads/{}/commit", session.id))?;
        self.send(|c| c.post(url.clone()).json(&commit)).await?;
        self.committed(session.id).await
    }

    /// Adding runs on the server after commit answers. The session is gone
    /// once the song's in, or says why it isn't
    async fn committed(&self, session_id: i64) -> Result<(), String> {
        let url = self.url(&format!("/uploads/{session_id}"))?;
        for _ in 0..600 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let res = match self.net.client().get(url.clone()).send().await {
                Ok(res) => res,
                // Only asking, so again until it answers
                Err(err) => {
                    tracing::debug!("checking the upload failed: {}", describe(&err));
                    self.net.fresh();
                    continue;
                }
            };
            match res.status() {
                // Gone, so added
                reqwest::StatusCode::NOT_FOUND => return Ok(()),
                status if !status.is_success() => continue,
                _ => {}
            }
            let Ok(state) = res.json::<CommitState>().await else {
                continue;
            };
            if let Some(err) = state.commit_error {
                return Err(err);
            }
        }
        Err("the server is still adding it".into())
    }
}

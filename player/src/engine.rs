//! Owns the queue and the playing song. Commands come in, snapshots and
//! events go out, songs advance on their own

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::listens::{Listens, Observed};
use crate::{
    cache::SongCache,
    net::{Backoff, Failure, FetchError, Net},
};
use bytes::Bytes;
use moq_radio::{
    decoder::Decoder,
    demuxer::{Demuxer, Packet},
    resample::{Frame, stereo},
    symphonia::core::audio::{Audio, AudioBuffer},
    symphonia::core::{
        codecs::audio::{AudioCodecParameters, well_known::CODEC_ID_OPUS},
        io::{self as sio, ErrorType, MediaSource},
        packet::PacketRef,
        units::{Duration as Dur, Timestamp},
    },
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::{
    runtime::Handle,
    sync::OnceCell,
    sync::{broadcast, mpsc, watch},
    task::JoinHandle,
};

use crate::{
    downloads::Downloads,
    media::{MediaControls, NowPlaying},
    output::{Halt, Output},
    queue::Queue,
    quiet,
    resample::Resampler,
    source::{AHEAD, PRELOAD_AHEAD, Store},
    types::{
        LoopMode, PlayerCommand, PlayerEvent, PlayerSnapshot, PlayerStatus, QueueItem, QueueView,
        SourceKind,
    },
};

/// Position updates while playing, the page animates between them. Paused
/// or idle, nothing wakes on a timer
const TICK: Duration = Duration::from_secs(1);
/// With nobody looking, only for what's counted and saved
const HIDDEN_TICK: Duration = Duration::from_secs(10);
/// While loading, so playing shows as soon as the sound starts. Slower
/// once it's taking a while, like the connection waited out
const LOADING_TICK: Duration = Duration::from_millis(50);
const SLOW_LOADING_TICK: Duration = Duration::from_millis(500);
const SLOW_LOADING_AFTER: Duration = Duration::from_secs(2);
/// Heard this long, or half a shorter song, counts as a play
const LISTEN_SECS: f64 = 30.0;
/// Preloading waits this long for the playing song to download first
const PRELOAD_AFTER: Duration = Duration::from_secs(5);
/// Further in, previous starts the song over, like the page's button
const RESTART_AFTER: f64 = 3.0;
type OpenOutput = Arc<dyn Fn() -> Result<Output, String> + Send + Sync>;

/// Played this long since a song last failed to start, the next failure
/// starts waiting over
const RETRY_RESET: Duration = Duration::from_secs(60);
/// The queue and settings, saved when they change
const SESSION: &str = "session.json";
/// The loaded songs, saved apart since they only change on a load and can be many
const ITEMS: &str = "queue.json";
/// Where in the song, saved every `PLACE_EVERY` seconds while playing
const PLACE: &str = "place.json";
const PLACE_EVERY: f64 = 10.0;

/// A song's downloads, opened by whichever of its preload or decoder gets there first
type Cell = Arc<OnceCell<Arc<Store>>>;

/// A downloaded or downloading song: the one playing and the ones either side
struct Song {
    url: Url,
    store: Cell,
    _preload: Option<Task>,
    /// Pressed but not played (yet)
    prepared: bool,
}

/// For a pressed song, enough to start
const PREPARE_AHEAD: u64 = 256 * 1024;

async fn open(
    store: &Cell,
    net: Arc<Net>,
    url: Url,
    ahead: u64,
    cache: Option<Arc<SongCache>>,
) -> Result<Arc<Store>, FetchError> {
    store
        .get_or_try_init(|| Store::open(net, url, ahead, cache))
        .await
        .cloned()
}

/// From a song's decode task, tagged with its generation and segment
enum Decoded {
    Duration(f64),
    Downloading(Arc<Store>),
    /// All of it is queued in the output
    Ended,
    Failed(Failed),
}

/// A decode task's output generation and its song's segment in it
type Slot = (u64, u64);

/// The next song, decoding right behind the current one for no gap
/// What's decoded right behind the current song, worked out from the queue
/// and settings each time
#[derive(Clone, PartialEq)]
struct Next {
    /// The same song again, for repeat one
    repeat: bool,
    track_id: i64,
    kind: SourceKind,
    url: Url,
    gain: f32,
}

struct Chained {
    next: Next,
    segment: u64,
    duration: Option<f64>,
    store: Option<Arc<Store>>,
    local: bool,
    ended: bool,
    _decode: Task,
}

/// Where it was, so a relaunch picks up there. The player keeps it, the
/// page can't while it sleeps
#[derive(Serialize)]
struct SessionRef<'a> {
    queue: &'a Queue,
    shuffle: bool,
    loop_mode: LoopMode,
    play_id: u32,
    /// The load its songs are from
    load: u64,
}

#[derive(Deserialize)]
struct Session {
    queue: Queue,
    shuffle: bool,
    loop_mode: LoopMode,
    play_id: u32,
    #[serde(default)]
    load: u64,
}

#[derive(Serialize)]
struct ItemsRef<'a> {
    load: u64,
    items: &'a [QueueItem],
}

#[derive(Deserialize)]
struct Items {
    load: u64,
    items: Vec<QueueItem>,
}

/// Saved more often than the session, so it's small
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Place {
    /// The session's this place is in
    play_id: u32,
    position: f64,
    /// Of the song, so a restored one shows how long it is
    #[serde(default)]
    duration: Option<f64>,
    volume: f32,
    muted: bool,
}

/// Writes the latest bytes it's given to `path`, older ones are skipped
fn keep(path: PathBuf) -> watch::Sender<Vec<u8>> {
    let (tx, mut rx) = watch::channel(Vec::new());
    tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            let bytes = rx.borrow_and_update().clone();
            let path = path.clone();
            let written = tokio::task::spawn_blocking(move || {
                let part = path.with_extension("part");
                std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path))
            })
            .await;
            if let Ok(Err(err)) = written {
                tracing::warn!("couldn't save the session: {err}");
            }
        }
    });
    tx
}

struct Saver {
    session: watch::Sender<Vec<u8>>,
    items: watch::Sender<Vec<u8>>,
    place: watch::Sender<Vec<u8>>,
    items_saved: Option<u64>,
    /// What was last saved
    session_key: Option<(u32, u64, bool, LoopMode)>,
    place_saved: Option<Place>,
}

/// Why a song stopped decoding
#[derive(Debug)]
struct Failed {
    message: String,
    /// When getting it failed, else it was the file
    failure: Option<Failure>,
}

impl From<String> for Failed {
    fn from(message: String) -> Self {
        Self {
            message,
            failure: None,
        }
    }
}

impl From<FetchError> for Failed {
    fn from(err: FetchError) -> Self {
        Self {
            message: err.message,
            failure: Some(err.failure),
        }
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A song that couldn't start for the connection, tried again in a while.
/// Mid song, the download itself waits
struct Retry {
    play_id: u32,
    backoff: Backoff,
    failed_at: Instant,
    /// Until it's tried
    at: Option<Instant>,
}

struct Task(JoinHandle<()>);

struct Opening(JoinHandle<Result<Arc<Store>, FetchError>>);

impl Drop for Opening {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Where the loaded song is at
enum Now {
    /// Nothing loaded
    Empty,
    /// Picked, not started: restored, or with nothing to play it from.
    /// Starts from `at` on play
    Waiting {
        at: f64,
        duration: Option<f64>,
    },
    Started(Current),
}

impl Now {
    fn started(&self) -> Option<&Current> {
        match self {
            Self::Started(current) => Some(current),
            _ => None,
        }
    }

    fn started_mut(&mut self) -> Option<&mut Current> {
        match self {
            Self::Started(current) => Some(current),
            _ => None,
        }
    }
}

struct Current {
    play_id: u32,
    kind: SourceKind,
    generation: u64,
    /// Seconds into the song the output was flushed at
    start: f64,
    duration: Option<f64>,
    store: Option<Arc<Store>>,
    /// Played from a downloaded file
    local: bool,
    /// Decoding stopped on an error, playing again starts it over
    failed: bool,
    /// Its part of the output, songs chained after it get the next ones
    segment: u64,
    /// All of it is queued in the output
    ended: bool,
    decode: Task,
}

struct Listened {
    last: f64,
    /// When `last` was
    at: Instant,
    heard: f64,
    sent: bool,
}

impl Listened {
    fn new(position: f64) -> Self {
        Self {
            last: position,
            at: Instant::now(),
            heard: 0.0,
            sent: false,
        }
    }
}

pub(crate) struct Engine {
    net: Arc<Net>,
    base: Url,
    downloads: Option<Arc<Downloads>>,
    commands: mpsc::UnboundedReceiver<PlayerCommand>,
    snapshots: watch::Sender<PlayerSnapshot>,
    queue_tx: watch::Sender<Arc<Vec<QueueItem>>>,
    view_tx: watch::Sender<QueueView>,
    events: broadcast::Sender<PlayerEvent>,
    decoded_tx: mpsc::UnboundedSender<(Slot, Decoded)>,
    decoded_rx: mpsc::UnboundedReceiver<(Slot, Decoded)>,
    chained: Option<Chained>,
    /// Didn't decode behind this generation, it starts on its own instead
    unchainable: Option<(u64, Next)>,
    /// Opened for the first song
    output: Option<Arc<Output>>,
    /// Being opened ahead of a play, off this thread since Bluetooth can take seconds
    opening: Option<std::sync::mpsc::Receiver<Result<Output, String>>>,
    opened: Arc<tokio::sync::Notify>,
    /// The device, or a fake one in tests
    open: OpenOutput,
    queue: Queue,
    /// Settings and status, the rest is filled in by `publish`
    state: PlayerSnapshot,
    now: Now,
    /// What the user asked for, the status follows from it and `now`
    playing: bool,
    listened: Listened,
    listens: Listens,
    /// When the current play started
    started: Instant,
    songs: Vec<Song>,
    /// Songs in a row with nothing to play, skipped up to the queue's length
    unplayable: usize,
    /// Songs streamed in full
    cache: Option<Arc<SongCache>>,
    /// What preloads were picked for: the play, queue changes and file choice
    preloaded_for: Option<(u32, u64, bool)>,
    media: Box<dyn MediaControls>,
    /// What the OS was last told
    shown: Option<Shown>,
    artwork: Option<Artwork>,
    artwork_tx: mpsc::UnboundedSender<(String, Bytes)>,
    artwork_rx: mpsc::UnboundedReceiver<(String, Bytes)>,
    /// Changes with each load, says which saved songs the session goes with
    load: u64,
    retry: Option<Retry>,
    /// Counts queue changes, so the session is saved after one
    queue_changes: u64,
    saver: Option<Saver>,
    /// Whether the server can be reached. Without it, only songs on the device play
    reach: watch::Receiver<bool>,
    /// Whether anyone's looking at the position
    pub visible: watch::Receiver<bool>,
}

struct Shown {
    play_id: u32,
    playing: bool,
    moving: bool,
    duration: Option<f64>,
    artwork: bool,
    position: f64,
    at: Instant,
}

/// The current song's cover, for the OS
struct Artwork {
    url: String,
    bytes: Option<Bytes>,
    _fetch: Task,
}

enum Wake {
    Command(PlayerCommand),
    Decoded(Slot, Decoded),
    Finished,
    Artwork(String, Bytes),
    Opened,
    Retry,
    Reach,
    Tick,
    Closed,
}

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        net: Arc<Net>,
        base: Url,
        downloads: Option<Arc<Downloads>>,
        cache: Option<Arc<SongCache>>,
        commands: mpsc::UnboundedReceiver<PlayerCommand>,
        snapshots: watch::Sender<PlayerSnapshot>,
        queue_tx: watch::Sender<Arc<Vec<QueueItem>>>,
        view_tx: watch::Sender<QueueView>,
        events: broadcast::Sender<PlayerEvent>,
        media: Box<dyn MediaControls>,
    ) -> Self {
        let (decoded_tx, decoded_rx) = mpsc::unbounded_channel();
        let (artwork_tx, artwork_rx) = mpsc::unbounded_channel();
        let listens = Listens::new(
            net.clone(),
            base.join("/api/listens").expect("a fixed path"),
            downloads.as_ref().map(|d| d.dir().join("listens.json")),
            events.clone(),
        );
        let dir = downloads.as_ref().map(|d| d.dir().to_path_buf());
        let reach = net.reach().subscribe();
        let mut engine = Self {
            reach,
            visible: watch::channel(true).1,
            listens,
            net,
            base,
            downloads,
            cache,
            commands,
            snapshots,
            queue_tx,
            view_tx,
            events,
            decoded_tx,
            decoded_rx,
            chained: None,
            output: None,
            opening: None,
            open: Arc::new(Output::new),
            opened: Arc::default(),
            queue: Queue::default(),
            state: PlayerSnapshot::default(),
            now: Now::Empty,
            playing: false,
            listened: Listened::new(0.0),
            started: Instant::now(),
            songs: Vec::new(),
            unplayable: 0,
            preloaded_for: None,
            unchainable: None,
            media,
            shown: None,
            artwork: None,
            artwork_tx,
            artwork_rx,
            load: 0,
            retry: None,
            queue_changes: 0,
            saver: None,
        };
        if let Some(dir) = dir {
            engine.restore(&dir);
            engine.saver = Some(Saver {
                session: keep(dir.join(SESSION)),
                items: keep(dir.join(ITEMS)),
                place: keep(dir.join(PLACE)),
                items_saved: None,
                session_key: None,
                place_saved: None,
            });
        }
        engine
    }

    /// Back where the last run was, paused. Nothing opens until it plays
    fn restore(&mut self, dir: &Path) {
        let read = |name: &str| std::fs::read(dir.join(name)).ok();
        let items = read(ITEMS).and_then(|bytes| serde_json::from_slice::<Items>(&bytes).ok());
        let Some(session) = read(SESSION)
            .and_then(|bytes| serde_json::from_slice::<Session>(&bytes).ok())
            .and_then(|session| {
                let items = items.filter(|items| items.load == session.load)?.items;
                Some(Session {
                    queue: session.queue.restored(items, session.shuffle)?,
                    ..session
                })
            })
        else {
            return;
        };
        self.load = session.load;
        let place = read(PLACE).and_then(|bytes| serde_json::from_slice::<Place>(&bytes).ok());
        if let Some(place) = place {
            self.state.volume = place.volume;
            self.state.muted = place.muted;
        }
        self.state.shuffle = session.shuffle;
        self.state.loop_mode = session.loop_mode;
        self.queue = session.queue;
        let Some(item) = self.queue.current() else {
            return;
        };
        self.state.track_id = Some(item.track_id);
        self.state.index = self.queue.index();
        self.state.queued = self.queue.playing_queued();
        let place = place.filter(|p| p.play_id == session.play_id);
        self.now = Now::Waiting {
            at: place.map_or(0.0, |p| p.position),
            duration: place.and_then(|p| p.duration),
        };
        self.queue_tx
            .send_replace(Arc::new(self.queue.items().to_vec()));
        self.queue_changed();
        self.publish();
    }

    /// The session when the queue or song changed, the place as it moves
    fn save(&mut self) {
        let (position, duration) = (self.position(), self.duration());
        let Some(saver) = &mut self.saver else {
            return;
        };
        let key = (
            self.state.play_id,
            self.queue_changes,
            self.state.shuffle,
            self.state.loop_mode,
        );
        if saver.items_saved != Some(self.load) {
            saver.items_saved = Some(self.load);
            let items = ItemsRef {
                load: self.load,
                items: self.queue.items(),
            };
            if let Ok(bytes) = serde_json::to_vec(&items) {
                saver.items.send_replace(bytes);
            }
        }
        if saver.session_key != Some(key) {
            saver.session_key = Some(key);
            let session = SessionRef {
                queue: &self.queue,
                shuffle: self.state.shuffle,
                loop_mode: self.state.loop_mode,
                play_id: self.state.play_id,
                load: self.load,
            };
            if let Ok(bytes) = serde_json::to_vec(&session) {
                saver.session.send_replace(bytes);
            }
        }
        let position = match self.now {
            // Rounded, so it's written only now and then while playing
            Now::Started(_) if self.playing => (position / PLACE_EVERY).floor() * PLACE_EVERY,
            _ => position,
        };
        let place = Place {
            play_id: self.state.play_id,
            position,
            duration,
            volume: self.state.volume,
            muted: self.state.muted,
        };
        if saver.place_saved != Some(place) {
            saver.place_saved = Some(place);
            if let Ok(bytes) = serde_json::to_vec(&place) {
                saver.place.send_replace(bytes);
            }
        }
    }

    pub async fn run(mut self) {
        let mut loading_since: Option<Instant> = None;
        loop {
            let output = self.output.clone();
            let ticking = self.playing;
            let tick = self.tick();
            let retry_at = self.retry.as_ref().and_then(|r| r.at);
            // Not while waiting to try again, it'd be a while
            let loading =
                ticking && retry_at.is_none() && output.as_deref().is_some_and(Output::buffering);
            let since = loading.then(|| *loading_since.get_or_insert_with(Instant::now));
            loading_since = since;
            let loading_tick = match since {
                Some(since) if since.elapsed() > SLOW_LOADING_AFTER => SLOW_LOADING_TICK,
                _ => LOADING_TICK,
            };
            let wake = tokio::select! {
                command = self.commands.recv() => command.map_or(Wake::Closed, Wake::Command),
                Some((slot, decoded)) = self.decoded_rx.recv() => Wake::Decoded(slot, decoded),
                _ = async {
                    match &output {
                        Some(output) => output.wait_finished().await,
                        None => std::future::pending().await,
                    }
                } => Wake::Finished,
                Some((url, bytes)) = self.artwork_rx.recv() => Wake::Artwork(url, bytes),
                _ = self.opened.notified(), if self.opening.is_some() => Wake::Opened,
                _ = tokio::time::sleep_until(retry_at.unwrap_or_else(Instant::now).into()), if retry_at.is_some() => Wake::Retry,
                Ok(()) = self.reach.changed() => Wake::Reach,
                Ok(()) = self.visible.changed() => Wake::Tick,
                _ = tokio::time::sleep(tick), if ticking => Wake::Tick,
                _ = tokio::time::sleep(loading_tick), if loading => Wake::Tick,
            };
            // Up to now, before anything moves it
            self.promote();
            self.count_heard(None);
            match wake {
                Wake::Command(command) => self.handle(command),
                Wake::Decoded(slot, decoded) => self.on_decoded(slot, decoded),
                Wake::Finished => self.on_finished(),
                Wake::Artwork(url, bytes) => {
                    if let Some(artwork) = self.artwork.as_mut().filter(|a| a.url == url) {
                        artwork.bytes = Some(bytes);
                    }
                }
                Wake::Opened => {
                    if let Some(Ok(opened)) = self.opening.as_ref().map(|rx| rx.try_recv()) {
                        self.opening = None;
                        if let Err(err) = self.install(opened) {
                            tracing::debug!("opening the audio output early failed: {err}");
                        }
                    }
                }
                Wake::Retry => self.try_again(),
                Wake::Reach => self.on_reach(),
                Wake::Tick => self.leave_stuck(),
                Wake::Closed => break,
            }
            self.watch_output();
            self.chain();
            self.drop_cached();
            self.count_heard(None);
            self.preload();
            self.publish();
            self.show();
            self.save();
        }
    }

    fn tick(&self) -> Duration {
        // Preloading soon after the song's download lets the radio sleep sooner
        let preloading = *self.reach.borrow() && self.preloaded_for != Some(self.preload_key());
        if *self.visible.borrow() || preloading {
            TICK
        } else {
            HIDDEN_TICK
        }
    }

    fn handle(&mut self, command: PlayerCommand) {
        tracing::debug!(?command, "player command");
        // Commands are about the song that's audible
        self.promote();
        match command {
            PlayerCommand::Load {
                queue,
                index,
                position,
                autoplay,
            } => {
                self.queue_tx.send_replace(Arc::new(queue.clone()));
                self.load = fastrand::u64(..);
                self.unplayable = 0;
                self.queue.load(queue, index, self.state.shuffle);
                self.queue_changed();
                if self.queue.current().is_none() {
                    self.stop();
                } else {
                    self.start_available(position, autoplay);
                }
            }
            PlayerCommand::Play => self.set_playing(true),
            PlayerCommand::Pause => self.set_playing(false),
            PlayerCommand::Toggle => self.set_playing(!self.playing),
            PlayerCommand::Next => {
                if !self.next() && !*self.reach.borrow() {
                    self.error("no other song is downloaded".into());
                }
            }
            PlayerCommand::Prev => {
                let restart = self
                    .now
                    .started()
                    .map(|c| c.kind)
                    .filter(|_| self.position() > RESTART_AFTER);
                if let Some(kind) = restart {
                    self.play_from(kind, 0.0, self.playing);
                    self.listened.last = 0.0;
                } else if let Now::Waiting { at, .. } = &mut self.now
                    && *at > RESTART_AFTER
                {
                    *at = 0.0;
                } else if self.queue.prev() {
                    // Offline, back past songs that aren't on the device
                    for _ in 0..self.queue.songs() {
                        if self.queue.current().is_none_or(|i| self.available(i))
                            || !self.queue.prev()
                        {
                            break;
                        }
                    }
                    self.queue_changed();
                    self.start(0.0, true);
                }
            }
            PlayerCommand::Seek { seconds } => {
                // A new start, not a try again
                self.retry = None;
                if let Now::Waiting { at, .. } = &mut self.now {
                    *at = seconds.max(0.0);
                } else if let Some(current) = self.now.started() {
                    let end = current.duration.unwrap_or(f64::MAX);
                    let kind = current.kind;
                    let playing = self.playing;
                    if seconds >= end - 0.25 {
                        // Formats can't seek to the very end, it's the same as finishing
                        return self.song_ended(playing);
                    }
                    self.play_from(kind, seconds.clamp(0.0, end), playing);
                    self.listened.last = self.position();
                }
            }
            PlayerCommand::SetVolume { volume } => {
                self.state.volume = volume.clamp(0.0, 1.0);
                self.apply_volume();
            }
            PlayerCommand::SetMuted { muted } => {
                self.state.muted = muted;
                self.apply_volume();
            }
            PlayerCommand::SetLoop { mode } => self.state.loop_mode = mode,
            PlayerCommand::SetShuffle { shuffle } => {
                self.state.shuffle = shuffle;
                self.queue.set_shuffle(shuffle);
                self.queue_changed();
            }
            PlayerCommand::SetLeveling { on } => self.state.leveling = on,
            PlayerCommand::SetPreferOriginal { prefer } => self.state.prefer_original = prefer,
            PlayerCommand::SetSource { kind } => {
                self.retry = None;
                if self.now.started().is_some_and(|c| c.kind != kind) {
                    self.play_from(kind, self.position(), self.playing);
                }
            }
            PlayerCommand::Enqueue { items } => {
                self.queue.enqueue(items);
                self.queue_changed();
            }
            PlayerCommand::MoveQueued {
                queued,
                from,
                to,
                id,
                to_id,
            } => {
                if let Some(from) = self.find(queued, from, id)
                    && let Some(to) = self.find(queued, to, to_id)
                    && self.queue.move_item(queued, from, to)
                {
                    self.queue_changed();
                }
            }
            PlayerCommand::RemoveQueued { queued, index, id } => {
                if let Some(index) = self.find(queued, index, id)
                    && self.queue.remove(queued, index)
                {
                    self.queue_changed();
                }
            }
            PlayerCommand::PlayQueued { queued, index, id } => {
                if let Some(index) = self.find(queued, index, id)
                    && self.queue.play(queued, index)
                {
                    self.queue_changed();
                    self.start(0.0, true);
                }
            }
            PlayerCommand::ClearQueued => {
                self.queue.clear_queued();
                self.queue_changed();
            }
            PlayerCommand::Prepare { item } => {
                self.open_output();
                self.prepare(&item);
            }
            PlayerCommand::Warm => {
                self.open_output();
                if let Ok(url) = self.base.join("/api/check-auth") {
                    self.net.warm(url);
                }
            }
        }
    }

    /// Where a song the page showed is now, by its id if it gave one
    fn find(&self, queued: bool, at: usize, id: Option<u32>) -> Option<usize> {
        match id {
            Some(id) => self.queue.find(queued, id),
            None => Some(at),
        }
    }

    /// Opening the audio device takes a while the first time, done before
    /// it's needed. Not started, so nothing else playing is interrupted
    fn open_output(&mut self) {
        if self.output.is_some() || self.opening.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (opened, open) = (self.opened.clone(), self.open.clone());
        tokio::task::spawn_blocking(move || {
            tx.send(open()).ok();
            opened.notify_one();
        });
        self.opening = Some(rx);
    }

    /// Starts downloading a song that's likely to play, only the latest one
    fn prepare(&mut self, item: &QueueItem) {
        let Some(kind) = self.choose(item, None) else {
            return;
        };
        let Some(url) = item
            .sources
            .get(kind)
            .and_then(|url| self.base.join(url).ok())
        else {
            return;
        };
        if self.local_file(item.track_id, kind).is_some()
            || self.cache.as_ref().is_some_and(|c| c.has(&url))
        {
            return;
        }
        self.songs.retain(|s| !s.prepared || s.url == url);
        if self.songs.iter().any(|s| s.url == url) {
            return;
        }
        tracing::debug!("preparing {url}");
        let store = Cell::default();
        let task = tokio::spawn({
            let (store, net, url) = (store.clone(), self.net.clone(), url.clone());
            let cache = self.cache.clone();
            async move {
                if let Err(err) = open(&store, net, url.clone(), PREPARE_AHEAD, cache).await {
                    tracing::debug!("preparing {url} failed: {err}");
                }
            }
        });
        self.songs.push(Song {
            url,
            store,
            _preload: Some(Task(task)),
            prepared: true,
        });
    }

    /// Songs downloaded in full play from the cache, the copy in memory can go
    fn drop_cached(&mut self) {
        let playing = self.now.started().and_then(|current| {
            let url = self.queue.current()?.sources.get(current.kind)?;
            self.base.join(url).ok()
        });
        self.songs.retain(|s| {
            Some(&s.url) == playing.as_ref() || !s.store.get().is_some_and(|store| store.kept())
        });
    }

    /// The ui shows what's next, and preloading follows it
    fn queue_changed(&mut self) {
        self.queue_changes += 1;
        self.view_tx.send_if_modified(|view| {
            let new = self.queue.view();
            let changed = *view != new;
            *view = new;
            changed
        });
    }

    /// Nothing loaded, like a fresh player
    fn stop(&mut self) {
        self.now = Now::Empty;
        self.playing = false;
        self.chained = None;
        self.retry = None;
        if let Some(output) = &self.output {
            output.flush();
            output.set_paused(true);
        }
        self.state.index = None;
        self.state.track_id = None;
        self.state.queued = false;
        self.state.source = None;
    }

    /// False when there's nothing to go on to
    fn next(&mut self) -> bool {
        self.advance(true)
    }

    fn advance(&mut self, play: bool) -> bool {
        // Offline, on past songs that aren't on the device
        let mut queue = std::mem::take(&mut self.queue);
        let moved = queue.next_that(self.state.shuffle, |item| self.available(item));
        self.queue = queue;
        if !moved {
            return false;
        }
        self.queue_changed();
        self.start(0.0, play);
        true
    }

    fn set_playing(&mut self, playing: bool) {
        let at = match self.now {
            Now::Started(_) => None,
            Now::Waiting { at, .. } => Some(at),
            Now::Empty => Some(0.0),
        };
        if let Some(at) = at {
            // Nothing playing yet, start the queue
            if playing {
                if self.queue.current().is_some() {
                    self.start_available(at, true);
                } else {
                    self.next();
                }
            }
            return;
        }
        if !playing {
            self.retry = None;
        }
        // Paused, a dropped connection isn't waited out
        let store = self.now.started().and_then(|c| c.store.as_ref());
        let chained = self.chained.as_ref().and_then(|c| c.store.as_ref());
        for store in store.into_iter().chain(chained) {
            store.set_wanted(playing);
        }
        // Nor one still connecting, it connects again on play
        if let Some(current) = self
            .now
            .started_mut()
            .filter(|c| !playing && !c.local && c.store.is_none() && !c.failed)
        {
            current.decode.0.abort();
            current.failed = true;
        }
        // Stopped at the end of the last song, it plays again
        let ended = match (self.now.started(), &self.output) {
            (Some(current), Some(output)) => output.finished(current.generation),
            _ => false,
        };
        if playing && ended {
            let kind = self.now.started().map(|c| c.kind);
            return self.start_as(0.0, true, kind);
        }
        if let Some(current) = self.now.started().filter(|c| playing && c.failed) {
            let kind = current.kind;
            return self.play_from(kind, self.position(), true);
        }
        if let Some(output) = &self.output {
            output.set_paused(!playing);
        }
        self.playing = playing;
    }

    /// What a new play of the queue's current song starts with, however it starts
    fn new_play(&mut self, position: f64) {
        self.state.index = self.queue.index();
        self.state.track_id = self.queue.current().map(|i| i.track_id);
        self.state.queued = self.queue.playing_queued();
        self.state.play_id = self.state.play_id.wrapping_add(1);
        self.started = Instant::now();
        self.listened = Listened::new(position);
    }

    /// A new play of the queue's current song
    fn start(&mut self, position: f64, play: bool) {
        self.start_as(position, play, None);
    }

    /// Like `start`, but offline a song that isn't on the device is passed for the next that is
    fn start_available(&mut self, position: f64, play: bool) {
        if self.queue.current().is_some_and(|i| !self.available(i)) && self.advance(play) {
            return;
        }
        self.start(position, play);
    }

    /// Whether it can play now: anything online, offline only what's on the device
    fn available(&self, item: &QueueItem) -> bool {
        if *self.reach.borrow() {
            return true;
        }
        let Some(kind) = self.choose(item, None) else {
            return false;
        };
        self.local_file(item.track_id, kind).is_some() || self.cached(item, kind)
    }

    /// Whether `kind` of it is kept from streaming
    fn cached(&self, item: &QueueItem, kind: SourceKind) -> bool {
        item.sources
            .get(kind)
            .and_then(|url| self.base.join(url).ok())
            .is_some_and(|url| self.cache.as_ref().is_some_and(|c| c.has(&url)))
    }

    /// Offline, a song that was streaming gives way to one on the device. Back
    /// online, one waiting to try again goes now
    fn on_reach(&mut self) {
        let online = *self.reach.borrow_and_update();
        tracing::info!(
            "server {}",
            if online { "reachable" } else { "unreachable" }
        );
        if online {
            if let Some(retry) = &mut self.retry {
                retry.at = Some(Instant::now());
            }
            return;
        }
        self.leave_stuck();
    }

    /// Offline with nothing more of the song to play
    fn leave_stuck(&mut self) {
        let buffering = self.output.as_ref().is_some_and(|o| o.buffering());
        let stuck = self.now.started().filter(|c| !c.local).is_some_and(|c| {
            let starved = c.store.as_ref().is_none_or(|s| s.starved());
            c.failed || (buffering && starved)
        });
        if stuck && self.playing && !*self.reach.borrow() {
            self.next();
        }
    }

    /// Like `start`, in the source `keep` if the song has it
    fn start_as(&mut self, position: f64, play: bool, keep: Option<SourceKind>) {
        let Some(item) = self.queue.current() else {
            return;
        };
        let offline = !self.available(item);
        let kind = self.choose(item, keep);
        let title = item.title.clone();
        let url = kind
            .and_then(|kind| item.sources.get(kind))
            .and_then(|url| self.base.join(url).ok());
        self.new_play(position);
        // Decoded behind the song that was playing
        self.chained = None;
        self.now = Now::Waiting {
            at: position,
            duration: None,
        };
        self.retry = None;
        self.trim_songs(url.as_ref());
        if offline {
            if let Some(output) = &self.output {
                output.flush();
                output.set_paused(true);
            }
            self.state.source = None;
            self.playing = false;
            return self.error(format!("{title} isn't downloaded"));
        }
        let Some(kind) = kind else {
            // Like a deleted song. It shows, stopped, then the next plays
            if let Some(output) = &self.output {
                output.flush();
                output.set_paused(true);
            }
            self.state.source = None;
            self.playing = false;
            self.error(format!("{title} has no files to play"));
            if play {
                self.skip_unplayable();
            }
            return;
        };
        self.play_from(kind, position, play);
    }

    /// A new play: songs not next to it stop downloading, ones that are
    /// keep only a head start
    fn trim_songs(&mut self, playing: Option<&Url>) {
        let near: Vec<Url> = [
            self.queue.peek_next(self.state.shuffle),
            self.queue.peek_prev(),
        ]
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let kind = self.choose(item, None)?;
            self.base.join(item.sources.get(kind)?).ok()
        })
        .collect();
        self.songs
            .retain(|s| s.prepared || Some(&s.url) == playing || near.contains(&s.url));
        for song in &self.songs {
            if !song.prepared
                && Some(&song.url) != playing
                && let Some(store) = song.store.get()
            {
                store.set_ahead(PRELOAD_AHEAD);
            }
        }
    }

    /// `keep` if it has it, else what's downloaded, else offline what's
    /// kept from streaming, else the preferred one
    fn choose(&self, item: &QueueItem, keep: Option<SourceKind>) -> Option<SourceKind> {
        let has = |kind: &SourceKind| item.sources.get(*kind).is_some();
        keep.filter(has)
            .or_else(|| {
                let downloads = self.downloads.as_ref()?;
                downloads.kind(item.track_id).filter(has)
            })
            .or_else(|| {
                if *self.reach.borrow() {
                    return None;
                }
                let preferred = item.sources.pick(self.state.prefer_original)?.0;
                let other = match preferred {
                    SourceKind::Original => SourceKind::Opus,
                    SourceKind::Opus => SourceKind::Original,
                };
                [preferred, other]
                    .into_iter()
                    .find(|&kind| self.cached(item, kind))
            })
            .or_else(|| {
                item.sources
                    .pick(self.state.prefer_original)
                    .map(|(kind, _)| kind)
            })
    }

    fn local_file(&self, track_id: i64, kind: SourceKind) -> Option<PathBuf> {
        self.downloads.as_ref()?.file(track_id, kind)
    }

    /// (Re)starts the current song's audio from `position`, for a start, seek or new file
    fn play_from(&mut self, kind: SourceKind, position: f64, play: bool) {
        let play_id = self.state.play_id;
        let Some(item) = self.queue.current() else {
            return;
        };
        let Some(url) = item.sources.get(kind) else {
            return;
        };
        let track_id = item.track_id;
        let gain = self.gain(
            item,
            self.queue.peek_prev(),
            self.queue.peek_next(self.state.shuffle),
        );
        let url = match self.base.join(url) {
            Ok(url) => url,
            Err(err) => return self.error(format!("bad stream url {url}: {err}")),
        };
        let output = match self.output() {
            Ok(output) => output,
            Err(err) => {
                // Nothing would play, so it doesn't say it is
                self.now = Now::Waiting {
                    at: position,
                    duration: None,
                };
                self.playing = false;
                return self.error(err);
            }
        };
        // What was decoding behind the song is for an old flush
        self.chained = None;
        let generation = output.flush();
        output.set_gain(gain);
        output.set_paused(!play);
        let (input, is_local) = self.input(track_id, kind, url);
        let task = quiet::handle().spawn(decode(
            input,
            position,
            output,
            (generation, 0),
            self.decoded_tx.clone(),
        ));
        // A seek keeps what's known of the song, so nothing flashes empty
        let same = self
            .now
            .started()
            .filter(|c| c.play_id == play_id && c.kind == kind);
        let duration = same.and_then(|c| c.duration);
        let store = same.and_then(|c| c.store.clone());
        self.now = Now::Started(Current {
            play_id,
            kind,
            generation,
            start: position,
            duration,
            store,
            local: is_local,
            failed: false,
            segment: 0,
            ended: false,
            decode: Task(task),
        });
        self.state.source = Some(kind);
        self.playing = play;
    }

    /// The downloaded file, else the cached one, else the stream, sharing
    /// what's preloaded
    fn input(&mut self, track_id: i64, kind: SourceKind, url: Url) -> (Input, bool) {
        if let Some(path) = self.local_file(track_id, kind) {
            return (Input::File(path), true);
        }
        if let Some(path) = self.cache.as_ref().and_then(|c| c.get(&url)) {
            return (Input::File(path), true);
        }
        // Its file changed, what's downloaded is of the old one
        self.songs
            .retain(|s| s.store.get().and_then(|s| s.failure()) != Some(Failure::Changed));
        let store = match self.songs.iter_mut().find(|s| s.url == url) {
            Some(song) => {
                song.prepared = false;
                song.store.clone()
            }
            None => {
                let store = Cell::default();
                self.songs.push(Song {
                    url: url.clone(),
                    store: store.clone(),
                    _preload: None,
                    prepared: false,
                });
                store
            }
        };
        let input = Input::Stream {
            net: self.net.clone(),
            cache: self.cache.clone(),
            store,
            url,
            runtime: Handle::current(),
        };
        (input, false)
    }

    /// What should decode behind the current song, None when the output
    /// plays out and the next song starts on its own
    fn up_next(&self, current: &Current) -> Option<Next> {
        // Repeating one, it goes again in the same file
        let repeat = self.state.loop_mode == LoopMode::Song;
        let item = if repeat {
            self.queue.current()
        } else {
            self.queue.peek_next(self.state.shuffle)
        }?;
        // Offline, the song ends and the next on the device starts then
        if !repeat && !self.available(item) {
            return None;
        }
        let kind = if repeat {
            current.kind
        } else {
            self.choose(item, None)?
        };
        let url = self.base.join(item.sources.get(kind)?).ok()?;
        let gain = if repeat {
            self.gain(
                item,
                self.queue.peek_prev(),
                self.queue.peek_next(self.state.shuffle),
            )
        } else {
            self.gain(
                item,
                self.queue.current(),
                self.queue.peek_ahead(self.state.shuffle, 1),
            )
        };
        Some(Next {
            repeat,
            track_id: item.track_id,
            kind,
            url,
            gain,
        })
    }

    /// Once the current song is all decoded, keeps the next one decoding
    /// right behind it so there's no gap, redone when what's next changes.
    /// Run after everything, so nothing has to say what changed
    fn chain(&mut self) {
        self.promote();
        let (Some(current), Some(output)) = (self.now.started(), self.output.clone()) else {
            return;
        };
        if !current.ended || current.failed {
            return;
        }
        let generation = current.generation;
        let next = self
            .up_next(current)
            .filter(|n| self.unchainable.as_ref() != Some(&(generation, n.clone())));
        if let Some(chained) = &self.chained {
            if Some(&chained.next) == next.as_ref() {
                return;
            }
            if !output.unchain(generation, chained.segment) {
                // Started already, the next wake moves on to it
                return;
            }
            self.chained = None;
        }
        let Some(next) = next else {
            output.end(generation);
            return;
        };
        let Some(segment) = output.chain(generation, next.gain) else {
            return;
        };
        let (input, local) = self.input(next.track_id, next.kind, next.url.clone());
        let task = quiet::handle().spawn(decode(
            input,
            0.0,
            output,
            (generation, segment),
            self.decoded_tx.clone(),
        ));
        self.chained = Some(Chained {
            next,
            segment,
            duration: None,
            store: None,
            local,
            ended: false,
            _decode: Task(task),
        });
    }

    /// Moves on to the chained song once the output has started playing it
    fn promote(&mut self) {
        let (Some(current), Some(output), Some(chained)) =
            (self.now.started(), &self.output, &self.chained)
        else {
            return;
        };
        if output.segment(current.generation) != Some(chained.segment) {
            return;
        }
        // The last of the song before
        self.count_heard(current.duration);
        let Some(generation) = self.now.started().map(|c| c.generation) else {
            return;
        };
        let chained = self.chained.take().expect("checked");
        if !chained.next.repeat {
            self.queue.next(self.state.shuffle);
        }
        let Some(item) = self.queue.current() else {
            return;
        };
        // The queue changed in the moment it started, play what's next for real
        if item.track_id != chained.next.track_id {
            return self.start(0.0, true);
        }
        self.new_play(0.0);
        self.state.source = Some(chained.next.kind);
        self.now = Now::Started(Current {
            play_id: self.state.play_id,
            kind: chained.next.kind,
            generation,
            start: 0.0,
            duration: chained.duration,
            store: chained.store,
            local: chained.local,
            failed: false,
            segment: chained.segment,
            ended: chained.ended,
            decode: chained._decode,
        });
        self.queue_changed();
    }

    fn output(&mut self) -> Result<Arc<Output>, String> {
        if let Some(output) = &self.output {
            return Ok(output.clone());
        }
        // Needed now, so whatever's left of an early open is waited for
        let opened = match self.opening.take() {
            Some(rx) => rx
                .recv()
                .unwrap_or_else(|_| Err("audio thread died".into())),
            None => (self.open)(),
        };
        self.install(opened)
    }

    fn install(&mut self, opened: Result<Output, String>) -> Result<Arc<Output>, String> {
        let output = Arc::new(opened?);
        tracing::info!("audio output at {} Hz", output.rate);
        self.output = Some(output.clone());
        self.apply_volume();
        Ok(output)
    }

    /// Album gain when a song next to it in play order is from its album, as
    /// when listening to an album, else its own. Linear
    fn gain(&self, item: &QueueItem, prev: Option<&QueueItem>, next: Option<&QueueItem>) -> f32 {
        let Some(gain) = item.gain.filter(|_| self.state.leveling) else {
            return 1.0;
        };
        let same_album = |other: Option<&QueueItem>| {
            other.is_some_and(|o| {
                o.track_id != item.track_id
                    && item.album_id.is_some()
                    && o.album_id == item.album_id
            })
        };
        let db = if same_album(prev) || same_album(next) {
            gain.album
        } else {
            gain.track
        };
        10f32.powf(db / 20.0)
    }

    fn apply_volume(&self) {
        if let Some(output) = &self.output {
            output.set_volume(if self.state.muted {
                0.0
            } else {
                self.state.volume
            });
        }
    }

    fn on_decoded(&mut self, (generation, segment): Slot, decoded: Decoded) {
        let Some(current) = self
            .now
            .started_mut()
            .filter(|c| c.generation == generation)
        else {
            return;
        };
        if current.segment != segment {
            return self.on_chained_decoded(generation, segment, decoded);
        }
        match decoded {
            Decoded::Duration(duration) => {
                current.duration = Some(duration);
                // It plays, so skipping songs that can't starts counting again
                self.unplayable = 0;
            }
            Decoded::Downloading(store) => {
                store.set_wanted(self.playing);
                current.store = Some(store);
            }
            Decoded::Ended => current.ended = true,
            Decoded::Failed(err) => {
                current.failed = true;
                let (play_id, kind, local) = (current.play_id, current.kind, current.local);
                // Mid song the store knows why its reading gave up
                let failure = err
                    .failure
                    .or_else(|| current.store.as_ref().and_then(|s| s.failure()));
                let paused = !self.playing;
                if failure == Some(Failure::Transient) && !local {
                    self.net.reach().check();
                    // Offline, on to what's on the device
                    if !*self.reach.borrow() && !paused && self.next() {
                        return;
                    }
                }
                if local {
                    self.drop_file(kind);
                }
                match failure {
                    // Streamed instead, or started over
                    _ if local || failure == Some(Failure::Changed) => {
                        tracing::warn!("starting this song's file over: {err}");
                        return self.play_from(kind, self.position(), self.playing);
                    }
                    // Played again from here, nothing to say
                    Some(Failure::Transient) if !local && paused => {
                        return tracing::info!("stopped while paused: {err}");
                    }
                    // The connection or server may be back soon
                    Some(Failure::Transient) if !local && self.wait_to_retry(play_id) => {
                        return tracing::info!("couldn't play this song, trying again: {err}");
                    }
                    // Deleted since it was queued, like one with no files
                    Some(Failure::Gone) => {
                        let title = self.queue.current().map(|i| i.title.clone());
                        self.set_playing(false);
                        self.error(format!(
                            "{} isn't on the server anymore",
                            title.unwrap_or_default()
                        ));
                        if !paused {
                            self.skip_unplayable();
                        }
                        return;
                    }
                    _ => {}
                }
                self.set_playing(false);
                self.error(format!("couldn't play this song: {err}"));
                if !paused && failure != Some(Failure::Transient) {
                    self.skip_unplayable();
                }
            }
        }
    }

    /// The current song's file on the device doesn't play
    fn drop_file(&self, kind: SourceKind) {
        let Some(item) = self.queue.current() else {
            return;
        };
        if let Some(downloads) = &self.downloads {
            downloads.drop_file(item.track_id, kind);
        }
        if let Some(cache) = &self.cache
            && let Some(url) = item.sources.get(kind)
            && let Ok(url) = self.base.join(url)
        {
            cache.remove(&url);
        }
    }

    /// On to the next song, unless every one has been unplayable
    fn skip_unplayable(&mut self) {
        if self.unplayable < self.queue.songs() {
            self.unplayable += 1;
            self.next();
        }
    }

    /// False once it's been failing too long
    fn wait_to_retry(&mut self, play_id: u32) -> bool {
        let now = Instant::now();
        let mut backoff = match self.retry.take() {
            Some(retry)
                if retry.play_id == play_id
                    && now - retry.failed_at < retry.backoff.wait() + RETRY_RESET =>
            {
                retry.backoff
            }
            _ => Backoff::default(),
        };
        let Some(wait) = backoff.next_wait() else {
            return false;
        };
        self.retry = Some(Retry {
            play_id,
            backoff,
            failed_at: now,
            at: Some(now + wait),
        });
        true
    }

    fn try_again(&mut self) {
        let Some(retry) = &mut self.retry else {
            return;
        };
        retry.at = None;
        let play_id = retry.play_id;
        let failed = self
            .now
            .started()
            .filter(|c| c.failed && c.play_id == play_id)
            .map(|c| c.kind);
        if let Some(kind) = failed
            && self.playing
        {
            self.play_from(kind, self.position(), true);
        }
    }

    fn on_chained_decoded(&mut self, generation: u64, segment: u64, decoded: Decoded) {
        let Some(chained) = self.chained.as_mut().filter(|c| c.segment == segment) else {
            return;
        };
        match decoded {
            Decoded::Duration(duration) => chained.duration = Some(duration),
            Decoded::Downloading(store) => {
                store.set_wanted(self.playing);
                chained.store = Some(store);
            }
            Decoded::Ended => chained.ended = true,
            Decoded::Failed(err) => {
                // The current song plays out, then the next starts on its own and says what's wrong
                tracing::debug!("decoding the next song ahead failed: {err}");
                let chained = self.chained.take().expect("matched");
                self.unchainable = Some((generation, chained.next));
                if let Some(output) = &self.output {
                    output.unchain(generation, segment);
                }
            }
        }
    }

    /// Pauses when the OS took the output away
    fn watch_output(&mut self) {
        let Some(halt) = self.output.as_ref().and_then(|o| o.take_halt()) else {
            return;
        };
        if !self.playing {
            return;
        }
        self.set_playing(false);
        if let Halt::Stalled = halt {
            self.error("the audio output stopped, press play to try again".into());
        }
    }

    fn on_finished(&mut self) {
        self.promote();
        let done = match (self.now.started(), &self.output) {
            (Some(current), Some(output)) => output.finished(current.generation),
            _ => false,
        };
        if done {
            self.song_ended(true);
        }
    }

    /// On to what's next, `play`ing it or ready to
    fn song_ended(&mut self, play: bool) {
        match self.state.loop_mode {
            // Again in the source picked for it
            LoopMode::Song => {
                let kind = self.now.started().map(|c| c.kind);
                self.start_as(0.0, play, kind);
            }
            LoopMode::Queue => {
                // Only the user's songs were left, stays at the end
                if !self.advance(play) {
                    self.set_playing(false);
                }
            }
        }
    }

    /// Of the song, once it's known
    fn duration(&self) -> Option<f64> {
        match &self.now {
            Now::Started(current) => current.duration,
            Now::Waiting { duration, .. } => *duration,
            Now::Empty => None,
        }
    }

    fn position(&self) -> f64 {
        let current = match &self.now {
            Now::Started(current) => current,
            Now::Waiting { at, .. } => return *at,
            Now::Empty => return 0.0,
        };
        let played = self.output.as_ref().map_or(0.0, |o| o.played());
        (current.start + played).min(current.duration.unwrap_or(f64::MAX))
    }

    /// Seconds ready past the position: downloaded, or at least decoded
    fn buffered(&self) -> f64 {
        let decoded = self.output.as_ref().map_or(0.0, |o| o.buffered());
        let Some(current) = self.now.started() else {
            return decoded;
        };
        let downloaded = match (&current.store, current.duration) {
            _ if current.local => f64::MAX,
            (Some(store), Some(duration)) if store.len > 0 && duration > 0.0 => {
                // Bytes to seconds as if the bitrate were steady. From where
                // it's playing too, the reader lags right after a seek
                let len = store.len as f64;
                let at = (self.position() / duration * len) as u64;
                let to = store.downloaded_to().max(store.downloaded_from(at));
                duration * to as f64 / len - self.position()
            }
            _ => 0.0,
        };
        let left = current.duration.map_or(f64::MAX, |d| d - self.position());
        decoded.max(downloaded).clamp(0.0, left.max(0.0))
    }

    /// Starts downloading the songs before and after this one, once it's had
    /// a head start
    fn preload(&mut self) {
        let Some(current) = self.now.started() else {
            return;
        };
        if !*self.reach.borrow() {
            return;
        }
        let key = self.preload_key();
        if self.preloaded_for == Some(key) {
            return;
        }
        let downloaded = current.local
            || current
                .store
                .as_ref()
                .is_some_and(|s| s.downloaded_to() >= s.len);
        if !downloaded && self.started.elapsed() < PRELOAD_AFTER {
            return;
        }
        self.preloaded_for = Some(key);

        let playing = self
            .queue
            .current()
            .filter(|_| !current.local)
            .and_then(|item| item.sources.get(current.kind))
            .and_then(|url| self.base.join(url).ok());
        let mut wanted: Vec<Url> = playing.clone().into_iter().collect();
        let neighbours = [
            self.queue.peek_next(self.state.shuffle),
            self.queue.peek_prev(),
        ];
        for item in neighbours {
            // Downloaded ones need no head start
            let url = item
                .and_then(|item| {
                    let kind = self.choose(item, None)?;
                    if self.local_file(item.track_id, kind).is_some() {
                        return None;
                    }
                    item.sources.get(kind)
                })
                .and_then(|url| self.base.join(url).ok())
                .filter(|url| !self.cache.as_ref().is_some_and(|c| c.has(url)));
            if let Some(url) = url
                && !wanted.contains(&url)
            {
                wanted.push(url);
            }
        }
        self.songs.retain(|s| wanted.contains(&s.url));
        for url in wanted {
            if Some(&url) == playing.as_ref() {
                continue;
            }
            match self.songs.iter().find(|s| s.url == url) {
                // e.g. the song just left, keeps what's downloaded
                Some(song) => {
                    if let Some(store) = song.store.get() {
                        store.set_ahead(PRELOAD_AHEAD);
                    }
                }
                None => {
                    tracing::debug!("preloading {url}");
                    let store = Cell::default();
                    let task = tokio::spawn({
                        let (store, net, url) = (store.clone(), self.net.clone(), url.clone());
                        let cache = self.cache.clone();
                        async move {
                            if let Err(err) =
                                open(&store, net, url.clone(), PRELOAD_AHEAD, cache).await
                            {
                                tracing::debug!("preloading {url} failed: {err}");
                            }
                        }
                    });
                    self.songs.push(Song {
                        url,
                        store,
                        _preload: Some(Task(task)),
                        prepared: false,
                    });
                }
            }
        }
    }

    fn preload_key(&self) -> (u32, u64, bool) {
        (
            self.state.play_id,
            self.queue_changes,
            self.state.prefer_original,
        )
    }

    /// Counts what played since last time, up to `position` or where it is
    fn count_heard(&mut self, position: Option<f64>) {
        let position = position.unwrap_or_else(|| self.position());
        self.track_listening(position);
        self.observe_listens(position);
    }

    fn track_listening(&mut self, position: f64) {
        if !self.playing || self.listened.sent {
            return;
        }
        let most = self.listened.at.elapsed().as_secs_f64() + 2.0;
        self.listened.at = Instant::now();
        let delta = position - self.listened.last;
        self.listened.last = position;
        if delta > 0.0 && delta < most {
            self.listened.heard += delta;
        }
        let duration = self.now.started().and_then(|c| c.duration);
        let needed = LISTEN_SECS.min(duration.map_or(f64::MAX, |d| d / 2.0));
        if self.listened.heard >= needed
            && let Some(item) = self.queue.current()
        {
            self.listened.sent = true;
            // Said once the server has it
            self.listens.played(item.track_id);
        }
    }

    fn observe_listens(&mut self, position: f64) {
        let item = self.queue.current();
        let observed = item.map(|item| Observed {
            track_id: item.track_id,
            play_id: self.state.play_id,
            position,
            active: self.playing,
        });
        self.listens.observe(observed);
    }

    fn publish(&self) {
        let output = self.output.as_deref();
        let mut snapshot = self.state.clone();
        snapshot.position = self.position();
        snapshot.duration = self.duration();
        snapshot.buffered = self.buffered();
        snapshot.status = match &self.now {
            Now::Empty => PlayerStatus::Idle,
            _ if !self.playing => PlayerStatus::Paused,
            Now::Started(_) if !output.is_some_and(Output::buffering) => PlayerStatus::Playing,
            _ => PlayerStatus::Loading,
        };
        self.snapshots.send_if_modified(|old| {
            let changed = *old != snapshot;
            *old = snapshot;
            changed
        });
    }

    /// Tells the OS what's playing when that changes, it keeps time itself
    fn show(&mut self) {
        let snapshot = self.snapshots.borrow().clone();
        let Some(item) = self.queue.current().filter(|_| snapshot.track_id.is_some()) else {
            if self.shown.take().is_some() {
                self.media.update(None);
            }
            return;
        };
        if self.artwork.as_ref().map(|a| &a.url) != item.artwork.as_ref() {
            self.artwork = item.artwork.clone().and_then(|url| self.fetch_artwork(url));
        }
        let artwork = self.artwork.as_ref().and_then(|a| a.bytes.as_ref());
        let moving = snapshot.status == PlayerStatus::Playing;
        let playing = moving || snapshot.status == PlayerStatus::Loading;
        let same = self.shown.as_ref().is_some_and(|shown| {
            let ran = if shown.moving {
                shown.at.elapsed().as_secs_f64()
            } else {
                0.0
            };
            shown.play_id == snapshot.play_id
                && shown.playing == playing
                && shown.moving == moving
                && shown.duration == snapshot.duration
                && shown.artwork == artwork.is_some()
                // Seeked
                && (shown.position + ran - snapshot.position).abs() < 1.5
        });
        if same {
            return;
        }
        self.media.update(Some(&NowPlaying {
            item,
            artwork,
            duration: snapshot.duration,
            position: snapshot.position,
            playing,
            moving,
        }));
        self.shown = Some(Shown {
            play_id: snapshot.play_id,
            playing,
            moving,
            duration: snapshot.duration,
            artwork: artwork.is_some(),
            position: snapshot.position,
            at: Instant::now(),
        });
    }

    fn fetch_artwork(&self, url: String) -> Option<Artwork> {
        let full = self.base.join(&url).ok()?;
        let saved = self.downloads.as_ref().and_then(|d| d.cover_for_url(&url));
        let (client, tx, key) = (self.net.client(), self.artwork_tx.clone(), url.clone());
        let fetch = tokio::spawn(async move {
            let bytes = async {
                if let Some(path) = saved {
                    return tokio::fs::read(path)
                        .await
                        .map(Bytes::from)
                        .map_err(|e| e.to_string());
                }
                client
                    .get(full)
                    .send()
                    .await
                    .and_then(|res| res.error_for_status())
                    .map_err(|e| e.to_string())?
                    .bytes()
                    .await
                    .map_err(|e| e.to_string())
            };
            match bytes.await {
                Ok(bytes) => drop(tx.send((key, bytes))),
                Err(err) => tracing::debug!("artwork {key} failed: {err}"),
            }
        });
        Some(Artwork {
            url,
            bytes: None,
            _fetch: Task(fetch),
        })
    }

    fn error(&self, message: String) {
        tracing::warn!("player: {message}");
        self.events.send(PlayerEvent::Error { message }).ok();
    }
}

/// Where a song's bytes come from
enum Input {
    Stream {
        net: Arc<Net>,
        cache: Option<Arc<SongCache>>,
        store: Cell,
        url: Url,
        /// Downloads run here, not on the decoding thread
        runtime: Handle,
    },
    File(PathBuf),
}

/// A file read right on the decoding thread, tokio's hops to another for each read
struct LocalFile(std::fs::File);

impl ErrorType for LocalFile {
    type Error = sio::Error;
}

#[async_trait::async_trait]
impl sio::Read for LocalFile {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, sio::Error> {
        Ok(std::io::Read::read(&mut self.0, out)?)
    }
}

#[async_trait::async_trait]
impl sio::Seek for LocalFile {
    async fn seek(&mut self, to: sio::SeekFrom) -> Result<u64, sio::Error> {
        let to = match to {
            sio::SeekFrom::Start(n) => std::io::SeekFrom::Start(n),
            sio::SeekFrom::End(n) => std::io::SeekFrom::End(n),
            sio::SeekFrom::Current(n) => std::io::SeekFrom::Current(n),
        };
        Ok(std::io::Seek::seek(&mut self.0, to)?)
    }
}

#[async_trait::async_trait]
impl MediaSource for LocalFile {
    async fn is_seekable(&self) -> bool {
        true
    }

    async fn byte_len(&self) -> Option<u64> {
        Some(self.0.metadata().ok()?.len())
    }
}

/// Streams or reads, decodes and queues one song from `start` seconds
async fn decode(
    input: Input,
    start: f64,
    output: Arc<Output>,
    slot: Slot,
    tx: mpsc::UnboundedSender<(Slot, Decoded)>,
) {
    let what = match &input {
        Input::Stream { url, .. } => url.to_string(),
        Input::File(path) => path.display().to_string(),
    };
    if let Err(err) = decode_inner(input, start, &output, slot, &tx).await {
        let err: Failed = err;
        tracing::warn!("decoding {what} failed: {err}");
        tx.send((slot, Decoded::Failed(err))).ok();
    }
}

/// Drops encoder delay and padding, so songs meet with no gap or click. The
/// demuxer marks them on packets, except Opus pre-skip where it's only in the
/// header. Decoders get packets without the marks, so it's done here
struct Trim {
    /// Pre-skip frames left, known at the first packet. Seeking lands past it
    skip: Option<u64>,
}

impl Trim {
    fn new(seeked: bool) -> Self {
        Self {
            skip: seeked.then_some(0),
        }
    }

    /// False when nothing of the packet is left
    fn apply(&mut self, audio: &mut AudioBuffer<f32>, packet: &Packet) -> bool {
        let frames = audio.frames();
        let skip = self
            .skip
            .get_or_insert_with(|| opus_pre_skip(packet.params()));
        let skipped = (*skip).min(frames as u64);
        *skip -= skipped;
        // Either marks the same frames when both know of them
        let start = packet.trim_start.get().max(skipped) as usize;
        let end = packet.trim_end.get() as usize;
        if start + end >= frames {
            return false;
        }
        if start + end > 0 {
            audio.trim(start, end);
        }
        true
    }
}

/// Frames of decoder warm-up at the start of Opus, from its header
fn opus_pre_skip(params: &AudioCodecParameters) -> u64 {
    if params.codec != CODEC_ID_OPUS {
        return 0;
    }
    // An Ogg style OpusHead: magic, version, channels, then pre-skip little endian
    match params.extra_data.as_deref() {
        Some(
            [
                b'O',
                b'p',
                b'u',
                b's',
                b'H',
                b'e',
                b'a',
                b'd',
                _,
                _,
                lo,
                hi,
                ..,
            ],
        ) => u64::from(u16::from_le_bytes([*lo, *hi])),
        _ => 0,
    }
}

async fn decode_inner(
    input: Input,
    start: f64,
    output: &Output,
    slot: Slot,
    tx: &mpsc::UnboundedSender<(Slot, Decoded)>,
) -> Result<(), Failed> {
    // Not for one that's behind another
    quiet::hurry(!output.plenty());
    let source: Box<dyn MediaSource<Error = sio::Error> + Sync> = match input {
        Input::Stream {
            net,
            cache,
            store,
            url,
            runtime,
        } => {
            let opening = async move { open(&store, net, url, AHEAD, cache).await };
            // Stops with this task
            let mut opening = Opening(runtime.spawn(opening));
            let store = (&mut opening.0).await.map_err(|e| e.to_string())??;
            store.set_ahead(AHEAD);
            tx.send((slot, Decoded::Downloading(store.clone()))).ok();
            Box::new(store.reader())
        }
        Input::File(path) => Box::new(LocalFile(
            std::fs::File::open(&path).map_err(|e| e.to_string())?,
        )),
    };
    let mut demuxer = Demuxer::from_media_source(source)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let metadata = demuxer.metadata().await.map_err(|e| format!("{e:#}"))?;
    // 0 when the file doesn't say
    if metadata.total_micros() > 0 {
        tx.send((
            slot,
            Decoded::Duration(metadata.total_micros() as f64 / 1e6),
        ))
        .ok();
    }

    // Packets that end before this only prime the decoder
    let resume = if start > 0.0 {
        demuxer
            .seek((start * 1e6) as u64)
            .await
            .map_err(|e| format!("{e:#}"))?
    } else {
        0
    };

    let mut trim = Trim::new(start > 0.0);
    let mut decoder: Option<Decoder> = None;
    let mut resampler: Option<Resampler> = None;
    let mut frames: Vec<Frame> = Vec::new();
    let mut packets = 0u32;
    while let Some(packet) = demuxer.next_packet().await.map_err(|e| format!("{e:#}"))? {
        // Files never wait, so another song gets its turn here
        packets += 1;
        if packets.is_multiple_of(32) {
            quiet::hurry(!output.plenty());
            tokio::task::yield_now().await;
        }
        let decoder = match &mut decoder {
            Some(decoder) => decoder,
            None => decoder.insert(
                Decoder::from_audio_codec_params(packet.params()).map_err(|e| e.to_string())?,
            ),
        };
        let mut audio =
            match decoder.decode_ref(PacketRef::new(0, Timestamp::ZERO, Dur::ZERO, &packet.data)) {
                Ok(audio) => audio,
                Err(err) => {
                    tracing::debug!("skipping a packet that didn't decode: {err}");
                    continue;
                }
            };
        if packet.start_micros() + packet.duration_micros() <= resume {
            continue;
        }
        if !trim.apply(&mut audio, &packet) {
            continue;
        }

        frames.clear();
        let rate = audio.spec().rate();
        if rate == output.rate {
            let (left, right) = stereo(&audio).map_err(|e| e.to_string())?;
            frames.extend(left.iter().zip(right).map(|(&l, &r)| [l, r]));
        } else {
            if let Some(old) = resampler.as_mut().filter(|r| r.input_rate != rate) {
                old.finish(&mut frames)?;
                resampler = None;
            }
            let resampler = match &mut resampler {
                Some(resampler) => resampler,
                None => resampler.insert(Resampler::new(rate, output.rate)?),
            };
            resampler.process(&audio, &mut frames)?;
        }
        if !output.push(slot, &frames).await {
            // Skipped or seeked past us
            return Ok(());
        }
    }
    // What the resampler still holds, so the next song meets it with no gap
    if let Some(resampler) = &mut resampler {
        frames.clear();
        resampler.finish(&mut frames)?;
        if !output.push(slot, &frames).await {
            return Ok(());
        }
    }
    // The engine chains the next song, or ends the output
    tx.send((slot, Decoded::Ended)).ok();
    Ok(())
}

#[cfg(test)]
mod playing;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_opus_pre_skip() {
        let mut params = AudioCodecParameters::new();
        // OpusHead, version 1, 2 channels, pre-skip 312
        params.for_codec(CODEC_ID_OPUS).with_extra_data(
            b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0"
                .to_vec()
                .into(),
        );
        assert_eq!(opus_pre_skip(&params), 312);
        params.with_extra_data(b"short".to_vec().into());
        assert_eq!(opus_pre_skip(&params), 0);
    }

    pub(super) struct Quiet;

    impl MediaControls for Quiet {
        fn update(&mut self, _: Option<&NowPlaying>) {}
    }

    fn engine(dir: &Path) -> Engine {
        let base = Url::parse("http://127.0.0.1:9/").unwrap();
        let downloads = Downloads::open(
            dir.to_path_buf(),
            Arc::new(Net::new(reqwest::Client::new)),
            base.clone(),
            None,
        );
        Engine::new(
            Arc::new(Net::new(reqwest::Client::new)),
            base,
            Some(downloads),
            None,
            mpsc::unbounded_channel().1,
            watch::channel(PlayerSnapshot::default()).0,
            watch::channel(Arc::default()).0,
            watch::channel(QueueView::default()).0,
            broadcast::channel(4).0,
            Box::new(Quiet),
        )
    }

    fn item(track_id: i64) -> QueueItem {
        QueueItem {
            track_id,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            artwork: None,
            sources: Default::default(),
            album_id: None,
            gain: None,
        }
    }

    #[tokio::test]
    async fn picks_up_where_it_was() {
        let dir = std::env::temp_dir().join(format!("engine-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut first = engine(&dir);
        first.handle(PlayerCommand::Load {
            queue: (0..5).map(item).collect(),
            index: 2,
            position: 0.0,
            autoplay: false,
        });
        first.handle(PlayerCommand::Enqueue {
            items: vec![item(10)],
        });
        first.handle(PlayerCommand::SetVolume { volume: 0.5 });
        first.now = Now::Waiting {
            at: 42.0,
            duration: Some(180.0),
        };
        first.save();
        for _ in 0..100 {
            let place = std::fs::read(dir.join(PLACE)).unwrap_or_default();
            let saved = [SESSION, ITEMS].iter().all(|f| dir.join(f).exists());
            if saved && !place.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let second = engine(&dir);
        assert_eq!(second.state.track_id, Some(2));
        assert!(matches!(second.now, Now::Waiting { .. }) && !second.playing);
        assert_eq!(second.state.volume, 0.5);
        assert_eq!(second.position(), 42.0);
        assert_eq!(second.duration(), Some(180.0));
        assert_eq!(second.queue.view(), first.queue.view());
        std::fs::remove_dir_all(dir).ok();
    }
}

//! Owns the queue and the playing song. Commands come in, snapshots and
//! events go out, songs advance on their own

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::listens::{Listens, Observed};
use crate::{cache::SongCache, net::Net};
use bytes::Bytes;
use moq_radio::{
    decoder::Decoder,
    demuxer::{Demuxer, Packet},
    resample::{Frame, Resampler, stereo},
    symphonia::core::audio::{Audio, AudioBuffer},
    symphonia::core::{
        codecs::audio::{AudioCodecParameters, well_known::CODEC_ID_OPUS},
        io::{self as sio, FromTokio, MediaSource},
        packet::PacketRef,
        units::{Duration as Dur, Timestamp},
    },
};
use reqwest::Url;
use tokio::{
    sync::OnceCell,
    sync::{broadcast, mpsc, watch},
    task::JoinHandle,
};

use crate::{
    downloads::Downloads,
    media::{MediaControls, NowPlaying},
    output::{Halt, Output},
    queue::Queue,
    source::{AHEAD, PRELOAD_AHEAD, Store},
    types::{
        LoopMode, PlayerCommand, PlayerEvent, PlayerSnapshot, PlayerStatus, QueueItem, QueueView,
        SourceKind,
    },
};

/// Position updates while playing, the page animates between them. Paused
/// or idle, nothing wakes on a timer
const TICK: Duration = Duration::from_secs(1);
/// While loading, so playing shows as soon as the sound starts
const LOADING_TICK: Duration = Duration::from_millis(50);
/// Heard this long, or half a shorter song, counts as a play
const LISTEN_SECS: f64 = 30.0;
/// Preloading waits this long for the playing song to download first
const PRELOAD_AFTER: Duration = Duration::from_secs(5);

/// A song's downloads, opened by whichever of its preload or decoder gets there first
type Cell = Arc<OnceCell<Arc<Store>>>;

/// A downloaded or downloading song: the one playing and the ones either side
struct Song {
    url: Url,
    store: Cell,
    _preload: Option<Task>,
    /// Pressed but not played (yet)
    prepared: bool,
    /// Put in the cache
    cached: bool,
}

/// For a pressed song, enough to start
const PREPARE_AHEAD: u64 = 256 * 1024;

async fn open(store: &Cell, net: Arc<Net>, url: Url, ahead: u64) -> Result<Arc<Store>, String> {
    store
        .get_or_try_init(|| Store::open(net, url, ahead))
        .await
        .cloned()
}

/// From a song's decode task, tagged with its generation and segment
enum Decoded {
    Duration(f64),
    Downloading(Arc<Store>),
    /// All of it is queued in the output
    Ended,
    Failed(String),
}

/// A decode task's output generation and its song's segment in it
type Slot = (u64, u64);

/// The next song, decoding right behind the current one for no gap
struct Chained {
    track_id: i64,
    segment: u64,
    kind: SourceKind,
    duration: Option<f64>,
    store: Option<Arc<Store>>,
    local: bool,
    ended: bool,
    _decode: Task,
}

struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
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
    _decode: Task,
}

#[derive(Default)]
struct Listened {
    last: f64,
    heard: f64,
    sent: bool,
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
    /// Opened for the first song
    output: Option<Arc<Output>>,
    /// Being opened ahead of a play, off this thread since Bluetooth can take seconds
    opening: Option<std::sync::mpsc::Receiver<Result<Output, String>>>,
    opened: Arc<tokio::sync::Notify>,
    queue: Queue,
    /// Settings and status, the rest is filled in by `publish`
    state: PlayerSnapshot,
    current: Option<Current>,
    listened: Listened,
    listens: Listens,
    /// When the current play started
    started: Instant,
    songs: Vec<Song>,
    /// Songs in a row with nothing to play, skipped up to the queue's length
    unplayable: usize,
    /// Songs streamed in full
    cache: Option<Arc<SongCache>>,
    /// The play preloads were picked for
    preloaded_for: Option<u32>,
    media: Box<dyn MediaControls>,
    /// What the OS was last told
    shown: Option<Shown>,
    artwork: Option<Artwork>,
    artwork_tx: mpsc::UnboundedSender<(String, Bytes)>,
    artwork_rx: mpsc::UnboundedReceiver<(String, Bytes)>,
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
            net.client(),
            base.join("/api/listens").expect("a fixed path"),
            downloads.as_ref().map(|d| d.dir().join("listens.json")),
        );
        Self {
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
            opened: Arc::default(),
            queue: Queue::default(),
            state: PlayerSnapshot::default(),
            current: None,
            listened: Listened::default(),
            started: Instant::now(),
            songs: Vec::new(),
            unplayable: 0,
            preloaded_for: None,
            media,
            shown: None,
            artwork: None,
            artwork_tx,
            artwork_rx,
        }
    }

    pub async fn run(mut self) {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let output = self.output.clone();
            let ticking = self.state.status == PlayerStatus::Playing;
            let loading = ticking && output.as_deref().is_some_and(Output::buffering);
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
                _ = tick.tick(), if ticking => Wake::Tick,
                _ = tokio::time::sleep(LOADING_TICK), if loading => Wake::Tick,
            };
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
                Wake::Tick => {}
                Wake::Closed => break,
            }
            self.watch_output();
            self.cache_downloaded();
            self.track_listening();
            self.observe_listens();
            self.preload();
            self.publish();
            self.show();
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
                // A new song starts, flushing whatever was decoded ahead
                self.chained = None;
                self.queue_tx.send_replace(Arc::new(queue.clone()));
                self.queue.load(queue, index, self.state.shuffle);
                self.queue_changed();
                if self.queue.current().is_none() {
                    self.stop();
                } else {
                    self.start(position, autoplay);
                }
            }
            PlayerCommand::Play => self.set_playing(true),
            PlayerCommand::Pause => self.set_playing(false),
            PlayerCommand::Toggle => {
                let playing = matches!(
                    self.state.status,
                    PlayerStatus::Playing | PlayerStatus::Loading
                );
                self.set_playing(!playing);
            }
            PlayerCommand::Next => self.next(),
            PlayerCommand::Prev => {
                if self.queue.prev() {
                    // play_from flushes what was decoded behind the song
                    self.chained = None;
                    self.queue_changed();
                    self.start(0.0, true);
                }
            }
            PlayerCommand::Seek { seconds } => {
                if let Some(current) = &self.current {
                    let end = current.duration.unwrap_or(f64::MAX);
                    if seconds >= end - 0.25 {
                        // Formats can't seek to the very end, it's the same as finishing
                        return self.song_ended();
                    }
                    let kind = current.kind;
                    let playing = self.state.status != PlayerStatus::Paused;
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
            PlayerCommand::SetLoop { mode } => {
                self.state.loop_mode = mode;
                self.rechain();
            }
            PlayerCommand::SetShuffle { shuffle } => {
                self.state.shuffle = shuffle;
                self.queue.set_shuffle(shuffle);
                self.queue_changed();
            }
            PlayerCommand::SetLeveling { on } => {
                self.state.leveling = on;
                self.rechain();
            }
            PlayerCommand::SetPreferOriginal { prefer } => {
                self.state.prefer_original = prefer;
                self.preloaded_for = None;
                self.rechain();
            }
            PlayerCommand::SetSource { kind } => {
                if self.current.as_ref().is_some_and(|c| c.kind != kind) {
                    let playing = self.state.status != PlayerStatus::Paused;
                    self.play_from(kind, self.position(), playing);
                }
            }
            PlayerCommand::Enqueue { items } => {
                self.queue.enqueue(items);
                self.queue_changed();
            }
            PlayerCommand::MoveQueued { queued, from, to } => {
                if self.queue.move_item(queued, from, to) {
                    self.queue_changed();
                }
            }
            PlayerCommand::RemoveQueued { queued, index } => {
                if self.queue.remove(queued, index) {
                    self.queue_changed();
                }
            }
            PlayerCommand::PlayQueued { queued, index } => {
                if self.queue.play(queued, index) {
                    self.chained = None;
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

    /// Opening the audio device takes a while the first time, done before
    /// it's needed. Not started, so nothing else playing is interrupted
    fn open_output(&mut self) {
        if self.output.is_some() || self.opening.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let opened = self.opened.clone();
        tokio::task::spawn_blocking(move || {
            tx.send(Output::new()).ok();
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
            async move {
                if let Err(err) = open(&store, net, url.clone(), PREPARE_AHEAD).await {
                    tracing::debug!("preparing {url} failed: {err}");
                }
            }
        });
        self.songs.push(Song {
            url,
            store,
            _preload: Some(Task(task)),
            prepared: true,
            cached: false,
        });
    }

    /// Songs that downloaded in full go in the cache
    fn cache_downloaded(&mut self) {
        let Some(cache) = &self.cache else {
            return;
        };
        for song in &mut self.songs {
            if song.cached {
                continue;
            }
            if let Some(all) = song.store.get().and_then(|store| store.all()) {
                song.cached = true;
                cache.save(&song.url, all);
            }
        }
    }

    /// The ui shows what's next, and preloading follows it
    fn queue_changed(&mut self) {
        self.preloaded_for = None;
        self.rechain();
        self.view_tx.send_if_modified(|view| {
            let new = self.queue.view();
            let changed = *view != new;
            *view = new;
            changed
        });
    }

    /// Nothing loaded, like a fresh player
    fn stop(&mut self) {
        self.current = None;
        self.chained = None;
        if let Some(output) = &self.output {
            output.flush();
            output.set_paused(true);
        }
        self.state.index = None;
        self.state.track_id = None;
        self.state.queued = false;
        self.state.source = None;
        self.state.status = PlayerStatus::Idle;
    }

    fn next(&mut self) {
        if self.queue.next(self.state.shuffle) {
            self.chained = None;
            self.queue_changed();
            self.start(0.0, true);
        }
    }

    fn set_playing(&mut self, playing: bool) {
        if self.current.is_none() {
            // Nothing playing yet, start the queue
            if playing {
                if self.queue.current().is_some() {
                    self.start(0.0, true);
                } else {
                    self.next();
                }
            }
            return;
        }
        if let Some(current) = self.current.as_ref().filter(|c| playing && c.failed) {
            let kind = current.kind;
            return self.play_from(kind, self.position(), true);
        }
        if let Some(output) = &self.output {
            output.set_paused(!playing);
        }
        self.state.status = if playing {
            PlayerStatus::Playing
        } else {
            PlayerStatus::Paused
        };
    }

    /// A new play of the queue's current song
    fn start(&mut self, position: f64, play: bool) {
        self.start_as(position, play, None);
    }

    /// Like `start`, in the source `keep` if the song has it
    fn start_as(&mut self, position: f64, play: bool, keep: Option<SourceKind>) {
        let Some(item) = self.queue.current() else {
            return;
        };
        let kind = self.choose(item, keep);
        let title = item.title.clone();
        let url = kind
            .and_then(|kind| item.sources.get(kind))
            .and_then(|url| self.base.join(url).ok());
        self.state.index = self.queue.index();
        self.state.track_id = Some(item.track_id);
        self.state.queued = self.queue.playing_queued();
        self.state.play_id = self.state.play_id.wrapping_add(1);
        self.started = Instant::now();
        self.current = None;
        self.listened = Listened {
            last: position,
            ..Default::default()
        };
        self.trim_songs(url.as_ref());
        let Some(kind) = kind else {
            // Like a deleted song. It shows, stopped, then the next plays
            self.chained = None;
            if let Some(output) = &self.output {
                output.flush();
                output.set_paused(true);
            }
            self.state.source = None;
            self.state.status = PlayerStatus::Paused;
            self.error(format!("{title} has no files to play"));
            if play && self.unplayable < self.queue.songs() {
                self.unplayable += 1;
                self.next();
            }
            return;
        };
        self.unplayable = 0;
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

    /// `keep` if it has it, else what's downloaded, else the preferred one
    fn choose(&self, item: &QueueItem, keep: Option<SourceKind>) -> Option<SourceKind> {
        let has = |kind: &SourceKind| item.sources.get(*kind).is_some();
        keep.filter(has)
            .or_else(|| {
                let downloads = self.downloads.as_ref()?;
                downloads.kind(item.track_id).filter(has)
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
            Err(err) => return self.error(err),
        };
        // What was decoding behind the song is for an old flush
        self.chained = None;
        let generation = output.flush();
        output.set_gain(gain);
        output.set_paused(!play);
        let (input, is_local) = self.input(track_id, kind, url);
        let task = tokio::spawn(decode(
            input,
            position,
            output,
            (generation, 0),
            self.decoded_tx.clone(),
        ));
        // A seek keeps what's known of the song, so nothing flashes empty
        let same = self
            .current
            .as_ref()
            .filter(|c| c.play_id == play_id && c.kind == kind);
        let duration = same.and_then(|c| c.duration);
        let store = same.and_then(|c| c.store.clone());
        self.current = Some(Current {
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
            _decode: Task(task),
        });
        self.state.source = Some(kind);
        self.state.status = if play {
            PlayerStatus::Playing
        } else {
            PlayerStatus::Paused
        };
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
                    cached: false,
                });
                store
            }
        };
        let input = Input::Stream {
            net: self.net.clone(),
            store,
            url,
        };
        (input, false)
    }

    /// Once the current song is all decoded, starts decoding the next one
    /// right behind it, so there's no gap. Or lets the output play out, when
    /// there's no next song or it has to start on its own
    fn chain(&mut self) {
        let (Some(current), Some(output)) = (&self.current, &self.output) else {
            return;
        };
        if !current.ended || current.failed || self.chained.is_some() {
            return;
        }
        let generation = current.generation;
        let output = output.clone();
        let next = (self.state.loop_mode == LoopMode::Queue)
            .then(|| self.queue.peek_next(self.state.shuffle))
            .flatten()
            .and_then(|item| {
                let kind = self.choose(item, None)?;
                let url = self.base.join(item.sources.get(kind)?).ok()?;
                let gain = self.gain(
                    item,
                    self.queue.current(),
                    self.queue.peek_ahead(self.state.shuffle, 1),
                );
                Some((item.track_id, kind, url, gain))
            });
        let Some((track_id, kind, url, gain)) = next else {
            output.end(generation);
            return;
        };
        let Some(segment) = output.chain(generation, gain) else {
            return;
        };
        let (input, local) = self.input(track_id, kind, url);
        let task = tokio::spawn(decode(
            input,
            0.0,
            output,
            (generation, segment),
            self.decoded_tx.clone(),
        ));
        self.chained = Some(Chained {
            track_id,
            segment,
            kind,
            duration: None,
            store: None,
            local,
            ended: false,
            _decode: Task(task),
        });
    }

    /// The next song changed, drop what was decoded for the old one
    fn rechain(&mut self) {
        let Some(chained) = self.chained.take() else {
            return;
        };
        let unchained = match (&self.current, &self.output) {
            (Some(current), Some(output)) => output.unchain(current.generation, chained.segment),
            _ => false,
        };
        if unchained {
            self.chain();
        } else {
            // Started since, carry on with it
            self.chained = Some(chained);
            self.promote();
        }
    }

    /// Moves on to the chained song once the output has started playing it
    fn promote(&mut self) {
        let (Some(current), Some(output), Some(chained)) =
            (&self.current, &self.output, &self.chained)
        else {
            return;
        };
        if output.segment(current.generation) != Some(chained.segment) {
            return;
        }
        let generation = current.generation;
        let chained = self.chained.take().expect("checked");
        self.queue.next(self.state.shuffle);
        let Some(item) = self.queue.current() else {
            return;
        };
        // The queue changed in the moment it started, play what's next for real
        if item.track_id != chained.track_id {
            return self.start(0.0, true);
        }
        self.state.index = self.queue.index();
        self.state.track_id = Some(item.track_id);
        self.state.queued = self.queue.playing_queued();
        self.state.play_id = self.state.play_id.wrapping_add(1);
        self.state.source = Some(chained.kind);
        self.started = Instant::now();
        self.listened = Listened::default();
        self.current = Some(Current {
            play_id: self.state.play_id,
            kind: chained.kind,
            generation,
            start: 0.0,
            duration: chained.duration,
            store: chained.store,
            local: chained.local,
            failed: false,
            segment: chained.segment,
            ended: chained.ended,
            _decode: chained._decode,
        });
        self.queue_changed();
        self.chain();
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
            None => Output::new(),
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
        let Some(current) = self.current.as_mut().filter(|c| c.generation == generation) else {
            return;
        };
        if current.segment != segment {
            return self.on_chained_decoded(generation, segment, decoded);
        }
        match decoded {
            Decoded::Duration(duration) => current.duration = Some(duration),
            Decoded::Downloading(store) => current.store = Some(store),
            Decoded::Ended => {
                current.ended = true;
                self.chain();
            }
            Decoded::Failed(err) => {
                current.failed = true;
                self.set_playing(false);
                self.error(format!("couldn't play this song: {err}"));
            }
        }
    }

    fn on_chained_decoded(&mut self, generation: u64, segment: u64, decoded: Decoded) {
        let Some(chained) = self.chained.as_mut().filter(|c| c.segment == segment) else {
            return;
        };
        match decoded {
            Decoded::Duration(duration) => chained.duration = Some(duration),
            Decoded::Downloading(store) => chained.store = Some(store),
            Decoded::Ended => chained.ended = true,
            Decoded::Failed(err) => {
                // The current song plays out, then the next starts on its own and says what's wrong
                tracing::debug!("decoding the next song ahead failed: {err}");
                self.chained = None;
                if let Some(output) = &self.output {
                    output.unchain(generation, segment);
                    output.end(generation);
                }
            }
        }
    }

    /// Pauses when the OS took the output away
    fn watch_output(&mut self) {
        let Some(halt) = self.output.as_ref().and_then(|o| o.take_halt()) else {
            return;
        };
        if self.state.status == PlayerStatus::Paused {
            return;
        }
        self.set_playing(false);
        if let Halt::Stalled = halt {
            self.error("the audio output stopped, press play to try again".into());
        }
    }

    fn on_finished(&mut self) {
        self.promote();
        let done = match (&self.current, &self.output) {
            (Some(current), Some(output)) => output.finished(current.generation),
            _ => false,
        };
        if done {
            self.song_ended();
        }
    }

    fn song_ended(&mut self) {
        match self.state.loop_mode {
            // Again in the source picked for it
            LoopMode::Song => {
                let kind = self.current.as_ref().map(|c| c.kind);
                self.start_as(0.0, true, kind);
            }
            LoopMode::Queue => self.next(),
        }
    }

    fn position(&self) -> f64 {
        let Some(current) = &self.current else {
            return 0.0;
        };
        let played = self.output.as_ref().map_or(0.0, |o| o.played());
        (current.start + played).min(current.duration.unwrap_or(f64::MAX))
    }

    /// Seconds ready past the position: downloaded, or at least decoded
    fn buffered(&self) -> f64 {
        let decoded = self.output.as_ref().map_or(0.0, |o| o.buffered());
        let Some(current) = &self.current else {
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
        let Some(current) = &self.current else {
            return;
        };
        if self.preloaded_for == Some(self.state.play_id) {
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
        self.preloaded_for = Some(self.state.play_id);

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
                        async move {
                            if let Err(err) = open(&store, net, url.clone(), PRELOAD_AHEAD).await {
                                tracing::debug!("preloading {url} failed: {err}");
                            }
                        }
                    });
                    self.songs.push(Song {
                        url,
                        store,
                        _preload: Some(Task(task)),
                        prepared: false,
                        cached: false,
                    });
                }
            }
        }
    }

    fn track_listening(&mut self) {
        if self.state.status != PlayerStatus::Playing || self.listened.sent {
            return;
        }
        let position = self.position();
        let delta = position - self.listened.last;
        self.listened.last = position;
        if delta > 0.0 && delta < 2.0 {
            self.listened.heard += delta;
        }
        let duration = self.current.as_ref().and_then(|c| c.duration);
        let needed = LISTEN_SECS.min(duration.map_or(f64::MAX, |d| d / 2.0));
        if self.listened.heard >= needed
            && let Some(item) = self.queue.current()
        {
            self.listened.sent = true;
            self.events
                .send(PlayerEvent::Listened {
                    track_id: item.track_id,
                })
                .ok();
        }
    }

    fn observe_listens(&mut self) {
        let item = self.queue.current();
        let observed = item.map(|item| Observed {
            track_id: item.track_id,
            play_id: self.state.play_id,
            position: self.position(),
            active: matches!(
                self.state.status,
                PlayerStatus::Playing | PlayerStatus::Loading
            ),
        });
        self.listens.observe(observed);
    }

    fn publish(&self) {
        let output = self.output.as_deref();
        let mut snapshot = self.state.clone();
        snapshot.position = self.position();
        snapshot.duration = self.current.as_ref().and_then(|c| c.duration);
        snapshot.buffered = self.buffered();
        if snapshot.status == PlayerStatus::Playing && output.is_some_and(Output::buffering) {
            snapshot.status = PlayerStatus::Loading;
        }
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
        store: Cell,
        url: Url,
    },
    File(PathBuf),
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
) -> Result<(), String> {
    let source: Box<dyn MediaSource<Error = sio::Error> + Sync> = match input {
        Input::Stream { net, store, url } => {
            let store = open(&store, net, url, AHEAD).await?;
            store.set_ahead(AHEAD);
            tx.send((slot, Decoded::Downloading(store.clone()))).ok();
            Box::new(store.reader())
        }
        Input::File(path) => {
            let file = tokio::fs::File::open(&path)
                .await
                .map_err(|e| e.to_string())?;
            Box::new(FromTokio::new(file))
        }
    };
    let mut demuxer = Demuxer::from_media_source(source)
        .await
        .map_err(|e| e.to_string())?;
    let metadata = demuxer.metadata().await.map_err(|e| e.to_string())?;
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
            .map_err(|e| e.to_string())?
    } else {
        0
    };

    let mut trim = Trim::new(start > 0.0);
    let mut decoder: Option<Decoder> = None;
    let mut resampler: Option<Resampler> = None;
    let mut frames: Vec<Frame> = Vec::new();
    while let Some(packet) = demuxer.next_packet().await.map_err(|e| e.to_string())? {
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
            let resampler = match &mut resampler {
                Some(resampler) if resampler.input_rate == rate => resampler,
                slot => slot.insert(Resampler::new(rate, output.rate).map_err(|e| e.to_string())?),
            };
            resampler
                .process(&audio, &mut frames)
                .map_err(|e| e.to_string())?;
        }
        if !output.push(slot, &frames).await {
            // Skipped or seeked past us
            return Ok(());
        }
    }
    // The engine chains the next song, or ends the output
    tx.send((slot, Decoded::Ended)).ok();
    Ok(())
}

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
}


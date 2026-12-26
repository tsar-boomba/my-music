//! Plays queued stereo frames on the default device, with pause, volume and
//! a count of what's been heard for the position. The device runs only
//! while playing, and is rebuilt when the OS breaks it

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use cpal::{
    ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use moq_radio::resample::Frame;
use tokio::sync::Notify;

use crate::quiet;

/// Queued before playing, at the start and after running dry
const PREBUFFER_MS: usize = 300;
/// Most audio decoded ahead
const QUEUE_MS: usize = 30_000;
/// Decoding starts again once this little is left, so it runs in bursts and
/// sleeps in between instead of waking for every callback
const REFILL_MS: usize = 10_000;
/// With this much queued nobody's waiting for the decoder
const PLENTY_MS: usize = 3_000;
/// Asked of the device, the fewer times it asks for audio the less it wakes.
/// Only playing, so the latency doesn't matter. iOS is asked by its session
const DEVICE_FRAMES: u32 = 4096;
/// Playing with no callbacks this long means the OS stopped the device
const STALL: Duration = Duration::from_secs(3);
/// Looked at this often just after starting, then less
const WATCH: Duration = Duration::from_secs(1);
const WATCH_STEADY: Duration = Duration::from_secs(4);
/// Running this long is steady
const STEADY: Duration = Duration::from_secs(10);
/// Restarts of a stalled device before giving up until the next play
const RESTARTS: u32 = 2;
/// Errors closer together than this rebuild once
const REBUILD_GAP: Duration = Duration::from_secs(1);

/// Where the next song starts, queued right behind the last for no gap
struct Mark {
    /// Frames pushed before it, counted from the flush
    at: u64,
    segment: u64,
    gain: f32,
}

struct Queue {
    frames: VecDeque<Frame>,
    /// Bumped by `flush`, so audio from a song that was skipped is dropped
    generation: u64,
    /// Frames pushed and played since the flush
    pushed: u64,
    popped: u64,
    marks: VecDeque<Mark>,
    /// The song playing, 0 from the flush, then one more per mark crossed
    segment: u64,
    /// The last segment handed out by `chain`
    chained: u64,
    /// The segment whose decoder fills the end of the queue. None after an
    /// unchain, so a decoder that's going away can't add to the next song
    tail: Option<u64>,
    /// Silent until `prebuffer` frames are in
    buffering: bool,
    /// The decoder has queued the last of the song
    ended: bool,
    /// Played the last of the song
    finished: bool,
}

impl Queue {
    fn new(capacity: usize) -> Self {
        Self {
            frames: VecDeque::with_capacity(capacity),
            generation: 0,
            pushed: 0,
            popped: 0,
            marks: VecDeque::new(),
            segment: 0,
            chained: 0,
            tail: Some(0),
            buffering: true,
            ended: false,
            finished: false,
        }
    }

    fn chain(&mut self, gain: f32) -> Option<u64> {
        // Played out already, the next song starts on its own
        if self.finished {
            return None;
        }
        // e.g. looping the song was turned off after it was all queued
        self.ended = false;
        self.chained += 1;
        self.tail = Some(self.chained);
        self.marks.push_back(Mark {
            at: self.pushed,
            segment: self.chained,
            gain: gain.clamp(0.0, 8.0),
        });
        Some(self.chained)
    }

    fn unchain(&mut self, segment: u64) -> bool {
        let Some(at) = self
            .marks
            .back()
            .filter(|m| m.segment == segment)
            .map(|m| m.at)
        else {
            return false;
        };
        self.marks.pop_back();
        self.frames.truncate((at - self.popped) as usize);
        self.pushed = at;
        self.tail = None;
        true
    }
}

struct Shared {
    queue: Mutex<Queue>,
    prebuffer: usize,
    capacity: usize,
    /// Below this the decoder is woken
    refill: usize,
    /// The queue is down to `refill`
    space: Notify,
    /// A song finished playing
    finished: Notify,
    paused: AtomicBool,
    /// f32 bits
    volume: AtomicU32,
    /// Leveling for the song playing, f32 bits, can be over 1
    gain: AtomicU32,
    /// Since the last flush
    played: AtomicU64,
    /// Times the device asked for audio, to tell it's still running
    callbacks: AtomicU64,
    /// The headphones or speaker it played on went away
    lost: AtomicBool,
    /// The device stopped and restarting didn't help
    stalled: AtomicBool,
}

impl Shared {
    /// Sized for `rate`, paused
    fn new(rate: u32) -> Self {
        let per_ms = rate as usize / 1000;
        Self {
            queue: Mutex::new(Queue::new(QUEUE_MS * per_ms)),
            prebuffer: PREBUFFER_MS * per_ms,
            capacity: QUEUE_MS * per_ms,
            refill: REFILL_MS * per_ms,
            space: Notify::new(),
            finished: Notify::new(),
            paused: AtomicBool::new(true),
            volume: AtomicU32::new(1.0f32.to_bits()),
            gain: AtomicU32::new(1.0f32.to_bits()),
            played: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            lost: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
        }
    }

    /// Well past when more should have been decoded
    fn behind(&self) -> bool {
        let queue = self.queue.lock().unwrap();
        !queue.ended && queue.frames.len() < self.refill / 5 * 4
    }

    /// The route went away, the engine pauses as soon as it's woken
    fn lose(&self) {
        self.lost.store(true, Ordering::Relaxed);
        self.finished.notify_one();
    }

    fn pull<T: SizedSample + FromSample<f32>>(&self, out: &mut [T], channels: usize) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        if self.paused.load(Ordering::Relaxed) {
            out.fill(T::EQUILIBRIUM);
            return;
        }
        let user_volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let mut volume = user_volume * f32::from_bits(self.gain.load(Ordering::Relaxed));
        let mut played = 0;
        // Into a new song, so the count starts over
        let mut crossed = false;
        let mut finished = false;
        // Nothing left to play mid song, which shows as loading
        let mut dry = false;
        let low;
        {
            let mut queue = self.queue.lock().unwrap();
            let mut rest = out;
            while rest.len() >= channels {
                // More than one when a song had nothing in it
                while !queue.buffering
                    && let Some(mark) = queue.marks.front()
                    && mark.at == queue.popped
                {
                    self.gain.store(mark.gain.to_bits(), Ordering::Relaxed);
                    volume = user_volume * mark.gain;
                    queue.segment = mark.segment;
                    queue.marks.pop_front();
                    played = 0;
                    crossed = true;
                }
                // Up to the next song, the end of what's queued or of `out`
                let song = queue.marks.front().map_or(u64::MAX, |m| m.at) - queue.popped;
                let n = if queue.buffering {
                    0
                } else {
                    (rest.len() / channels)
                        .min(queue.frames.len())
                        .min(usize::try_from(song).unwrap_or(usize::MAX))
                };
                if n == 0 {
                    if queue.ended {
                        finished |= !queue.finished;
                        queue.finished = true;
                    } else {
                        // Ran dry mid-song, wait for more
                        dry |= !queue.buffering;
                        queue.buffering = true;
                    }
                    break;
                }
                let (now, later) = std::mem::take(&mut rest).split_at_mut(n * channels);
                rest = later;
                let (a, b) = queue.frames.as_slices();
                let first = a.len().min(n);
                let (now_a, now_b) = now.split_at_mut(first * channels);
                write(now_a, &a[..first], channels, volume);
                write(now_b, &b[..n - first], channels, volume);
                queue.frames.drain(..n);
                queue.popped += n as u64;
                played += n as u64;
            }
            rest.fill(T::EQUILIBRIUM);
            low = queue.frames.len() <= self.refill;
            // Under the lock, so a flush in between doesn't count old frames
            if crossed {
                self.played.store(played, Ordering::Relaxed);
            } else {
                self.played.fetch_add(played, Ordering::Relaxed);
            }
        }
        if low {
            self.space.notify_one();
        }
        if finished || crossed || dry {
            self.finished.notify_one();
        }
    }
}

/// Stereo frames as the device wants them
fn write<T: SizedSample + FromSample<f32>>(
    out: &mut [T],
    frames: &[Frame],
    channels: usize,
    volume: f32,
) {
    if channels == 2 {
        for (out, [left, right]) in out.chunks_exact_mut(2).zip(frames) {
            out[0] = T::from_sample(left * volume);
            out[1] = T::from_sample(right * volume);
        }
        return;
    }
    for (out, [left, right]) in out.chunks_exact_mut(channels).zip(frames) {
        match out {
            [mono] => *mono = T::from_sample((left + right) / 2.0 * volume),
            [l, r, rest @ ..] => {
                *l = T::from_sample(left * volume);
                *r = T::from_sample(right * volume);
                rest.fill(T::EQUILIBRIUM);
            }
            [] => {}
        }
    }
}

/// To the device thread
enum Control {
    Play,
    Pause,
    /// The OS says the stream is broken
    Rebuild,
    /// The default device changed, maybe from headphones to the speakers
    Route,
    /// The device went away, like headphones on Android. Rebuilt, paused
    Lost,
    Stop,
}

pub struct Output {
    shared: Arc<Shared>,
    pub rate: u32,
    control: mpsc::Sender<Control>,
}

impl Drop for Output {
    fn drop(&mut self) {
        self.control.send(Control::Stop).ok();
    }
}

impl Output {
    /// Opens the default device at its own rate, paused
    pub fn new() -> Result<Self, String> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (control, controls) = mpsc::channel();
        let errors = control.clone();
        std::thread::Builder::new()
            .name("audio-out".into())
            .spawn(move || {
                session::configure();
                match Device::open(errors) {
                    Ok(device) => {
                        ready_tx
                            .send(Ok((device.shared.clone(), device.config.sample_rate)))
                            .ok();
                        device.run(controls);
                    }
                    Err(err) => {
                        ready_tx.send(Err(err)).ok();
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let (shared, rate) = ready_rx
            .recv()
            .map_err(|_| "audio thread died".to_string())??;
        Ok(Self {
            shared,
            rate,
            control,
        })
    }

    /// No device, the test pulls what it plays
    #[cfg(test)]
    pub fn fake(rate: u32) -> (Self, FakeDevice) {
        let shared = Arc::new(Shared::new(rate));
        let output = Self {
            shared: shared.clone(),
            rate,
            control: mpsc::channel().0,
        };
        (output, FakeDevice { shared, rate })
    }

    /// Drops everything queued, for a new song or a seek. Returns the
    /// generation new audio must be pushed with
    pub fn flush(&self) -> u64 {
        let mut queue = self.shared.queue.lock().unwrap();
        queue.frames.clear();
        queue.generation += 1;
        queue.pushed = 0;
        queue.popped = 0;
        queue.marks.clear();
        queue.segment = 0;
        queue.chained = 0;
        queue.tail = Some(0);
        queue.buffering = true;
        queue.ended = false;
        queue.finished = false;
        self.shared.played.store(0, Ordering::Relaxed);
        queue.generation
    }

    /// Waits for room, then queues `frames`. False once `generation` is
    /// stale, or `segment` is no longer the one filling the queue
    pub async fn push(&self, (generation, segment): (u64, u64), frames: &[Frame]) -> bool {
        loop {
            {
                let mut queue = self.shared.queue.lock().unwrap();
                if queue.generation != generation || queue.tail != Some(segment) {
                    return false;
                }
                // Within what it was made for, growing it would be under the lock
                if queue.frames.is_empty()
                    || queue.frames.len() + frames.len() <= self.shared.capacity
                {
                    queue.frames.extend(frames);
                    queue.pushed += frames.len() as u64;
                    if queue.frames.len() >= self.shared.prebuffer {
                        queue.buffering = false;
                    }
                    return true;
                }
            }
            self.shared.space.notified().await;
        }
    }

    /// The song's last frames are queued, play them out even if it's under the prebuffer
    pub fn end(&self, generation: u64) {
        let mut queue = self.shared.queue.lock().unwrap();
        if queue.generation == generation {
            queue.ended = true;
            queue.buffering = false;
        }
    }

    /// What's pushed after this is the next song, at `gain`. Its segment,
    /// once the song before has pushed all of it
    pub fn chain(&self, generation: u64, gain: f32) -> Option<u64> {
        let mut queue = self.shared.queue.lock().unwrap();
        if queue.generation != generation {
            return None;
        }
        queue.chain(gain)
    }

    /// Drops a chained song that hasn't started, e.g. the queue changed
    pub fn unchain(&self, generation: u64, segment: u64) -> bool {
        let mut queue = self.shared.queue.lock().unwrap();
        queue.generation == generation && queue.unchain(segment)
    }

    /// The song playing, as `chain` numbered it
    pub fn segment(&self, generation: u64) -> Option<u64> {
        let queue = self.shared.queue.lock().unwrap();
        (queue.generation == generation).then_some(queue.segment)
    }

    /// Wakes when a song plays out or the next one starts
    pub async fn wait_finished(&self) {
        self.shared.finished.notified().await
    }

    /// Whether `generation`'s song has played out
    pub fn finished(&self, generation: u64) -> bool {
        let queue = self.shared.queue.lock().unwrap();
        queue.generation == generation && queue.finished
    }

    /// Playing also (re)starts the device, in case the OS stopped it
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
        if !paused {
            // From before this play, not a reason to stop it
            self.shared.stalled.store(false, Ordering::Relaxed);
            self.shared.lost.store(false, Ordering::Relaxed);
        }
        self.control
            .send(if paused {
                Control::Pause
            } else {
                Control::Play
            })
            .ok();
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// Set with a flush, so it starts with the song's first frame
    pub fn set_gain(&self, gain: f32) {
        self.shared
            .gain
            .store(gain.clamp(0.0, 8.0).to_bits(), Ordering::Relaxed);
    }

    /// Seconds heard since the last flush
    pub fn played(&self) -> f64 {
        self.shared.played.load(Ordering::Relaxed) as f64 / f64::from(self.rate)
    }

    /// Enough queued that decoding more can take its time
    pub fn plenty(&self) -> bool {
        self.shared.queue.lock().unwrap().frames.len() >= self.rate as usize / 1000 * PLENTY_MS
    }

    /// Seconds queued
    pub fn buffered(&self) -> f64 {
        self.shared.queue.lock().unwrap().frames.len() as f64 / f64::from(self.rate)
    }

    /// Waiting for audio before it can play
    pub fn buffering(&self) -> bool {
        let queue = self.shared.queue.lock().unwrap();
        queue.buffering && !queue.ended
    }

    /// Whether it went quiet since last asked: the route went away (pause,
    /// like unplugged headphones) or the device won't run (pause and say so)
    pub fn take_halt(&self) -> Option<Halt> {
        if self.shared.stalled.swap(false, Ordering::Relaxed) {
            Some(Halt::Stalled)
        } else if self.shared.lost.swap(false, Ordering::Relaxed) {
            Some(Halt::Lost)
        } else {
            None
        }
    }
}

pub enum Halt {
    Lost,
    Stalled,
}

/// The stream and what it needs to be rebuilt. Lives on its own thread since
/// streams can't move between threads everywhere
struct Device {
    shared: Arc<Shared>,
    config: StreamConfig,
    format: SampleFormat,
    stream: Option<cpal::Stream>,
    errors: mpsc::Sender<Control>,
    /// The stream is on the computer's own speakers
    speakers: bool,
}

impl Device {
    fn open(errors: mpsc::Sender<Control>) -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no audio output device")?;
        let default = device.default_output_config().map_err(|e| e.to_string())?;
        let config = StreamConfig {
            channels: default.channels(),
            sample_rate: default.sample_rate(),
            buffer_size: cpal::BufferSize::Default,
        };
        let shared = Arc::new(Shared::new(config.sample_rate));
        let mut this = Self {
            shared,
            config,
            format: default.sample_format(),
            stream: None,
            errors,
            speakers: false,
        };
        this.stream = Some(this.build()?);
        this.speakers = on_speakers();
        Ok(this)
    }

    /// A stream on the current default device, at the rate audio is decoded to
    fn build(&self) -> Result<cpal::Stream, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no audio output device")?;
        let mut config = self.config;
        if let Ok(default) = device.default_output_config() {
            config.channels = default.channels();
            if cfg!(target_os = "macos")
                && let cpal::SupportedBufferSize::Range { min, max } = *default.buffer_size()
                && min <= max
            {
                config.buffer_size = cpal::BufferSize::Fixed(DEVICE_FRAMES.clamp(min, max));
            }
        }
        self.build_with(&device, config).or_else(|err| {
            if let cpal::BufferSize::Default = config.buffer_size {
                return Err(err);
            }
            tracing::debug!("not with a big buffer: {err}");
            config.buffer_size = cpal::BufferSize::Default;
            self.build_with(&device, config)
        })
    }

    fn build_with(
        &self,
        device: &cpal::Device,
        config: StreamConfig,
    ) -> Result<cpal::Stream, String> {
        match self.format {
            SampleFormat::F32 => self.build_as::<f32>(device, config),
            SampleFormat::I16 => self.build_as::<i16>(device, config),
            SampleFormat::I32 => self.build_as::<i32>(device, config),
            SampleFormat::U16 => self.build_as::<u16>(device, config),
            format => Err(format!("unsupported output format {format}")),
        }
    }

    fn build_as<T: SizedSample + FromSample<f32>>(
        &self,
        device: &cpal::Device,
        config: StreamConfig,
    ) -> Result<cpal::Stream, String> {
        let channels = usize::from(config.channels);
        let (shared, errors) = (self.shared.clone(), self.errors.clone());
        let lost = self.shared.clone();
        device
            .build_output_stream::<T, _, _>(
                config,
                move |out: &mut [T], _| shared.pull(out, channels),
                move |err| match err.kind() {
                    ErrorKind::Xrun => tracing::debug!("output stream: {err}"),
                    // Unplugged, the default moves on to whatever's left
                    ErrorKind::DeviceNotAvailable
                        if cfg!(any(
                            target_os = "android",
                            target_os = "windows",
                            target_os = "linux"
                        )) =>
                    {
                        tracing::info!("output device went away: {err}");
                        errors.send(Control::Lost).ok();
                    }
                    ErrorKind::StreamInvalidated | ErrorKind::DeviceNotAvailable => {
                        tracing::warn!("output stream broke: {err}");
                        errors.send(Control::Rebuild).ok();
                    }
                    // iOS says this only when the route went away
                    ErrorKind::DeviceChanged if cfg!(target_os = "ios") => {
                        tracing::info!("output route went away: {err}");
                        lost.lose();
                    }
                    ErrorKind::DeviceChanged => {
                        tracing::info!("output device changed: {err}");
                        errors.send(Control::Route).ok();
                    }
                    _ => tracing::warn!("output stream error: {err}"),
                },
                None,
            )
            .map_err(|e| e.to_string())
    }

    fn rebuild(&mut self) {
        // The old one goes first, there may only be room for one
        self.stream = None;
        session::configure();
        match self.build() {
            Ok(stream) => self.stream = Some(stream),
            Err(err) => tracing::error!("couldn't reopen the audio output: {err}"),
        }
        self.speakers = on_speakers();
    }

    /// Starts the stream, rebuilding it if starting fails
    fn play(&mut self) {
        session::activate();
        if self.stream.is_none() {
            self.rebuild();
        }
        let Some(stream) = &self.stream else {
            return;
        };
        if let Err(err) = stream.play() {
            tracing::warn!("couldn't start the audio output, reopening it: {err}");
            self.rebuild();
            if let Some(stream) = &self.stream
                && let Err(err) = stream.play()
            {
                tracing::error!("couldn't start the audio output: {err}");
            }
        }
    }

    fn pause(&self) {
        if let Some(stream) = &self.stream
            && let Err(err) = stream.pause()
        {
            tracing::warn!("couldn't pause the audio output: {err}");
        }
    }

    /// Until `Stop`. Also watches that the device keeps running while playing
    fn run(mut self, controls: mpsc::Receiver<Control>) {
        let mut playing = false;
        let mut seen = self.shared.callbacks.load(Ordering::Relaxed);
        let mut alive_at = Instant::now();
        let mut told_at = Instant::now();
        let mut restarts = 0;
        let mut rebuilt_at: Option<Instant> = None;
        loop {
            // Only watched while playing, else asleep until told something
            let control = if playing {
                controls.recv_timeout(if told_at.elapsed() < STEADY {
                    WATCH
                } else {
                    WATCH_STEADY
                })
            } else {
                controls.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            if !matches!(control, Err(RecvTimeoutError::Timeout)) {
                told_at = Instant::now();
            }
            match control {
                Ok(Control::Play) => {
                    playing = true;
                    restarts = 0;
                    alive_at = Instant::now();
                    self.play();
                }
                Ok(Control::Pause) => {
                    playing = false;
                    self.pause();
                }
                Ok(Control::Rebuild) => {
                    if rebuilt_at.is_some_and(|at| at.elapsed() < REBUILD_GAP) {
                        continue;
                    }
                    rebuilt_at = Some(Instant::now());
                    let speakers = self.speakers;
                    self.rebuild();
                    alive_at = Instant::now();
                    // Windows moves to the new default this way, e.g. the
                    // speakers once headphones are unplugged
                    if playing && cfg!(target_os = "windows") && !speakers && self.speakers {
                        playing = false;
                        self.pause();
                        self.shared.lose();
                    } else if playing {
                        self.play();
                    }
                }
                Ok(Control::Route) => {
                    // Unplugged headphones leave the speakers, which shouldn't
                    // suddenly play out loud. Plugging some in plays on
                    if playing && on_speakers() {
                        playing = false;
                        self.pause();
                        self.shared.lose();
                    }
                }
                Ok(Control::Lost) => {
                    self.rebuild();
                    if playing {
                        playing = false;
                        self.pause();
                        self.shared.lose();
                    }
                }
                Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }

            if playing {
                quiet::push(self.shared.behind());
            }
            let callbacks = self.shared.callbacks.load(Ordering::Relaxed);
            if callbacks != seen {
                seen = callbacks;
                alive_at = Instant::now();
            } else if playing && alive_at.elapsed() > STALL {
                alive_at = Instant::now();
                if restarts < RESTARTS {
                    restarts += 1;
                    tracing::warn!("the audio output stopped, restarting it");
                    self.rebuild();
                    self.play();
                } else {
                    tracing::warn!("the audio output won't run, pausing");
                    playing = false;
                    self.shared.stalled.store(true, Ordering::Relaxed);
                    self.shared.finished.notify_one();
                }
            }
        }
    }
}

/// The computer's own speakers are the default output. They're what's left
/// when headphones go, cpal says nothing more than the name. Linux names
/// say nothing, so any change counts
fn on_speakers() -> bool {
    if cfg!(target_os = "linux") {
        return true;
    }
    if !cfg!(any(target_os = "macos", target_os = "windows")) {
        return false;
    }
    cpal::default_host()
        .default_output_device()
        .and_then(|d| d.description().ok())
        .is_some_and(|d| {
            let name = d.name();
            if cfg!(target_os = "windows") {
                // Like "Speakers (Realtek(R) Audio)"
                return name.starts_with("Speakers");
            }
            (name.contains("Mac") && name.ends_with("Speakers")) || name == "Built-in Output"
        })
}

/// The phone's audio session: music, so it plays in the background and with
/// the silent switch on
#[cfg(target_os = "ios")]
mod session {
    use objc2_avf_audio::{AVAudioSession, AVAudioSessionCategoryPlayback};

    pub fn configure() {
        unsafe {
            let session = AVAudioSession::sharedInstance();
            if let Some(category) = AVAudioSessionCategoryPlayback
                && let Err(err) = session.setCategory_error(category)
            {
                tracing::warn!("couldn't set the audio session category: {err:?}");
            }
            // The most iOS allows, ~4096 frames. Fewer wakeups, and only
            // playing, so the latency doesn't matter
            if let Err(err) = session.setPreferredIOBufferDuration_error(0.093) {
                tracing::warn!("couldn't set the audio buffer size: {err:?}");
            }
        }
    }

    /// Again before each play, an interruption leaves it inactive
    pub fn activate() {
        unsafe {
            if let Err(err) = AVAudioSession::sharedInstance().setActive_error(true) {
                tracing::warn!("couldn't start the audio session: {err:?}");
            }
        }
    }
}

#[cfg(not(target_os = "ios"))]
mod session {
    pub fn configure() {}
    pub fn activate() {}
}

/// Plays a fake output when the test says
#[cfg(test)]
pub struct FakeDevice {
    shared: Arc<Shared>,
    rate: u32,
}

#[cfg(test)]
impl FakeDevice {
    /// The left channel of `seconds` played, silence while paused or waiting
    pub fn play(&self, seconds: f64) -> Vec<f32> {
        let mut out = vec![0.0f32; (seconds * f64::from(self.rate)) as usize * 2];
        // In device sized pieces, so marks and refills happen as they would
        for piece in out.chunks_mut(1024) {
            self.shared.pull(piece, 2);
        }
        out.chunks(2).map(|f| f[0]).collect()
    }

    /// Has `seconds` of audio to play, or the queue ended. The test plays far
    /// faster than real time, so waits for what a real decoder would have ready
    pub fn ready(&self, seconds: f64) -> bool {
        let queue = self.shared.queue.lock().unwrap();
        let frames = (seconds * f64::from(self.rate)) as usize;
        queue.ended || (!queue.buffering && queue.frames.len() >= frames)
    }

    /// Like headphones unplugged
    pub fn lose(&self) {
        self.shared.lose();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(prebuffer: usize) -> Shared {
        Shared {
            queue: Mutex::new(Queue::new(64)),
            prebuffer,
            capacity: 64,
            refill: 32,
            space: Notify::new(),
            finished: Notify::new(),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1.0f32.to_bits()),
            gain: AtomicU32::new(1.0f32.to_bits()),
            played: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            lost: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
        }
    }

    fn push(shared: &Shared, value: f32, n: usize) {
        let mut queue = shared.queue.lock().unwrap();
        queue.frames.extend(std::iter::repeat_n([value; 2], n));
        queue.pushed += n as u64;
        queue.buffering = false;
    }

    /// Left channel of `n` frames pulled
    fn pull(shared: &Shared, n: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; n * 2];
        shared.pull(&mut out, 2);
        out.chunks(2).map(|f| f[0]).collect()
    }

    #[test]
    fn the_next_song_follows_with_its_own_gain() {
        let shared = shared(0);
        push(&shared, 1.0, 3);
        let segment = shared.queue.lock().unwrap().chain(0.5).unwrap();
        push(&shared, 1.0, 2);
        assert_eq!(pull(&shared, 2), [1.0, 1.0]);
        assert_eq!(shared.queue.lock().unwrap().segment, 0);
        // No gap, and the gain switches on the next song's first frame
        assert_eq!(pull(&shared, 3), [1.0, 0.5, 0.5]);
        let queue = shared.queue.lock().unwrap();
        assert_eq!(queue.segment, segment);
        drop(queue);
        // Counting from the new song's start
        assert_eq!(shared.played.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn unchaining_drops_only_the_next_song() {
        let shared = shared(0);
        push(&shared, 1.0, 2);
        let segment = shared.queue.lock().unwrap().chain(0.5).unwrap();
        push(&shared, 2.0, 3);
        assert_eq!(pull(&shared, 1), [1.0]);
        assert!(shared.queue.lock().unwrap().unchain(segment));
        let again = shared.queue.lock().unwrap().chain(1.0).unwrap();
        assert_ne!(again, segment);
        push(&shared, 3.0, 1);
        assert_eq!(pull(&shared, 2), [1.0, 3.0]);
        assert_eq!(shared.queue.lock().unwrap().segment, again);
    }

    #[tokio::test]
    async fn an_unchained_song_cant_add_more() {
        let output = Output {
            shared: Arc::new(shared(0)),
            rate: 48_000,
            control: mpsc::channel().0,
        };
        let generation = output.flush();
        assert!(output.push((generation, 0), &[[1.0; 2]; 2]).await);
        let segment = output.chain(generation, 1.0).unwrap();
        assert!(output.push((generation, segment), &[[2.0; 2]; 2]).await);
        // The current song finished pushing, it can't add to the next one
        assert!(!output.push((generation, 0), &[[9.0; 2]]).await);
        assert!(output.unchain(generation, segment));
        // Its decoder may still be running for a moment
        assert!(!output.push((generation, segment), &[[9.0; 2]]).await);
        let again = output.chain(generation, 1.0).unwrap();
        assert!(output.push((generation, again), &[[3.0; 2]]).await);
        assert_eq!(pull(&output.shared, 3), [1.0, 1.0, 3.0]);
    }

    /// Whether the decoder would wake now
    async fn woken(shared: &Shared) -> bool {
        tokio::select! {
            biased;
            _ = shared.space.notified() => true,
            _ = std::future::ready(()) => false,
        }
    }

    #[tokio::test]
    async fn decoding_waits_for_the_queue_to_run_low() {
        let shared = shared(0);
        push(&shared, 1.0, 64);
        pull(&shared, 16);
        assert!(!woken(&shared).await);
        pull(&shared, 16);
        assert!(woken(&shared).await);
    }

    #[test]
    fn a_played_out_song_isnt_chained() {
        let shared = shared(0);
        push(&shared, 1.0, 1);
        shared.queue.lock().unwrap().ended = true;
        pull(&shared, 2);
        assert!(shared.queue.lock().unwrap().chain(1.0).is_none());
    }
}

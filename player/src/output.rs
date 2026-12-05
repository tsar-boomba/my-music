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

/// Queued before playing, at the start and after running dry
const PREBUFFER_MS: usize = 300;
/// Most audio decoded ahead
const QUEUE_MS: usize = 3_000;
/// Playing with no callbacks this long means the OS stopped the device
const STALL: Duration = Duration::from_secs(3);
/// Restarts of a stalled device before giving up until the next play
const RESTARTS: u32 = 2;
/// Errors closer together than this rebuild once
const REBUILD_GAP: Duration = Duration::from_secs(1);

struct Queue {
    frames: VecDeque<Frame>,
    /// Bumped by `flush`, so audio from a song that was skipped is dropped
    generation: u64,
    /// Silent until `prebuffer` frames are in
    buffering: bool,
    /// The decoder has queued the last of the song
    ended: bool,
    /// Played the last of the song
    finished: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    prebuffer: usize,
    capacity: usize,
    /// The callback took frames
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
    fn pull<T: SizedSample + FromSample<f32>>(&self, out: &mut [T], channels: usize) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        if self.paused.load(Ordering::Relaxed) {
            out.fill(T::EQUILIBRIUM);
            return;
        }
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed))
            * f32::from_bits(self.gain.load(Ordering::Relaxed));
        let mut played = 0;
        let mut finished = false;
        {
            let mut queue = self.queue.lock().unwrap();
            for frame in out.chunks_exact_mut(channels) {
                let next = (!queue.buffering)
                    .then(|| queue.frames.pop_front())
                    .flatten();
                let [left, right] = match next {
                    Some(frame) => {
                        played += 1;
                        frame
                    }
                    None => {
                        if queue.ended {
                            finished |= !queue.finished;
                            queue.finished = true;
                        } else {
                            // Ran dry mid-song, wait for more
                            queue.buffering = true;
                        }
                        [0.0; 2]
                    }
                };
                match frame {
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
        self.played.fetch_add(played, Ordering::Relaxed);
        self.space.notify_one();
        if finished {
            self.finished.notify_one();
        }
    }
}

/// To the device thread
enum Control {
    Play,
    Pause,
    /// The OS says the stream is broken
    Rebuild,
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

    /// Drops everything queued, for a new song or a seek. Returns the
    /// generation new audio must be pushed with
    pub fn flush(&self) -> u64 {
        let mut queue = self.shared.queue.lock().unwrap();
        queue.frames.clear();
        queue.generation += 1;
        queue.buffering = true;
        queue.ended = false;
        queue.finished = false;
        self.shared.played.store(0, Ordering::Relaxed);
        queue.generation
    }

    /// Waits for room, then queues `frames`. False once `generation` is stale
    pub async fn push(&self, generation: u64, frames: &[Frame]) -> bool {
        loop {
            {
                let mut queue = self.shared.queue.lock().unwrap();
                if queue.generation != generation {
                    return false;
                }
                if queue.frames.len() < self.shared.capacity {
                    queue.frames.extend(frames);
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

    /// Wakes when a song plays out, check `finished` for which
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
        let per_ms = config.sample_rate as usize / 1000;
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                frames: VecDeque::with_capacity(QUEUE_MS * per_ms),
                generation: 0,
                buffering: true,
                ended: false,
                finished: false,
            }),
            prebuffer: PREBUFFER_MS * per_ms,
            capacity: QUEUE_MS * per_ms,
            space: Notify::new(),
            finished: Notify::new(),
            paused: AtomicBool::new(true),
            volume: AtomicU32::new(1.0f32.to_bits()),
            gain: AtomicU32::new(1.0f32.to_bits()),
            played: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            lost: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
        });
        let mut this = Self {
            shared,
            config,
            format: default.sample_format(),
            stream: None,
            errors,
        };
        this.stream = Some(this.build()?);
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
        }
        match self.format {
            SampleFormat::F32 => self.build_as::<f32>(&device, config),
            SampleFormat::I16 => self.build_as::<i16>(&device, config),
            SampleFormat::I32 => self.build_as::<i32>(&device, config),
            SampleFormat::U16 => self.build_as::<u16>(&device, config),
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
                    ErrorKind::StreamInvalidated | ErrorKind::DeviceNotAvailable => {
                        tracing::warn!("output stream broke: {err}");
                        errors.send(Control::Rebuild).ok();
                    }
                    // Only phones say this, and only when the route went away
                    ErrorKind::DeviceChanged if cfg!(target_os = "ios") => {
                        tracing::info!("output route went away: {err}");
                        lost.lost.store(true, Ordering::Relaxed);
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
        let mut restarts = 0;
        let mut rebuilt_at: Option<Instant> = None;
        loop {
            match controls.recv_timeout(Duration::from_secs(1)) {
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
                    self.rebuild();
                    alive_at = Instant::now();
                    if playing {
                        self.play();
                    }
                }
                Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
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
                }
            }
        }
    }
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

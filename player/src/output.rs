//! Plays queued stereo frames on the default device, with pause, volume and
//! a count of what's been heard for the position

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
};

use cpal::{
    FromSample, SampleFormat, SizedSample, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use moq_radio::resample::Frame;
use tokio::sync::Notify;

/// Queued before playing, at the start and after running dry
const PREBUFFER_MS: usize = 300;
/// Most audio decoded ahead
const QUEUE_MS: usize = 3_000;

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
    /// Since the last flush
    played: AtomicU64,
}

impl Shared {
    fn pull<T: SizedSample + FromSample<f32>>(&self, out: &mut [T], channels: usize) {
        if self.paused.load(Ordering::Relaxed) {
            out.fill(T::EQUILIBRIUM);
            return;
        }
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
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

pub struct Output {
    shared: Arc<Shared>,
    pub rate: u32,
    /// Dropping it ends the device thread
    _stop: mpsc::Sender<()>,
}

impl Output {
    /// Opens the default device at its own rate, paused
    pub fn new() -> Result<Self, String> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("audio-out".into())
            .spawn(move || match open() {
                Ok((stream, shared, rate)) => {
                    ready_tx.send(Ok((shared, rate))).ok();
                    // Until the Output is dropped
                    stop_rx.recv().ok();
                    drop(stream);
                }
                Err(err) => {
                    ready_tx.send(Err(err)).ok();
                }
            })
            .map_err(|e| e.to_string())?;
        let (shared, rate) = ready_rx
            .recv()
            .map_err(|_| "audio thread died".to_string())??;
        Ok(Self {
            shared,
            rate,
            _stop: stop_tx,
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

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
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
}

fn open() -> Result<(cpal::Stream, Arc<Shared>, u32), String> {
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
        played: AtomicU64::new(0),
    });
    let stream = match default.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, &shared),
        SampleFormat::I16 => build::<i16>(&device, config, &shared),
        SampleFormat::I32 => build::<i32>(&device, config, &shared),
        SampleFormat::U16 => build::<u16>(&device, config, &shared),
        format => return Err(format!("unsupported output format {format}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, shared, config.sample_rate))
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, String> {
    let channels = usize::from(config.channels);
    let shared = shared.clone();
    device
        .build_output_stream::<T, _, _>(
            config,
            move |out: &mut [T], _| shared.pull(out, channels),
            |err| tracing::error!("output stream error: {err}"),
            None,
        )
        .map_err(|e| e.to_string())
}

//! Spans of a song heard straight through, ended by a pause, seek or song
//! change. Sent by the player itself so they count while the app is in the
//! background. Same rules as the web's listens.ts

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{broadcast, mpsc},
    time::Instant,
};

use crate::{
    cache::replace,
    net::{Failure, Net},
    types::PlayerEvent,
};

/// Kept this often while playing, so a killed app loses little
const SEND_EVERY_SECS: f64 = 15.0;
/// A span still going is posted at most this often, each request wakes the
/// phone's radio. Ended ones go right away
const POST_EVERY: Duration = Duration::from_secs(5 * 60);
/// Most held while the server can't be reached
const MAX_PENDING: usize = 500;
const RETRY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listen {
    track_id: i64,
    started_at: i64,
    position: i64,
    heard: i64,
}

pub(crate) struct Observed {
    pub track_id: i64,
    /// Changes every time a song starts, even the same one again
    pub play_id: u32,
    pub position: f64,
    /// Playing or loading, a stall doesn't end a span
    pub active: bool,
}

struct Span {
    track_id: i64,
    play_id: u32,
    started_at: i64,
    position: i64,
    heard: f64,
    last: f64,
    /// When `last` was
    at: Instant,
    sent: f64,
}

pub(crate) struct Listens {
    span: Option<Span>,
    /// With whether the span ended
    tx: mpsc::UnboundedSender<(Listen, bool)>,
    /// What's playing now, for users who share it
    now: mpsc::UnboundedSender<NowPlaying>,
    /// Songs played, for the recent list
    plays: mpsc::UnboundedSender<i64>,
}

/// Said as a song starts, pauses or seeks
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct NowPlaying {
    track_id: Option<i64>,
    position: f64,
    playing: bool,
    /// This player's, so the user's others playing at once aren't mistaken for it
    device: &'static str,
    kind: &'static str,
}

/// Picked once a run
fn device() -> &'static str {
    static DEVICE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DEVICE.get_or_init(|| {
        use std::hash::{BuildHasher, RandomState};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!(
            "{:016x}",
            RandomState::new().hash_one((nanos, std::process::id()))
        )
    })
}

/// What this is: "Phone", "Laptop", "Desktop", else "Computer"
fn kind() -> &'static str {
    static KIND: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    KIND.get_or_init(|| {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return "Phone";
        }
        // Laptops have a battery
        let battery = if cfg!(target_os = "macos") {
            std::process::Command::new("/usr/bin/pmset")
                .args(["-g", "batt"])
                .output()
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).contains("InternalBattery"))
        } else if cfg!(target_os = "linux") {
            std::fs::read_dir("/sys/class/power_supply")
                .ok()
                .map(|entries| {
                    entries
                        .flatten()
                        .any(|e| e.file_name().to_string_lossy().starts_with("BAT"))
                })
        } else {
            None
        };
        match battery {
            Some(true) => "Laptop",
            Some(false) => "Desktop",
            None => "Computer",
        }
    })
}

/// Users who don't share are asked again after this
const NOT_SHARING: Duration = Duration::from_secs(60 * 60);

impl Listens {
    /// Sends to `url` from a task on the current runtime. Ones not sent yet
    /// are kept in `file`, so they survive the app closing while offline
    /// `events` hears of each play once the server has it
    pub fn new(
        net: Arc<Net>,
        url: Url,
        file: Option<PathBuf>,
        events: broadcast::Sender<PlayerEvent>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (now, now_rx) = mpsc::unbounded_channel();
        let (plays, plays_rx) = mpsc::unbounded_channel();
        if let Ok(now_url) = url.join("now-playing") {
            tokio::spawn(tell(net.clone(), now_url, now_rx));
        }
        if let Ok(plays_url) = url.join("plays") {
            let plays_file = file.as_ref().map(|f| f.with_file_name("plays.json"));
            tokio::spawn(record_plays(
                net.clone(),
                plays_url,
                plays_file,
                plays_rx,
                events,
            ));
        }
        tokio::spawn(send(net, url, file, rx));
        Self {
            span: None,
            tx,
            now,
            plays,
        }
    }

    /// Heard long enough to count as a play
    pub fn played(&self, track_id: i64) {
        self.plays.send(track_id).ok();
    }

    /// Call on every change, with nothing when nothing's loaded
    pub fn observe(&mut self, now: Option<Observed>) {
        if let Some(span) = &mut self.span {
            let delta = now.as_ref().map_or(0.0, |n| n.position - span.last);
            if let Some(now) = &now
                && now.active
                && now.play_id == span.play_id
                // No more than there was time for, else it's a seek
                && (0.0..span.at.elapsed().as_secs_f64() + 2.0).contains(&delta)
            {
                span.heard += delta;
                span.last = now.position;
                span.at = Instant::now();
                if span.heard - span.sent >= SEND_EVERY_SECS {
                    hold(&self.tx, span, false);
                }
                return;
            }
            if let Some(mut span) = self.span.take() {
                hold(&self.tx, &mut span, true);
            }
            // Paused or stopped, unless another starts below
            if !now.as_ref().is_some_and(|n| n.active) {
                self.now
                    .send(NowPlaying {
                        track_id: now.as_ref().map(|n| n.track_id),
                        position: now.as_ref().map_or(0.0, |n| n.position),
                        playing: false,
                        device: device(),
                        kind: kind(),
                    })
                    .ok();
            }
        }
        if let Some(now) = now.filter(|n| n.active) {
            self.now
                .send(NowPlaying {
                    track_id: Some(now.track_id),
                    position: now.position,
                    playing: true,
                    device: device(),
                    kind: kind(),
                })
                .ok();
            self.span = Some(Span {
                track_id: now.track_id,
                play_id: now.play_id,
                started_at: unix_now(),
                position: now.position as i64,
                heard: 0.0,
                last: now.position,
                at: Instant::now(),
                sent: 0.0,
            });
        }
    }
}

fn hold(tx: &mpsc::UnboundedSender<(Listen, bool)>, span: &mut Span, ended: bool) {
    let heard = span.heard as i64;
    span.sent = span.heard;
    if heard >= 1 {
        let listen = Listen {
            track_id: span.track_id,
            started_at: span.started_at,
            position: span.position,
            heard,
        };
        tx.send((listen, ended)).ok();
    }
}

/// Holds a listen, posting it right away once its span ended
fn add(
    pending: &mut BTreeMap<(i64, i64), Listen>,
    due: &mut Option<Instant>,
    (listen, ended): (Listen, bool),
) {
    pending.insert((listen.started_at, listen.track_id), listen);
    let at = Instant::now() + if ended { Duration::ZERO } else { POST_EVERY };
    *due = Some(due.map_or(at, |due| due.min(at)));
}

/// Tells the server the latest of what's playing. A burst, like seeking
/// around, is one request
async fn tell(net: Arc<Net>, url: Url, mut rx: mpsc::UnboundedReceiver<NowPlaying>) {
    let mut quiet_until: Option<Instant> = None;
    let mut last: Option<NowPlaying> = None;
    while let Some(mut now) = rx.recv().await {
        tokio::time::sleep(Duration::from_millis(500)).await;
        while let Ok(newer) = rx.try_recv() {
            now = newer;
        }
        if !net.reach().online()
            || quiet_until.is_some_and(|until| Instant::now() < until)
            || last.as_ref() == Some(&now)
        {
            continue;
        }
        let sent = net.client().post(url.clone()).json(&now).send().await;
        match sent.and_then(|res| res.error_for_status()) {
            Ok(res) => {
                last = Some(now);
                // Older servers answer nothing, so keep telling them
                let wanted = res.json::<bool>().await.unwrap_or(true);
                quiet_until = (!wanted).then(|| Instant::now() + NOT_SHARING);
            }
            Err(err) => tracing::debug!("now playing not sent: {err}"),
        }
    }
}

/// Posts plays in order, holding them while the server can't be reached
async fn record_plays(
    net: Arc<Net>,
    url: Url,
    file: Option<PathBuf>,
    mut rx: mpsc::UnboundedReceiver<i64>,
    events: broadcast::Sender<PlayerEvent>,
) {
    let mut pending: VecDeque<i64> = file
        .as_ref()
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let keep = |pending: &VecDeque<i64>| {
        if let Some(file) = &file
            && let Err(err) = serde_json::to_vec(pending)
                .map_err(std::io::Error::other)
                .and_then(|bytes| replace(file, &bytes))
        {
            tracing::warn!("couldn't keep plays: {err}");
        }
    };
    let mut online = net.reach().subscribe();
    loop {
        if pending.is_empty() {
            match rx.recv().await {
                Some(track_id) => pending.push_back(track_id),
                None => return,
            }
        }
        while let Ok(track_id) = rx.try_recv() {
            pending.push_back(track_id);
        }
        while pending.len() > MAX_PENDING {
            pending.pop_front();
        }
        keep(&pending);
        let Some(&track_id) = pending.front() else {
            continue;
        };
        // Offline, nothing's tried until it's back
        if !*online.borrow_and_update() {
            tokio::select! {
                played = rx.recv() => match played {
                    Some(track_id) => pending.push_back(track_id),
                    None => return,
                },
                Ok(()) = online.changed() => {}
            }
            continue;
        }
        let body = serde_json::json!({ "trackId": track_id });
        let failure = match net.client().post(url.clone()).json(&body).send().await {
            Ok(res) if res.status().is_success() => None,
            Ok(res) => {
                let status = res.status();
                // Signed out goes once the app signs in again
                let held = Failure::of_status(status) == Failure::Transient
                    || matches!(status.as_u16(), 401 | 403);
                Some((held, status.to_string()))
            }
            Err(err) => Some((true, err.to_string())),
        };
        match failure {
            None => {
                events
                    .send(PlayerEvent::Listened {
                        track_id,
                        recorded: true,
                    })
                    .ok();
                pending.pop_front();
                // Else the last one stays in the file and goes again next start
                keep(&pending);
            }
            Some((true, err)) => {
                tracing::debug!("plays not sent, {} held: {err}", pending.len());
                net.reach().check();
                tokio::time::sleep(RETRY).await;
            }
            // Like a song since deleted, it won't ever go
            Some((false, err)) => {
                tracing::debug!("play not recorded: {err}");
                pending.pop_front();
                keep(&pending);
            }
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Sends everything held as one batch, keeping it for later on failure.
/// Spans still going are only kept in `file` until a post is due
async fn send(
    net: Arc<Net>,
    url: Url,
    file: Option<PathBuf>,
    mut rx: mpsc::UnboundedReceiver<(Listen, bool)>,
) {
    // Oldest first, a span resent replaces its last copy
    let mut pending: BTreeMap<(i64, i64), Listen> = file
        .as_ref()
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice::<Vec<Listen>>(&bytes).ok())
        .into_iter()
        .flatten()
        .map(|l| ((l.started_at, l.track_id), l))
        .collect();
    // Ones from before the app closed are tried right away
    let mut due = (!pending.is_empty()).then(Instant::now);
    let mut online = net.reach().subscribe();
    loop {
        // Offline, nothing's tried until it's back
        let up = *online.borrow_and_update();
        // Nothing to post yet, wait for a listen or until something is due
        if !up || !due.is_some_and(|due| due <= Instant::now()) {
            tokio::select! {
                listen = rx.recv() => match listen {
                    Some(listen) => add(&mut pending, &mut due, listen),
                    None => return,
                },
                _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if up && due.is_some() => {}
                Ok(()) = online.changed() => continue,
            }
        }
        while let Ok(listen) = rx.try_recv() {
            add(&mut pending, &mut due, listen);
        }
        while pending.len() > MAX_PENDING {
            pending.pop_first();
        }

        if up && due.is_some_and(|due| due <= Instant::now()) {
            let batch: Vec<_> = pending.values().collect();
            match net
                .client()
                .post(url.clone())
                .json(&batch)
                .send()
                .await
                .and_then(|res| res.error_for_status())
            {
                Ok(_) => {
                    pending.clear();
                    due = None;
                }
                Err(err) => {
                    tracing::debug!("listens not sent, {} held: {err}", pending.len());
                    net.reach().check();
                    due = Some(Instant::now() + RETRY);
                }
            }
        }
        if let Some(file) = &file {
            let batch: Vec<_> = pending.values().collect();
            let written = serde_json::to_vec(&batch)
                .map_err(std::io::Error::other)
                .and_then(|bytes| replace(file, &bytes));
            if let Err(err) = written {
                tracing::warn!("couldn't keep listens: {err}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(position: f64, play_id: u32, active: bool) -> Option<Observed> {
        Some(Observed {
            track_id: 7,
            play_id,
            position,
            active,
        })
    }

    /// Plays from `from` to `to` in ticks
    fn play(listens: &mut Listens, from: f64, to: f64, play_id: u32) {
        let mut position = from;
        while position <= to {
            listens.observe(at(position, play_id, true));
            position += 0.25;
        }
    }

    /// (position, heard, ended)
    fn sent(rx: &mut mpsc::UnboundedReceiver<(Listen, bool)>) -> Vec<(i64, i64, bool)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|(l, ended)| (l.position, l.heard, ended))
            .collect()
    }

    #[test]
    fn spans_end_on_pause_seek_and_new_play() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (now, mut now_rx) = mpsc::unbounded_channel();
        let mut listens = Listens {
            span: None,
            tx,
            now,
            plays: mpsc::unbounded_channel().0,
        };

        // Resent at 15s, then ended by a pause
        play(&mut listens, 0.0, 20.0, 1);
        listens.observe(at(20.0, 1, false));
        assert_eq!(sent(&mut rx), [(0, 15, false), (0, 20, true)]);

        // A seek ends one and starts another
        play(&mut listens, 20.0, 25.0, 1);
        play(&mut listens, 100.0, 110.0, 1);
        // The same song again
        play(&mut listens, 0.0, 3.0, 2);
        listens.observe(None);
        assert_eq!(
            sent(&mut rx),
            [(20, 5, true), (100, 10, true), (0, 3, true)]
        );

        // Too short to count
        play(&mut listens, 0.0, 0.5, 3);
        listens.observe(None);
        assert_eq!(sent(&mut rx), []);

        // Now playing: each start and stop, a seek is a start at the new place
        let said: Vec<_> = std::iter::from_fn(|| now_rx.try_recv().ok())
            .map(|n| (n.track_id, n.position as i64, n.playing))
            .collect();
        assert_eq!(
            said,
            [
                (Some(7), 0, true),
                (Some(7), 20, false),
                (Some(7), 20, true),
                (Some(7), 100, true),
                (Some(7), 0, true),
                (None, 0, false),
                (Some(7), 0, true),
                (None, 0, false),
            ]
        );
    }
}

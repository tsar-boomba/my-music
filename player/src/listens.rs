//! Spans of a song heard straight through, ended by a pause, seek or song
//! change. Sent by the player itself so they count while the app is in the
//! background. Same rules as the web's listens.ts

use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use tokio::{sync::mpsc, time::Instant};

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
    sent: f64,
}

pub(crate) struct Listens {
    span: Option<Span>,
    /// With whether the span ended
    tx: mpsc::UnboundedSender<(Listen, bool)>,
}

impl Listens {
    /// Sends to `url` from a task on the current runtime. Ones not sent yet
    /// are kept in `file`, so they survive the app closing while offline
    pub fn new(client: Client, url: Url, file: Option<PathBuf>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(send(client, url, file, rx));
        Self { span: None, tx }
    }

    /// Call on every change, with nothing when nothing's loaded
    pub fn observe(&mut self, now: Option<Observed>) {
        if let Some(span) = &mut self.span {
            let delta = now.as_ref().map_or(0.0, |n| n.position - span.last);
            if let Some(now) = &now
                && now.active
                && now.play_id == span.play_id
                && (0.0..2.0).contains(&delta)
            {
                span.heard += delta;
                span.last = now.position;
                if span.heard - span.sent >= SEND_EVERY_SECS {
                    hold(&self.tx, span, false);
                }
                return;
            }
            if let Some(mut span) = self.span.take() {
                hold(&self.tx, &mut span, true);
            }
        }
        if let Some(now) = now.filter(|n| n.active) {
            self.span = Some(Span {
                track_id: now.track_id,
                play_id: now.play_id,
                started_at: unix_now(),
                position: now.position as i64,
                heard: 0.0,
                last: now.position,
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

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Sends everything held as one batch, keeping it for later on failure.
/// Spans still going are only kept in `file` until a post is due
async fn send(
    client: Client,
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
    loop {
        // Nothing to post yet, wait for a listen or until something is due
        if !due.is_some_and(|due| due <= Instant::now()) {
            tokio::select! {
                listen = rx.recv() => match listen {
                    Some(listen) => add(&mut pending, &mut due, listen),
                    None => return,
                },
                _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {}
            }
        }
        while let Ok(listen) = rx.try_recv() {
            add(&mut pending, &mut due, listen);
        }
        while pending.len() > MAX_PENDING {
            pending.pop_first();
        }

        if due.is_some_and(|due| due <= Instant::now()) {
            let batch: Vec<_> = pending.values().collect();
            match client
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
                    due = Some(Instant::now() + RETRY);
                }
            }
        }
        if let Some(file) = &file {
            let batch: Vec<_> = pending.values().collect();
            let written = serde_json::to_vec(&batch)
                .map_err(std::io::Error::other)
                .and_then(|bytes| std::fs::write(file, bytes));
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
        let mut listens = Listens { span: None, tx };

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
    }
}

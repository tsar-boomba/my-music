//! The engine playing real songs from a test server into a fake output

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use reqwest::Url;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{broadcast, mpsc, watch},
};

use super::{Engine, tests::Quiet};
use crate::{
    downloads::Downloads,
    net::{Net, Reach},
    output::{FakeDevice, Output},
    types::*,
};

const RATE: u32 = 48_000;
/// Both fixtures are this long, flat at their level
const SONG: f64 = 4.0;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name),
    )
    .unwrap()
}

#[derive(Clone)]
enum Answer {
    Song(Arc<Vec<u8>>),
    Status(u16),
}

/// Songs by path, changed as the test goes, and what was asked for
#[derive(Clone, Default)]
struct Server {
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    asked: Arc<Mutex<Vec<String>>>,
    base: Option<Url>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = Self {
            base: Some(base),
            ..Default::default()
        };
        let this = server.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(this.clone().answer(socket));
            }
        });
        server
    }

    async fn answer(self, mut socket: tokio::net::TcpStream) {
        let mut buf = vec![0; 8192];
        let n = socket.read(&mut buf).await.unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]).into_owned();
        let Some(line) = request.lines().next() else {
            return;
        };
        let path = line.split(' ').nth(1).unwrap_or("/").to_string();
        let body = request.split("\r\n\r\n").nth(1).unwrap_or("");
        self.asked
            .lock()
            .unwrap()
            .push(format!("{path} {body}").trim().to_string());
        let answer = self.answers.lock().unwrap().get(&path).cloned();
        let head = match answer {
            Some(Answer::Song(song)) => {
                let lower = request.to_ascii_lowercase();
                let (from, to) = lower
                    .lines()
                    .find_map(|l| l.strip_prefix("range: bytes="))
                    .and_then(|r| r.split_once('-'))
                    .map(|(from, to)| (from.parse().unwrap(), to.parse().ok()))
                    .unwrap_or((0, None));
                let to = to.unwrap_or(song.len() - 1).min(song.len() - 1);
                let part = &song[from..=to];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\ncontent-length: {}\r\ncontent-range: bytes {from}-{to}/{}\r\nconnection: close\r\n\r\n",
                    part.len(),
                    song.len()
                );
                socket.write_all(head.as_bytes()).await.ok();
                socket.write_all(part).await.ok();
                return;
            }
            Some(Answer::Status(status)) => format!("HTTP/1.1 {status} Nope"),
            // Listens and the like
            None => "HTTP/1.1 200 OK".to_string(),
        };
        let head = format!("{head}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        socket.write_all(head.as_bytes()).await.ok();
    }

    fn set(&self, path: &str, answer: Answer) {
        self.answers
            .lock()
            .unwrap()
            .insert(path.to_string(), answer);
    }

    fn song(&self, path: &str, fixture_name: &str) {
        self.set(path, Answer::Song(Arc::new(fixture(fixture_name))));
    }

    /// Times `path` was asked for, with or without a body
    fn asked(&self, path: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|a| a.split(' ').next() == Some(path))
            .count()
    }

    fn asked_with(&self, what: &str) -> bool {
        self.asked.lock().unwrap().iter().any(|a| a == what)
    }
}

/// A song at `/songs/{id}` on the test server
fn item(id: i64) -> QueueItem {
    QueueItem {
        track_id: id,
        title: format!("song {id}"),
        artist: String::new(),
        album: String::new(),
        artwork: None,
        sources: Sources {
            original: Some(format!("/songs/{id}")),
            opus: None,
        },
        album_id: None,
        gain: None,
    }
}

struct Player {
    commands: mpsc::UnboundedSender<PlayerCommand>,
    snapshots: watch::Receiver<PlayerSnapshot>,
    events: broadcast::Receiver<PlayerEvent>,
    device: Arc<FakeDevice>,
    server: Server,
    dir: PathBuf,
    reach: Arc<Reach>,
    visible: watch::Sender<bool>,
}

impl Player {
    async fn start(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("engine-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        Self::start_in(Server::start().await, dir)
    }

    /// Picks up what was saved in `dir`, as when the app opens again
    fn start_in(server: Server, dir: PathBuf) -> Self {
        let base = server.base.clone().unwrap();
        let downloads = Downloads::open(
            dir.clone(),
            Arc::new(Net::new(reqwest::Client::new)),
            base.clone(),
            None,
        );
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let (snapshots_tx, snapshots) = watch::channel(PlayerSnapshot::default());
        let (events_tx, events) = broadcast::channel(64);
        let reach = Arc::new(Reach::default());
        let mut engine = Engine::new(
            Arc::new(Net::new(reqwest::Client::new).sharing(reach.clone())),
            base,
            Some(downloads),
            None,
            commands_rx,
            snapshots_tx,
            watch::channel(Arc::default()).0,
            watch::channel(QueueView::default()).0,
            events_tx,
            Box::new(Quiet),
        );
        let (output, device) = Output::fake(RATE);
        let output = Mutex::new(Some(output));
        engine.open = Arc::new(move || {
            output
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| "opened twice".to_string())
        });
        let (visible, visible_rx) = watch::channel(true);
        engine.visible = visible_rx;
        tokio::spawn(engine.run());
        Self {
            commands,
            snapshots,
            events,
            device: Arc::new(device),
            server,
            dir,
            reach,
            visible,
        }
    }

    fn send(&self, command: PlayerCommand) {
        self.commands.send(command).unwrap();
    }

    fn load(&self, ids: &[i64], autoplay: bool) {
        self.send(PlayerCommand::Load {
            queue: ids.iter().copied().map(item).collect(),
            index: 0,
            position: 0.0,
            autoplay,
        });
    }

    fn now(&self) -> PlayerSnapshot {
        self.snapshots.borrow().clone()
    }

    /// Until `ready` says so, failing after a few seconds
    async fn wait(
        &mut self,
        what: &str,
        ready: impl Fn(&PlayerSnapshot) -> bool,
    ) -> PlayerSnapshot {
        let waited = tokio::time::timeout(
            Duration::from_secs(8),
            self.snapshots.wait_for(|s| ready(s)),
        )
        .await;
        let got = waited.ok().and_then(|s| s.ok()).map(|s| s.clone());
        got.unwrap_or_else(|| panic!("waited for {what}, have {:?}", self.now()))
    }

    async fn playing(&mut self, track_id: i64) -> PlayerSnapshot {
        self.wait(&format!("song {track_id} playing"), |s| {
            s.track_id == Some(track_id) && s.status == PlayerStatus::Playing
        })
        .await
    }

    /// The device plays `seconds`, waiting for audio when it runs dry like
    /// the app would. Its left channel
    async fn play(&self, seconds: f64) -> Vec<f32> {
        self.play_at(seconds, Duration::from_millis(1)).await
    }

    /// As fast as it'd really play, for what counts time heard
    async fn play_in_time(&self, seconds: f64) -> Vec<f32> {
        self.play_at(seconds, Duration::from_millis(50)).await
    }

    /// `between` each 50 ms piece
    async fn play_at(&self, seconds: f64, between: Duration) -> Vec<f32> {
        let mut heard = Vec::new();
        let piece = 0.05;
        for _ in 0..(seconds / piece).round() as usize {
            for _ in 0..400 {
                if self.device.ready(piece) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            heard.extend(self.device.play(piece));
            // The engine and decoder catch up, as between device callbacks
            tokio::time::sleep(between).await;
        }
        heard
    }

    /// Errors told so far
    fn errors(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            if let PlayerEvent::Error { message } = event {
                errors.push(message);
            }
        }
        errors
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// Runs of the same level, as (level, seconds). Silence or a fixture's level,
/// whichever is nearest, they wobble a little at their ends
fn levels(heard: &[f32]) -> Vec<(f32, f64)> {
    let mut runs: Vec<(f32, usize)> = Vec::new();
    for &sample in heard {
        let level = [0.0f32, 0.25, 0.5]
            .into_iter()
            .min_by(|a, b| (sample - a).abs().total_cmp(&(sample - b).abs()))
            .unwrap();
        match runs.last_mut() {
            Some((last, n)) if *last == level => *n += 1,
            _ => runs.push((level, 1)),
        }
    }
    runs.into_iter()
        .map(|(level, n)| (level, n as f64 / f64::from(RATE)))
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.06
}

#[tokio::test(flavor = "multi_thread")]
async fn plays_one_song_into_the_next_with_no_gap() {
    // And round to the first, the queue repeats
    let mut player = Player::start("gapless").await;
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level50.flac");
    player.load(&[1, 2], true);
    player.playing(1).await;
    let heard = player.play(SONG * 2.0 + 0.5).await;
    let runs = levels(&heard);
    // Silence the device played before the first song came is fine
    let runs: Vec<_> = runs.into_iter().skip_while(|(l, _)| *l == 0.0).collect();
    assert_eq!(runs.len(), 3, "{runs:?}");
    assert_eq!(
        (runs[0].0, runs[1].0, runs[2].0),
        (0.25, 0.5, 0.25),
        "{runs:?}"
    );
    assert!(close(runs[0].1, SONG) && close(runs[1].1, SONG), "{runs:?}");
    player.playing(1).await;
    assert!(player.errors().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn repeats_one_song_with_no_gap() {
    let mut player = Player::start("repeat").await;
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level50.flac");
    player.send(PlayerCommand::SetLoop {
        mode: LoopMode::Song,
    });
    player.load(&[1, 2], true);
    player.playing(1).await;
    let heard = player.play(SONG * 2.5).await;
    let runs: Vec<_> = levels(&heard)
        .into_iter()
        .skip_while(|(l, _)| *l == 0.0)
        .collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].0, 0.25);
    let now = player.now();
    assert_eq!((now.track_id, now.status), (Some(1), PlayerStatus::Playing));
    assert!(now.play_id > 1, "each time round is a play");
}

#[tokio::test(flavor = "multi_thread")]
async fn prev_starts_the_song_over_once_into_it() {
    let mut player = Player::start("prev").await;
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level50.flac");
    player.load(&[1, 2], true);
    player.playing(1).await;
    player.send(PlayerCommand::Next);
    player.playing(2).await;
    player.play(3.5).await;
    player.send(PlayerCommand::Prev);
    let over = player
        .wait("song 2 again", |s| {
            s.position < 1.0 && s.status == PlayerStatus::Playing
        })
        .await;
    assert_eq!(over.track_id, Some(2));
    player.play(0.5).await;
    player.send(PlayerCommand::Prev);
    player.playing(1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn skips_a_deleted_song() {
    let mut player = Player::start("deleted").await;
    player.server.set("/songs/1", Answer::Status(404));
    player.server.song("/songs/2", "level50.flac");
    player.load(&[1, 2], true);
    player.playing(2).await;
    assert_eq!(player.server.asked("/songs/1"), 1, "not tried again");
    let errors = player.errors();
    assert!(
        errors.iter().any(|e| e.contains("isn't on the server")),
        "{errors:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_out_a_server_restart() {
    let mut player = Player::start("restart").await;
    player.server.set("/songs/1", Answer::Status(503));
    player.load(&[1], true);
    player
        .wait("trying", |s| s.status == PlayerStatus::Loading)
        .await;
    for _ in 0..400 {
        if player.server.asked("/songs/1") > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    player.server.song("/songs/1", "level25.flac");
    player.playing(1).await;
    assert!(player.server.asked("/songs/1") >= 2);
    assert!(player.errors().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_while_the_server_is_down_says_nothing() {
    let mut player = Player::start("outage").await;
    player.server.set("/songs/1", Answer::Status(503));
    player.load(&[1], true);
    for _ in 0..200 {
        if player.server.asked("/songs/1") > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    player.send(PlayerCommand::Pause);
    player
        .wait("paused", |s| s.status == PlayerStatus::Paused)
        .await;
    let asked = player.server.asked("/songs/1");
    // Longer than tests give up after
    tokio::time::sleep(crate::net::RETRY_FOR + Duration::from_millis(500)).await;
    assert_eq!(
        player.server.asked("/songs/1"),
        asked,
        "not tried while paused"
    );
    assert!(player.errors().is_empty());
    assert_eq!(player.now().status, PlayerStatus::Paused);
    // Back up, play goes on
    player.server.song("/songs/1", "level25.flac");
    player.send(PlayerCommand::Play);
    player.playing(1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn records_a_play_halfway_through() {
    let mut player = Player::start("plays").await;
    player.server.song("/songs/1", "level25.flac");
    player.load(&[1], true);
    player.playing(1).await;
    player.play_in_time(SONG / 2.0 + 0.5).await;
    for _ in 0..200 {
        // Sent, and not kept to send again next start
        let kept = std::fs::read_to_string(player.dir.join("plays.json")).unwrap_or_default();
        if player.server.asked_with(r#"/api/plays {"trackId":1}"#) && kept == "[]" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "no play recorded, or still kept: {:?}",
        player.server.asked.lock().unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_where_it_was_left() {
    let mut player = Player::start("reopen").await;
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level50.flac");
    player.load(&[1, 2], true);
    player.playing(1).await;
    player.send(PlayerCommand::Next);
    player.playing(2).await;
    player.play(1.5).await;
    player.send(PlayerCommand::Pause);
    player
        .wait("paused", |s| s.status == PlayerStatus::Paused)
        .await;
    // Saved as it goes, a moment for the file
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (server, dir) = (player.server.clone(), player.dir.clone());
    let mut again = Player::start_in(server, dir);
    let restored = again
        .wait("song 2 restored", |s| s.track_id == Some(2))
        .await;
    assert_eq!(restored.status, PlayerStatus::Paused);
    assert!(close(restored.position, 1.5), "{restored:?}");
    again.send(PlayerCommand::Play);
    let resumed = again.playing(2).await;
    assert!(resumed.position >= 1.4, "{resumed:?}");
    drop(player);
}

#[tokio::test(flavor = "multi_thread")]
async fn unplugging_pauses() {
    let mut player = Player::start("unplug").await;
    player.server.song("/songs/1", "level25.flac");
    player.load(&[1], true);
    player.playing(1).await;
    player.play(1.0).await;
    player.device.lose();
    let paused = player
        .wait("paused", |s| s.status == PlayerStatus::Paused)
        .await;
    assert!(close(paused.position, 1.0), "{paused:?}");
    assert!(player.errors().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restored_song_seeks_before_it_starts() {
    let mut player = Player::start("restored-seek").await;
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level50.flac");
    player.load(&[1, 2], false);
    player
        .wait("song 1 loaded", |s| s.track_id == Some(1))
        .await;
    let (server, dir) = (player.server.clone(), player.dir.clone());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut again = Player::start_in(server, dir);
    again.wait("restored", |s| s.track_id == Some(1)).await;
    again.send(PlayerCommand::Seek { seconds: 3.5 });
    let seeked = again.wait("seeked", |s| s.position == 3.5).await;
    assert_eq!(seeked.status, PlayerStatus::Paused);
    // Past the start, previous goes back to it rather than the song before
    again.send(PlayerCommand::Prev);
    again.wait("back to the start", |s| s.position == 0.0).await;
    again.send(PlayerCommand::Toggle);
    let started = again.playing(1).await;
    assert!(started.position < 0.5, "{started:?}");
    again.send(PlayerCommand::Toggle);
    again
        .wait("paused", |s| s.status == PlayerStatus::Paused)
        .await;
    drop(player);
}

/// Long enough for a whole song to be decoded and the next chained behind it
async fn decoded_ahead() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_song_goes_next_with_no_gap() {
    let mut player = Player::start("queued-next").await;
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level25.flac");
    player.server.song("/songs/3", "level50.flac");
    player.load(&[1, 2], true);
    player.playing(1).await;
    decoded_ahead().await;
    player.send(PlayerCommand::Enqueue {
        items: vec![item(3)],
    });
    let heard = player.play(SONG + 1.0).await;
    let runs: Vec<_> = levels(&heard)
        .into_iter()
        .skip_while(|(l, _)| *l == 0.0)
        .collect();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!((runs[0].0, runs[1].0), (0.25, 0.5), "{runs:?}");
    assert!(close(runs[0].1, SONG), "{runs:?}");
    player.playing(3).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repeat_turned_on_late_still_repeats() {
    let mut player = Player::start("repeat-late").await;
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level50.flac");
    player.load(&[1, 2], true);
    player.playing(1).await;
    decoded_ahead().await;
    player.send(PlayerCommand::SetLoop {
        mode: LoopMode::Song,
    });
    let heard = player.play(SONG * 2.0).await;
    let runs: Vec<_> = levels(&heard)
        .into_iter()
        .skip_while(|(l, _)| *l == 0.0)
        .collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].0, 0.25);
    assert_eq!(player.now().track_id, Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_plays_only_whats_downloaded() {
    let dir = std::env::temp_dir().join(format!("engine-offline-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(dir.join("tracks")).unwrap();
    std::fs::write(dir.join("tracks/2-original"), fixture("level50.flac")).unwrap();
    std::fs::write(
        dir.join("index.json"),
        r#"{"pins":[],"originals":false,"tracks":{"2":{"kind":"original","asset_id":1,"bytes":1}},"covers":{}}"#,
    )
    .unwrap();
    let mut player = Player::start_in(Server::start().await, dir);
    player.reach.set(false);
    player.load(&[1, 2, 3], true);
    player.playing(2).await;
    assert_eq!(player.server.asked("/songs/1"), 0);
    assert_eq!(player.server.asked("/songs/3"), 0);
    assert!(player.errors().is_empty());
}

/// Seconds of `track_id` the server was told were heard, the latest of each span
fn heard(server: &Server, track_id: i64) -> i64 {
    let asked = server.asked.lock().unwrap();
    let mut spans = HashMap::new();
    for body in asked.iter().filter_map(|a| a.strip_prefix("/api/listens ")) {
        for listen in serde_json::from_str::<Vec<serde_json::Value>>(body).unwrap() {
            if listen["trackId"] == track_id {
                spans.insert(
                    listen["startedAt"].as_i64(),
                    listen["heard"].as_i64().unwrap(),
                );
            }
        }
    }
    spans.values().sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn hidden_counts_all_thats_heard() {
    let mut player = Player::start("hidden").await;
    player.visible.send_replace(false);
    player.server.song("/songs/1", "level25.flac");
    player.server.song("/songs/2", "level50.flac");
    player.load(&[1, 2], true);
    player.playing(1).await;
    // Into the second, then headphones go
    player.play_in_time(SONG + 2.5).await;
    player.playing(2).await;
    player.device.lose();
    player
        .wait("paused", |s| s.status == PlayerStatus::Paused)
        .await;
    for _ in 0..200 {
        if heard(&player.server, 2) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        heard(&player.server, 1) >= 3,
        "{}",
        heard(&player.server, 1)
    );
    assert_eq!(heard(&player.server, 2), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_plays_wait_for_the_server() {
    let mut player = Player::start("held").await;
    player.server.song("/songs/1", "level25.flac");
    player.load(&[1], true);
    player.playing(1).await;
    player.reach.set(false);
    player.play_in_time(SONG / 2.0 + 0.5).await;
    player.send(PlayerCommand::Pause);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(player.server.asked("/api/plays"), 0);
    assert_eq!(player.server.asked("/api/listens"), 0);
    let kept = std::fs::read_to_string(player.dir.join("plays.json")).unwrap();
    assert_eq!(kept, "[1]");
    // Straight away once it's back
    player.reach.set(true);
    for _ in 0..100 {
        if player.server.asked("/api/plays") > 0 && player.server.asked("/api/listens") > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("still held");
}

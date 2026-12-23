//! Plays a server's library through the native player.
//! cargo run -p my-music-player --example desktop -- http://127.0.0.1:8014 admin password [start]

use my_music_player::{
    LoopMode, Player, PlayerCommand, PlayerEvent, PlayerSnapshot, QueueItem, SourceKind, Sources,
};
use reqwest::{
    Client, Url,
    header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE},
};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Library {
    tracks: Vec<Track>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Track {
    id: i64,
    title: String,
    cover_asset_id: Option<i64>,
    renditions: Vec<Rendition>,
}

#[derive(Deserialize)]
struct Rendition {
    kind: String,
}

const HELP: &str = "space/enter: play-pause  n: next  b: back  s <secs>: seek  v <0-1>: volume
m: mute  l: loop song  r: shuffle  o: original  p: opus  q: quit";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Runtime::new()?;
    // Media keys arrive on the main thread's run loop, like in an app
    #[cfg(target_os = "macos")]
    {
        std::thread::spawn(move || {
            if let Err(err) = runtime.block_on(run()) {
                eprintln!("{err}");
            }
            std::process::exit(0);
        });
        objc2_foundation::NSRunLoop::mainRunLoop().run();
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    runtime.block_on(run())
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "my_music_player=info".into()),
        )
        .init();
    let mut args = std::env::args().skip(1);
    let (Some(server), Some(username), Some(password)) = (args.next(), args.next(), args.next())
    else {
        eprintln!("usage: desktop <server> <username> <password>");
        std::process::exit(2);
    };
    let start: usize = args.next().map_or(Ok(0), |s| s.parse())?;
    let base = Url::parse(&server)?;

    // Log in, then send the auth cookie with everything
    let login = Client::new()
        .post(base.join("/api/login")?)
        .json(&serde_json::json!({ "username": username, "password": password }))
        .send()
        .await?
        .error_for_status()?;
    let cookie = login
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok()?.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let mut headers = HeaderMap::new();
    headers.insert(COOKIE, HeaderValue::from_str(&cookie)?);
    let client = Client::builder().default_headers(headers).build()?;

    let library: Library = client
        .get(base.join("/api/library")?)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let has = |track: &Track, kind: &str| track.renditions.iter().any(|r| r.kind == kind);
    let queue: Vec<QueueItem> = library
        .tracks
        .iter()
        .map(|track| QueueItem {
            track_id: track.id,
            title: track.title.clone(),
            artist: String::new(),
            album: String::new(),
            artwork: track
                .cover_asset_id
                .map(|id| format!("/api/assets/{id}?size=700")),
            sources: Sources {
                original: has(track, "original")
                    .then(|| format!("/api/tracks/{}/stream?prefer=original", track.id)),
                opus: has(track, "opus")
                    .then(|| format!("/api/tracks/{}/stream?prefer=opus", track.id)),
            },
            album_id: None,
            gain: None,
        })
        .collect();
    if queue.is_empty() {
        eprintln!("the library is empty");
        return Ok(());
    }
    println!("{} songs\n{HELP}", queue.len());

    let player = Player::spawn(
        my_music_player::net::Net::new(move || client.clone()),
        base,
        None,
        None,
        tokio::sync::watch::channel(true).1,
    );
    let titles: Vec<String> = queue.iter().map(|q| q.title.clone()).collect();
    player.send(PlayerCommand::Load {
        queue,
        index: start,
        position: 0.0,
        autoplay: true,
    });

    // Print what changes, not every position tick
    let mut snapshots = player.snapshots();
    tokio::spawn(async move {
        let mut last = PlayerSnapshot::default();
        while snapshots.changed().await.is_ok() {
            let now = snapshots.borrow_and_update().clone();
            let moved = (now.position - last.position).abs() >= 5.0;
            let changed = now.play_id != last.play_id
                || now.status != last.status
                || now.source != last.source
                || now.duration != last.duration
                || now.loop_mode != last.loop_mode
                || now.shuffle != last.shuffle
                || now.muted != last.muted
                || now.volume != last.volume;
            if changed || moved {
                let title = now.index.and_then(|i| titles.get(i)).map_or("-", |t| t);
                println!(
                    "{:?} {title} [{:?}] {:.1}/{} buffered {:.1}s vol {:.2}{} loop {:?} shuffle {}",
                    now.status,
                    now.source,
                    now.position,
                    now.duration.map_or("?".into(), |d| format!("{d:.1}")),
                    now.buffered,
                    now.volume,
                    if now.muted { " muted" } else { "" },
                    now.loop_mode,
                    now.shuffle,
                );
                last = now;
            }
        }
    });
    let mut events = player.events();
    tokio::spawn(async move {
        while let Ok(event) = events.recv().await {
            match event {
                PlayerEvent::Listened { track_id, .. } => println!("listened to {track_id}"),
                PlayerEvent::Error { message } => println!("error: {message}"),
            }
        }
    });

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let (mut muted, mut loop_song, mut shuffle) = (false, false, false);
    while let Some(line) = lines.next_line().await? {
        let mut words = line.split_whitespace();
        let command = match (words.next().unwrap_or(""), words.next()) {
            ("", _) => PlayerCommand::Toggle,
            ("n", _) => PlayerCommand::Next,
            ("b", _) => PlayerCommand::Prev,
            ("s", Some(secs)) => PlayerCommand::Seek {
                seconds: secs.parse()?,
            },
            ("v", Some(volume)) => PlayerCommand::SetVolume {
                volume: volume.parse()?,
            },
            ("m", _) => {
                muted = !muted;
                PlayerCommand::SetMuted { muted }
            }
            ("l", _) => {
                loop_song = !loop_song;
                PlayerCommand::SetLoop {
                    mode: if loop_song {
                        LoopMode::Song
                    } else {
                        LoopMode::Queue
                    },
                }
            }
            ("r", _) => {
                shuffle = !shuffle;
                PlayerCommand::SetShuffle { shuffle }
            }
            ("o", _) => PlayerCommand::SetSource {
                kind: SourceKind::Original,
            },
            ("p", _) => PlayerCommand::SetSource {
                kind: SourceKind::Opus,
            },
            ("q", _) => break,
            _ => {
                println!("{HELP}");
                continue;
            }
        };
        player.send(command);
    }
    Ok(())
}

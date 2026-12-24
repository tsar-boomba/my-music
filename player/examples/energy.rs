//! What playing costs: energy, cpu and wakeups of this process, from the
//! OS's own counters. Plays the files offline and muted, macOS only.
//! cargo run --release -p my-music-player --example energy -- <seconds> <file>...

#[cfg(target_os = "macos")]
fn main() {
    macos::main()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("only macOS says what a process used");
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{sync::Arc, time::Duration};

    use my_music_player::{
        Player, PlayerCommand, PlayerStatus, QueueItem, Sources, downloads::Downloads, net::Net,
    };
    use reqwest::{Client, Url};

    /// rusage_info_v6 from sys/resource.h, as u64s after the uuid
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Usage([u64; 60]);

    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut Usage) -> i32;
        fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
    }

    const USER: usize = 2;
    const SYSTEM: usize = 3;
    const IDLE_WAKEUPS: usize = 4;
    const INTERRUPT_WAKEUPS: usize = 5;
    const FOOTPRINT: usize = 9;
    const WRITES: usize = 29;
    const INSTRUCTIONS: usize = 31;
    const CYCLES: usize = 32;
    const PCYCLES: usize = 41;
    const ENERGY: usize = 42;
    const PENERGY: usize = 43;

    impl Usage {
        fn now() -> Self {
            let mut usage = Self([0; 60]);
            let res = unsafe { proc_pid_rusage(std::process::id() as i32, 6, &mut usage) };
            assert_eq!(res, 0, "no usage");
            usage
        }
    }

    pub fn main() {
        let mut args = std::env::args().skip(1);
        let seconds: u64 = args
            .next()
            .and_then(|s| s.parse().ok())
            .expect("energy <seconds> <file>...");
        let files: Vec<String> = args.collect();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        std::thread::spawn(move || {
            runtime.block_on(run(seconds, files));
            std::process::exit(0);
        });
        objc2_foundation::NSRunLoop::mainRunLoop().run();
    }

    async fn run(seconds: u64, files: Vec<String>) {
        let dir = std::env::temp_dir().join(format!("energy-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tracks")).unwrap();
        let mut tracks = serde_json::Map::new();
        for (id, file) in files.iter().enumerate() {
            std::fs::copy(file, dir.join(format!("tracks/{id}-original"))).unwrap();
            let saved = serde_json::json!({ "kind": "original", "asset_id": id, "bytes": 1 });
            tracks.insert(id.to_string(), saved);
        }
        let index =
            serde_json::json!({ "pins": [], "originals": true, "tracks": tracks, "covers": {} });
        std::fs::write(dir.join("index.json"), index.to_string()).unwrap();

        let base = Url::parse("http://127.0.0.1:9/").unwrap();
        let net = || Net::new(Client::new);
        let downloads = Downloads::open(dir.clone(), Arc::new(net()), base.clone(), None);
        let net = net();
        net.reach().set_network(false);
        // Like with the screen off, SHOWN=1 for a page that's looking
        let shown = std::env::var_os("SHOWN").is_some();
        let visible = tokio::sync::watch::channel(shown).1;
        let player = Player::spawn(net, base, Some(downloads), None, visible);
        player.send(PlayerCommand::SetMuted { muted: true });
        let queue = (0..files.len() as i64)
            .map(|id| QueueItem {
                track_id: id,
                title: files[id as usize].clone(),
                artist: String::new(),
                album: String::new(),
                artwork: None,
                sources: Sources {
                    original: Some(format!("/songs/{id}")),
                    opus: None,
                },
                album_id: None,
                gain: None,
            })
            .collect();
        player.send(PlayerCommand::Load {
            queue,
            index: 0,
            position: 0.0,
            autoplay: true,
        });
        let mut snapshots = player.snapshots();
        snapshots
            .wait_for(|s| s.status == PlayerStatus::Playing)
            .await
            .unwrap();
        // Past the start, which costs more than what follows
        tokio::time::sleep(Duration::from_secs(5)).await;
        let before = Usage::now();
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        let after = Usage::now();
        assert_eq!(snapshots.borrow().status, PlayerStatus::Playing);

        let mut base = [0; 2];
        unsafe { mach_timebase_info(&mut base) };
        let secs = seconds as f64;
        let per = |i: usize| (after.0[i] - before.0[i]) as f64 / secs;
        let cpu = (per(USER) + per(SYSTEM)) * f64::from(base[0]) / f64::from(base[1]) / 1e6;
        println!(
            "{:.3} mW ({:.0}% P)  cpu {cpu:.2} ms/s  {:.1} Minstr/s  {:.1} Mcycles/s ({:.0}% P)  wakeups {:.1}/s ({:.1} from idle)  writes {:.1} KB/s  {:.0} MB",
            per(ENERGY) / 1e6,
            100.0 * per(PENERGY) / per(ENERGY).max(1.0),
            per(INSTRUCTIONS) / 1e6,
            per(CYCLES) / 1e6,
            100.0 * per(PCYCLES) / per(CYCLES).max(1.0),
            per(INTERRUPT_WAKEUPS),
            per(IDLE_WAKEUPS),
            per(WRITES) / 1e3,
            after.0[FOOTPRINT] as f64 / 1e6,
        );
        std::fs::remove_dir_all(dir).ok();
    }
}

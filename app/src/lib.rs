//! The server's web app in a native window, with playback by the native
//! player so it keeps going in the background

use std::{path::PathBuf, sync::Arc, time::Duration};

use my_music_player::{
    Player, PlayerCommand, PlayerEvent, PlayerSnapshot, QueueItem, QueueView,
    cache::SongCache,
    downloads::{DownloadStatus, Downloads, Pin},
    net::Net,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, Theme, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    ipc::CapabilityBuilder,
};
use tauri_specta::Event;

#[cfg(desktop)]
mod cd;
mod local;
mod network;

/// When the app started, for how long starting takes
static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn since_start() -> Duration {
    STARTED.get().map(|s| s.elapsed()).unwrap_or_default()
}

const WINDOW: &str = "main";

/// Bumped when commands or events change, so the server's page, which
/// updates without the app, knows what this build understands.
/// 1: the player keeps its own session, the page leaves it be
/// 2: says whether the server can be reached, and serves what's kept while it can't
/// 3: lists the songs kept from streaming
/// 4: told when the device's network comes and goes
/// 6: keeps top songs
const NATIVE_API: u32 = 6;

/// What the page asks first. Builds before it have no such command, api 0
#[derive(Serialize, specta::Type)]
pub struct NativeInfo {
    api: u32,
    version: String,
    /// Can import CDs. Missing from builds before it
    cd: bool,
}

/// The player's state, whenever it changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct PlayerUpdate(PlayerSnapshot);

/// What plays next, whenever it changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct QueueUpdate(QueueView);

/// Plays to count and errors to show
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct PlayerNotice(PlayerEvent);

/// What's downloaded and how syncing is going, whenever it changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct DownloadsUpdate(DownloadStatus);

/// Whether the server can be reached, whenever that changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct ServerReachable(pub bool);

/// A newer copy of the server's pages is ready, `use_new_web` and a reload show it
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct WebUpdated;

/// Commands and events, also what the TypeScript bindings are made from
fn ipc() -> tauri_specta::Builder<tauri::Wry> {
    macro_rules! ipc {
        ([$($command:tt)*], [$($event:tt)*]) => {
            tauri_specta::Builder::<tauri::Wry>::new()
                .commands(tauri_specta::collect_commands![
                    set_server,
                    set_theme,
                    player_send,
                    player_snapshot,
                    player_queue,
                    player_queue_view,
                    native_info,
                    page_visible,
                    downloads_status,
                    downloads_pin,
                    downloads_originals,
                    downloads_top,
                    downloaded_tracks,
                    cached_songs,
                    song_cache,
                    set_song_cache,
                    offline_data,
                    go_online,
                    go_offline,
                    current_server,
                    change_server,
                    server_unreachable,
                    page_timing,
                    use_new_web,
                    server_reachable,
                    network_changed
                    $($command)*
                ])
                .events(tauri_specta::collect_events![
                    PlayerUpdate,
                    QueueUpdate,
                    PlayerNotice,
                    DownloadsUpdate,
                    WebUpdated,
                    ServerReachable
                    $($event)*
                ])
        };
    }
    // CDs only on desktop, the page asks `native_info` first
    #[cfg(desktop)]
    let builder = ipc!(
        [
            , cd::cd_drives, cd::cd_disc, cd::cd_release, cd::cd_import,
            cd::cd_import_status, cd::cd_cancel,
                cd::cd_eject
        ],
        [, cd::CdImportUpdate]
    );
    #[cfg(mobile)]
    let builder = ipc!([], []);
    builder
        // Ids and indexes are nowhere near 2^53
        .dangerously_cast_bigints_to_number()
        // Positions and volumes are never NaN, so just `number`
        .semantic_types(
            specta_typescript::semantic::Configuration::default().enable_lossless_floats(),
        )
        // Same shape both ways, so one type each
        .disable_serde_phases()
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    server: Option<Url>,
}

fn saved_path(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_config_dir().ok()?.join("server.json"))
}

fn load_saved(app: &AppHandle) -> Saved {
    saved_path(app)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// `tauri dev` uses the Vite dev server, which proxies the api to the
/// local server. Otherwise the one set up
fn server(app: &AppHandle) -> Option<Url> {
    match &app.config().build.dev_url {
        Some(dev) if tauri::is_dev() => Some(dev.clone()),
        _ => load_saved(app).server,
    }
}

fn save(app: &AppHandle, saved: &Saved) -> Result<(), String> {
    let path = saved_path(app).ok_or("no config dir")?;
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(path, serde_json::to_vec_pretty(saved).unwrap()).map_err(|e| e.to_string())
}

/// The player and downloads, sharing the app's login
struct Native {
    player: Player,
    downloads: Arc<Downloads>,
    /// Songs kept from streaming
    cache: Option<Arc<SongCache>>,
    /// The server, its login and connections
    remote: Arc<local::Remote>,
}

/// Made for the first command, once the server is known
#[derive(Default)]
struct PlayerState(tokio::sync::Mutex<Option<Native>>);

/// Whether the page shows. Pages that never say count as showing
struct PageVisible(tokio::sync::watch::Sender<bool>);

type NativeGuard<'a> = tokio::sync::MappedMutexGuard<'a, Native>;

/// The player and downloads, made on first use. In dev the page is the Vite
/// server's, which keeps the login, so `login` reads it again for a new queue
/// or downloads
async fn native<'a>(
    app: &AppHandle,
    window: &WebviewWindow,
    state: &'a PlayerState,
    login: bool,
) -> Result<NativeGuard<'a>, String> {
    let mut guard = state.0.lock().await;
    let fresh = guard.is_none();
    if fresh {
        *guard = Some(spawn_native(app)?);
    }
    let native = tokio::sync::MutexGuard::map(guard, |n| n.as_mut().expect("just made"));
    if tauri::is_dev() && (fresh || login) {
        let host = native.remote.server.host_str().unwrap_or_default();
        match cookie_header(window, host).await {
            Ok(header) => native.remote.session.replace(&header),
            Err(err) => tracing::warn!("couldn't read the login: {err}"),
        }
    }
    Ok(native)
}

/// Lets pages from `server`'s origin use the native side. Again is harmless
fn allow_remote(app: &AppHandle, server: &Url) {
    let mut origin = server.clone();
    origin.set_path("/*");
    origin.set_query(None);
    let capability = CapabilityBuilder::new("server")
        .remote(origin.to_string())
        .window(WINDOW)
        .permission("core:event:default")
        .permission("allow-set-theme")
        .permission("allow-player-send")
        .permission("allow-player-snapshot")
        .permission("allow-player-queue")
        .permission("allow-player-queue-view")
        .permission("allow-native-info")
        .permission("allow-page-visible")
        .permission("allow-downloads-status")
        .permission("allow-downloads-pin")
        .permission("allow-downloads-originals")
        .permission("allow-downloads-top")
        .permission("allow-downloaded-tracks")
        .permission("allow-cached-songs")
        .permission("allow-song-cache")
        .permission("allow-set-song-cache")
        .permission("allow-offline-data")
        .permission("allow-server-reachable")
        .permission("allow-network-changed")
        .permission("allow-go-online")
        .permission("allow-go-offline")
        .permission("allow-change-server")
        .permission("allow-server-unreachable")
        .permission("allow-page-timing")
        .permission("allow-use-new-web");
    #[cfg(desktop)]
    let capability = [
        "allow-cd-drives",
        "allow-cd-disc",
        "allow-cd-release",
        "allow-cd-import",
        "allow-cd-import-status",
        "allow-cd-cancel",
        "allow-cd-eject",
    ]
    .into_iter()
    .fold(capability, |c, p| c.permission(p));
    if let Err(err) = app.add_capability(capability) {
        tracing::warn!("couldn't allow {origin}: {err}");
    }
}

/// The web app. In dev from the Vite server, else served by the app
fn open_server(app: &AppHandle, server: &Url) -> Result<(), String> {
    if tauri::is_dev() {
        allow_remote(app, server);
        return match app.get_webview_window(WINDOW) {
            Some(window) => window.navigate(server.clone()).map_err(|e| e.to_string()),
            None => window(app, WebviewUrl::External(server.clone())),
        };
    }
    open_local(app, "/")
}

/// A page the app serves, letting it use the player
fn open_local(app: &AppHandle, path: &str) -> Result<(), String> {
    let url = local::page_url(path);
    allow_remote(app, &url);
    match app.get_webview_window(WINDOW) {
        Some(window) => window.navigate(url).map_err(|e| e.to_string()),
        None => window(app, WebviewUrl::CustomProtocol(url)),
    }
}

fn window(app: &AppHandle, url: WebviewUrl) -> Result<(), String> {
    let builder = WebviewWindowBuilder::new(app, WINDOW, url.clone());
    // Phones are full screen
    #[cfg(desktop)]
    let builder = builder
        .title("My Music")
        // Links to other sites, macOS drops them otherwise
        .on_new_window(|url, _| {
            if cfg!(target_os = "macos") && matches!(url.scheme(), "http" | "https") {
                let open = std::process::Command::new("open").arg(url.as_str()).spawn();
                open.inspect_err(|err| tracing::warn!("couldn't open {url}: {err}"))
                    .ok();
                return tauri::webview::NewWindowResponse::Deny;
            }
            tauri::webview::NewWindowResponse::Allow
        })
        .inner_size(1100.0, 800.0)
        .min_inner_size(360.0, 500.0);
    #[cfg(mobile)]
    let retry = resolve(app, &url);
    let window = builder.build().map_err(|e| e.to_string())?;
    tracing::info!("window in {:?}", since_start());
    #[cfg(mobile)]
    if let Some(url) = retry {
        retry_first_load(window, url);
    }
    #[cfg(desktop)]
    let _ = window;
    Ok(())
}

/// Where a window's url points, to load it again
#[cfg(mobile)]
fn resolve(app: &AppHandle, url: &WebviewUrl) -> Option<Url> {
    match url {
        WebviewUrl::External(url) => Some(url.clone()),
        WebviewUrl::App(path) => {
            let base = match &app.config().build.dev_url {
                Some(dev) if tauri::is_dev() => dev.clone(),
                _ => Url::parse("tauri://localhost/").ok()?,
            };
            base.join(&path.to_string_lossy()).ok()
        }
        _ => None,
    }
}

/// iOS fails the first local network load while it settles the permission,
/// leaving the page blank, so try again a few times
#[cfg(mobile)]
fn retry_first_load(window: WebviewWindow, url: Url) {
    std::thread::spawn(move || {
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            match window.url() {
                Ok(now) if now.scheme() == "about" => {
                    tracing::info!("retrying {url}");
                    window.navigate(url.clone()).ok();
                }
                _ => return,
            }
        }
    });
}

/// From the setup page. Another server gets its own player and downloads
#[tauri::command]
#[specta::specta]
async fn set_server(
    app: AppHandle,
    state: tauri::State<'_, PlayerState>,
    url: String,
) -> Result<(), String> {
    let url = url.trim();
    let with_scheme = if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    let server = Url::parse(&with_scheme).map_err(|_| format!("{url} isn't an address"))?;
    if !matches!(server.scheme(), "http" | "https") {
        return Err("use an http or https address".into());
    }
    let changed = load_saved(&app).server.as_ref() != Some(&server);
    if changed && !reachable(&server).await {
        return Err(format!("couldn't reach {server}"));
    }
    save(
        &app,
        &Saved {
            server: Some(server.clone()),
        },
    )?;
    if changed {
        // Stops what's playing, the next command starts over with this server
        if let Some(old) = state.0.lock().await.take() {
            old.downloads.stop();
        }
        local::server_changed(&app);
        // The page's library and settings are the old server's
        if let Some(window) = app.get_webview_window(WINDOW) {
            window.clear_all_browsing_data().ok();
        }
        check_web(&app, Duration::from_secs(5));
    }
    open_server(&app, &server)
}

/// Whether setup opened because the server couldn't be reached
struct Unreachable(std::sync::atomic::AtomicBool);

/// What the setup page shows
#[derive(Serialize, specta::Type)]
pub struct ServerSetup {
    /// The one set up, if any
    server: Option<String>,
    /// It couldn't be reached and nothing's downloaded to play offline
    unreachable: bool,
}

#[tauri::command]
#[specta::specta]
fn current_server(app: AppHandle, state: tauri::State<'_, Unreachable>) -> ServerSetup {
    ServerSetup {
        server: load_saved(&app).server.map(|s| s.to_string()),
        unreachable: state.0.load(std::sync::atomic::Ordering::Relaxed),
    }
}

/// Back to the setup page, to pick another server
#[tauri::command]
#[specta::specta]
fn change_server(app: AppHandle) -> Result<(), String> {
    app.state::<Unreachable>()
        .0
        .store(false, std::sync::atomic::Ordering::Relaxed);
    open_setup(&app)
}

/// "Change Server…" in the app menu, there whatever the server's page is
#[cfg(target_os = "macos")]
fn add_menu(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem};
    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(app_menu)) = menu.items()?.into_iter().next() {
        let change = MenuItem::with_id(app, "change-server", "Change Server…", true, None::<&str>)?;
        // After About
        app_menu.insert(&PredefinedMenuItem::separator(app)?, 1)?;
        app_menu.insert(&change, 2)?;
    }
    app.set_menu(menu)?;
    app.on_menu_event(|app, event| {
        if event.id() == "change-server"
            && let Err(err) = change_server(app.clone())
        {
            tracing::error!("couldn't open setup: {err}");
        }
    });
    Ok(())
}

/// A bundled page. In dev it's the Vite server, not bundled
fn local_url(app: &AppHandle, path: &str) -> Url {
    let base = match &app.config().build.dev_url {
        Some(dev) if tauri::is_dev() => dev.clone(),
        _ if cfg!(any(windows, target_os = "android")) => {
            Url::parse("http://tauri.localhost/").expect("a fixed url")
        }
        _ => Url::parse("tauri://localhost/").expect("a fixed url"),
    };
    base.join(path).expect("a fixed path")
}

fn open_setup(app: &AppHandle) -> Result<(), String> {
    let url = local_url(app, "/setup.html");
    if tauri::is_dev() {
        allow_remote(app, &url);
    }
    match app.get_webview_window(WINDOW) {
        Some(window) => window.navigate(url).map_err(|e| e.to_string()),
        None if tauri::is_dev() => window(app, WebviewUrl::External(url)),
        None => window(app, WebviewUrl::App("setup.html".into())),
    }
}

#[tauri::command]
#[specta::specta]
async fn player_send(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
    command: PlayerCommand,
) -> Result<(), String> {
    // Held across reading cookies so commands stay in order
    let load = matches!(command, PlayerCommand::Load { .. });
    let native = native(&app, &window, &state, load).await?;
    let mut command = command;
    // The page's urls are on the app's pages, the player gets them from the server
    let items = match &mut command {
        PlayerCommand::Load { queue: items, .. } | PlayerCommand::Enqueue { items } => {
            items.iter_mut().collect()
        }
        PlayerCommand::Prepare { item } => vec![item],
        _ => Vec::new(),
    };
    for item in items {
        let urls = [
            &mut item.artwork,
            &mut item.sources.original,
            &mut item.sources.opus,
        ];
        for url in urls.into_iter().flatten() {
            local::to_server(url, &native.remote.server);
        }
    }
    native.player.send(command);
    Ok(())
}

/// Also checks the server for changes to what's kept, so opening the app syncs
#[tauri::command]
#[specta::specta]
async fn downloads_status(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
) -> Result<DownloadStatus, String> {
    let native = native(&app, &window, &state, true).await?;
    native.downloads.sync();
    Ok(native.downloads.status().borrow().clone())
}

#[tauri::command]
#[specta::specta]
async fn downloads_pin(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
    pin: Pin,
    on: bool,
) -> Result<(), String> {
    let native = native(&app, &window, &state, true).await?;
    native.downloads.set_pin(pin, on);
    Ok(())
}

/// Originals instead of opus, for everything kept
#[tauri::command]
#[specta::specta]
async fn downloads_originals(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
    on: bool,
) -> Result<(), String> {
    let native = native(&app, &window, &state, true).await?;
    native.downloads.set_originals(on);
    Ok(())
}

/// Keeps the most played and newest songs too
#[tauri::command]
#[specta::specta]
async fn downloads_top(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
    on: bool,
) -> Result<(), String> {
    let native = native(&app, &window, &state, true).await?;
    native.downloads.set_top(on);
    Ok(())
}

/// Ids of the songs on the device
#[tauri::command]
#[specta::specta]
async fn downloaded_tracks(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
) -> Result<Vec<i64>, String> {
    let native = native(&app, &window, &state, false).await?;
    Ok(native.downloads.tracks())
}

/// Songs kept from streaming, as the page asks for them: the server's path and query
#[tauri::command]
#[specta::specta]
async fn cached_songs(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
) -> Result<Vec<String>, String> {
    let native = native(&app, &window, &state, false).await?;
    let Some(cache) = &native.cache else {
        return Ok(Vec::new());
    };
    let server = &native.remote.server;
    Ok(cache
        .urls()
        .into_iter()
        .filter(|url| url.origin() == server.origin())
        .map(|url| match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_string(),
        })
        .collect())
}

/// Songs kept from streaming, in bytes
#[derive(Serialize, Deserialize, specta::Type)]
struct SongCacheSize {
    #[specta(type = specta_typescript::Number)]
    used: u64,
    #[specta(type = specta_typescript::Number)]
    max: u64,
}

fn song_cache_path(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_config_dir().ok()?.join("song-cache.json"))
}

/// Set in the settings, else the default for the device
fn song_cache_max(app: &AppHandle) -> u64 {
    song_cache_path(app)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(my_music_player::cache::DEFAULT_MAX)
}

#[tauri::command]
#[specta::specta]
async fn song_cache(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
) -> Result<SongCacheSize, String> {
    let native = native(&app, &window, &state, false).await?;
    Ok(SongCacheSize {
        used: native.cache.as_ref().map_or(0, |c| c.used()),
        max: song_cache_max(&app),
    })
}

/// Songs over the new limit go right away
#[tauri::command]
#[specta::specta]
async fn set_song_cache(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
    gb: u32,
) -> Result<(), String> {
    let max = u64::from(gb) * 1_000_000_000;
    let path = song_cache_path(&app).ok_or("no config dir")?;
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(path, max.to_string()).map_err(|e| e.to_string())?;
    let native = native(&app, &window, &state, false).await?;
    if let Some(cache) = &native.cache {
        cache.set_max(max);
    }
    Ok(())
}

/// The webview's cookies for `host`, as a Cookie header. Matched here since
/// wry's cookies_for_url drops every cookie for ip hosts
pub(crate) async fn cookie_header(window: &WebviewWindow, host: &str) -> Result<String, String> {
    let cookies = webview_cookies(window).await?;
    Ok(cookies
        .iter()
        .filter(|(domain, _)| {
            let domain = domain.trim_start_matches('.');
            domain == host || host.ends_with(&format!(".{domain}"))
        })
        .map(|(_, pair)| pair.as_str())
        .collect::<Vec<_>>()
        .join("; "))
}

/// (domain, name=value). wry's own waits by running the main loop inside
/// tao's event handler, which crashes iOS when it isn't quick
#[cfg(target_vendor = "apple")]
async fn webview_cookies(window: &WebviewWindow) -> Result<Vec<(String, String)>, String> {
    use std::{cell::Cell, ptr::NonNull};

    use block2::RcBlock;
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::{NSArray, NSHTTPCookie};

    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .with_webview(move |webview| {
            // On the main thread, where the webview lives
            let webview = unsafe { &*webview.inner().cast::<AnyObject>() };
            let tx = Cell::new(Some(tx));
            let done = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
                let cookies = unsafe { cookies.as_ref() }
                    .iter()
                    .map(|c| {
                        (
                            c.domain().to_string(),
                            format!("{}={}", c.name(), c.value()),
                        )
                    })
                    .collect();
                if let Some(tx) = tx.take() {
                    tx.send(cookies).ok();
                }
            });
            // WKWebView's configuration.websiteDataStore.httpCookieStore
            unsafe {
                let config: Retained<AnyObject> = msg_send![webview, configuration];
                let data: Retained<AnyObject> = msg_send![&*config, websiteDataStore];
                let store: Retained<AnyObject> = msg_send![&*data, httpCookieStore];
                let _: () = msg_send![&*store, getAllCookies: &*done];
            }
        })
        .map_err(|e| e.to_string())?;
    tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|_| "the webview went away".to_string())
}

#[cfg(not(target_vendor = "apple"))]
async fn webview_cookies(window: &WebviewWindow) -> Result<Vec<(String, String)>, String> {
    Ok(window
        .cookies()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|c| {
            let domain = c.domain().unwrap_or_default().to_string();
            (domain, format!("{}={}", c.name(), c.value()))
        })
        .collect())
}

/// Window chrome follows the page's light or dark mode
#[tauri::command]
#[specta::specta]
fn set_theme(window: WebviewWindow, dark: bool) -> Result<(), String> {
    window
        .set_theme(Some(if dark { Theme::Dark } else { Theme::Light }))
        .map_err(|e| e.to_string())
}

/// Hidden, e.g. the screen is off, player updates wait until it shows
#[tauri::command]
#[specta::specta]
fn page_visible(app: AppHandle, state: tauri::State<'_, PageVisible>, visible: bool) {
    if !state.0.send_replace(visible) && visible {
        check_web(&app, Duration::from_secs(2));
    }
}

/// Each time it shows, the server may have newer pages, and may be back
fn check_web(app: &AppHandle, wait: Duration) {
    if let Some(remote) = local::remote(app)
        && !remote.reach.online()
    {
        remote.reach.check();
    }
    if !tauri::is_dev() && server(app).is_some() {
        tauri::async_runtime::spawn(local::update_web(app.clone(), wait));
    }
}

/// The device's network as the page sees it, for where the OS isn't asked.
/// Gone is offline for sure, back is checked right away
#[tauri::command]
#[specta::specta]
fn network_changed(app: AppHandle, up: bool) {
    if cfg!(not(target_vendor = "apple"))
        && let Some(remote) = local::remote(&app)
    {
        remote.reach.set_network(up);
    }
}

/// Whether the server can be reached now, `ServerReachable` says when it changes
#[tauri::command]
#[specta::specta]
fn server_reachable(app: AppHandle) -> bool {
    local::remote(&app).is_none_or(|r| r.reach.online())
}

/// The page reloads after, into the newest copy of the server's pages
#[tauri::command]
#[specta::specta]
fn use_new_web(app: AppHandle) {
    local::use_newest_web(&app);
}

#[tauri::command]
#[specta::specta]
fn native_info(app: AppHandle) -> NativeInfo {
    NativeInfo {
        api: NATIVE_API,
        version: app.package_info().version.to_string(),
        cd: cfg!(desktop),
    }
}

/// The songs loaded, which another page (offline or online) may have chosen
#[tauri::command]
#[specta::specta]
async fn player_queue(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
) -> Result<Vec<QueueItem>, String> {
    Ok(match native(&app, &window, &state, false).await {
        Ok(native) => native.player.queue().to_vec(),
        Err(_) => Vec::new(),
    })
}

#[tauri::command]
#[specta::specta]
async fn player_queue_view(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
) -> Result<QueueView, String> {
    Ok(match native(&app, &window, &state, false).await {
        Ok(native) => native.player.queue_view().borrow().clone(),
        Err(_) => QueueView::default(),
    })
}

#[tauri::command]
#[specta::specta]
/// Starts the player, so what it saved from the last run shows
async fn player_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
) -> Result<PlayerSnapshot, String> {
    Ok(match native(&app, &window, &state, false).await {
        Ok(native) => native.player.snapshots().borrow().clone(),
        Err(_) => PlayerSnapshot::default(),
    })
}

/// One per server, each has its own ids
pub(crate) fn downloads_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    if tauri::is_dev() {
        return Ok(data.join("downloads-dev"));
    }
    let Some(server) = load_saved(app).server else {
        return Ok(data.join("downloads"));
    };
    let dir = data.join(format!("downloads-{}", local::server_key(&server)));
    // From before each server had its own, they're the server set up then
    let old = data.join("downloads");
    if !dir.exists() && old.exists() {
        std::fs::rename(&old, &dir).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

/// Something's downloaded, so there's something to show offline
fn can_go_offline(app: &AppHandle) -> bool {
    downloads_dir(app).is_ok_and(|dir| dir.join("library.json").exists())
}

/// The bundled web app, which runs from what's downloaded
fn offline_url(app: &AppHandle) -> Url {
    local_url(app, "/?offline")
}

fn open_offline(app: &AppHandle) -> Result<(), String> {
    if !tauri::is_dev() {
        return open_local(app, "/?offline");
    }
    // In dev it's the Vite server, not bundled
    let url = offline_url(app);
    allow_remote(app, &url);
    match app.get_webview_window(WINDOW) {
        Some(window) => window.navigate(url).map_err(|e| e.to_string()),
        None => window(app, WebviewUrl::External(url)),
    }
}

/// Answers at all within a few seconds, even with a 401
async fn reachable(server: &Url) -> bool {
    let Ok(url) = server.join("/api/check-auth") else {
        return false;
    };
    let client = Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .expect("a plain client");
    client.get(url).send().await.is_ok()
}

/// The page couldn't reach the server as it started: the offline one if
/// something's downloaded, else setup to pick another
#[tauri::command]
#[specta::specta]
fn server_unreachable(app: AppHandle) -> Result<(), String> {
    if can_go_offline(&app) {
        tracing::info!("server unreachable, opening offline");
        return open_offline(&app);
    }
    tracing::info!("server unreachable, nothing downloaded, opening setup");
    app.state::<Unreachable>()
        .0
        .store(true, std::sync::atomic::Ordering::Relaxed);
    open_setup(&app)
}

/// How long the page took to get somewhere, to the log
#[tauri::command]
#[specta::specta]
fn page_timing(what: String, ms: f64) {
    tracing::info!("page {what} at {ms:.0}ms, app at {:?}", since_start());
}

/// What's saved for offline: library, playlists or user, as JSON
#[tauri::command]
#[specta::specta]
async fn offline_data(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, PlayerState>,
    name: String,
) -> Result<Option<String>, String> {
    let native = native(&app, &window, &state, false).await?;
    let data = match name.as_str() {
        "library" => native.downloads.library(),
        "playlists" => native.downloads.playlists(),
        "user" => native.downloads.user(),
        _ => return Err(format!("nothing saved called {name}")),
    };
    Ok(data.map(|data| data.to_string()))
}

/// Back to the server's page, which works offline too
#[tauri::command]
#[specta::specta]
async fn go_online(app: AppHandle) -> Result<(), String> {
    open_server(&app, &server(&app).ok_or("no server set")?)
}

/// To the bundled page, playing what's downloaded
#[tauri::command]
#[specta::specta]
fn go_offline(app: AppHandle) -> Result<(), String> {
    if !can_go_offline(&app) {
        return Err("nothing's downloaded yet".into());
    }
    open_offline(&app)
}

/// Saved covers for the offline page, at offline://localhost/cover/{asset id}
fn serve_offline(app: &AppHandle, path: &str) -> tauri::http::Response<Vec<u8>> {
    path.strip_prefix("/cover/")
        .and_then(|id| id.parse::<i64>().ok())
        .and_then(|id| saved_cover(app, id))
        .unwrap_or_else(|| {
            tauri::http::Response::builder()
                .status(404)
                .body(Vec::new())
                .expect("a plain response")
        })
}

/// A cover kept with the downloads
pub(crate) fn saved_cover(
    app: &AppHandle,
    asset_id: i64,
) -> Option<tauri::http::Response<Vec<u8>>> {
    let bytes = std::fs::read(
        downloads_dir(app)
            .ok()?
            .join("covers")
            .join(asset_id.to_string()),
    )
    .ok()?;
    let mime = match bytes.get(..4) {
        Some([0x89, b'P', b'N', b'G']) => "image/png",
        Some([b'R', b'I', b'F', b'F']) => "image/webp",
        _ => "image/jpeg",
    };
    tauri::http::Response::builder()
        .header("content-type", mime)
        .header("cache-control", "max-age=31536000, immutable")
        .body(bytes)
        .ok()
}

fn spawn_native(app: &AppHandle) -> Result<Native, String> {
    let remote = local::remote(app).ok_or("no server set")?;
    let server = remote.server.clone();
    let make_client = local::Remote::client_maker(&server, &remote.session);
    let dir = downloads_dir(app)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(target_os = "ios")]
    exclude_from_backup(&dir);
    // Urls hold the server, so each server's songs are apart
    let cache = app
        .path()
        .app_cache_dir()
        .ok()
        .map(|dir| Arc::new(SongCache::new(dir.join("songs"), song_cache_max(app))));
    // Its own connections, sharing whether the server answers
    let downloads = Downloads::open(
        dir,
        Arc::new(Net::new(make_client.clone()).sharing(remote.reach.clone())),
        server.clone(),
        cache.clone(),
    );
    let player = Player::spawn(
        Net::new(make_client).sharing(remote.reach.clone()),
        server.clone(),
        Some(downloads.clone()),
        cache.clone(),
        app.state::<PageVisible>().0.subscribe(),
    );

    // Forward what the player does to the page. Only the latest once it
    // shows again, a hidden page would be woken for nothing
    let (app_snapshots, app_events) = (app.clone(), app.clone());
    let mut snapshots = player.snapshots();
    let mut visible = app.state::<PageVisible>().0.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            // On showing it's sent again, what was sent while it slept may never
            // have arrived
            tokio::select! {
                changed = snapshots.changed() => if changed.is_err() { return },
                changed = visible.changed() => if changed.is_err() { return },
            }
            let snapshot = snapshots.borrow_and_update().clone();
            if *visible.borrow_and_update() {
                PlayerUpdate(snapshot).emit(&app_snapshots).ok();
            }
        }
    });
    // Likewise what's next, the page asks for it when it shows
    let (app_views, mut views) = (app.clone(), player.queue_view());
    let mut visible = app.state::<PageVisible>().0.subscribe();
    tauri::async_runtime::spawn(async move {
        while views.changed().await.is_ok() {
            if visible.wait_for(|v| *v).await.is_err() {
                return;
            }
            let view = views.borrow_and_update().clone();
            QueueUpdate(view).emit(&app_views).ok();
        }
    });
    let mut events = player.events();
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    PlayerNotice(event).emit(&app_events).ok();
                }
                // Missed some in a burst, the rest still matter
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    // Many changes a second while downloading, the page needs a few
    let app_downloads = app.clone();
    let mut status = downloads.status();
    let mut visible = app.state::<PageVisible>().0.subscribe();
    tauri::async_runtime::spawn(async move {
        while status.changed().await.is_ok() && visible.wait_for(|v| *v).await.is_ok() {
            let now = status.borrow_and_update().clone();
            DownloadsUpdate(now).emit(&app_downloads).ok();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    Ok(Native {
        player,
        downloads,
        cache,
        remote,
    })
}

/// Songs can be downloaded again, so they needn't fill the phone's backup
#[cfg(target_os = "ios")]
fn exclude_from_backup(dir: &std::path::Path) {
    use objc2_foundation::{NSNumber, NSString, NSURL, NSURLIsExcludedFromBackupKey};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    let yes = NSNumber::numberWithBool(true);
    if let Err(err) =
        unsafe { url.setResourceValue_forKey_error(Some(&yes), NSURLIsExcludedFromBackupKey) }
    {
        tracing::warn!("couldn't keep downloads out of backups: {err:?}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    STARTED.get_or_init(std::time::Instant::now);
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "my_music_app=info,my_music_player=info,warn".into()),
        )
        .init();
    let ipc = ipc();
    tauri::Builder::default()
        .manage(PlayerState::default())
        .manage(PageVisible(tokio::sync::watch::channel(true).0))
        .manage(Unreachable(Default::default()))
        .manage(local::Local::default())
        .register_asynchronous_uri_scheme_protocol(local::SCHEME, |ctx, request, responder| {
            local::handle(ctx.app_handle().clone(), request, move |res| {
                responder.respond(res)
            });
        })
        .register_asynchronous_uri_scheme_protocol("offline", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let path = request.uri().path().to_string();
            std::thread::spawn(move || responder.respond(serve_offline(&app, &path)));
        })
        .invoke_handler(ipc.invoke_handler())
        .setup(move |app| {
            ipc.mount_events(app);
            #[cfg(desktop)]
            app.manage(cd::CdState::default());
            #[cfg(target_os = "macos")]
            add_menu(app.handle())?;
            let handle = app.handle();
            // The OS says when the network goes, the page may not
            network::watch(handle);
            match server(handle) {
                // Straight away, the page finds out whether the server's there
                Some(server) => {
                    open_server(handle, &server)?;
                    check_web(handle, Duration::from_secs(5));
                }
                None => open_setup(handle)?,
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building the app")
        .run(|_app, _event| {
            // Back from the background, even if the page didn't say it shows
            #[cfg(mobile)]
            if let tauri::RunEvent::WindowEvent {
                event: tauri::WindowEvent::Resumed,
                ..
            } = _event
                && !_app.state::<PageVisible>().0.send_replace(true)
            {
                check_web(_app, Duration::from_secs(2));
            }
        });
}

#[cfg(test)]
mod tests {
    /// `cargo test -p my-music-app` writes the web's bindings
    #[test]
    fn export_bindings() {
        super::ipc()
            .export(
                specta_typescript::Typescript::default(),
                "../web/src/player/bindings.ts",
            )
            .expect("couldn't export bindings");
    }
}

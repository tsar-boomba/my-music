//! The server's web app in a native window, with playback by the native
//! player so it keeps going in the background

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use my_music_player::{
    Player, PlayerCommand, PlayerEvent, PlayerSnapshot,
    downloads::{DownloadStatus, Downloads, Pin},
};
use reqwest::{Client, cookie::CookieStore, header::HeaderValue};
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, Theme, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    ipc::CapabilityBuilder,
};
use tauri_specta::Event;

const WINDOW: &str = "main";

/// Bumped when commands or events change, so the server's page, which
/// updates without the app, knows what this build understands
/// 2: downloads
const NATIVE_API: u32 = 2;

/// What the page asks first. Builds before it have no such command, api 0
#[derive(Serialize, specta::Type)]
pub struct NativeInfo {
    api: u32,
    version: String,
}

/// The player's state, whenever it changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct PlayerUpdate(PlayerSnapshot);

/// Plays to count and errors to show
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct PlayerNotice(PlayerEvent);

/// What's downloaded and how syncing is going, whenever it changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct DownloadsUpdate(DownloadStatus);

/// Commands and events, also what the TypeScript bindings are made from
fn ipc() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::<tauri::Wry>::new()
        .commands(tauri_specta::collect_commands![
            set_server,
            set_theme,
            player_send,
            player_snapshot,
            native_info,
            downloads_status,
            downloads_pin,
            downloads_originals,
            downloaded_tracks
        ])
        .events(tauri_specta::collect_events![
            PlayerUpdate,
            PlayerNotice,
            DownloadsUpdate
        ])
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

/// The webview's login cookies, sent only to the server. Never to redirects
/// like presigned S3 urls
struct ServerCookies {
    server: Url,
    header: Mutex<Option<HeaderValue>>,
}

impl CookieStore for ServerCookies {
    fn set_cookies(&self, _: &mut dyn Iterator<Item = &HeaderValue>, _: &Url) {}

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        (url.origin() == self.server.origin())
            .then(|| self.header.lock().unwrap().clone())
            .flatten()
    }
}

/// The player and downloads, sharing the login
struct Native {
    player: Player,
    downloads: Arc<Downloads>,
    cookies: Arc<ServerCookies>,
}

/// Made for the first command, once the server is known
#[derive(Default)]
struct PlayerState(tokio::sync::Mutex<Option<Native>>);

type NativeGuard<'a> = tokio::sync::MappedMutexGuard<'a, Native>;

/// The player and downloads, made on first use. `login` reads the webview's
/// cookies again, for a new queue or downloads, which pick up logins and logouts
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
    if fresh || login {
        let host = native.cookies.server.host_str().unwrap_or_default();
        match cookie_header(window, host).await {
            Ok(header) => {
                *native.cookies.header.lock().unwrap() = HeaderValue::from_str(&header).ok()
            }
            Err(err) => tracing::warn!("couldn't read the login: {err}"),
        }
    }
    Ok(native)
}

/// Starts the server's web app, letting it use the player
fn open_server(app: &AppHandle, server: &Url) -> Result<(), String> {
    let mut origin = server.clone();
    origin.set_path("/*");
    origin.set_query(None);
    app.add_capability(
        CapabilityBuilder::new("server")
            .remote(origin.to_string())
            .window(WINDOW)
            .permission("core:event:default")
            .permission("allow-set-theme")
            .permission("allow-player-send")
            .permission("allow-player-snapshot")
            .permission("allow-native-info")
            .permission("allow-downloads-status")
            .permission("allow-downloads-pin")
            .permission("allow-downloads-originals")
            .permission("allow-downloaded-tracks"),
    )
    .map_err(|e| e.to_string())?;
    match app.get_webview_window(WINDOW) {
        Some(window) => window.navigate(server.clone()).map_err(|e| e.to_string()),
        None => window(app, WebviewUrl::External(server.clone())),
    }
}

fn window(app: &AppHandle, url: WebviewUrl) -> Result<(), String> {
    let builder = WebviewWindowBuilder::new(app, WINDOW, url.clone());
    // Phones are full screen
    #[cfg(desktop)]
    let builder = builder
        .title("My Music")
        .inner_size(1100.0, 800.0)
        .min_inner_size(360.0, 500.0);
    #[cfg(mobile)]
    let retry = resolve(app, &url);
    let window = builder.build().map_err(|e| e.to_string())?;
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

/// From the setup page
#[tauri::command]
#[specta::specta]
fn set_server(app: AppHandle, url: String) -> Result<(), String> {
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
    save(
        &app,
        &Saved {
            server: Some(server.clone()),
        },
    )?;
    open_server(&app, &server)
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

/// The webview's cookies for `host`, as a Cookie header. Matched here since
/// wry's cookies_for_url drops every cookie for ip hosts
async fn cookie_header(window: &WebviewWindow, host: &str) -> Result<String, String> {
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

#[tauri::command]
#[specta::specta]
fn native_info(app: AppHandle) -> NativeInfo {
    NativeInfo {
        api: NATIVE_API,
        version: app.package_info().version.to_string(),
    }
}

#[tauri::command]
#[specta::specta]
async fn player_snapshot(state: tauri::State<'_, PlayerState>) -> Result<PlayerSnapshot, String> {
    Ok(match &*state.0.lock().await {
        Some(native) => native.player.snapshots().borrow().clone(),
        None => PlayerSnapshot::default(),
    })
}

fn spawn_native(app: &AppHandle) -> Result<Native, String> {
    let server = server(app).ok_or("no server set")?;
    let cookies = Arc::new(ServerCookies {
        server: server.clone(),
        header: Mutex::new(None),
    });
    // Phones drop connections switching networks or asleep, notice soon
    let client = Client::builder()
        .cookie_provider(cookies.clone())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .http2_keep_alive_interval(Duration::from_secs(15))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        // Dev servers' ids aren't the real one's
        .join(if tauri::is_dev() { "downloads-dev" } else { "downloads" });
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(target_os = "ios")]
    exclude_from_backup(&dir);
    let downloads = Downloads::open(dir, client.clone(), server.clone());
    let player = Player::spawn(client, server, Some(downloads.clone()));

    // Forward what the player does to the page
    let (app_snapshots, app_events) = (app.clone(), app.clone());
    let mut snapshots = player.snapshots();
    tauri::async_runtime::spawn(async move {
        while snapshots.changed().await.is_ok() {
            let snapshot = snapshots.borrow_and_update().clone();
            PlayerUpdate(snapshot).emit(&app_snapshots).ok();
        }
    });
    let mut events = player.events();
    tauri::async_runtime::spawn(async move {
        while let Ok(event) = events.recv().await {
            PlayerNotice(event).emit(&app_events).ok();
        }
    });
    // Many changes a second while downloading, the page needs a few
    let app_downloads = app.clone();
    let mut status = downloads.status();
    tauri::async_runtime::spawn(async move {
        while status.changed().await.is_ok() {
            let now = status.borrow_and_update().clone();
            DownloadsUpdate(now).emit(&app_downloads).ok();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    Ok(Native {
        player,
        downloads,
        cookies,
    })
}

/// Songs can be downloaded again, so they needn't fill the phone's backup
#[cfg(target_os = "ios")]
fn exclude_from_backup(dir: &std::path::Path) {
    use objc2_foundation::{NSNumber, NSString, NSURL, NSURLIsExcludedFromBackupKey};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    let yes = NSNumber::numberWithBool(true);
    if let Err(err) = unsafe { url.setResourceValue_forKey_error(Some(&yes), NSURLIsExcludedFromBackupKey) } {
        tracing::warn!("couldn't keep downloads out of backups: {err:?}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "my_music_app=info,my_music_player=info,warn".into()),
        )
        .init();
    let ipc = ipc();
    tauri::Builder::default()
        .manage(PlayerState::default())
        .invoke_handler(ipc.invoke_handler())
        .setup(move |app| {
            ipc.mount_events(app);
            let handle = app.handle();
            match server(handle) {
                Some(server) => open_server(handle, &server)?,
                None => window(handle, WebviewUrl::App("setup.html".into()))?,
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the app");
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

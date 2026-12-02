//! The server's web app in a native window, with playback by the native
//! player so it keeps going in the background

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use my_music_player::PlayerEvent;
use my_music_player::{Player, PlayerCommand, PlayerSnapshot};
use reqwest::{Client, cookie::CookieStore, header::HeaderValue};
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, Theme, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    ipc::CapabilityBuilder,
};
use tauri_specta::Event;

const WINDOW: &str = "main";

/// The player's state, whenever it changes
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct PlayerUpdate(PlayerSnapshot);

/// Plays to count and errors to show
#[derive(Clone, Serialize, Deserialize, specta::Type, Event)]
pub struct PlayerNotice(PlayerEvent);

/// Commands and events, also what the TypeScript bindings are made from
fn ipc() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::<tauri::Wry>::new()
        .commands(tauri_specta::collect_commands![
            set_server,
            set_theme,
            player_send,
            player_snapshot
        ])
        .events(tauri_specta::collect_events![PlayerUpdate, PlayerNotice])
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

struct NativePlayer {
    player: Player,
    cookies: Arc<ServerCookies>,
}

/// Made for the first command, once the server is known
#[derive(Default)]
struct PlayerState(tokio::sync::Mutex<Option<NativePlayer>>);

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
            .permission("allow-player-snapshot"),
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
    let mut guard = state.0.lock().await;
    let native = match &mut *guard {
        Some(native) => native,
        slot => slot.insert(spawn_player(&app)?),
    };
    // Picks up logins and logouts. Matched here since wry's
    // cookies_for_url drops every cookie for ip hosts
    let host = native.cookies.server.host_str().unwrap_or_default();
    let header = window
        .cookies()
        .map_err(|e| e.to_string())?
        .iter()
        .filter(|c| {
            let domain = c.domain().unwrap_or_default().trim_start_matches('.');
            domain == host || host.ends_with(&format!(".{domain}"))
        })
        .map(|c| format!("{}={}", c.name(), c.value()))
        .collect::<Vec<_>>()
        .join("; ");
    *native.cookies.header.lock().unwrap() = HeaderValue::from_str(&header).ok();
    native.player.send(command);
    Ok(())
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
async fn player_snapshot(state: tauri::State<'_, PlayerState>) -> Result<PlayerSnapshot, String> {
    Ok(match &*state.0.lock().await {
        Some(native) => native.player.snapshots().borrow().clone(),
        None => PlayerSnapshot::default(),
    })
}

fn spawn_player(app: &AppHandle) -> Result<NativePlayer, String> {
    let server = load_saved(app).server.ok_or("no server set")?;
    let cookies = Arc::new(ServerCookies {
        server: server.clone(),
        header: Mutex::new(None),
    });
    let client = Client::builder()
        .cookie_provider(cookies.clone())
        .build()
        .map_err(|e| e.to_string())?;
    let player = Player::spawn(client, server);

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
    Ok(NativePlayer { player, cookies })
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
            match load_saved(handle).server {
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

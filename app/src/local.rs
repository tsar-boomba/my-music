//! The web app served by the app itself, so starting needs no network. Pages
//! come from the latest copy of the server's web build, else the bundled one.
//! `/api` goes on to the server with the login the app keeps, and what the
//! server lets be kept is kept on disk

use std::{
    collections::BTreeMap,
    hash::{Hash, Hasher},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use my_music_player::net::{Net, Reach, is_gateway_error};
use reqwest::{
    Client, Method,
    cookie::CookieStore,
    header::{self, HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Manager, Url,
    http::{Request, Response},
};
use tauri_specta::Event;

pub const SCHEME: &str = "music";

/// Sent with an api response when the server couldn't be reached
const OFFLINE_HEADER: &str = "x-my-music-offline";

/// Where pages are served. Windows and Android webviews take custom schemes
/// as `http://<scheme>.localhost`
pub fn page_url(path: &str) -> Url {
    let origin = if cfg!(any(windows, target_os = "android")) {
        "http://music.localhost/"
    } else {
        "music://localhost/"
    };
    Url::parse(origin)
        .and_then(|o| o.join(path))
        .expect("a fixed url")
}

/// A url on the app's pages, as the server's. Others as they are
pub fn to_server(url: &mut String, server: &Url) {
    let page = page_url("/");
    if let Ok(parsed) = Url::parse(url)
        && parsed.scheme() == page.scheme()
        && parsed.host_str() == page.host_str()
        && let Ok(on_server) = server.join(&parsed[url::Position::BeforePath..])
    {
        *url = on_server.to_string();
    }
}

/// A name for files kept per server
pub fn server_key(server: &Url) -> String {
    format!(
        "{}-{}",
        server.host_str().unwrap_or_default(),
        server.port_or_known_default().unwrap_or_default()
    )
    .chars()
    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
    .collect()
}

/// The login, kept by the app. Whatever the server sets replaces it
pub struct Session {
    file: Option<PathBuf>,
    cookies: Mutex<BTreeMap<String, String>>,
    /// Bumped when it changes, so what's cached for the old one goes
    generation: AtomicU64,
    /// Made before the app kept it, the webview's is taken once
    unseeded: AtomicBool,
}

impl Session {
    fn open(file: Option<PathBuf>) -> Self {
        let saved = file
            .as_ref()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, String>>(&bytes).ok());
        Self {
            unseeded: AtomicBool::new(saved.is_none()),
            cookies: Mutex::new(saved.unwrap_or_default()),
            file,
            generation: AtomicU64::new(0),
        }
    }

    pub fn header(&self) -> Option<HeaderValue> {
        let cookies = self.cookies.lock().unwrap();
        if cookies.is_empty() {
            return None;
        }
        let header = cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        HeaderValue::from_str(&header).ok()
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// From Set-Cookie headers. Removed ones have no value or no time left
    fn set<'a>(&self, headers: impl Iterator<Item = &'a HeaderValue>) {
        let mut cookies = self.cookies.lock().unwrap();
        let mut changed = false;
        for header in headers {
            let Ok(header) = header.to_str() else {
                continue;
            };
            let mut parts = header.split(';').map(str::trim);
            let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else {
                continue;
            };
            let expired = parts.any(|attr| {
                attr.split_once('=').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case("max-age")
                        && v.trim().parse::<i64>().is_ok_and(|age| age <= 0)
                })
            });
            let name = name.trim().to_string();
            if value.is_empty() || expired {
                changed |= cookies.remove(&name).is_some();
            } else if cookies.get(&name).map(String::as_str) != Some(value) {
                cookies.insert(name, value.to_string());
                changed = true;
            }
        }
        if changed {
            self.generation.fetch_add(1, Ordering::Relaxed);
            self.save(&cookies);
        }
    }

    /// All of them, as a Cookie header has them
    pub fn replace(&self, header: &str) {
        let new: BTreeMap<String, String> = header
            .split(';')
            .filter_map(|pair| pair.trim().split_once('='))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let mut cookies = self.cookies.lock().unwrap();
        if *cookies != new {
            *cookies = new;
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
        self.save(&cookies);
    }

    fn save(&self, cookies: &BTreeMap<String, String>) {
        let Some(file) = &self.file else {
            return;
        };
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| {
                let part = file.with_extension("part");
                std::fs::write(&part, serde_json::to_vec(cookies).unwrap_or_default())?;
                std::fs::rename(part, file)
            });
        if let Err(err) = written {
            tracing::warn!("couldn't save the login: {err}");
        }
    }
}

/// The login for requests to the server. Never to others, like presigned
/// S3 urls it redirects to
pub struct ServerCookies {
    pub server: Url,
    pub session: Arc<Session>,
}

impl CookieStore for ServerCookies {
    /// Only the api's, pages set others the app doesn't need
    fn set_cookies(&self, headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        if url.origin() == self.server.origin() && url.path().starts_with("/api/") {
            self.session.set(headers);
        }
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        (url.origin() == self.server.origin())
            .then(|| self.session.header())
            .flatten()
    }
}

/// One server's login, connections and cache
pub struct Remote {
    pub server: Url,
    pub session: Arc<Session>,
    pub net: Arc<Net>,
    /// For anything but GET, see `change_client`
    pub changes: Client,
    /// Whether the server answers, shared with the player
    pub reach: Arc<Reach>,
    cache: Cache,
}

impl Remote {
    /// A client logged in to `server`
    pub fn client_maker(
        server: &Url,
        session: &Arc<Session>,
    ) -> impl Fn() -> Client + Send + Sync + Clone + 'static {
        let cookies = Arc::new(ServerCookies {
            server: server.clone(),
            session: session.clone(),
        });
        // Phones drop connections switching networks or asleep, notice soon
        move || {
            Self::builder(cookies.clone())
                .read_timeout(Duration::from_secs(20))
                .pool_idle_timeout(Duration::from_secs(60))
                .build()
                .expect("a client with fixed settings")
        }
    }

    /// For uploads and slow work. A read timeout counts sending the body and
    /// waiting for the answer too, so there's none. Connections aren't
    /// reused, a dead one would hang
    fn change_client(server: &Url, session: &Arc<Session>) -> Client {
        Self::builder(Arc::new(ServerCookies {
            server: server.clone(),
            session: session.clone(),
        }))
        .pool_max_idle_per_host(0)
        .build()
        .expect("a client with fixed settings")
    }

    fn builder(cookies: Arc<ServerCookies>) -> reqwest::ClientBuilder {
        Client::builder()
            .cookie_provider(cookies)
            .connect_timeout(Duration::from_secs(10))
            // Only while a response is coming, pinging idle ones wakes the radio
            .http2_keep_alive_interval(Duration::from_secs(15))
            .http2_keep_alive_timeout(Duration::from_secs(10))
    }
}

/// The app's state for serving pages
#[derive(Default)]
pub struct Local {
    remote: Mutex<Option<Arc<Remote>>>,
    /// The copy of the server's build served this run, else the bundled one.
    /// Fixed at start so a page's bundles all come from one build
    web: Mutex<Option<Option<PathBuf>>>,
    /// A check of the server's build is going, so another waits for the next showing
    checking: AtomicBool,
    /// When the server's build was last checked
    checked: Mutex<Option<std::time::Instant>>,
}

/// The server set up's login, connections and cache, made on first use
pub fn remote(app: &AppHandle) -> Option<Arc<Remote>> {
    let server = crate::server(app)?;
    let state = app.state::<Local>();
    let mut remote = state.remote.lock().unwrap();
    if let Some(r) = &*remote
        && r.server == server
    {
        return Some(r.clone());
    }
    let key = server_key(&server);
    let session = Arc::new(Session::open(
        app.path()
            .app_data_dir()
            .ok()
            .map(|d| d.join("sessions").join(format!("{key}.json"))),
    ));
    let reach = Arc::new(Reach::default());
    reach.set_metered(crate::network::metered());
    let net = Arc::new(Net::new(Remote::client_maker(&server, &session)).sharing(reach.clone()));
    let covers = app.path().app_data_dir().ok().map(|d| d.join("covers"));
    #[cfg(target_os = "ios")]
    if let Some(dir) = &covers {
        std::fs::create_dir_all(dir).ok();
        crate::exclude_from_backup(dir);
    }
    let cache = Cache::new(
        app.path()
            .app_cache_dir()
            .ok()
            .map(|d| d.join("http").join(&key)),
        covers.map(|d| d.join(&key)),
    );
    let changes = Remote::change_client(&server, &session);
    let made = Arc::new(Remote {
        server,
        changes,
        session,
        net,
        reach,
        cache,
    });
    *remote = Some(made.clone());
    tauri::async_runtime::spawn(watch_reach(app.clone(), Arc::downgrade(&made)));
    Some(made)
}

/// Offline, the server's checked this often to see if it's back
const CHECK_EVERY: Duration = Duration::from_secs(20);
/// Offline with a network that just came, this often
const CHECK_SOON: Duration = Duration::from_secs(2);
/// Offline with nobody looking, showing the page checks right away
const CHECK_HIDDEN: Duration = Duration::from_secs(2 * 60);
/// Hidden with no network, in case the OS never says it's back
const CHECK_NO_NETWORK: Duration = Duration::from_secs(5 * 60);

/// Checks the server when something failed, and while it's away. Tells the
/// page when that changes
async fn watch_reach(app: AppHandle, remote: Weak<Remote>) {
    let Some(reach) = remote.upgrade().map(|r| r.reach.clone()) else {
        return;
    };
    let mut online = reach.subscribe();
    // What the page was told. Changes made by the checks here are seen at
    // the top of the loop, not by waiting for them
    let mut told = *online.borrow();
    loop {
        let now = *online.borrow_and_update();
        if now != told {
            told = now;
            tracing::info!("server {}", if now { "back" } else { "unreachable" });
            crate::ServerReachable(now).emit(&app).ok();
        }
        let wait = if reach.network_just_back() {
            CHECK_SOON
        } else if *app.state::<crate::PageVisible>().0.borrow() {
            CHECK_EVERY
        } else if reach.network() {
            CHECK_HIDDEN
        } else {
            CHECK_NO_NETWORK
        };
        tokio::select! {
            _ = reach.checks() => {}
            _ = tokio::time::sleep(wait), if !now => {}
            changed = online.changed() => {
                if changed.is_err() {
                    return;
                }
                continue;
            }
        }
        let Some(remote) = remote.upgrade() else {
            return;
        };
        // Checked even when the page said there's no network, it may have
        // missed it coming back. One miss is often a blip, like a phone just
        // woken, so it takes two
        let mut up = answers(&remote).await;
        if !up && reach.online() {
            tokio::time::sleep(RECHECK_AFTER).await;
            up = answers(&remote).await;
        }
        if up {
            reach.answered();
        } else {
            reach.set(false);
        }
    }
}

/// Between the checks that both have to fail before it's offline
const RECHECK_AFTER: Duration = Duration::from_secs(2);

/// Whether the server answers at all, quickly. Even a 401 is an answer
async fn answers(remote: &Remote) -> bool {
    let Ok(url) = remote.server.join("/api/check-auth") else {
        return false;
    };
    let request = remote.net.fresh().get(url).send();
    match tokio::time::timeout(Duration::from_secs(6), request).await {
        Ok(Ok(res)) if !is_gateway_error(res.status()) => true,
        Ok(Ok(res)) => {
            tracing::info!("server check: the proxy said {}", res.status());
            false
        }
        Ok(Err(err)) => {
            tracing::info!("server check failed: {}", describe(&err));
            false
        }
        Err(_) => {
            tracing::info!("server check got no answer in time");
            false
        }
    }
}

/// Serves a page's request
pub fn handle(
    app: AppHandle,
    request: Request<Vec<u8>>,
    respond: impl FnOnce(Response<Vec<u8>>) + Send + 'static,
) {
    if request.uri().path().starts_with("/api/") {
        tauri::async_runtime::spawn(async move { respond(proxy(&app, request).await) });
    } else {
        std::thread::spawn(move || respond(page(&app, request.uri().path())));
    }
}

fn plain(status: u16, text: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(text.as_bytes().to_vec())
        .expect("a plain response")
}

// ---- Pages

/// Where copies of the server's build go, and which one's current
fn web_builds(app: &AppHandle) -> Option<PathBuf> {
    let server = crate::server(app)?;
    Some(
        app.path()
            .app_data_dir()
            .ok()?
            .join("web")
            .join(server_key(&server)),
    )
}

/// Another server, its own login and pages from the next one opened
pub fn server_changed(app: &AppHandle) {
    let state = app.state::<Local>();
    *state.remote.lock().unwrap() = None;
    *state.web.lock().unwrap() = None;
    *state.checked.lock().unwrap() = None;
}

#[derive(Serialize, Deserialize)]
struct Current {
    /// Dir under `web/`
    id: String,
    /// The app that took it, for copies too old to say when they were built
    app: String,
}

/// When pages were built, stamped in their index.html. Older builds don't say
fn built(index: &[u8]) -> Option<u64> {
    let html = std::str::from_utf8(index).ok()?;
    let rest = &html[html.find(r#"name="built""#)?..];
    let rest = &rest[rest.find(r#"content=""#)? + r#"content=""#.len()..];
    rest[..rest.find('"')?].parse().ok()
}

/// The pages built into the app
fn bundled_index(app: &AppHandle) -> Option<Vec<u8>> {
    Some(app.asset_resolver().get("/index.html".into())?.bytes)
}

/// Whether a copy's pages are newer than the ones built into the app
fn newer_than_bundle(app: &AppHandle, index: &[u8], current: &Current) -> bool {
    match (built(index), bundled_index(app).as_deref().and_then(built)) {
        (Some(copy), Some(bundle)) => copy > bundle,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        // Neither says, a new app starts from its own
        (None, None) => current.app == app.package_info().version.to_string(),
    }
}

/// The copy to serve this run, read once. Whichever is newer, it or the app's own
fn web_dir(app: &AppHandle) -> Option<PathBuf> {
    let state = app.state::<Local>();
    let mut web = state.web.lock().unwrap();
    web.get_or_insert_with(|| {
        let base = web_builds(app)?;
        let current: Current =
            serde_json::from_slice(&std::fs::read(base.join("current.json")).ok()?).ok()?;
        let dir = base.join(&current.id);
        let index = std::fs::read(dir.join("index.html")).ok()?;
        newer_than_bundle(app, &index, &current).then_some(dir)
    })
    .clone()
}

/// Without `..` or a root, so it stays in its dir
fn relative(path: &str) -> Option<&Path> {
    let path = Path::new(path.trim_start_matches('/'));
    path.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then_some(path)
}

fn page(app: &AppHandle, path: &str) -> Response<Vec<u8>> {
    // Routes are the app's, all index.html
    let path = match path.trim_start_matches('/') {
        p if p.is_empty() || Path::new(p).extension().is_none() => "index.html",
        p => p,
    };
    let Some(rel) = relative(path) else {
        return plain(404, "not found");
    };
    let file = web_dir(app)
        .and_then(|dir| std::fs::read(dir.join(rel)).ok())
        .map(|bytes| {
            let mime = tauri::utils::mime_type::MimeType::parse(&bytes, path);
            (bytes, mime)
        })
        .or_else(|| {
            let asset = app.asset_resolver().get(format!("/{path}"))?;
            Some((asset.bytes, asset.mime_type))
        });
    let Some((bytes, mime)) = file else {
        return plain(404, "not found");
    };
    // Vite's bundles have a hash in the name so never change
    let cache = if path.starts_with("assets/") {
        "max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, cache)
        .body(bytes)
        .expect("a page response")
}

/// The server's index.html, else the bundled one
fn served_index(app: &AppHandle) -> Option<Vec<u8>> {
    web_dir(app)
        .and_then(|dir| std::fs::read(dir.join("index.html")).ok())
        .or_else(|| Some(app.asset_resolver().get("/index.html".into())?.bytes))
}

#[derive(Deserialize)]
struct WebBuild {
    files: Vec<String>,
}

/// Desktops show again often, switching windows, so they check at most this often.
/// Phones check each time they're opened
const RECHECK: Duration = Duration::from_secs(if cfg!(desktop) { 60 } else { 0 });

/// Copies the server's web build when it isn't the one served, telling the
/// page it can reload into it. Quietly, after `wait`, so it's out of the way
pub async fn update_web(app: AppHandle, wait: Duration) {
    let local = app.state::<Local>();
    {
        let mut checked = local.checked.lock().unwrap();
        if checked.is_some_and(|at| at.elapsed() < RECHECK)
            || local.checking.swap(true, Ordering::AcqRel)
        {
            return;
        }
        *checked = Some(std::time::Instant::now());
    }
    tokio::time::sleep(wait).await;
    let copied = copy_web(&app).await;
    local.checking.store(false, Ordering::Release);
    match copied {
        Ok(true) => {
            let _ = crate::WebUpdated.emit(&app);
        }
        Ok(false) => {}
        Err(err) => tracing::info!("didn't copy the server's web app: {err}"),
    }
}

/// Serves the newest copy from the next page load
pub fn use_newest_web(app: &AppHandle) {
    *app.state::<Local>().web.lock().unwrap() = None;
}

/// Whether there's a newer copy than the one served
async fn copy_web(app: &AppHandle) -> Result<bool, String> {
    let remote = remote(app).ok_or("no server")?;
    // This server's, another may be picked meanwhile
    let base = web_builds(app).ok_or("no data dir")?;
    let get = |path: &str| {
        let url = remote.server.join(path);
        let client = remote.net.client();
        let path = path.to_string();
        async move {
            let res = client
                .get(url.map_err(|e| e.to_string())?)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !res.status().is_success() {
                return Err(format!("{path}: {}", res.status()));
            }
            res.bytes().await.map_err(|e| e.to_string())
        }
    };
    let index = get("/index.html").await?;
    let served = served_index(app);
    if served.as_deref() == Some(&index[..]) {
        return Ok(false);
    }
    // Not newer than what's served, like the app's own after it's updated. A
    // build too old to say when it was made is older than one that does
    if let Some(ours) = served.as_deref().and_then(built)
        && built(&index).is_none_or(|theirs| theirs <= ours)
    {
        return Ok(false);
    }
    let mut hasher = std::hash::DefaultHasher::new();
    index.hash(&mut hasher);
    let id = format!("{:016x}", hasher.finish());

    // Copied already, waiting for a reload
    let newest: Option<Current> = std::fs::read(base.join("current.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if newest.is_some_and(|c| c.id == id && c.app == app.package_info().version.to_string())
        && base.join(&id).join("index.html").exists()
    {
        return Ok(true);
    }
    let build: WebBuild =
        serde_json::from_slice(&get("/api/web-build").await?).map_err(|e| e.to_string())?;
    let partial = base.join(format!("{id}.partial"));
    let _ = tokio::fs::remove_dir_all(&partial).await;
    for file in &build.files {
        let rel = relative(file).ok_or_else(|| format!("{file} isn't in the build"))?;
        let bytes = if file == "index.html" {
            index.clone()
        } else {
            get(&format!("/{file}")).await?
        };
        let to = partial.join(rel);
        if let Some(parent) = to.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| e.to_string())?;
        }
        tokio::fs::write(&to, bytes)
            .await
            .map_err(|e| e.to_string())?;
    }
    if !partial.join("index.html").exists() {
        return Err("the build has no index.html".into());
    }
    let dir = base.join(&id);
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::rename(&partial, &dir)
        .await
        .map_err(|e| e.to_string())?;
    let current = Current {
        id: id.clone(),
        app: app.package_info().version.to_string(),
    };
    tokio::fs::write(
        base.join("current.json"),
        serde_json::to_vec(&current).unwrap_or_default(),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Older copies, but not the one this run serves
    let serving = web_dir(app);
    if let Ok(mut entries) = tokio::fs::read_dir(&base).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.is_dir() && path != dir && Some(&path) != serving.as_ref() {
                let _ = tokio::fs::remove_dir_all(&path).await;
            }
        }
    }
    tracing::info!("copied the server's web app, it's used from the next load");
    Ok(true)
}

// ---- The server's api

/// Request headers the server needs
const REQUEST_HEADERS: [HeaderName; 4] = [
    header::CONTENT_TYPE,
    header::ACCEPT,
    header::RANGE,
    header::ACCEPT_LANGUAGE,
];

/// Response headers the page reads. Not encodings, the client decoded them
const RESPONSE_HEADERS: [HeaderName; 7] = [
    header::CONTENT_TYPE,
    header::CACHE_CONTROL,
    header::ETAG,
    header::LAST_MODIFIED,
    header::CONTENT_DISPOSITION,
    header::CONTENT_RANGE,
    header::ACCEPT_RANGES,
];

async fn proxy(app: &AppHandle, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Some(remote) = remote(app) else {
        return plain(503, "no server set");
    };
    // The login from before the app kept it
    if remote.session.unseeded.swap(false, Ordering::Relaxed)
        && let Some(window) = app.get_webview_window(crate::WINDOW)
        && let Some(host) = remote.server.host_str()
    {
        match crate::cookie_header(&window, host).await {
            Ok(header) if !header.is_empty() => remote.session.replace(&header),
            Ok(_) => {}
            Err(err) => tracing::warn!("couldn't read the webview's login: {err}"),
        }
    }

    let path = request
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .to_string();
    let Ok(url) = remote.server.join(&path) else {
        return plain(400, "not a path");
    };
    let method = request.method().clone();
    let get = method == Method::GET;
    let cached = if get {
        remote.cache.get(&path).await
    } else {
        None
    };
    if let Some((meta, body)) = &cached
        && meta.immutable
    {
        return meta.response(body.clone());
    }
    // Away, what's kept answers straight away until a check finds it back
    if !remote.reach.online() {
        return kept(app, &path, get, cached, "offline");
    }

    let generation = remote.session.generation();
    let started = std::time::Instant::now();
    let (parts, body) = request.into_parts();
    let make = |client: &Client| {
        let mut req = client.request(method.clone(), url.clone());
        for name in &REQUEST_HEADERS {
            if let Some(value) = parts.headers.get(name) {
                req = req.header(name, value);
            }
        }
        if let Some((meta, _)) = &cached
            && let Some(etag) = &meta.etag
        {
            req = req.header(header::IF_NONE_MATCH, etag);
        }
        if !body.is_empty() {
            req = req.body(body.clone());
        }
        req
    };
    // The page's first check decides whether it goes offline, so it's quick.
    // It tries again meanwhile, iOS fails the first while it asks for the
    // local network
    let first_check = parts.uri.path() == "/api/check-auth";
    let deadline =
        tokio::time::Instant::now() + Duration::from_secs(if first_check { 4 } else { 60 * 60 });
    let mut client = if get {
        remote.net.client()
    } else {
        remote.changes.clone()
    };
    let mut tries = 0;
    let res = loop {
        tries += 1;
        match tokio::time::timeout_at(deadline, make(&client).send()).await {
            Ok(Ok(res)) => break res,
            // Connecting failed so it never got there, a pooled connection may
            // have died
            Ok(Err(err)) if err.is_connect() && (first_check || tries == 1) => {
                if tries > 1 {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                if get {
                    client = remote.net.fresh();
                }
            }
            Ok(Err(err)) => return unreachable(app, &remote, &path, get, cached, &describe(&err)),
            Err(_) => {
                return unreachable(
                    app,
                    &remote,
                    &path,
                    get,
                    cached,
                    "the server didn't answer in time",
                );
            }
        }
    };
    if remote.session.generation() != generation {
        remote.cache.clear().await;
    }
    let status = res.status();
    if !is_gateway_error(status) {
        remote.reach.answered();
    }
    tracing::debug!("{method} {path}: {status} in {:?}", started.elapsed());
    if is_gateway_error(status) {
        return unreachable(
            app,
            &remote,
            &path,
            get,
            cached,
            &format!("the server's proxy said {status}"),
        );
    }
    if status == reqwest::StatusCode::NOT_MODIFIED
        && let Some((meta, body)) = cached
    {
        return meta.response(body);
    }
    let headers: Vec<(String, String)> = RESPONSE_HEADERS
        .iter()
        .filter_map(|name| {
            let value = res.headers().get(name)?.to_str().ok()?;
            Some((name.to_string(), value.to_string()))
        })
        .collect();
    let body = match res.bytes().await {
        Ok(body) => body.to_vec(),
        Err(err) => return unreachable(app, &remote, &path, get, cached, &describe(&err)),
    };
    let meta = Meta {
        status: status.as_u16(),
        etag: headers
            .iter()
            .find(|(name, _)| name == "etag")
            .map(|(_, v)| v.clone()),
        immutable: headers
            .iter()
            .any(|(name, v)| name == "cache-control" && v.contains("immutable")),
        headers,
    };
    // Not a part of one, nor another login's
    if get
        && status == reqwest::StatusCode::OK
        && (meta.immutable || meta.etag.is_some())
        && remote.session.generation() == generation
    {
        remote.cache.put(&path, &meta, &body).await;
    }
    meta.response(body)
}

/// A request failed in a way that may mean the server's away: it's checked,
/// and what's kept answers meanwhile
fn unreachable(
    app: &AppHandle,
    remote: &Remote,
    path: &str,
    get: bool,
    cached: Option<(Meta, Vec<u8>)>,
    why: &str,
) -> Response<Vec<u8>> {
    remote.reach.check();
    kept(app, path, get, cached, why)
}

/// The last answer kept, else what downloads saved, else that it's offline
fn kept(
    app: &AppHandle,
    path: &str,
    get: bool,
    cached: Option<(Meta, Vec<u8>)>,
    why: &str,
) -> Response<Vec<u8>> {
    if let Some((meta, body)) = cached {
        return meta.response(body);
    }
    // Changes need the server
    get.then(|| saved(app, path))
        .flatten()
        .unwrap_or_else(|| offline(path, why))
}

/// Saved with the downloads, the library, playlists, login and covers
fn saved(app: &AppHandle, path: &str) -> Option<Response<Vec<u8>>> {
    let route = path.split('?').next()?;
    if let Some(id) = route.strip_prefix("/api/assets/") {
        return crate::saved_cover(app, id.parse().ok()?);
    }
    let file = match route {
        "/api/library" => "library.json",
        "/api/playlists" => "playlists.json",
        "/api/check-auth" => "user.json",
        _ => return None,
    };
    let body = std::fs::read(crate::downloads_dir(app).ok()?.join(file)).ok()?;
    Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .ok()
}

/// Couldn't reach the server. The page decides what to do
fn offline(path: &str, why: &str) -> Response<Vec<u8>> {
    tracing::info!("{path}: {why}");
    Response::builder()
        .status(503)
        .header(header::CONTENT_TYPE, "text/plain")
        .header(OFFLINE_HEADER, "1")
        .body(why.as_bytes().to_vec())
        .expect("a plain response")
}

/// With what's under it, reqwest's own says little
pub fn describe(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(err) = source {
        text = format!("{text}: {err}");
        source = err.source();
    }
    text
}

// ---- Kept responses

#[derive(Serialize, Deserialize)]
struct Meta {
    status: u16,
    etag: Option<String>,
    immutable: bool,
    headers: Vec<(String, String)>,
}

impl Meta {
    fn response(&self, body: Vec<u8>) -> Response<Vec<u8>> {
        let mut res = Response::builder().status(self.status);
        for (name, value) in &self.headers {
            res = res.header(name, value);
        }
        res.body(body).expect("a kept response")
    }
}

/// Covers kept, a big library's worth of small ones
const MAX_COVERS: u64 = 500_000_000;
/// Written between looks at how much there is
const COVERS_CHECK: u64 = 20_000_000;

/// Responses the server lets be kept: unchanging ones as they are, ones with
/// an ETag until the server says they changed
struct Cache {
    /// One login's, the OS may clear it
    dir: Option<PathBuf>,
    /// Unchanging ones, covers. Every login on a server has the same library,
    /// so they stay when it changes
    covers: Option<PathBuf>,
    /// Bytes of covers written since it last made room, None before the first time
    written: Mutex<Option<u64>>,
}

fn kept_files(dir: &Path, key: &str) -> (PathBuf, PathBuf) {
    let mut hasher = std::hash::DefaultHasher::new();
    key.hash(&mut hasher);
    let name = format!("{:016x}", hasher.finish());
    (
        dir.join(format!("{name}.json")),
        dir.join(format!("{name}.body")),
    )
}

impl Cache {
    fn new(dir: Option<PathBuf>, covers: Option<PathBuf>) -> Self {
        Self {
            dir,
            covers,
            written: Mutex::new(None),
        }
    }

    async fn get(&self, key: &str) -> Option<(Meta, Vec<u8>)> {
        for dir in [&self.covers, &self.dir].into_iter().flatten() {
            let (meta_file, body_file) = kept_files(dir, key);
            let Ok(meta) = tokio::fs::read(&meta_file).await else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<Meta>(&meta) else {
                continue;
            };
            let Ok(body) = tokio::fs::read(&body_file).await else {
                continue;
            };
            if meta.immutable {
                // Seen now, so it goes later
                tokio::task::spawn_blocking(move || touch(&body_file));
            }
            return Some((meta, body));
        }
        None
    }

    /// Body first, a meta file means it's whole
    async fn put(&self, key: &str, meta: &Meta, body: &[u8]) {
        let dir = if meta.immutable {
            &self.covers
        } else {
            &self.dir
        };
        let Some(dir) = dir else {
            return;
        };
        let (meta_file, body_file) = kept_files(dir, key);
        let written = async {
            tokio::fs::create_dir_all(dir).await?;
            tokio::fs::remove_file(&meta_file).await.ok();
            tokio::fs::write(&body_file, body).await?;
            tokio::fs::write(&meta_file, serde_json::to_vec(meta).unwrap_or_default()).await
        };
        if let Err(err) = written.await {
            tracing::warn!("couldn't keep {key}: {err}");
        }
        if meta.immutable && self.time_to_make_room(body.len() as u64) {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || make_room(&dir, MAX_COVERS));
        }
    }

    fn time_to_make_room(&self, wrote: u64) -> bool {
        let mut written = self.written.lock().unwrap();
        let total = written.map(|w| w + wrote);
        let now = total.is_none_or(|w| w >= COVERS_CHECK);
        *written = Some(if now { 0 } else { total.unwrap_or(0) });
        now
    }

    /// Another login's, so none of it's this one's
    async fn clear(&self) {
        if let Some(dir) = &self.dir {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
    }
}

/// Once a day is enough to tell what's not looked at any more
fn touch(file: &Path) {
    let old = std::fs::metadata(file)
        .and_then(|m| m.modified())
        .is_ok_and(|at| {
            at.elapsed()
                .is_ok_and(|e| e > Duration::from_secs(24 * 60 * 60))
        });
    if old && let Ok(file) = std::fs::File::options().append(true).open(file) {
        file.set_modified(std::time::SystemTime::now()).ok();
    }
}

/// Covers not seen for longest go until the rest fit
fn make_room(dir: &Path, max: u64) {
    let mut bodies: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "body"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = bodies.iter().map(|(_, len, _)| len).sum();
    bodies.sort();
    for (_, len, body) in bodies {
        if total <= max {
            break;
        }
        std::fs::remove_file(body.with_extension("json")).ok();
        if std::fs::remove_file(&body).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(immutable: bool) -> Meta {
        Meta {
            status: 200,
            etag: None,
            immutable,
            headers: Vec::new(),
        }
    }

    #[tokio::test]
    async fn covers_outlive_the_login() {
        let dir = std::env::temp_dir().join(format!("app-cache-{}", std::process::id()));
        let covers = dir.join("covers");
        let cache = Cache::new(Some(dir.join("http")), Some(covers.clone()));
        cache.put("/api/assets/1", &meta(true), b"cover").await;
        cache.put("/api/library", &meta(false), b"library").await;
        assert_eq!(cache.get("/api/library").await.unwrap().1, b"library");
        cache.clear().await;
        assert!(cache.get("/api/library").await.is_none());
        assert_eq!(cache.get("/api/assets/1").await.unwrap().1, b"cover");

        // The one not seen for longest goes
        cache.put("/api/assets/2", &meta(true), b"other").await;
        let (_, first) = kept_files(&covers, "/api/assets/1");
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(1000);
        let file = std::fs::File::options().append(true).open(first).unwrap();
        file.set_modified(long_ago).unwrap();
        make_room(&covers, 5);
        assert!(cache.get("/api/assets/1").await.is_none());
        assert_eq!(cache.get("/api/assets/2").await.unwrap().1, b"other");
        std::fs::remove_dir_all(dir).ok();
    }
}

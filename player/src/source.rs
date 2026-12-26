//! A song streamed over http into a store of downloaded byte ranges.
//! Readers share the store, so seeking or starting over reuses what's
//! downloaded, and only missing bytes are fetched, ahead of the reader. In
//! big pieces with nothing open in between, so the phone's radio can sleep.
//! Written to the cache as it comes, which also has what memory let go of

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use moq_radio::symphonia::core::io::{self as sio, ErrorType, MediaSource, SeekFrom};
use reqwest::{
    Response, StatusCode, Url,
    header::{CONTENT_RANGE, ETAG, RANGE},
};
use tokio::{runtime::Handle, sync::Notify, task::JoinHandle};

use crate::{
    cache::{Partial, Parts, Ranges, SongCache},
    net::{Backoff, Failure, FetchError, Net, is_gateway_error, is_page},
};

/// Most downloaded past the reader. A whole lossy song, minutes of flac
pub const AHEAD: u64 = 10 * 1024 * 1024;
/// For songs up next, enough to start right away
pub const PRELOAD_AHEAD: u64 = 4 * 1024 * 1024;
/// Most kept per song, what's furthest behind goes first
const KEEP: u64 = 32 * 1024 * 1024;
/// Read from the cache at once
const FROM_DISK: u64 = 256 * 1024;
/// Always kept, it's read again whenever the song is opened
const HEAD: u64 = 1024 * 1024;
/// Tries at a request in a row before giving up, phones drop connections
const TRIES: u32 = 4;
/// For a response to start, a dead connection never answers
const ANSWER: Duration = Duration::from_secs(8);

/// Waits longer each try
async fn backoff(tries: u32) {
    tokio::time::sleep(Duration::from_secs(u64::from(tries))).await;
}

/// One song's downloaded bytes
pub struct Store {
    net: Arc<Net>,
    /// Where it was opened, readers may be on another
    runtime: Handle,
    /// As asked for, to start over from when `url` stops working
    origin: Url,
    /// After redirects, e.g. a presigned S3 url, so later requests skip the server
    url: Url,
    pub len: u64,
    etag: Option<String>,
    /// Everything downloaded, on disk
    disk: Option<Arc<Partial>>,
    ahead: AtomicU64,
    state: Mutex<State>,
    /// Bytes arrived, or a download ended
    arrived: Arc<Notify>,
    /// The reader moved, or wants more ahead
    taken: Arc<Notify>,
    /// Played, so a dropped connection is waited out. Paused, it isn't
    wanted: AtomicBool,
}

#[derive(Default)]
struct State {
    /// By offset, never overlapping
    chunks: BTreeMap<u64, bytes::Bytes>,
    size: u64,
    /// Where the latest read was
    reader: u64,
    download: Option<Download>,
    downloads: u64,
    error: Option<FetchError>,
    /// Why reading last gave up
    failed: Option<Failure>,
}

struct Download {
    id: u64,
    /// The next byte it'll get
    at: u64,
    task: JoinHandle<()>,
}

impl Drop for Download {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl State {
    /// The end of the run of bytes in memory `pos` is in
    fn in_memory_to(&self, pos: u64) -> u64 {
        let mut end = match self.chunks.range(..=pos).next_back() {
            Some((&start, chunk)) if pos < start + chunk.len() as u64 => start + chunk.len() as u64,
            _ => return pos,
        };
        while let Some(chunk) = self.chunks.get(&end) {
            end += chunk.len() as u64;
        }
        end
    }

    /// Drops what's furthest behind `pos` past `KEEP`, except the head
    fn evict(&mut self, pos: u64) {
        while self.size > KEEP {
            let Some((&start, chunk)) = self.chunks.range(HEAD..).next() else {
                return;
            };
            if start + chunk.len() as u64 > pos {
                return;
            }
            self.size -= chunk.len() as u64;
            self.chunks.remove(&start);
        }
    }
}

impl Store {
    /// Starts downloading from the beginning, which also says how long it is.
    /// Stays up to `ahead` bytes ahead of reading. Only `ahead` is asked for,
    /// so the connection is free for the next piece instead of hung up on.
    /// Goes on from the parts in `cache`, if they're still of the same file
    pub async fn open(
        net: Arc<Net>,
        url: Url,
        ahead: u64,
        cache: Option<Arc<SongCache>>,
    ) -> Result<Arc<Self>, FetchError> {
        let mut parts = cache.as_ref().and_then(|c| c.parts(&url));
        let mut tries = 1;
        let (res, from) = loop {
            // The first byte missing. There's always a request, to see it hasn't changed
            let from = parts
                .as_ref()
                .map_or(0, |p| p.ranges.end_of(0).min(p.len - 1));
            // Enough is there to start, just look
            let to = if from >= ahead { from + 1 } else { ahead };
            match request(&net, &url, from, Some(to), tries > 1, true).await {
                Ok(res) => {
                    let same = parts
                        .as_ref()
                        .is_some_and(|p| total(&res) == Some(p.len) && etag(&res) == p.etag);
                    if !same {
                        parts = None;
                    }
                    if same || from == 0 {
                        break (res, from);
                    }
                    // All of it when the server ignored the range
                    if res.status() == StatusCode::OK {
                        break (res, 0);
                    }
                }
                // It may be shorter now
                Err(err) if parts.is_some() && !err.transient() => {
                    tracing::debug!("not going on with {url}: {err}");
                    parts = None;
                }
                Err(err) if err.transient() && tries < TRIES => {
                    tracing::debug!("opening {url} failed, try {tries}: {err}");
                    backoff(tries).await;
                    tries += 1;
                }
                Err(err) => return Err(err),
            }
        };
        let len = total(&res).or(res.content_length()).ok_or_else(|| {
            FetchError::new(
                Failure::Refused,
                "the server didn't say how long the song is",
            )
        })?;
        let parts = parts.unwrap_or_else(|| Parts {
            len,
            etag: etag(&res),
            ranges: Ranges::default(),
        });
        let etag = etag(&res);
        let disk = cache.and_then(|c| c.partial(&url, parts)).map(Arc::new);
        let store = Arc::new(Self {
            net,
            runtime: Handle::current(),
            disk,
            origin: url,
            url: res.url().clone(),
            len,
            etag,
            ahead: AtomicU64::new(ahead),
            state: Mutex::default(),
            arrived: Arc::default(),
            taken: Arc::default(),
            wanted: AtomicBool::new(true),
        });
        let mut state = store.state.lock().unwrap();
        state.download = Some(store.spawn_download(&mut state, from, Some(res)));
        drop(state);
        Ok(store)
    }

    /// A reader from the start
    pub fn reader(self: &Arc<Self>) -> Reader {
        Reader {
            store: self.clone(),
            pos: 0,
        }
    }

    /// Whether it's being played, a dropped connection is only waited out then
    pub fn set_wanted(&self, wanted: bool) {
        self.wanted.store(wanted, Ordering::Relaxed);
        self.arrived.notify_one();
    }

    /// Why reading it last gave up
    pub fn failure(&self) -> Option<Failure> {
        self.state.lock().unwrap().failed
    }

    /// e.g. more once a preloaded song plays
    pub fn set_ahead(&self, ahead: u64) {
        self.ahead.store(ahead, Ordering::Relaxed);
        self.taken.notify_one();
    }

    /// The next byte to read isn't here
    pub fn starved(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.reader < self.len && self.run_end(&state, state.reader) <= state.reader
    }

    /// Downloaded past the reader, up to here
    pub fn downloaded_to(&self) -> u64 {
        let state = self.state.lock().unwrap();
        self.run_end(&state, state.reader)
    }

    /// The end of the downloaded run `pos` is in
    pub fn downloaded_from(&self, pos: u64) -> u64 {
        self.run_end(&self.state.lock().unwrap(), pos)
    }

    /// The same, in memory or on disk
    fn run_end(&self, state: &State, pos: u64) -> u64 {
        let mut end = pos;
        loop {
            let mut next = state.in_memory_to(end);
            if let Some(disk) = &self.disk {
                next = disk.end_of(next);
            }
            if next == end {
                return end;
            }
            end = next;
        }
    }

    /// Where downloaded bytes start, from `at` on
    fn next_downloaded(&self, state: &State, at: u64) -> Option<u64> {
        let memory = state.chunks.range(at..).next().map(|(&start, _)| start);
        let disk = self.disk.as_ref().and_then(|d| d.next_from(at));
        memory.into_iter().chain(disk).min()
    }

    /// Puts a piece from disk in memory. False if it isn't there
    fn load(&self, pos: u64) -> bool {
        let Some(mut bytes) = self.disk.as_ref().and_then(|d| d.read(pos, FROM_DISK)) else {
            return false;
        };
        let mut state = self.state.lock().unwrap();
        if state.in_memory_to(pos) > pos {
            return true;
        }
        if let Some((&next, _)) = state.chunks.range(pos..).next() {
            bytes.truncate((next - pos) as usize);
        }
        state.size += bytes.len() as u64;
        state.chunks.insert(pos, bytes.into());
        true
    }

    /// Whether it's a whole song in the cache now
    pub fn kept(&self) -> bool {
        self.disk.as_ref().is_some_and(|d| d.is_whole())
    }

    /// Makes sure the bytes after `pos`'s downloaded run are coming
    fn keep_downloading(self: &Arc<Self>, state: &mut State, pos: u64) {
        let end = self.run_end(state, pos);
        if end >= self.len || end - pos >= self.ahead.load(Ordering::Relaxed) {
            return;
        }
        if state.download.as_ref().is_some_and(|d| d.at == end) {
            return;
        }
        // Replacing one elsewhere aborts it
        state.download = Some(self.spawn_download(state, end, None));
    }

    fn spawn_download(
        self: &Arc<Self>,
        state: &mut State,
        from: u64,
        res: Option<Response>,
    ) -> Download {
        state.downloads += 1;
        let id = state.downloads;
        tracing::debug!("downloading {} from byte {from}", self.url);
        let task = self.runtime.spawn(download(
            Arc::downgrade(self),
            id,
            self.net.clone(),
            [self.url.clone(), self.origin.clone()],
            self.taken.clone(),
            from,
            res,
        ));
        Download { id, at: from, task }
    }
}

/// Bytes `from..to`, `to` within the song since servers may not cut it
/// short. `retry` after one failed, a new pool then in case it was a dead
/// connection. `server` when it's asked, not the storage behind it
async fn request(
    net: &Net,
    url: &Url,
    from: u64,
    to: Option<u64>,
    retry: bool,
    server: bool,
) -> Result<Response, FetchError> {
    let client = if retry { net.fresh() } else { net.client() };
    let last = to.map(|to| (to.max(from + 1) - 1).to_string());
    let send = client
        .get(url.clone())
        .header(RANGE, format!("bytes={from}-{}", last.unwrap_or_default()))
        .send();
    let res = tokio::time::timeout(ANSWER, send)
        .await
        .map_err(|_| FetchError::new(Failure::Transient, "no answer"))?
        .map_err(|e| FetchError::new(Failure::Transient, e.without_url().to_string()))?;
    let status = res.status();
    if is_page(&res) {
        return Err(FetchError::new(
            Failure::Transient,
            "a web page came instead",
        ));
    }
    if server && !is_gateway_error(status) {
        net.reach().answered();
    }
    if !status.is_success() {
        return Err(FetchError::new(
            Failure::of_status(status),
            format!("{status} from {}", url.path()),
        ));
    }
    Ok(res)
}

/// How long the whole song is, from a ranged response
fn total(res: &Response) -> Option<u64> {
    let range = res.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    range.rsplit('/').next()?.parse().ok()
}

fn etag(res: &Response) -> Option<String> {
    Some(res.headers().get(ETAG)?.to_str().ok()?.to_string())
}

/// Where a ranged response ends
fn range_end(res: &Response) -> Option<u64> {
    let range = res.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let (_, last) = range.split_once('/')?.0.split_once('-')?;
    Some(last.parse::<u64>().ok()? + 1)
}

/// Fills the store from `from` until it reaches bytes it already has or the
/// end. Fetches up to `ahead` past the reader, then waits for half of that to
/// be read before the next piece. A dropped connection is picked up where it
/// stopped, through the server after the first retry in case a redirect expired
async fn download(
    store: Weak<Store>,
    id: u64,
    net: Arc<Net>,
    [mut url, origin]: [Url; 2],
    taken: Arc<Notify>,
    from: u64,
    mut res: Option<Response>,
) {
    let fail = |err: FetchError| {
        if err.transient() {
            net.reach().check();
        }
        if let Some(store) = store.upgrade() {
            let mut state = store.state.lock().unwrap();
            if state.download.as_ref().is_some_and(|d| d.id == id) {
                state.error = Some(err);
                // Dropping ourselves would abort this task mid-cleanup
                std::mem::forget(state.download.take());
            }
            drop(state);
            store.arrived.notify_one();
        }
    };
    let Some((len, version)) = store.upgrade().map(|s| (s.len, s.etag.clone())) else {
        return;
    };
    let mut at = from;
    // Failures since bytes last came
    let mut tries = 0;
    loop {
        let mut body = match res.take() {
            Some(res) => res,
            None => {
                // Wait for room for a big piece
                let to = loop {
                    let room = taken.notified();
                    let Some(store) = store.upgrade() else {
                        return;
                    };
                    let (reader, next) = {
                        let state = store.state.lock().unwrap();
                        (state.reader, store.next_downloaded(&state, at))
                    };
                    let ahead = store.ahead.load(Ordering::Relaxed);
                    if at < reader + ahead / 2 {
                        // Not what's there already
                        break (reader + ahead).min(next.unwrap_or(len)).min(len);
                    }
                    drop(store);
                    room.await;
                };
                let from = if tries == 0 { &url } else { &origin };
                match request(&net, from, at, Some(to), tries > 0, *from == origin).await {
                    Ok(res) if etag(&res) != version || total(&res).is_some_and(|t| t != len) => {
                        let message = "it changed on the server";
                        return fail(FetchError::new(Failure::Changed, message));
                    }
                    Ok(res)
                        if res.status() == StatusCode::PARTIAL_CONTENT
                            || (at == 0 && res.status() == StatusCode::OK) =>
                    {
                        url = res.url().clone();
                        res
                    }
                    Ok(res) => {
                        let status = res.status();
                        let message = format!("{status} for a range");
                        return fail(FetchError::new(Failure::of_status(status), message));
                    }
                    Err(err) => {
                        let expired = *from != origin;
                        tries += 1;
                        if !(err.transient() || expired) || tries >= TRIES {
                            return fail(err);
                        }
                        tracing::debug!("downloading {from} failed, try {tries}: {err}");
                        backoff(tries).await;
                        continue;
                    }
                }
            }
        };
        // All of it when the server ignored the range
        let end = range_end(&body).unwrap_or(len).min(len);
        loop {
            // Far enough ahead with no end in sight, hang up and come back later
            {
                let Some(store) = store.upgrade() else {
                    return;
                };
                let reader = store.state.lock().unwrap().reader;
                if at >= reader + store.ahead.load(Ordering::Relaxed) {
                    break;
                }
            }
            let chunk = match body.chunk().await {
                Ok(None) if at < end => Err("it ended early".to_string()),
                res => res.map_err(|e| e.to_string()),
            }
            .map_err(|e| FetchError::new(Failure::Transient, e));
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(err) => {
                    tries += 1;
                    if tries >= TRIES {
                        return fail(err);
                    }
                    tracing::debug!("download of {url} dropped at {at}, try {tries}: {err}");
                    backoff(tries).await;
                    break;
                }
            };
            let Some(store) = store.upgrade() else {
                return;
            };
            let mut state = store.state.lock().unwrap();
            // Replaced, and about to be aborted
            if !state.download.as_ref().is_some_and(|d| d.id == id) {
                return;
            }
            // Stop at the end, or where downloaded bytes start
            let next = store.next_downloaded(&state, at);
            let mut got = None;
            // The piece asked for came, maybe not all of the song
            let piece_done = chunk.is_none();
            let mut finished = piece_done && (at >= len || next == Some(at));
            if let Some(mut bytes) = chunk {
                if let Some(next) = next
                    && at + bytes.len() as u64 >= next
                {
                    bytes.truncate((next - at) as usize);
                    finished = true;
                }
                if !bytes.is_empty() {
                    tries = 0;
                    state.size += bytes.len() as u64;
                    state.chunks.insert(at, bytes.clone());
                    got = Some((at, bytes.clone()));
                    at += bytes.len() as u64;
                }
            }
            if finished {
                std::mem::forget(state.download.take());
            } else if let Some(download) = &mut state.download {
                download.at = at;
            }
            drop(state);
            store.arrived.notify_one();
            if let Some(disk) = &store.disk {
                let disk = disk.clone();
                if got.is_some_and(|(at, bytes)| disk.write(at, &bytes)) {
                    tokio::task::spawn_blocking(move || disk.finish());
                } else if finished {
                    tokio::task::spawn_blocking(move || disk.save());
                }
            }
            if finished {
                return;
            }
            if piece_done {
                break;
            }
        }
        // Waiting for the reader now, and the app may be gone before it's dropped
        if let Some(disk) = store.upgrade().and_then(|s| s.disk.clone()) {
            tokio::task::spawn_blocking(move || disk.save());
        }
    }
}

/// Reads a song from its store, with its own position
pub struct Reader {
    store: Arc<Store>,
    pos: u64,
}

impl ErrorType for Reader {
    type Error = sio::Error;
}

#[async_trait::async_trait]
impl sio::Read for Reader {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, sio::Error> {
        if out.is_empty() || self.pos >= self.store.len {
            return Ok(0);
        }
        let store = self.store.clone();
        // An error from before this read may be long stale, try once more first
        let mut waited = false;
        // While the connection's down
        let mut backoff: Option<Backoff> = None;
        loop {
            let arrived = store.arrived.notified();
            let retry_in = {
                let mut state = store.state.lock().unwrap();
                state.reader = self.pos;
                let have = state
                    .chunks
                    .range(..=self.pos)
                    .next_back()
                    .filter(|(start, chunk)| self.pos < **start + chunk.len() as u64)
                    .map(|(&start, chunk)| chunk.slice((self.pos - start) as usize..));
                if let Some(have) = have {
                    let n = out.len().min(have.len());
                    out[..n].copy_from_slice(&have[..n]);
                    self.pos += n as u64;
                    state.reader = self.pos;
                    state.failed = None;
                    store.keep_downloading(&mut state, self.pos);
                    state.evict(self.pos);
                    drop(state);
                    store.taken.notify_one();
                    return Ok(n);
                }
                if store
                    .disk
                    .as_ref()
                    .is_some_and(|d| d.end_of(self.pos) > self.pos)
                {
                    drop(state);
                    store.load(self.pos);
                    continue;
                }
                match state.error.take() {
                    // Waited out while playing, what's decoded ahead plays meanwhile
                    Some(err)
                        if waited && err.transient() && store.wanted.load(Ordering::Relaxed) =>
                    {
                        match backoff.get_or_insert_default().next_wait() {
                            Some(wait) => Some(wait),
                            None => {
                                state.failed = Some(err.failure);
                                return Err(sio::Error::other(format!(
                                    "the connection stayed down: {err}"
                                )));
                            }
                        }
                    }
                    // The next read tries again
                    Some(err) if waited => {
                        state.failed = Some(err.failure);
                        return Err(sio::Error::other(err.message));
                    }
                    _ => {
                        store.keep_downloading(&mut state, self.pos);
                        None
                    }
                }
            };
            if let Some(wait) = retry_in {
                tracing::debug!("connection lost, trying again in {wait:?}");
                tokio::time::sleep(wait).await;
                waited = false;
                continue;
            }
            store.taken.notify_one();
            arrived.await;
            waited = true;
        }
    }
}

#[async_trait::async_trait]
impl sio::Seek for Reader {
    /// Just moves, reading fetches what's missing
    async fn seek(&mut self, spec: SeekFrom) -> Result<u64, sio::Error> {
        let len = self.store.len;
        let target = match spec {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        }
        .filter(|&target| target <= len)
        .ok_or_else(|| sio::Error::new(sio::ErrorKind::InvalidInput, "seek out of range"))?;
        self.pos = target;
        Ok(target)
    }
}

#[async_trait::async_trait]
impl MediaSource for Reader {
    async fn is_seekable(&self) -> bool {
        true
    }

    async fn byte_len(&self) -> Option<u64> {
        Some(self.store.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sio::Read as _;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    const BODY: &[u8] = b"the whole song, byte by byte";

    /// Ranges asked for, last byte included
    type Asked = Arc<Mutex<Vec<(usize, usize)>>>;

    /// Answers range requests for `BODY`, or a url nothing answers when `up` is false
    async fn server(up: bool) -> (Url, Asked) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/song", listener.local_addr().unwrap())).unwrap();
        let asked = Asked::default();
        if !up {
            return (url, asked);
        }
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    let (from, to) = request
                        .lines()
                        .find_map(|l| l.strip_prefix("range: bytes="))
                        .and_then(|r| r.split_once('-'))
                        .map(|(from, to)| (from.parse().unwrap(), to.parse().ok()))
                        .unwrap_or((0, None));
                    let to = to.unwrap_or(BODY.len() - 1);
                    log.lock().unwrap().push((from, to));
                    let part = &BODY[from..=to];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\ncontent-length: {}\r\ncontent-range: bytes {from}-{to}/{}\r\nconnection: close\r\n\r\n",
                        part.len(),
                        BODY.len()
                    );
                    socket.write_all(head.as_bytes()).await.ok();
                    socket.write_all(part).await.ok();
                });
            }
        });
        (url, asked)
    }

    /// Nothing downloaded, and a download that failed a while ago
    fn failed_earlier(url: Url) -> Arc<Store> {
        let down = FetchError::new(Failure::Transient, "the network was down");
        fresh(url, AHEAD, Some(down))
    }

    fn fresh(url: Url, ahead: u64, error: Option<FetchError>) -> Arc<Store> {
        Arc::new(Store {
            runtime: Handle::current(),
            net: Arc::new(Net::new(reqwest::Client::new)),
            origin: url.clone(),
            url,
            len: BODY.len() as u64,
            etag: None,
            disk: None,
            ahead: AtomicU64::new(ahead),
            state: Mutex::new(State {
                error,
                ..Default::default()
            }),
            arrived: Arc::default(),
            taken: Arc::default(),
            wanted: AtomicBool::new(true),
        })
    }

    #[tokio::test]
    async fn an_old_error_downloads_again() {
        let store = failed_earlier(server(true).await.0);
        assert_eq!(read_all(&store, 64).await, BODY);
    }

    async fn read_all(store: &Arc<Store>, at_once: usize) -> Vec<u8> {
        let mut reader = store.reader();
        let mut got = Vec::new();
        let mut buf = vec![0; at_once];
        while got.len() < BODY.len() {
            let n = reader.read(&mut buf).await.expect("downloads");
            got.extend_from_slice(&buf[..n]);
        }
        got
    }

    #[tokio::test]
    async fn downloads_in_big_pieces() {
        let (url, asked) = server(true).await;
        let store = fresh(url, 8, None);
        assert_eq!(read_all(&store, 1).await, BODY);
        let asked = asked.lock().unwrap().clone();
        assert!(asked.len() > 1, "{asked:?}");
        let mut next = 0;
        for (from, to) in asked {
            assert_eq!(from, next, "in order");
            // At least half of `ahead`, or the rest of the song
            assert!(to - from + 1 > 4 || to == BODY.len() - 1, "{from}-{to}");
            next = to + 1;
        }
    }

    #[tokio::test]
    async fn failing_again_is_an_error() {
        // The connection staying down is waited out first
        let store = failed_earlier(server(false).await.0);
        let mut buf = [0; 64];
        assert!(store.reader().read(&mut buf).await.is_err());
    }

    #[tokio::test]
    async fn a_missing_song_isnt_tried_again() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/song", listener.local_addr().unwrap())).unwrap();
        let tries = Arc::new(AtomicU64::new(0));
        let counted = tries.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::Relaxed);
                let mut buf = vec![0; 4096];
                let _ = socket.read(&mut buf).await;
                let head =
                    "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                socket.write_all(head.as_bytes()).await.ok();
            }
        });
        let net = Arc::new(Net::new(reqwest::Client::new));
        let err = Store::open(net, url, AHEAD, None).await.err().unwrap();
        assert_eq!(err.failure, Failure::Gone);
        assert_eq!(tries.load(Ordering::Relaxed), 1);
    }

    /// Serves `body` with this etag, noting ranges asked for
    async fn versioned(body: Vec<u8>, etag: Arc<Mutex<&'static str>>) -> (Url, Asked) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/song", listener.local_addr().unwrap())).unwrap();
        let asked = Asked::default();
        let (log, body) = (asked.clone(), Arc::new(body));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let range = request
                    .lines()
                    .find_map(|l| l.strip_prefix("range: bytes="))
                    .unwrap();
                let (from, to) = range.split_once('-').unwrap();
                let from: usize = from.parse().unwrap();
                let to = to.parse().unwrap_or(usize::MAX).min(body.len() - 1);
                log.lock().unwrap().push((from, to));
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\netag: {}\r\ncontent-length: {}\r\ncontent-range: bytes {from}-{to}/{}\r\nconnection: close\r\n\r\n",
                    etag.lock().unwrap(),
                    to - from + 1,
                    body.len()
                );
                let body = body.clone();
                tokio::spawn(async move {
                    socket.write_all(head.as_bytes()).await.ok();
                    socket.write_all(&body[from..=to]).await.ok();
                });
            }
        });
        (url, asked)
    }

    fn song_cache(name: &str) -> Arc<SongCache> {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Arc::new(SongCache::new(dir, u64::MAX))
    }

    async fn read_from(store: &Arc<Store>, at: u64, n: usize) -> Vec<u8> {
        let mut reader = store.reader();
        reader.pos = at;
        let mut got = vec![0; n];
        let mut done = 0;
        while done < n {
            done += reader.read(&mut got[done..]).await.expect("downloads");
        }
        got
    }

    async fn until(what: impl Fn() -> bool) {
        for _ in 0..500 {
            if what() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it never happened");
    }

    #[tokio::test]
    async fn a_skipped_song_goes_on_where_it_was() {
        let etag = Arc::new(Mutex::new("1"));
        let (url, asked) = versioned(BODY.to_vec(), etag.clone()).await;
        let cache = song_cache("skipped");
        let open = async |ahead| {
            let net = Arc::new(Net::new(reqwest::Client::new));
            Store::open(net, url.clone(), ahead, Some(cache.clone()))
                .await
                .unwrap()
        };
        let store = open(8).await;
        until(|| store.downloaded_from(0) == 8).await;
        until(|| cache.parts(&url).is_some()).await;
        drop(store);

        // The rest only, then it's a whole song
        asked.lock().unwrap().clear();
        let store = open(1000).await;
        assert_eq!(read_from(&store, 0, BODY.len()).await, BODY);
        assert_eq!(*asked.lock().unwrap(), [(8, BODY.len() - 1)]);
        until(|| store.kept()).await;
        assert_eq!(std::fs::read(cache.get(&url).unwrap()).unwrap(), BODY);
        std::fs::remove_dir_all(cache.get(&url).unwrap().parent().unwrap()).ok();
    }

    #[tokio::test]
    async fn parts_of_an_edited_song_arent_used() {
        let etag = Arc::new(Mutex::new("1"));
        let (url, asked) = versioned(BODY.to_vec(), etag.clone()).await;
        let cache = song_cache("edited");
        let net = || Arc::new(Net::new(reqwest::Client::new));
        let store = Store::open(net(), url.clone(), 8, Some(cache.clone())).await;
        let store = store.unwrap();
        until(|| cache.parts(&url).is_some()).await;
        drop(store);
        *etag.lock().unwrap() = "2";
        asked.lock().unwrap().clear();
        let store = Store::open(net(), url.clone(), 1000, Some(cache.clone())).await;
        let store = store.unwrap();
        assert_eq!(read_from(&store, 0, BODY.len()).await, BODY);
        assert_eq!(asked.lock().unwrap().last(), Some(&(0, BODY.len() - 1)));
    }

    #[tokio::test]
    async fn big_and_seeked_songs_are_kept() {
        let body: Vec<u8> = (0..KEEP as usize + 9_000_000)
            .map(|i| (i / 999) as u8)
            .collect();
        let (url, asked) = versioned(body.clone(), Arc::new(Mutex::new("1"))).await;
        let cache = song_cache("big");
        let net = Arc::new(Net::new(reqwest::Client::new));
        let store = Store::open(net, url.clone(), AHEAD, Some(cache.clone())).await;
        let store = store.unwrap();
        // The end first, then from the start up to it
        let last = body.len() - 1000;
        assert!(read_from(&store, last as u64, 1000).await == body[last..]);
        assert!(read_from(&store, 0, body.len()).await == body);
        until(|| store.kept()).await;
        assert!(std::fs::read(cache.get(&url).unwrap()).unwrap() == body);
        // Memory let go of this, disk has it
        asked.lock().unwrap().clear();
        assert!(read_from(&store, 2_000_000, 5000).await == body[2_000_000..2_005_000]);
        assert!(asked.lock().unwrap().is_empty());
        std::fs::remove_dir_all(cache.get(&url).unwrap().parent().unwrap()).ok();
    }
}

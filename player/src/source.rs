//! A song streamed over http into a store of downloaded byte ranges.
//! Readers share the store, so seeking or starting over reuses what's
//! downloaded, and only missing bytes are fetched, ahead of the reader. In
//! big pieces with nothing open in between, so the phone's radio can sleep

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
    header::{CONTENT_RANGE, RANGE},
};
use tokio::{sync::Notify, task::JoinHandle};

use crate::net::{Backoff, Failure, FetchError, Net};

/// Most downloaded past the reader. A whole lossy song, minutes of flac
pub const AHEAD: u64 = 10 * 1024 * 1024;
/// For songs up next, enough to start right away
pub const PRELOAD_AHEAD: u64 = 4 * 1024 * 1024;
/// Most kept per song, what's furthest behind goes first
const KEEP: u64 = 32 * 1024 * 1024;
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
    /// As asked for, to start over from when `url` stops working
    origin: Url,
    /// After redirects, e.g. a presigned S3 url, so later requests skip the server
    url: Url,
    pub len: u64,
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
    /// Downloaded from the start up to here, with no gap
    prefix: u64,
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
    /// The end of the downloaded run of bytes `pos` is in
    fn downloaded_to(&self, pos: u64) -> u64 {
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
            self.prefix = self.prefix.min(start);
            self.chunks.remove(&start);
        }
    }
}

impl Store {
    /// Starts downloading from the beginning, which also says how long it is.
    /// Stays up to `ahead` bytes ahead of reading. Only `ahead` is asked for,
    /// so the connection is free for the next piece instead of hung up on
    pub async fn open(net: Arc<Net>, url: Url, ahead: u64) -> Result<Arc<Self>, FetchError> {
        let mut tries = 1;
        let res = loop {
            match request(&net, &url, 0, Some(ahead), tries > 1).await {
                Ok(res) => break res,
                Err(err) if err.transient() && tries < TRIES => {
                    tracing::debug!("opening {url} failed, try {tries}: {err}");
                    backoff(tries).await;
                    tries += 1;
                }
                Err(err) => return Err(err),
            }
        };
        let total = res
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next())
            .and_then(|v| v.parse::<u64>().ok());
        let len = total.or(res.content_length()).ok_or_else(|| {
            FetchError::new(
                Failure::Refused,
                "the server didn't say how long the song is",
            )
        })?;
        let store = Arc::new(Self {
            net,
            origin: url,
            url: res.url().clone(),
            len,
            ahead: AtomicU64::new(ahead),
            state: Mutex::default(),
            arrived: Arc::default(),
            taken: Arc::default(),
            wanted: AtomicBool::new(true),
        });
        let mut state = store.state.lock().unwrap();
        state.download = Some(store.spawn_download(&mut state, 0, Some(res)));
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

    /// Downloaded past the reader, up to here
    pub fn downloaded_to(&self) -> u64 {
        let state = self.state.lock().unwrap();
        state.downloaded_to(state.reader)
    }

    /// The end of the downloaded run `pos` is in
    pub fn downloaded_from(&self, pos: u64) -> u64 {
        self.state.lock().unwrap().downloaded_to(pos)
    }

    /// The whole song, once it's all downloaded and none was let go
    pub fn all(&self) -> Option<Vec<bytes::Bytes>> {
        let state = self.state.lock().unwrap();
        if state.prefix < self.len {
            return None;
        }
        Some(state.chunks.values().cloned().collect())
    }

    /// Makes sure the bytes after `pos`'s downloaded run are coming
    fn keep_downloading(self: &Arc<Self>, state: &mut State, pos: u64) {
        let end = state.downloaded_to(pos);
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
        let task = tokio::spawn(download(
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
/// connection
async fn request(
    net: &Net,
    url: &Url,
    from: u64,
    to: Option<u64>,
    retry: bool,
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
        .map_err(|e| FetchError::new(Failure::Transient, e.to_string()))?;
    let status = res.status();
    if !crate::net::is_gateway_error(status) {
        net.reach().answered();
    }
    if !status.is_success() {
        return Err(FetchError::new(
            Failure::of_status(status),
            format!("{status} from {url}"),
        ));
    }
    Ok(res)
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
    [url, origin]: [Url; 2],
    taken: Arc<Notify>,
    from: u64,
    mut res: Option<Response>,
) {
    let fail = |err: FetchError| {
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
    let Some(len) = store.upgrade().map(|s| s.len) else {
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
                    let reader = store.state.lock().unwrap().reader;
                    let ahead = store.ahead.load(Ordering::Relaxed);
                    if at < reader + ahead / 2 {
                        break (reader + ahead).min(len);
                    }
                    drop(store);
                    room.await;
                };
                let url = if tries == 0 { &url } else { &origin };
                match request(&net, url, at, Some(to), tries > 0).await {
                    Ok(res)
                        if res.status() == StatusCode::PARTIAL_CONTENT
                            || (at == 0 && res.status() == StatusCode::OK) =>
                    {
                        res
                    }
                    Ok(res) => {
                        let status = res.status();
                        let message = format!("{status} for a range");
                        return fail(FetchError::new(Failure::of_status(status), message));
                    }
                    Err(err) => {
                        tries += 1;
                        if !err.transient() || tries >= TRIES {
                            return fail(err);
                        }
                        tracing::debug!("downloading {url} failed, try {tries}: {err}");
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
            let next = state.chunks.range(at..).next().map(|(&start, _)| start);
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
                    while let Some(chunk) = state.chunks.get(&state.prefix) {
                        state.prefix += chunk.len() as u64;
                    }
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
            if finished {
                return;
            }
            if piece_done {
                break;
            }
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
            net: Arc::new(Net::new(reqwest::Client::new)),
            origin: url.clone(),
            url,
            len: BODY.len() as u64,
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
        let err = Store::open(net, url, AHEAD).await.err().unwrap();
        assert_eq!(err.failure, Failure::Gone);
        assert_eq!(tries.load(Ordering::Relaxed), 1);
    }
}

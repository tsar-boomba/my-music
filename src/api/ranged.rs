//! Big downloads over several connections, a range at a time. Some hosts are
//! slow per connection, or only on some requests, so the fast ones take more

use std::{
    io::{self, SeekFrom},
    path::Path,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::future::try_join_all;
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{ACCEPT_RANGES, CONTENT_ENCODING, CONTENT_RANGE, RANGE},
};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

/// Smaller isn't worth it
const MIN_LEN: u64 = 64 * 1024 * 1024;
const CONNECTIONS: usize = 8;
/// Handed out a piece at a time, so faster connections take more of them
const PIECE: u64 = 16 * 1024 * 1024;
/// Once none are left, idle connections take half of the biggest piece still
/// going, so a slow one doesn't hold up the end. Down to pieces this big
const MIN_SPLIT: u64 = 1024 * 1024;
/// Per piece, each resuming where the last stopped
const ATTEMPTS: u32 = 5;
/// A connection this quiet is given up on and tried again
const STALL: Duration = Duration::from_secs(30);

/// HTTP/1 so each request gets its own connection, not a stream of a shared one
pub static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .http1_only()
        .read_timeout(STALL)
        .build()
        .expect("http client")
});

#[derive(Debug)]
pub enum Error {
    /// Said it takes ranges, then didn't
    NotRanged,
    Io(io::Error),
    Http(String),
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// The length to download in ranges, if `res` is worth it
pub fn ranged_len(res: &Response) -> Option<u64> {
    let headers = res.headers();
    let ranges = headers
        .get(ACCEPT_RANGES)
        .is_some_and(|v| v.as_bytes() == b"bytes");
    let len = res.content_length()?;
    (res.status() == StatusCode::OK
        && ranges
        && !headers.contains_key(CONTENT_ENCODING)
        && len >= MIN_LEN)
        .then_some(len)
}

/// Downloads `len` bytes of `url` into `path`, adding to `done` as they arrive.
/// `check` stops it with its error
pub async fn download(
    url: &Url,
    path: &Path,
    len: u64,
    done: &AtomicI64,
    check: impl Fn() -> io::Result<()>,
) -> Result<(), Error> {
    tokio::fs::File::create(path).await?.set_len(len).await?;
    let plan = Mutex::new(Plan {
        next: 0,
        len,
        going: Vec::new(),
    });
    let worker = || async {
        let mut file = tokio::fs::OpenOptions::new().write(true).open(path).await?;
        loop {
            let Some(piece) = plan.lock().unwrap().take() else {
                file.flush().await?;
                return Ok::<_, Error>(());
            };
            fetch(&mut file, url, &piece, done, &check).await?;
            plan.lock().unwrap().finish(&piece);
        }
    };
    try_join_all((0..CONNECTIONS).map(|_| worker())).await?;
    Ok(())
}

/// Bytes `pos..end` to fetch. `end` shrinks when another connection takes over the rest
struct Piece {
    pos: AtomicU64,
    end: AtomicU64,
}

impl Piece {
    fn new(pos: u64, end: u64) -> Arc<Self> {
        Arc::new(Self {
            pos: AtomicU64::new(pos),
            end: AtomicU64::new(end),
        })
    }

    fn left(&self) -> u64 {
        self.end
            .load(Ordering::Relaxed)
            .saturating_sub(self.pos.load(Ordering::Relaxed))
    }
}

struct Plan {
    /// Where nothing's handed out yet
    next: u64,
    len: u64,
    going: Vec<Arc<Piece>>,
}

impl Plan {
    fn take(&mut self) -> Option<Arc<Piece>> {
        let piece = if self.next < self.len {
            let start = self.next;
            self.next = (start + PIECE).min(self.len);
            Piece::new(start, self.next)
        } else {
            let behind = self.going.iter().max_by_key(|p| p.left())?;
            let left = behind.left();
            if left < 2 * MIN_SPLIT {
                return None;
            }
            // Its connection stops at mid. Bytes it writes past that are
            // the same ones, so racing it is harmless
            let end = behind.end.load(Ordering::Relaxed);
            let mid = end - left / 2;
            behind.end.store(mid, Ordering::Relaxed);
            Piece::new(mid, end)
        };
        self.going.push(piece.clone());
        Some(piece)
    }

    fn finish(&mut self, piece: &Arc<Piece>) {
        self.going.retain(|p| !Arc::ptr_eq(p, piece));
    }
}

async fn fetch(
    file: &mut tokio::fs::File,
    url: &Url,
    piece: &Piece,
    done: &AtomicI64,
    check: &impl Fn() -> io::Result<()>,
) -> Result<(), Error> {
    let mut attempt = 1;
    loop {
        match fetch_once(file, url, piece, done, check).await {
            Err(Error::Http(err)) if attempt < ATTEMPTS => {
                tracing::debug!("range of {url} failed, try {attempt}: {err}");
                tokio::time::sleep(Duration::from_secs(attempt.into())).await;
                attempt += 1;
            }
            res => return res,
        }
    }
}

async fn fetch_once(
    file: &mut tokio::fs::File,
    url: &Url,
    piece: &Piece,
    done: &AtomicI64,
    check: &impl Fn() -> io::Result<()>,
) -> Result<(), Error> {
    let http = |e: reqwest::Error| Error::Http(e.to_string());
    let mut pos = piece.pos.load(Ordering::Relaxed);
    let end = piece.end.load(Ordering::Relaxed);
    if pos >= end {
        return Ok(());
    }
    let mut res = CLIENT
        .get(url.clone())
        .header(RANGE, format!("bytes={pos}-{}", end - 1))
        .send()
        .await
        .map_err(http)?;
    match res.status() {
        StatusCode::PARTIAL_CONTENT => {}
        status if status.is_success() => return Err(Error::NotRanged),
        status => return Err(Error::Http(status.to_string())),
    }
    // bytes start-end/len
    let start = res
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("bytes ")?
                .split('-')
                .next()?
                .parse::<u64>()
                .ok()
        });
    if start != Some(pos) {
        return Err(Error::NotRanged);
    }

    file.seek(SeekFrom::Start(pos)).await?;
    while let Some(mut chunk) = res.chunk().await.map_err(http)? {
        check()?;
        // Another connection may have taken the rest
        let end = piece.end.load(Ordering::Relaxed);
        if pos >= end {
            return Ok(());
        }
        chunk.truncate(chunk.len().min((end - pos) as usize));
        file.write_all(&chunk).await?;
        pos += chunk.len() as u64;
        piece.pos.store(pos, Ordering::Relaxed);
        done.fetch_add(chunk.len() as i64, Ordering::Relaxed);
    }
    if pos < piece.end.load(Ordering::Relaxed) {
        return Err(Error::Http("connection ended early".into()));
    }
    Ok(())
}

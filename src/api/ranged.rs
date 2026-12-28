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
    header::{
        ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_RANGE, CONTENT_TYPE, RANGE,
    },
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
    /// Sent to a web page, not the file
    Page,
    Io(io::Error),
    Http(String),
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Bandcamp's links stop working after a dozen or so requests
fn few_uses(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|h| h == "bcbits.com" || h.ends_with(".bcbits.com"))
}

/// What expired links often redirect to. Files can be mislabelled as html, but
/// those have a name
pub fn is_page(res: &Response) -> bool {
    let headers = res.headers();
    !headers.contains_key(CONTENT_DISPOSITION)
        && headers
            .get(CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
}

/// The file's length, if parts of it can be asked for
fn resumable_len(res: &Response) -> Option<u64> {
    let headers = res.headers();
    let ranges = headers
        .get(ACCEPT_RANGES)
        .is_some_and(|v| v.as_bytes() == b"bytes");
    let len = res.content_length()?;
    (res.status() == StatusCode::OK && ranges && !headers.contains_key(CONTENT_ENCODING))
        .then_some(len)
}

/// The length to download in ranges, if `res` is worth it
pub fn ranged_len(res: &Response) -> Option<u64> {
    resumable_len(res).filter(|&len| len >= MIN_LEN && !few_uses(res.url()))
}

/// Downloads the rest of `res` into `path` over its one connection, setting
/// `done` as it arrives. If it drops, picks up where it stopped when it can
pub async fn whole(
    mut res: Response,
    path: &Path,
    done: &AtomicI64,
    check: impl Fn() -> io::Result<()>,
) -> Result<(), Error> {
    let url = res.url().clone();
    let len = resumable_len(&res);
    let mut file = tokio::fs::File::create(path).await?;
    let mut pos = 0;
    let mut attempt = 1;
    let mut resumed_at = 0;
    loop {
        let mut err = loop {
            match res.chunk().await {
                Ok(Some(chunk)) => {
                    check()?;
                    file.write_all(&chunk).await?;
                    pos += chunk.len() as u64;
                    done.store(pos as i64, Ordering::Relaxed);
                }
                Ok(None) => {
                    file.flush().await?;
                    return Ok(());
                }
                Err(err) => break err.to_string(),
            }
        };
        let Some(len) = len.filter(|&len| pos < len) else {
            return Err(Error::Http(err));
        };
        // Got far enough that it's a new problem
        if pos - resumed_at >= PIECE {
            attempt = 1;
        }
        resumed_at = pos;
        res = loop {
            if attempt >= ATTEMPTS {
                return Err(Error::Http(err));
            }
            tracing::debug!("{url} stopped at {pos}, try {attempt}: {err}");
            tokio::time::sleep(Duration::from_secs(attempt.into())).await;
            attempt += 1;
            check()?;
            match get_range(&url, pos, len).await {
                Ok(res) => break res,
                Err(Error::Http(e)) => err = e,
                Err(err) => return Err(err),
            }
        };
    }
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

/// Asks for bytes `pos..end`
async fn get_range(url: &Url, pos: u64, end: u64) -> Result<Response, Error> {
    let res = CLIENT
        .get(url.clone())
        .header(RANGE, format!("bytes={pos}-{}", end - 1))
        .send()
        .await
        .map_err(|e| Error::Http(e.to_string()))?;
    match res.status() {
        StatusCode::PARTIAL_CONTENT => {}
        status if status.is_success() && is_page(&res) => return Err(Error::Page),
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
    Ok(res)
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
    let mut res = get_range(url, pos, end).await?;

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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use tokio::{io::AsyncReadExt, net::TcpListener};

    use super::*;

    /// Answers each connection with the next of `answers`, then closes it
    async fn serve(answers: Vec<String>) -> (Url, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/a.zip", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        tokio::spawn(async move {
            for answer in answers {
                let (mut conn, _) = listener.accept().await.unwrap();
                count.fetch_add(1, Ordering::Relaxed);
                let _ = conn.read(&mut [0; 4096]).await.unwrap();
                conn.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        (url.parse().unwrap(), asked)
    }

    const CUT_OFF: &str =
        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: 10\r\n\r\n01234";

    async fn get_whole(name: &str, url: &Url) -> (Result<(), Error>, Vec<u8>, i64) {
        let path = std::env::temp_dir().join(format!("ranged-{}-{name}", std::process::id()));
        let done = AtomicI64::new(0);
        let res = CLIENT.get(url.clone()).send().await.unwrap();
        let res = whole(res, &path, &done, || Ok(())).await;
        let got = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        (res, got, done.into_inner())
    }

    #[tokio::test]
    async fn whole_resumes_where_it_stopped() {
        let rest = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-9/10\r\nContent-Length: 5\r\n\r\n56789";
        let (url, asked) = serve(vec![CUT_OFF.into(), rest.into()]).await;
        let (res, got, done) = get_whole("resumes", &url).await;
        res.unwrap();
        assert_eq!(got, b"0123456789");
        assert_eq!(done, 10);
        assert_eq!(asked.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn used_up_link_is_a_page() {
        let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Length: 2\r\n\r\nhi";
        let (url, _) = serve(vec![CUT_OFF.into(), page.into()]).await;
        let (res, ..) = get_whole("page", &url).await;
        assert!(matches!(res, Err(Error::Page)), "{res:?}");
    }

    #[test]
    fn bandcamp_has_few_uses() {
        let few = |url: &str| few_uses(&url.parse().unwrap());
        assert!(few("https://p4.bcbits.com/download/album/a"));
        assert!(!few("https://notbcbits.com/a"));
    }
}

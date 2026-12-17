//! What's downloaded from storage and by what, to see where its bill comes
//! from. The server's own reads are counted as they arrive. Clients sent to a
//! presigned url are counted by what they asked for, they may have it cached

use std::{
    pin::Pin,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use axum::{extract::MatchedPath, extract::Request, middleware::Next, response::Response};
use futures::{Stream, StreamExt};
use opendal::{
    HttpBody, HttpTransport, HttpTransporter, OperationContext, Result,
    raw::{Layer, Servicer},
};
use rustc_hash::FxHashMap;
use serde::Serialize;
use sqlx::{Pool, Sqlite};

const FLUSH_EVERY: Duration = Duration::from_secs(60);
/// Reads outside any tagged request or job
const UNTAGGED: &str = "other";

tokio::task_local! {
    static CALLER: Arc<str>;
}

/// Who read it: the server itself, or a client sent to a presigned url
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Server,
    Client,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Server => "server",
            Source::Client => "client",
        }
    }
}

#[derive(Default)]
struct Counts {
    requests: AtomicI64,
    bytes: AtomicI64,
}

type CountsMap = FxHashMap<(Source, Arc<str>), Arc<Counts>>;

/// Since the last flush. Entries stay, flushing takes their counts
static COUNTS: LazyLock<Mutex<CountsMap>> = LazyLock::new(Default::default);

fn counts(source: Source, caller: Arc<str>) -> Arc<Counts> {
    COUNTS
        .lock()
        .unwrap()
        .entry((source, caller))
        .or_default()
        .clone()
}

fn caller() -> Arc<str> {
    CALLER
        .try_with(Arc::clone)
        .unwrap_or_else(|_| Arc::from(UNTAGGED))
}

/// Runs `fut` with its storage reads counted for `caller`
pub async fn tagged<F: Future>(caller: impl Into<Arc<str>>, fut: F) -> F::Output {
    CALLER.scope(caller.into(), fut).await
}

/// A stream polled with the caller of where it was made, for bodies that
/// read storage after their handler returned
pub fn tag_stream<S: Stream + Unpin>(stream: S) -> impl Stream<Item = S::Item> {
    Tagged {
        caller: caller(),
        inner: stream,
    }
}

struct Tagged<S> {
    caller: Arc<str>,
    inner: S,
}

impl<S: Stream + Unpin> Stream for Tagged<S> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        let caller = self.caller.clone();
        CALLER.sync_scope(caller, || self.inner.poll_next_unpin(cx))
    }
}

/// Tags each api request's reads with its route, like "GET /assets/{id}"
pub async fn tag_request(req: Request, next: Next) -> Response {
    let caller = match req.extensions().get::<MatchedPath>() {
        Some(path) => format!("{} {}", req.method(), path.as_str()),
        None => format!("{} ?", req.method()),
    };
    tagged(caller, next.run(req)).await
}

/// A client sent to a presigned url for `bytes`
pub fn redirected(what: &str, bytes: i64) {
    let counts = counts(Source::Client, Arc::from(what));
    counts.requests.fetch_add(1, Ordering::Relaxed);
    counts.bytes.fetch_add(bytes, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StorageReadsLayer;

impl Layer for StorageReadsLayer {
    fn apply_context(&self, _srv: Servicer, inner: OperationContext) -> OperationContext {
        let transport = HttpTransporter::new(ReadsTransport {
            inner: inner.http_transport().clone(),
        });
        inner.with_http_transport(transport)
    }
}

struct ReadsTransport {
    inner: HttpTransporter,
}

impl HttpTransport for ReadsTransport {
    async fn fetch(&self, req: http::Request<opendal::Buffer>) -> Result<http::Response<HttpBody>> {
        // Stats are billed like gets, bodies only come with gets
        let method = req.method().clone();
        if method != http::Method::GET && method != http::Method::HEAD {
            return self.inner.fetch(req).await;
        }
        let counts = counts(Source::Server, caller());
        counts.requests.fetch_add(1, Ordering::Relaxed);
        let res = self.inner.fetch(req).await?;
        if method != http::Method::GET {
            return Ok(res);
        }
        Ok(res.map(|body| {
            body.map_inner(|stream| {
                Box::new(stream.inspect(move |chunk| {
                    if let Ok(chunk) = chunk {
                        counts.bytes.fetch_add(chunk.len() as i64, Ordering::Relaxed);
                    }
                }))
            })
        }))
    }
}

/// Saves the counts once a minute, what's not saved yet is lost on exit
pub fn spawn_flush(pool: Pool<Sqlite>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(FLUSH_EVERY).await;
            if let Err(err) = flush(&pool).await {
                tracing::warn!("couldn't save storage reads: {err:?}");
            }
        }
    });
}

async fn flush(pool: &Pool<Sqlite>) -> sqlx::Result<()> {
    let taken: Vec<_> = COUNTS
        .lock()
        .unwrap()
        .iter()
        .map(|((source, caller), counts)| {
            (
                *source,
                caller.clone(),
                counts.requests.swap(0, Ordering::Relaxed),
                counts.bytes.swap(0, Ordering::Relaxed),
            )
        })
        .filter(|(_, _, requests, bytes)| *requests > 0 || *bytes > 0)
        .collect();
    if taken.is_empty() {
        return Ok(());
    }

    let mut tx = super::begin_write(pool).await?;
    for (source, caller, requests, bytes) in &taken {
        sqlx::query(
            r#"
            INSERT INTO storage_reads (day, source, caller, requests, bytes)
            VALUES (date('now'), $1, $2, $3, $4)
            ON CONFLICT (day, source, caller) DO UPDATE SET
                requests = requests + excluded.requests,
                bytes = bytes + excluded.bytes
            "#,
        )
        .bind(source.name())
        .bind(&**caller)
        .bind(requests)
        .bind(bytes)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    for (source, caller, requests, bytes) in taken {
        tracing::debug!(
            "storage reads, {} {caller}: {requests} requests, {} MB",
            source.name(),
            bytes / 1_000_000
        );
    }
    Ok(())
}

#[derive(Debug, Serialize, sqlx::FromRow, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/StorageReads.ts")]
#[serde(rename_all = "camelCase")]
pub struct StorageReads {
    /// UTC, like 2026-12-16
    pub day: String,
    /// server or client
    pub source: String,
    /// The api route or job kind, or for clients what they were sent to
    pub caller: String,
    pub requests: i64,
    pub bytes: i64,
}

/// The last `days` days, newest first
pub async fn recent(pool: &Pool<Sqlite>, days: i64) -> sqlx::Result<Vec<StorageReads>> {
    sqlx::query_as(
        r#"
        SELECT day, source, caller, requests, bytes FROM storage_reads
        WHERE day > date('now', '-' || $1 || ' days')
        ORDER BY day DESC, bytes DESC
        "#,
    )
    .bind(days)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn streams_keep_their_caller() {
        let stream = tagged("job test", async {
            tag_stream(futures::stream::iter([()]).map(|()| caller()))
        })
        .await;
        let callers: Vec<_> = stream.collect().await;
        assert_eq!(callers, [Arc::from("job test")]);
        assert_eq!(&*caller(), UNTAGGED);
    }

    #[tokio::test]
    async fn flushes_add_up() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        redirected("test song", 100);
        flush(&pool).await.unwrap();
        redirected("test song", 50);
        flush(&pool).await.unwrap();
        let rows = recent(&pool, 1).await.unwrap();
        let row = rows.iter().find(|r| r.caller == "test song").unwrap();
        assert_eq!((row.source.as_str(), row.requests, row.bytes), ("client", 2, 150));
    }
}

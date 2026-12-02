//! Counts bytes as storage accepts them, for commit progress. Multipart parts and
//! single puts are counted when their request succeeds

use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicI64, Ordering},
};

use opendal::{
    HttpBody, HttpTransport, HttpTransporter, OperationContext, Result,
    raw::{Layer, Servicer},
};
use rustc_hash::FxHashMap;

/// Uploads being tracked, by object path
static TRACKED: LazyLock<Mutex<FxHashMap<String, Arc<Tracker>>>> = LazyLock::new(Default::default);

struct Tracker {
    total: Arc<AtomicI64>,
    file: AtomicI64,
}

/// Adds to `total` while `path` uploads, untracked when dropped
pub struct Tracked {
    path: String,
    tracker: Arc<Tracker>,
}

impl Tracked {
    pub fn new(path: &str, total: Arc<AtomicI64>) -> Self {
        let tracker = Arc::new(Tracker {
            total,
            file: AtomicI64::new(0),
        });
        TRACKED
            .lock()
            .unwrap()
            .insert(path.to_string(), tracker.clone());
        Self {
            path: path.to_string(),
            tracker,
        }
    }

    /// Counts whatever wasn't seen go by, e.g. backends that aren't http
    pub fn finish(self, size: i64) {
        let seen = self.tracker.file.load(Ordering::Relaxed);
        self.tracker
            .total
            .fetch_add((size - seen).max(0), Ordering::Relaxed);
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        TRACKED.lock().unwrap().remove(&self.path);
    }
}

fn tracker_for(uri_path: &str) -> Option<Arc<Tracker>> {
    // Virtual host and path style urls both end with the object path
    TRACKED
        .lock()
        .unwrap()
        .iter()
        .find(|(path, _)| {
            uri_path
                .strip_suffix(path.as_str())
                .is_some_and(|rest| rest.ends_with('/'))
        })
        .map(|(_, tracker)| tracker.clone())
}

#[derive(Debug, Clone, Copy, Default)]
pub struct UploadProgressLayer;

impl Layer for UploadProgressLayer {
    fn apply_context(&self, _srv: Servicer, inner: OperationContext) -> OperationContext {
        let transport = HttpTransporter::new(ProgressTransport {
            inner: inner.http_transport().clone(),
        });
        inner.with_http_transport(transport)
    }
}

struct ProgressTransport {
    inner: HttpTransporter,
}

impl HttpTransport for ProgressTransport {
    async fn fetch(&self, req: http::Request<opendal::Buffer>) -> Result<http::Response<HttpBody>> {
        let tracker = (req.method() == http::Method::PUT)
            .then(|| tracker_for(req.uri().path()))
            .flatten();
        let len = req.body().len() as i64;
        let res = self.inner.fetch(req).await?;
        // Headers come back once the whole body is in
        if let Some(tracker) = tracker
            && res.status().is_success()
        {
            tracker.file.fetch_add(len, Ordering::Relaxed);
            tracker.total.fetch_add(len, Ordering::Relaxed);
        }
        Ok(res)
    }
}

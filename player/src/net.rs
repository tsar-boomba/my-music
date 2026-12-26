//! The HTTP client songs stream through. A phone that slept or switched
//! networks keeps dead connections pooled, and a request on one hangs until
//! timeouts notice. So a quiet while or a failed request starts a new pool

use std::{
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use reqwest::{Client, Response, StatusCode, header::CONTENT_TYPE};
use tokio::sync::{Notify, watch};

/// Wall time, which keeps counting while the phone sleeps
const QUIET: Duration = Duration::from_secs(60);
/// Used this lately, the connection is likely still open
const WARM: Duration = Duration::from_secs(10);

pub struct Net {
    make: Box<dyn Fn() -> Client + Send + Sync>,
    /// The client and when it was last asked for
    state: Mutex<(Client, SystemTime)>,
    reach: Arc<Reach>,
}

impl Net {
    /// `make` builds a client with what every request needs, like the login
    pub fn new(make: impl Fn() -> Client + Send + Sync + 'static) -> Self {
        let client = make();
        Self {
            make: Box::new(make),
            state: Mutex::new((client, SystemTime::now())),
            reach: Arc::default(),
        }
    }

    /// Whether the server answers, as known by everything else talking to it
    pub fn sharing(mut self, reach: Arc<Reach>) -> Self {
        self.reach = reach;
        self
    }

    pub fn reach(&self) -> &Arc<Reach> {
        &self.reach
    }

    /// For a request, new after a quiet while
    pub fn client(&self) -> Client {
        let mut state = self.state.lock().unwrap();
        let now = SystemTime::now();
        // Errs when the clock went back, start over then too
        if now
            .duration_since(state.1)
            .map_or(true, |quiet| quiet > QUIET)
        {
            state.0 = (self.make)();
        }
        state.1 = now;
        state.0.clone()
    }

    /// Opens a connection to `url` ahead of a request that's likely soon,
    /// unless one was used lately
    pub fn warm(&self, url: reqwest::Url) {
        let quiet = {
            let state = self.state.lock().unwrap();
            SystemTime::now()
                .duration_since(state.1)
                .map_or(true, |quiet| quiet > WARM)
        };
        if quiet {
            let client = self.client();
            tokio::spawn(async move {
                client.head(url).send().await.ok();
            });
        }
    }

    /// After a request failed, it may have been on a dead connection
    pub fn fresh(&self) -> Client {
        let mut state = self.state.lock().unwrap();
        *state = ((self.make)(), SystemTime::now());
        state.0.clone()
    }
}

/// Whether the server can be reached. No network at all says it can't right
/// away. With one, failing requests ask for a check, and any answer from the
/// server says it can
pub struct Reach {
    online: watch::Sender<bool>,
    check: Notify,
    /// As the device sees it, which can't tell whether the server answers
    network: AtomicBool,
    /// On cellular or low data mode, where only what's asked for is downloaded
    metered: watch::Sender<bool>,
    /// When it last got one, it may take a moment to carry anything
    network_since: Mutex<Option<Instant>>,
}

impl Default for Reach {
    fn default() -> Self {
        Self {
            online: watch::channel(true).0,
            check: Notify::new(),
            network: AtomicBool::new(true),
            metered: watch::channel(false).0,
            network_since: Mutex::default(),
        }
    }
}

impl Reach {
    pub fn online(&self) -> bool {
        *self.online.borrow()
    }

    pub fn network(&self) -> bool {
        self.network.load(Ordering::Relaxed)
    }

    /// The device lost or got a network. Lost is offline for sure, got is
    /// worth a check now rather than at the next try
    pub fn set_network(&self, up: bool) {
        if self.network.swap(up, Ordering::Relaxed) == up {
            return;
        }
        if up {
            *self.network_since.lock().unwrap() = Some(Instant::now());
            self.check();
        } else {
            self.set(false);
        }
    }

    pub fn set_metered(&self, metered: bool) {
        self.metered
            .send_if_modified(|was| std::mem::replace(was, metered) != metered);
    }

    pub fn metered(&self) -> watch::Receiver<bool> {
        self.metered.subscribe()
    }

    /// Got a network lately, so checks that fail may soon work
    pub fn network_just_back(&self) -> bool {
        self.network_since
            .lock()
            .unwrap()
            .is_some_and(|since| since.elapsed() < NETWORK_SETTLES)
    }

    /// The server answered something, so it's there, and so is a network
    /// whatever was said last
    pub fn answered(&self) {
        self.network.store(true, Ordering::Relaxed);
        self.set(true);
    }

    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.online.subscribe()
    }

    pub fn set(&self, online: bool) {
        self.online
            .send_if_modified(|was| std::mem::replace(was, online) != online);
    }

    /// Something failed that may mean it's gone, whoever checks should look now
    pub fn check(&self) {
        self.check.notify_one();
    }

    /// Until someone asks for a check
    pub async fn checks(&self) {
        self.check.notified().await;
    }
}

/// A network that just came may take this long to carry anything
const NETWORK_SETTLES: Duration = Duration::from_secs(15);

/// A web page instead of what was asked for, like a Wi-Fi's login page
pub fn is_page(res: &Response) -> bool {
    let kind = res.headers().get(CONTENT_TYPE);
    kind.is_some_and(|kind| kind.as_bytes().starts_with(b"text/html"))
}

/// What a proxy in front of the server says when the server's down
pub fn is_gateway_error(status: StatusCode) -> bool {
    matches!(status.as_u16(), 502 | 504 | 520..=530)
}

/// Why a request failed, which says whether trying again can help
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The connection, or the server for a while, like during a restart
    Transient,
    /// Not there anymore, like a deleted song
    Gone,
    /// Turned down, trying again won't change that
    Refused,
    /// The song's file is another one now, it has to start over
    Changed,
}

impl Failure {
    pub fn of_status(status: StatusCode) -> Self {
        match status.as_u16() {
            404 | 410 => Self::Gone,
            // Past its end, it was longer
            416 => Self::Changed,
            408 | 429 | 500..=599 => Self::Transient,
            _ => Self::Refused,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FetchError {
    pub failure: Failure,
    pub message: String,
}

impl FetchError {
    pub fn new(failure: Failure, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
        }
    }

    pub fn transient(&self) -> bool {
        self.failure == Failure::Transient
    }
}

impl From<String> for FetchError {
    fn from(message: String) -> Self {
        Self::new(Failure::Refused, message)
    }
}

impl From<FetchError> for String {
    fn from(err: FetchError) -> Self {
        err.message
    }
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Something failing for a while is given up on after this
pub const RETRY_FOR: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 5 * 60 });
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(15);

/// Waits between tries of something that keeps failing: longer each time up
/// to `RETRY_MAX`, until it's been failing for `RETRY_FOR`
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    since: Instant,
    wait: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            since: Instant::now(),
            wait: Duration::ZERO,
        }
    }
}

impl Backoff {
    /// The wait before the next try, none once it's time to give up
    pub fn next_wait(&mut self) -> Option<Duration> {
        if self.since.elapsed() > RETRY_FOR {
            return None;
        }
        self.wait = (self.wait * 2).clamp(RETRY_FIRST, RETRY_MAX);
        Some(self.wait)
    }

    /// The last wait
    pub fn wait(&self) -> Duration {
        self.wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_say_whether_to_try_again() {
        assert_eq!(Failure::of_status(StatusCode::NOT_FOUND), Failure::Gone);
        assert_eq!(
            Failure::of_status(StatusCode::BAD_GATEWAY),
            Failure::Transient
        );
        assert_eq!(
            Failure::of_status(StatusCode::TOO_MANY_REQUESTS),
            Failure::Transient
        );
        assert_eq!(
            Failure::of_status(StatusCode::UNAUTHORIZED),
            Failure::Refused
        );
    }

    #[tokio::test]
    async fn no_network_is_offline_until_the_server_answers() {
        let reach = Reach::default();
        reach.set_network(false);
        assert!(!reach.online());
        // Back, a check is asked for and the server answering says it's there
        reach.set_network(true);
        assert!(reach.network_just_back());
        tokio::time::timeout(Duration::from_secs(1), reach.checks())
            .await
            .expect("a check");
        assert!(!reach.online());
        reach.answered();
        assert!(reach.online());
        // A network that came back unsaid shows by the server answering
        reach.set_network(false);
        reach.answered();
        assert!(reach.online() && reach.network());
    }

    #[test]
    fn backs_off_up_to_a_limit() {
        let mut backoff = Backoff::default();
        let waits: Vec<u64> = (0..6)
            .map(|_| backoff.next_wait().unwrap().as_secs())
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 15, 15]);
    }
}

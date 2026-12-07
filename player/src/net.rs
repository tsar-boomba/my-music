//! The HTTP client songs stream through. A phone that slept or switched
//! networks keeps dead connections pooled, and a request on one hangs until
//! timeouts notice. So a quiet while or a failed request starts a new pool

use std::{
    sync::Mutex,
    time::{Duration, SystemTime},
};

use reqwest::Client;

/// Wall time, which keeps counting while the phone sleeps
const QUIET: Duration = Duration::from_secs(60);
/// Used this lately, the connection is likely still open
const WARM: Duration = Duration::from_secs(10);

pub struct Net {
    make: Box<dyn Fn() -> Client + Send + Sync>,
    /// The client and when it was last asked for
    state: Mutex<(Client, SystemTime)>,
}

impl Net {
    /// `make` builds a client with what every request needs, like the login
    pub fn new(make: impl Fn() -> Client + Send + Sync + 'static) -> Self {
        let client = make();
        Self {
            make: Box::new(make),
            state: Mutex::new((client, SystemTime::now())),
        }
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

//! The download client, turned off: this build never connects to the internet. Every request
//! fails with [`OFFLINE`], so fonts and Language packs can't be downloaded; fonts already on the
//! machine keep working.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Why every download fails.
pub const OFFLINE: &str = "this build works offline: fonts can't be downloaded";

/// Cancels a download from another thread. Clones share the flag.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    /// A flag that isn't set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the download to stop. It stops within a few tens of milliseconds, even while a
    /// server sends nothing.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether [`Cancel::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// How long a request may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// Connecting: DNS, TCP and TLS.
    pub connect: Duration,
    /// From sending the request to the response's headers.
    pub response: Duration,
    /// The whole request, body included.
    pub overall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        // Ten minutes moves the largest Google Fonts file (about 60 MB) over a 1 Mbit/s line.
        Self { connect: Duration::from_secs(15), response: Duration::from_secs(30), overall: Duration::from_secs(600) }
    }
}

impl FetchError {
    /// Whether the server couldn't be reached or didn't answer in time, as opposed to answering
    /// with an HTTP status or too much data.
    pub fn is_network(&self) -> bool {
        matches!(self, FetchError::Failed(m) if !m.starts_with("HTTP "))
    }
}

/// Why a request failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// [`Cancel::cancel`] was called.
    #[error("cancelled")]
    Cancelled,
    /// The body is larger than allowed.
    #[error("the response is larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: u64,
    },
    /// Anything else: connection, TLS, timeout, an HTTP status other than 2xx.
    #[error("{0}")]
    Failed(String),
}

/// How long a preview service that failed on the network is skipped.
pub const SERVICE_BACKOFF: Duration = Duration::from_secs(60);

/// `scheme://host:port` of `url`, lowercased.
fn service_origin(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    format!("{}://{}", scheme.to_ascii_lowercase(), authority.to_ascii_lowercase())
}

fn now_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The User-Agent every request sends: the crate and its version, nothing about the user.
pub const USER_AGENT: &str = concat!("craft-font-store/", env!("CARGO_PKG_VERSION"));

/// The download client. Kept so callers compile unchanged; it never opens a connection.
#[derive(Clone)]
pub struct Client {
    /// The origins of preview services that failed, each with when it may be tried again. Clones
    /// share it.
    service_down: Arc<Mutex<HashMap<String, u64>>>,
    /// URL prefixes the tests map onto other URLs.
    #[cfg(test)]
    pub(crate) rewrite: Vec<(String, String)>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new(Timeouts::default())
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Client")
    }
}

impl Client {
    /// A client. The timeouts no longer matter: nothing is fetched.
    pub fn new(timeouts: Timeouts) -> Self {
        let _ = timeouts;
        Self {
            service_down: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(test)]
            rewrite: Vec::new(),
        }
    }

    /// The same as [`Client::new`]; kept for the Language pack installer.
    pub(crate) fn allowing_http(t: Timeouts) -> Self {
        Self::new(t)
    }

    /// A client that shares this one's preview-service down state.
    pub fn with_timeouts(&self, timeouts: Timeouts) -> Client {
        let _ = timeouts;
        self.clone()
    }

    /// A client for the tests.
    #[cfg(test)]
    pub(crate) fn for_tests(t: Timeouts, rewrite: Vec<(String, String)>) -> Self {
        Self { rewrite, ..Self::new(t) }
    }

    /// Always fails with [`OFFLINE`].
    pub fn get(&self, url: &str, max: u64, cancel: &Cancel, on_bytes: &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError> {
        self.request(url, max, cancel, on_bytes)
    }

    /// Always fails with [`OFFLINE`].
    pub fn get_from_service(&self, url: &str, max: u64, cancel: &Cancel, on_bytes: &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError> {
        self.request(url, max, cancel, on_bytes)
    }

    /// Whether a network failure of the preview service at `service` (its URL or any URL on it)
    /// is recent enough to skip it. Another service is not down.
    pub fn service_is_down(&self, service: &str) -> bool {
        let down = self.service_down.lock().unwrap_or_else(|e| e.into_inner());
        down.get(&service_origin(service)).is_some_and(|until| now_millis() < *until)
    }

    /// Marks the preview service at `service` as down for [`SERVICE_BACKOFF`].
    pub fn mark_service_down(&self, service: &str) {
        let until = now_millis() + SERVICE_BACKOFF.as_millis() as u64;
        let mut down = self.service_down.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_millis();
        down.retain(|_, until| now < *until);
        down.insert(service_origin(service), until);
    }

    fn request(&self, url: &str, max: u64, cancel: &Cancel, on_bytes: &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError> {
        let _ = (url, max, on_bytes);
        if cancel.is_cancelled() {
            return Err(FetchError::Cancelled);
        }
        Err(FetchError::Failed(OFFLINE.into()))
    }
}

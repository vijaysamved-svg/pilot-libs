//! The network side of updates, turned off: this build never connects to the internet. Every
//! request answers with [`OFFLINE`], so update checks report that they can't run and nothing is
//! downloaded. The file helpers for downloads already on disk stay.

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::protocol::{CANCELLED, PAUSED};
use std::time::Duration;

use sha2::{Digest, Sha256};

/// Why every request fails.
pub const OFFLINE: &str = "this build works offline: it doesn't check for or download updates";

/// What a GET of a small resource produced.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    #[allow(missing_docs)]
    Body {
        /// The response body.
        text: String,
        /// The response's `ETag`, to send back as `If-None-Match` on the next request.
        etag: Option<String>,
    },
    /// `If-None-Match` matched: the saved copy is current.
    NotModified,
    #[allow(missing_docs)]
    NotFound,
    /// GitHub's API refused: out of quota until `reset` (Unix seconds), if it said.
    RateLimited {
        /// Unix seconds at which the quota resets, when the response said.
        reset: Option<i64>,
    },
}

/// The update client. Kept so callers compile unchanged; it never opens a connection.
#[derive(Clone, Default)]
pub struct Http {
    token: Option<String>,
}

/// Why ArtCraft's release feed couldn't be read.
#[derive(Debug)]
pub struct FeedError {
    /// Message for the log, naming the host and the cause.
    pub why: String,
    /// The server answered HTTP 429 Too Many Requests.
    pub throttled: bool,
    /// The server's `Retry-After`, in seconds.
    pub retry_after: Option<i64>,
}

/// `http://<loopback host>:<port>` and an optional path: the host must be exactly 127.0.0.1,
/// localhost or `::1` (no `user@` in front of another host), with a numeric port.
pub fn is_loopback(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((host, port)) = authority.rsplit_once(':') else { return false };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]") && !port.is_empty() && port.parse::<u16>().is_ok()
}

impl Http {
    /// A client. `user_agent` is no longer sent anywhere.
    pub fn new(user_agent: &str) -> Result<Self, String> {
        let _ = user_agent;
        Ok(Self::default())
    }

    /// Kept for callers; the token is never sent.
    #[must_use]
    pub fn with_github_token(mut self, token: Option<String>) -> Self {
        self.token = token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        self
    }

    /// Always [`OFFLINE`].
    pub fn get_api(&self, url: &str, etag: Option<&str>) -> Result<Fetched, String> {
        let _ = (url, etag);
        Err(OFFLINE.into())
    }

    /// Always [`OFFLINE`].
    pub fn get_feed(&self, url: &str) -> Result<String, FeedError> {
        let _ = url;
        Err(FeedError { why: OFFLINE.into(), throttled: false, retry_after: None })
    }

    /// Always [`OFFLINE`].
    pub fn get_text(&self, url: &str) -> Result<Option<String>, String> {
        let _ = url;
        Err(OFFLINE.into())
    }

    /// Always [`OFFLINE`].
    pub fn get_bytes(&self, url: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        let _ = (url, max);
        Err(OFFLINE.into())
    }

    /// Always [`OFFLINE`].
    pub fn redirect_target(&self, url: &str) -> Result<Option<String>, String> {
        let _ = url;
        Err(OFFLINE.into())
    }

    /// Always [`OFFLINE`]: nothing is downloaded.
    pub fn download(&self, url: &str, dest: &Path, size: u64, sha256: &str, stop: &Stop, progress: &mut dyn FnMut(Transfer)) -> Result<(), String> {
        let _ = (url, dest, size, sha256, progress);
        stop.check()?;
        Err(OFFLINE.into())
    }
}

/// What a download reports as it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    /// Bytes are arriving.
    Bytes {
        /// Bytes of the file on disk so far.
        done: u64,
        /// Size of the whole file in bytes.
        total: u64,
    },
    /// The connection dropped; waiting before trying again.
    Reconnecting {
        /// Bytes of the file on disk so far.
        done: u64,
        /// Size of the whole file in bytes.
        total: u64,
    },
}

/// Asks a running download to pause (keeping its partial file) or cancel (deleting it).
#[derive(Debug, Default)]
pub struct Stop(AtomicU8);

impl Stop {
    const RUN: u8 = 0;
    const PAUSE: u8 = 1;
    const CANCEL: u8 = 2;

    /// Asks the download to stop and keep its partial file. Has no effect once cancel was asked.
    pub fn pause(&self) {
        let _ = self.0.compare_exchange(Self::RUN, Self::PAUSE, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Asks the download to stop and delete its partial file. Overrides a pause.
    pub fn cancel(&self) {
        self.0.store(Self::CANCEL, Ordering::SeqCst);
    }

    /// `Err(PAUSED | CANCELLED)` once asked to stop.
    pub fn check(&self) -> Result<(), String> {
        match self.0.load(Ordering::SeqCst) {
            Self::PAUSE => Err(PAUSED.into()),
            Self::CANCEL => Err(CANCELLED.into()),
            _ => Ok(()),
        }
    }
}

/// How much of a download is already on disk (a paused or interrupted one).
pub fn partial_bytes(dest: &Path, size: u64) -> Option<u64> {
    std::fs::metadata(part_path(dest, size)).ok().map(|m| m.len()).filter(|n| *n > 0)
}

/// Whether a finished download is waiting at `dest`. Judged by size alone: `download` checks it
/// against the published checksum before anything uses it.
pub fn finished(dest: &Path, size: u64) -> bool {
    std::fs::metadata(dest).is_ok_and(|m| m.is_file() && m.len() == size)
}

/// Removes leftovers from the download folder: partial files in an old naming scheme, paused
/// downloads untouched for `partial_max_age`, and finished ones (kept after a failed install)
/// untouched for `finished_max_age` (they're for releases long since replaced, or given up on).
/// Files written within the last minute are always kept, so a running download is never touched.
pub fn clean_downloads(dir: &Path, partial_max_age: Duration, finished_max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let age = meta.modified().ok().and_then(|m| now.duration_since(m).ok()).unwrap_or_default();
        if age < Duration::from_secs(60) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // Current partial files are `<file>.<size>.part`.
        let current_part = name
            .strip_suffix(".part")
            .and_then(|stem| stem.rsplit_once('.'))
            .is_some_and(|(_, size)| !size.is_empty() && size.bytes().all(|b| b.is_ascii_digit()));
        let legacy_part = name.ends_with(".part") && !current_part;
        let max_age = if name.ends_with(".part") { partial_max_age } else { finished_max_age };
        if legacy_part || age > max_age {
            log::info!("removing stale download {}", path.display());
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Throws away a paused download, and a finished one kept for another try at installing.
pub fn discard(dest: &Path, size: u64) {
    let _ = std::fs::remove_file(part_path(dest, size));
    let _ = std::fs::remove_file(dest);
}

/// `<dest>.<size>.part`: where an unfinished download of `dest` is kept.
fn part_path(dest: &Path, size: u64) -> std::path::PathBuf {
    let tag = size.to_string();
    let mut name = dest.file_name().map(std::ffi::OsStr::to_os_string).unwrap_or_default();
    name.push(format!(".{tag}.part"));
    dest.with_file_name(name)
}

/// Lowercase hex of `bytes`, two digits per byte.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// SHA-256 of a file on disk.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("couldn't read {} ({e})", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).map_err(|e| format!("couldn't read {} ({e})", path.display()))?;
    Ok(hex(&hasher.finalize()))
}

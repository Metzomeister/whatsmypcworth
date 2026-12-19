//! The one HTTP client of the application.
//!
//! Every network request of every crate goes through [`Http`]. It guarantees, in one place:
//!
//! * **Honesty** - a truthful `User-Agent`; no cookies, no browser impersonation.
//! * **Politeness** - per-host spacing and concurrency limits ([`HostPolicy`]).
//! * **Block handling** - a challenge / 403 / 429 answer puts the host into a cool-down during
//!   which requests fail immediately with [`HttpError::Blocked`] without touching the network.
//!   We never try to get around a block.
//! * **Caching** - responses are cached on disk for as long as the caller says, so a second
//!   run is (almost) free and platforms see very little traffic.
//! * **Decoding** - gzip/brotli, and legacy charsets (GBK, Shift_JIS, EUC-KR, ISO-8859-1).
//!
//! CONTRACT: the public items of this module are used by all provider crates. Their names and
//! signatures are fixed; the bodies marked `todo!()` are to be implemented.

use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The `User-Agent` sent with every request.
pub const DEFAULT_USER_AGENT: &str = concat!("WhatsMyPCWorth/", env!("CARGO_PKG_VERSION"), " (+desktop price check)");

/// Default upper bound for a response body.
pub const DEFAULT_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct HttpConfig {
    pub user_agent: String,
    /// Directory for the response cache and the block list. `None` disables both (tests).
    pub cache_dir: Option<PathBuf>,
    /// Default [`HostPolicy`] for page requests.
    pub page_policy: HostPolicy,
    /// Default [`HostPolicy`] for asset requests (pictures).
    pub asset_policy: HostPolicy,
    /// How long a host is left alone after it blocked us (unless it asks for longer).
    pub block_cooldown: Duration,
    pub connect_timeout: Duration,
    /// Default total timeout of one request.
    pub request_timeout: Duration,
}

impl Default for HttpConfig {
    fn default() -> Self {
        HttpConfig {
            user_agent: DEFAULT_USER_AGENT.to_string(),
            cache_dir: None,
            page_policy: HostPolicy { min_interval: Duration::from_millis(1500), max_concurrent: 1 },
            asset_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 6 },
            block_cooldown: Duration::from_secs(15 * 60),
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
        }
    }
}

/// How gently a host is treated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostPolicy {
    /// Minimum time between the starts of two requests to the host.
    pub min_interval: Duration,
    /// Maximum number of requests to the host in flight at once.
    pub max_concurrent: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// The host refused us or is in its cool-down. Do not retry before `until`.
    #[error("{host} blocked the request (status {status:?})")]
    Blocked { host: String, status: Option<u16>, until: SystemTime },
    /// Returned by [`Response::ok`] for a non-2xx status.
    #[error("HTTP {status} for {url}")]
    Status { status: u16, url: String },
    #[error("timeout for {url}")]
    Timeout { url: String },
    #[error("network error for {url}: {message}")]
    Network { url: String, message: String },
    #[error("response larger than {limit} bytes for {url}")]
    TooLarge { url: String, limit: usize },
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("invalid JSON from {url}: {message}")]
    Json { url: String, message: String },
    #[error("cache I/O error: {0}")]
    Io(String),
}

/// What kind of resource a request is for; selects the default [`HostPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Politeness {
    /// HTML pages and JSON endpoints of a platform: one at a time, spaced out.
    #[default]
    Page,
    /// Static files from a CDN (pictures): several in parallel.
    Asset,
}

/// A request description. Build with [`Request::get`] / [`Request::post_json`] and the
/// chainable setters.
#[derive(Clone, Debug)]
pub struct Request {
    pub(crate) method: Method,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Bytes>,
    pub(crate) cache_ttl: Option<Duration>,
    pub(crate) refresh: bool,
    pub(crate) politeness: Politeness,
    pub(crate) timeout: Option<Duration>,
    pub(crate) retries: Option<u8>,
    pub(crate) follow_redirects: bool,
    pub(crate) allowed_statuses: Vec<u16>,
    pub(crate) max_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Method {
    Get,
    Post,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Request {
            method: Method::Get,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            cache_ttl: None,
            refresh: false,
            politeness: Politeness::Page,
            timeout: None,
            retries: None,
            follow_redirects: true,
            allowed_statuses: Vec::new(),
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }

    /// POST with a JSON body (`Content-Type: application/json`).
    pub fn post_json(url: impl Into<String>, body: &impl Serialize) -> Self {
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        Self::post(url, bytes, "application/json")
    }

    /// POST with an arbitrary body.
    pub fn post(url: impl Into<String>, body: impl Into<Bytes>, content_type: &str) -> Self {
        let mut r = Request::get(url);
        r.method = Method::Post;
        r.body = Some(body.into());
        r.headers.push(("content-type".to_string(), content_type.to_string()));
        r
    }

    /// Adds a request header (replaces an existing header of the same name, case-insensitively).
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        let name = name.to_ascii_lowercase();
        self.headers.retain(|(n, _)| *n != name);
        self.headers.push((name, value.into()));
        self
    }

    /// Caches a successful (2xx) response on disk for `ttl`. Without this call nothing is cached.
    /// POST requests are cached too (the body is part of the cache key).
    pub fn cache_for(mut self, ttl: Duration) -> Self {
        self.cache_ttl = Some(ttl);
        self
    }

    /// `true`: ignore a cached response and fetch again (the fresh response is still stored).
    pub fn refresh(mut self, refresh: bool) -> Self {
        self.refresh = refresh;
        self
    }

    /// Marks the request as a static file download (see [`Politeness::Asset`]).
    pub fn asset(mut self) -> Self {
        self.politeness = Politeness::Asset;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Number of extra attempts after a network error, timeout or 5xx answer
    /// (default: 1 for GET, 0 for POST). Blocks are never retried.
    pub fn retries(mut self, retries: u8) -> Self {
        self.retries = Some(retries);
        self
    }

    /// Return 3xx answers to the caller instead of following them.
    pub fn no_redirects(mut self) -> Self {
        self.follow_redirects = false;
        self
    }

    /// Do not treat this status as a block (e.g. a site that answers 403 for "no such product").
    pub fn allow_status(mut self, status: u16) -> Self {
        self.allowed_statuses.push(status);
        self
    }

    /// Upper bound for the (decompressed) body. Default [`DEFAULT_MAX_BYTES`].
    pub fn max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn url(&self) -> &str {
        &self.url
    }
}

/// A response: either fresh from the network or from the disk cache.
#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    /// Final address after redirects.
    pub url: String,
    /// Header names are lower-case.
    pub headers: Vec<(String, String)>,
    /// Decompressed body.
    pub body: Bytes,
    pub from_cache: bool,
    /// When the response was received from the network.
    pub fetched_at: SystemTime,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// `Err(HttpError::Status)` unless the status is 2xx.
    pub fn ok(self) -> Result<Response, HttpError> {
        if self.is_success() { Ok(self) } else { Err(HttpError::Status { status: self.status, url: self.url }) }
    }

    /// Body as text. The charset is taken from the `Content-Type` header, else a BOM, else a
    /// `<meta charset>` / `<meta http-equiv>` declaration in the first 2 KiB, else UTF-8.
    /// Undecodable bytes become U+FFFD.
    pub fn text(&self) -> String {
        todo!("implemented by the wmpcw-core implementer")
    }

    /// Body decoded with an explicit charset label (`"gb18030"`, `"shift_jis"`, `"euc-kr"`,
    /// `"iso-8859-1"` ...), ignoring what the server declared.
    pub fn text_as(&self, _encoding_label: &str) -> String {
        todo!("implemented by the wmpcw-core implementer")
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, HttpError> {
        serde_json::from_slice(&self.body)
            .map_err(|e| HttpError::Json { url: self.url.clone(), message: e.to_string() })
    }
}

/// Counters for the status bar and for tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HttpStats {
    /// Requests answered from the network.
    pub network_requests: u64,
    /// Requests answered from the disk cache.
    pub cache_hits: u64,
    /// Requests refused locally because the host is in its cool-down.
    pub refused_blocked: u64,
    pub bytes_downloaded: u64,
}

/// Handle to the shared client. Cheap to clone.
#[derive(Clone)]
pub struct Http {
    #[allow(dead_code)]
    inner: Arc<Inner>,
}

struct Inner {
    #[allow(dead_code)]
    config: HttpConfig,
}

impl Http {
    /// Builds the client (reqwest with rustls, HTTP/2, gzip, brotli, system proxy; no cookie store).
    pub fn new(config: HttpConfig) -> Result<Http, HttpError> {
        Ok(Http { inner: Arc::new(Inner { config }) })
    }

    /// Performs a request, honouring cache, politeness and block rules.
    ///
    /// Returns `Ok` for every HTTP status that is not a block; callers check `status` or call
    /// [`Response::ok`]. A block (see the module docs and `docs/ARCHITECTURE.md`) returns
    /// [`HttpError::Blocked`] and starts the host's cool-down.
    pub async fn send(&self, _request: Request) -> Result<Response, HttpError> {
        todo!("implemented by the wmpcw-core implementer")
    }

    /// Overrides the politeness rules for one host (exact host name, e.g. `"web.archive.org"`),
    /// for both page and asset requests.
    pub fn set_host_policy(&self, _host: &str, _policy: HostPolicy) {
        todo!("implemented by the wmpcw-core implementer")
    }

    /// `Some(until)` while the host is in its cool-down.
    pub fn blocked_until(&self, _host: &str) -> Option<SystemTime> {
        todo!("implemented by the wmpcw-core implementer")
    }

    /// Deletes all cached responses (not the block list). Returns the number of bytes freed.
    pub fn clear_cache(&self) -> Result<u64, HttpError> {
        todo!("implemented by the wmpcw-core implementer")
    }

    pub fn stats(&self) -> HttpStats {
        todo!("implemented by the wmpcw-core implementer")
    }
}

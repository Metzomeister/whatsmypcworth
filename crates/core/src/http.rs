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
use encoding_rs::Encoding;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{OnceCell, OwnedSemaphorePermit, Semaphore};

/// The `User-Agent` sent with every request.
pub const DEFAULT_USER_AGENT: &str = concat!("WhatsMyPCWorth/", env!("CARGO_PKG_VERSION"), " (+desktop price check)");

/// Default upper bound for a response body.
pub const DEFAULT_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Longest cool-down a `Retry-After` header can ask for.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(6 * 60 * 60);

/// How much of a body is searched for challenge markers.
const MARKER_WINDOW: usize = 8 * 1024;

/// Redirect limit when following redirects.
const MAX_REDIRECTS: usize = 8;

/// A `Retry-After` on a 5xx answer longer than this is not waited for (no retry).
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);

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

tokio::task_local! {
    /// Set while the future given to [`refreshing_prices`] runs.
    static REFRESH_PRICES: ();
}

/// Cached answers with at most this lifetime are prices (offers, histories); longer-lived ones
/// (searches, pictures, archive copies) do not change and are never fetched again by a refresh.
const PRICE_TTL_LIMIT: Duration = Duration::from_secs(24 * 3600);

/// A refresh still uses answers this young, so pressing the button repeatedly does not flood a platform.
const REFRESH_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// Runs `future` so that every price request in it asks the platform again instead of using a
/// cached answer older than five minutes. Does not reach into tasks spawned by `future`.
pub async fn refreshing_prices<F: Future>(future: F) -> F::Output {
    REFRESH_PRICES.scope((), future).await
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

impl HttpError {
    /// A copy of the error (shared results of coalesced requests).
    fn duplicate(&self) -> HttpError {
        match self {
            HttpError::Blocked { host, status, until } => {
                HttpError::Blocked { host: host.clone(), status: *status, until: *until }
            }
            HttpError::Status { status, url } => HttpError::Status { status: *status, url: url.clone() },
            HttpError::Timeout { url } => HttpError::Timeout { url: url.clone() },
            HttpError::Network { url, message } => HttpError::Network { url: url.clone(), message: message.clone() },
            HttpError::TooLarge { url, limit } => HttpError::TooLarge { url: url.clone(), limit: *limit },
            HttpError::InvalidUrl(s) => HttpError::InvalidUrl(s.clone()),
            HttpError::Json { url, message } => HttpError::Json { url: url.clone(), message: message.clone() },
            HttpError::Io(s) => HttpError::Io(s.clone()),
        }
    }
}

/// What kind of resource a request is for; selects the default [`HostPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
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
    /// Cached answers older than this are not used (they are still stored for `cache_ttl`).
    pub(crate) max_age: Option<Duration>,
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

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
        }
    }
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
            max_age: None,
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
    ///
    /// `User-Agent` and `Cookie` are not sent from here: the client always uses its own honest
    /// user agent and never sends cookies.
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

    /// Stable key of the cached answer: method + URL + body (FNV-1a 64).
    fn cache_key(&self) -> u64 {
        let mut h = Fnv64::new();
        h.write(self.method.as_str().as_bytes());
        h.write(&[0]);
        h.write(self.url.as_bytes());
        h.write(&[0]);
        h.write(self.body.as_deref().unwrap_or(&[]));
        h.finish()
    }

    /// Key for coalescing identical concurrent requests: the cache key plus everything else
    /// that can change the outcome.
    fn flight_key(&self) -> u64 {
        let mut h = Fnv64::new();
        h.write(&self.cache_key().to_le_bytes());
        h.write(&[u8::from(self.refresh), u8::from(self.follow_redirects), self.politeness as u8]);
        for (n, v) in &self.headers {
            h.write(n.as_bytes());
            h.write(&[0]);
            h.write(v.as_bytes());
            h.write(&[0]);
        }
        for s in &self.allowed_statuses {
            h.write(&s.to_le_bytes());
        }
        h.write(&(self.max_bytes as u64).to_le_bytes());
        h.write(&[self.retries.unwrap_or(u8::MAX)]);
        h.finish()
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
        let (encoding, _) = self.charset();
        let (text, _) = encoding.decode_with_bom_removal(&self.body);
        text.into_owned()
    }

    /// Body decoded with an explicit charset label (`"gb18030"`, `"shift_jis"`, `"euc-kr"`,
    /// `"iso-8859-1"` ...), ignoring what the server declared.
    ///
    /// Labels follow the WHATWG Encoding Standard (so `"iso-8859-1"` is windows-1252); an
    /// unknown label decodes as UTF-8.
    pub fn text_as(&self, encoding_label: &str) -> String {
        let encoding = Encoding::for_label(encoding_label.trim().as_bytes()).unwrap_or(encoding_rs::UTF_8);
        let (text, _) = encoding.decode_with_bom_removal(&self.body);
        text.into_owned()
    }

    /// The charset [`Response::text`] uses and where it came from
    /// (`"header"`, `"bom"`, `"meta"` or `"default"`).
    pub fn charset(&self) -> (&'static Encoding, &'static str) {
        if let Some(e) = self.header("content-type").and_then(charset_from_content_type) {
            return (e, "header");
        }
        if let Some((e, _)) = Encoding::for_bom(&self.body) {
            return (e, "bom");
        }
        if let Some(e) = sniff_meta_charset(&self.body) {
            return (e, "meta");
        }
        (encoding_rs::UTF_8, "default")
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, HttpError> {
        serde_json::from_slice(&self.body)
            .map_err(|e| HttpError::Json { url: self.url.clone(), message: e.to_string() })
    }
}

/// `charset=` parameter of a `Content-Type` value, if it names a known encoding.
fn charset_from_content_type(content_type: &str) -> Option<&'static Encoding> {
    content_type.split(';').skip(1).find_map(|param| {
        let (name, value) = param.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        Encoding::for_label(value.trim().trim_matches(|c| c == '"' || c == '\'').as_bytes())
    })
}

/// Charset declared by `<meta charset>`, `<meta http-equiv="Content-Type" content="...charset=...">`
/// or an XML declaration in the first 2 KiB. A declared UTF-16 means UTF-8 (WHATWG rule: such
/// a declaration in an ASCII-compatible document cannot be true).
fn sniff_meta_charset(body: &[u8]) -> Option<&'static Encoding> {
    static META: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(
            r#"(?i)<meta\b[^>]*?charset\s*=\s*["']?\s*([a-z0-9_.:\-]+)|<\?xml\b[^>]*?encoding\s*=\s*["']([a-z0-9_.:\-]+)"#,
        )
        .expect("valid regex")
    });
    let head = body.get(..body.len().min(2048))?;
    let caps = META.captures(head)?;
    let label = caps.get(1).or_else(|| caps.get(2))?.as_bytes();
    let encoding = Encoding::for_label(label)?;
    if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        return Some(encoding_rs::UTF_8);
    }
    Some(encoding)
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
    inner: Arc<Inner>,
}

struct Inner {
    config: HttpConfig,
    /// Follows up to [`MAX_REDIRECTS`] redirects.
    client: reqwest::Client,
    /// Built on first use of [`Request::no_redirects`].
    client_no_redirects: OnceLock<Result<reqwest::Client, String>>,
    host_policies: Mutex<HashMap<String, HostPolicy>>,
    gates: Mutex<HashMap<GateKey, Arc<Gate>>>,
    blocks: Mutex<HashMap<String, BlockEntry>>,
    /// Serialises writes of `blocked.json`.
    block_file_lock: Mutex<()>,
    inflight: Mutex<HashMap<u64, Arc<OnceCell<Outcome>>>>,
    counters: Counters,
    temp_counter: AtomicU64,
}

type Outcome = Result<Response, HttpError>;

#[derive(Default)]
struct Counters {
    network_requests: AtomicU64,
    cache_hits: AtomicU64,
    refused_blocked: AtomicU64,
    bytes_downloaded: AtomicU64,
}

/// A gate per host and politeness class; `None` = one shared gate for a host with its own
/// policy ([`Http::set_host_policy`]).
type GateKey = (String, Option<Politeness>);

#[derive(Clone, Copy, Debug)]
struct BlockEntry {
    until: SystemTime,
    status: Option<u16>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Http {
    /// Builds the client (reqwest with rustls, HTTP/2, gzip, brotli, system proxy; no cookie store).
    ///
    /// When `cache_dir` is set, the block list of an earlier run is loaded from
    /// `<cache_dir>/blocked.json`. Does not need a running async runtime.
    pub fn new(config: HttpConfig) -> Result<Http, HttpError> {
        let client = build_client(&config, true)?;
        let longest = config.block_cooldown.max(MAX_RETRY_AFTER);
        let blocks = config.cache_dir.as_deref().map(|dir| load_blocks(dir, longest)).unwrap_or_default();
        Ok(Http {
            inner: Arc::new(Inner {
                config,
                client,
                client_no_redirects: OnceLock::new(),
                host_policies: Mutex::new(HashMap::new()),
                gates: Mutex::new(HashMap::new()),
                blocks: Mutex::new(blocks),
                block_file_lock: Mutex::new(()),
                inflight: Mutex::new(HashMap::new()),
                counters: Counters::default(),
                temp_counter: AtomicU64::new(0),
            }),
        })
    }

    /// Performs a request, honouring cache, politeness and block rules.
    ///
    /// Returns `Ok` for every HTTP status that is not a block; callers check `status` or call
    /// [`Response::ok`]. A block (see the module docs and `docs/ARCHITECTURE.md`) returns
    /// [`HttpError::Blocked`] and starts the host's cool-down.
    pub async fn send(&self, mut request: Request) -> Result<Response, HttpError> {
        if REFRESH_PRICES.try_with(|_| ()).is_ok() && request.cache_ttl.is_some_and(|ttl| ttl <= PRICE_TTL_LIMIT) {
            request.max_age = Some(REFRESH_MAX_AGE);
        }
        let url = parse_url(&request.url)?;
        let host = url.host_str().map(str::to_string).ok_or_else(|| HttpError::InvalidUrl(request.url.clone()))?;

        // A cache hit costs nothing and is served even while the host is in its cool-down.
        if request.cache_ttl.is_some()
            && !request.refresh
            && let Some(hit) = self.read_cache(&request).await
        {
            self.inner.counters.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(hit);
        }
        if let Some(err) = self.refuse_if_blocked(&host) {
            return Err(err);
        }
        if request.cache_ttl.is_none() {
            return self.fetch(&request, &url, &host).await;
        }

        // Identical concurrent requests: the first one fetches, the others wait for its result.
        let flight_key = request.flight_key();
        let cell = lock(&self.inner.inflight).entry(flight_key).or_insert_with(|| Arc::new(OnceCell::new())).clone();
        let mut led = false;
        let outcome = cell
            .get_or_init(|| {
                led = true;
                self.fetch_cacheable(&request, &url, &host)
            })
            .await;
        {
            let mut inflight = lock(&self.inner.inflight);
            if inflight.get(&flight_key).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
                inflight.remove(&flight_key);
            }
        }
        match outcome {
            Ok(response) => {
                let mut response = response.clone();
                if !led && response.is_success() {
                    response.from_cache = true;
                    self.inner.counters.cache_hits.fetch_add(1, Ordering::Relaxed);
                }
                Ok(response)
            }
            Err(err) => {
                if !led && matches!(err, HttpError::Blocked { .. }) {
                    self.inner.counters.refused_blocked.fetch_add(1, Ordering::Relaxed);
                }
                Err(err.duplicate())
            }
        }
    }

    /// Overrides the politeness rules for one host (exact host name, e.g. `"web.archive.org"`),
    /// for both page and asset requests.
    ///
    /// Page and asset requests to that host then share one queue with this policy. Setting the
    /// policy the host already has changes nothing. A new policy starts a new queue that keeps
    /// the time of the host's last request start, so changing it never lets a request out
    /// early; requests already waiting keep the rules they started with.
    pub fn set_host_policy(&self, host: &str, policy: HostPolicy) {
        let mut policies = lock(&self.inner.host_policies);
        if policies.get(host) == Some(&policy) {
            return;
        }
        policies.insert(host.to_string(), policy);
        let mut gates = lock(&self.inner.gates);
        let last_start = gates.iter().filter(|((h, _), _)| h == host).filter_map(|(_, g)| g.last_start_hint()).max();
        gates.retain(|(h, _), _| h != host);
        gates.insert((host.to_string(), None), Arc::new(Gate::new(policy, last_start)));
    }

    /// `Some(until)` while the host is in its cool-down.
    pub fn blocked_until(&self, host: &str) -> Option<SystemTime> {
        let now = SystemTime::now();
        lock(&self.inner.blocks).get(host).map(|b| b.until).filter(|until| *until > now)
    }

    /// Deletes all cached responses (not the block list). Returns the number of bytes freed.
    pub fn clear_cache(&self) -> Result<u64, HttpError> {
        let Some(dir) = self.cache_root() else { return Ok(0) };
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(HttpError::Io(format!("{}: {e}", dir.display()))),
        };
        let mut freed = 0u64;
        for entry in entries {
            let entry = entry.map_err(|e| HttpError::Io(format!("{}: {e}", dir.display())))?;
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => freed += meta.len(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(HttpError::Io(format!("{}: {e}", path.display()))),
            }
        }
        Ok(freed)
    }

    pub fn stats(&self) -> HttpStats {
        let c = &self.inner.counters;
        HttpStats {
            network_requests: c.network_requests.load(Ordering::Relaxed),
            cache_hits: c.cache_hits.load(Ordering::Relaxed),
            refused_blocked: c.refused_blocked.load(Ordering::Relaxed),
            bytes_downloaded: c.bytes_downloaded.load(Ordering::Relaxed),
        }
    }

    // ---- network ------------------------------------------------------------------------

    /// Leader of a coalesced cacheable request: looks at the cache once more (an identical
    /// request may just have stored it), then fetches.
    async fn fetch_cacheable(&self, request: &Request, url: &reqwest::Url, host: &str) -> Outcome {
        if !request.refresh
            && let Some(hit) = self.read_cache(request).await
        {
            self.inner.counters.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(hit);
        }
        self.fetch(request, url, host).await
    }

    /// Network path: politeness, block detection, retries, caching.
    async fn fetch(&self, request: &Request, url: &reqwest::Url, host: &str) -> Outcome {
        let max_retries = request.retries.unwrap_or(match request.method {
            Method::Get => 1,
            Method::Post => 0,
        });
        let mut attempt: u8 = 0;
        loop {
            let gate = self.gate(host, request.politeness);
            let permit = gate.enter().await;
            // The host may have blocked us while this request was waiting in the queue.
            if let Some(err) = self.refuse_if_blocked(host) {
                return Err(err);
            }
            let started = Instant::now();
            let result = self.attempt(request, url).await;
            drop(permit);

            let raw = match result {
                Ok(raw) => raw,
                Err(failure) => {
                    log::debug!(
                        "{} {} failed after {:?}: {}",
                        request.method.as_str(),
                        url,
                        started.elapsed(),
                        failure.error
                    );
                    if failure.retryable && attempt < max_retries {
                        tokio::time::sleep(backoff(attempt)).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(failure.error);
                }
            };
            log::debug!(
                "{} {} -> {} ({} bytes, {:?})",
                request.method.as_str(),
                url,
                raw.status,
                raw.body.len(),
                started.elapsed()
            );

            if is_block(raw.status, &raw.headers, &raw.body, &request.allowed_statuses) {
                let retry_after = header_value(&raw.headers, "retry-after").and_then(parse_retry_after);
                let until = self.record_block(host, Some(raw.status), retry_after);
                let final_host = reqwest::Url::parse(&raw.url).ok().and_then(|u| u.host_str().map(str::to_string));
                if let Some(final_host) = final_host.filter(|h| h != host) {
                    self.record_block(&final_host, Some(raw.status), retry_after);
                }
                return Err(HttpError::Blocked { host: host.to_string(), status: Some(raw.status), until });
            }
            if raw.too_large {
                return Err(HttpError::TooLarge { url: url.to_string(), limit: request.max_bytes });
            }
            if (500..600).contains(&raw.status) && attempt < max_retries {
                let wait = backoff(attempt);
                match header_value(&raw.headers, "retry-after").and_then(parse_retry_after) {
                    Some(asked) if asked > MAX_RETRY_WAIT => {} // the server wants a long pause: give up now
                    asked => {
                        tokio::time::sleep(asked.map_or(wait, |a| a.max(wait))).await;
                        attempt += 1;
                        continue;
                    }
                }
            }

            let response = Response {
                status: raw.status,
                url: raw.url,
                headers: raw.headers,
                body: Bytes::from(raw.body),
                from_cache: false,
                fetched_at: SystemTime::now(),
            };
            if let Some(ttl) = request.cache_ttl
                && response.is_success()
            {
                self.write_cache(request, &response, ttl).await;
            }
            return Ok(response);
        }
    }

    /// One request on the wire, body read up to `max_bytes` (plus gzip sniffing).
    async fn attempt(&self, request: &Request, url: &reqwest::Url) -> Result<RawResponse, AttemptFailure> {
        let client = if request.follow_redirects {
            &self.inner.client
        } else {
            self.no_redirect_client().map_err(|message| AttemptFailure {
                error: HttpError::Network { url: url.to_string(), message },
                retryable: false,
            })?
        };
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
        };
        let mut builder =
            client.request(method, url.clone()).timeout(request.timeout.unwrap_or(self.inner.config.request_timeout));
        for (name, value) in &request.headers {
            // Honesty is guaranteed here, not left to each caller: the configured User-Agent
            // always goes out, and cookies never do.
            if is_forbidden_header(name) {
                log::warn!("{url}: request header `{name}` ignored (the client never sends it from callers)");
                continue;
            }
            builder = builder.header(name.as_str(), value.as_str());
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }
        let mut response = builder.send().await.map_err(|e| failure(e, url))?;
        self.inner.counters.network_requests.fetch_add(1, Ordering::Relaxed);

        let status = response.status().as_u16();
        let final_url = response.url().to_string();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(n, v)| (n.as_str().to_ascii_lowercase(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();

        let mut raw = RawResponse { status, url: final_url, headers, body: Vec::new(), too_large: false };
        // A status-only block does not need the body.
        if is_status_block(status, &raw.headers, &request.allowed_statuses) {
            return Ok(raw);
        }
        let limit = request.max_bytes;
        if response.content_length().is_some_and(|len| len > limit as u64) {
            raw.too_large = true;
            return Ok(raw);
        }
        while let Some(chunk) = response.chunk().await.map_err(|e| failure(e, url))? {
            self.inner.counters.bytes_downloaded.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            if raw.body.len() + chunk.len() > limit {
                // Keep the beginning for the challenge-marker check.
                let room = MARKER_WINDOW.saturating_sub(raw.body.len()).min(chunk.len());
                raw.body.extend_from_slice(chunk.get(..room).unwrap_or(&[]));
                raw.too_large = true;
                return Ok(raw);
            }
            raw.body.extend_from_slice(&chunk);
        }
        // The web archive sometimes sends gzip without saying so.
        if raw.body.starts_with(&[0x1f, 0x8b]) {
            match gunzip(&raw.body, limit) {
                Ok(Some(plain)) => raw.body = plain,
                Ok(None) => raw.too_large = true,
                Err(e) => log::debug!("{url}: body starts like gzip but is not ({e}); kept as is"),
            }
        }
        Ok(raw)
    }

    fn no_redirect_client(&self) -> Result<&reqwest::Client, String> {
        self.inner
            .client_no_redirects
            .get_or_init(|| build_client(&self.inner.config, false).map_err(|e| e.to_string()))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn gate(&self, host: &str, class: Politeness) -> Arc<Gate> {
        let own_policy = lock(&self.inner.host_policies).get(host).copied();
        let key = (host.to_string(), if own_policy.is_some() { None } else { Some(class) });
        let policy = own_policy.unwrap_or(match class {
            Politeness::Page => self.inner.config.page_policy,
            Politeness::Asset => self.inner.config.asset_policy,
        });
        lock(&self.inner.gates).entry(key).or_insert_with(|| Arc::new(Gate::new(policy, None))).clone()
    }

    // ---- blocks -------------------------------------------------------------------------

    /// `Some(Blocked)` (and counts it) while the host is in its cool-down.
    fn refuse_if_blocked(&self, host: &str) -> Option<HttpError> {
        let now = SystemTime::now();
        let entry = {
            let mut blocks = lock(&self.inner.blocks);
            match blocks.get(host).copied() {
                Some(b) if b.until > now => Some(b),
                Some(_) => {
                    blocks.remove(host);
                    None
                }
                None => None,
            }
        }?;
        self.inner.counters.refused_blocked.fetch_add(1, Ordering::Relaxed);
        Some(HttpError::Blocked { host: host.to_string(), status: entry.status, until: entry.until })
    }

    /// Starts (or extends) the host's cool-down and stores the block list. Returns its end.
    fn record_block(&self, host: &str, status: Option<u16>, retry_after: Option<Duration>) -> SystemTime {
        let asked = retry_after.map_or(Duration::ZERO, |d| d.min(MAX_RETRY_AFTER));
        let now = SystemTime::now();
        // An absurd configured cool-down cannot overflow the clock: fall back to the cap.
        let until = now
            .checked_add(self.inner.config.block_cooldown.max(asked))
            .or_else(|| now.checked_add(MAX_RETRY_AFTER))
            .unwrap_or(now);
        let until = {
            let mut blocks = lock(&self.inner.blocks);
            let entry = blocks.entry(host.to_string()).or_insert(BlockEntry { until, status });
            if entry.until < until {
                *entry = BlockEntry { until, status };
            }
            entry.until
        };
        log::warn!("{host} blocked the request (status {status:?}); no requests to it until {until:?}");
        self.save_blocks();
        until
    }

    fn save_blocks(&self) {
        let Some(dir) = self.inner.config.cache_dir.as_deref() else { return };
        let _guard = lock(&self.inner.block_file_lock);
        let now = SystemTime::now();
        let file = BlockFile {
            hosts: lock(&self.inner.blocks)
                .iter()
                .filter(|(_, b)| b.until > now)
                .map(|(h, b)| (h.clone(), BlockRecord { until_unix_ms: unix_ms(b.until), status: b.status }))
                .collect(),
        };
        let result = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string()).and_then(|json| {
            write_atomic(&dir.join("blocked.json"), &json, &self.temp_suffix()).map_err(|e| e.to_string())
        });
        if let Err(e) = result {
            log::warn!("could not store the block list in {}: {e}", dir.display());
        }
    }

    // ---- cache --------------------------------------------------------------------------

    fn cache_root(&self) -> Option<PathBuf> {
        self.inner.config.cache_dir.as_ref().map(|d| d.join("http"))
    }

    fn cache_path(&self, request: &Request) -> Option<PathBuf> {
        self.cache_root().map(|d| d.join(format!("{:016x}.bin", request.cache_key())))
    }

    fn temp_suffix(&self) -> String {
        format!("{}-{}", std::process::id(), self.inner.temp_counter.fetch_add(1, Ordering::Relaxed))
    }

    /// A valid cached answer for the request; any problem (missing, corrupt, expired, other
    /// request with the same hash) is a miss.
    async fn read_cache(&self, request: &Request) -> Option<Response> {
        let ttl = request.cache_ttl?;
        let ttl = request.max_age.map_or(ttl, |age| ttl.min(age));
        let path = self.cache_path(request)?;
        let data = tokio::fs::read(&path).await.ok()?;
        let entry = CacheEntry::decode(&data);
        let Some((meta, body)) = entry else {
            log::debug!("ignoring corrupt cache entry {}", path.display());
            return None;
        };
        let now_ms = unix_ms(SystemTime::now());
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        // An entry "fetched in the future" (clock set back, damaged file) cannot be judged: miss.
        let fresh = meta.fetched_unix_ms <= now_ms
            && now_ms < meta.expires_unix_ms
            && now_ms < meta.fetched_unix_ms.saturating_add(ttl_ms);
        let same_request = meta.method == request.method.as_str()
            && meta.request_url == request.url
            && meta.body_hash == body_hash(request.body.as_deref());
        if !fresh || !same_request {
            return None;
        }
        Some(Response {
            status: meta.status,
            url: meta.url,
            headers: meta.headers,
            body: Bytes::copy_from_slice(body),
            from_cache: true,
            fetched_at: UNIX_EPOCH.checked_add(Duration::from_millis(meta.fetched_unix_ms))?,
        })
    }

    async fn write_cache(&self, request: &Request, response: &Response, ttl: Duration) {
        let Some(path) = self.cache_path(request) else { return };
        let fetched = unix_ms(response.fetched_at);
        let meta = CacheMeta {
            method: request.method.as_str().to_string(),
            request_url: request.url.clone(),
            body_hash: body_hash(request.body.as_deref()),
            status: response.status,
            url: response.url.clone(),
            // Cookies are never used; do not keep them on disk.
            headers: response.headers.iter().filter(|(n, _)| n != "set-cookie").cloned().collect(),
            fetched_unix_ms: fetched,
            expires_unix_ms: fetched.saturating_add(u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX)),
        };
        let Some(data) = CacheEntry::encode(&meta, &response.body) else { return };
        let suffix = self.temp_suffix();
        let result = tokio::task::spawn_blocking(move || write_atomic(&path, &data, &suffix)).await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => log::warn!("could not write the HTTP cache: {e}"),
            Err(e) => log::warn!("could not write the HTTP cache: {e}"),
        }
    }
}

fn build_client(config: &HttpConfig, follow_redirects: bool) -> Result<reqwest::Client, HttpError> {
    let redirect = if follow_redirects {
        reqwest::redirect::Policy::limited(MAX_REDIRECTS)
    } else {
        reqwest::redirect::Policy::none()
    };
    reqwest::Client::builder()
        .user_agent(config.user_agent.clone())
        .connect_timeout(config.connect_timeout)
        .timeout(config.request_timeout)
        .redirect(redirect)
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
        .map_err(|e| HttpError::Network { url: String::new(), message: format!("cannot build the HTTP client: {e}") })
}

fn parse_url(url: &str) -> Result<reqwest::Url, HttpError> {
    let parsed = reqwest::Url::parse(url).map_err(|e| HttpError::InvalidUrl(format!("{url}: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
        return Err(HttpError::InvalidUrl(url.to_string()));
    }
    Ok(parsed)
}

/// Wait before retry number `attempt + 1`: 1 s, 3 s, 9 s, 27 s, then 30 s.
fn backoff(attempt: u8) -> Duration {
    Duration::from_secs(3u64.saturating_pow(u32::from(attempt)).min(30))
}

struct RawResponse {
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    too_large: bool,
}

struct AttemptFailure {
    error: HttpError,
    retryable: bool,
}

fn failure(e: reqwest::Error, url: &reqwest::Url) -> AttemptFailure {
    let url = url.to_string();
    if e.is_timeout() {
        return AttemptFailure { error: HttpError::Timeout { url }, retryable: true };
    }
    // Builder errors (bad header) and redirect loops will not get better by trying again.
    let retryable = !(e.is_builder() || e.is_redirect());
    let mut message = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(s) = source {
        message.push_str(": ");
        message.push_str(&s.to_string());
        source = s.source();
    }
    AttemptFailure { error: HttpError::Network { url, message }, retryable }
}

/// Decompresses a gzip body (all members). `Ok(None)` when it exceeds `limit`.
fn gunzip(data: &[u8], limit: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let decoder = flate2::read::MultiGzDecoder::new(data);
    decoder.take(limit as u64 + 1).read_to_end(&mut out)?;
    Ok((out.len() <= limit).then_some(out))
}

/// Request headers a caller may not set: they would replace the honest `User-Agent` or carry
/// cookies (rule R4). Names are lower-case ([`Request::header`] lower-cases them).
fn is_forbidden_header(name: &str) -> bool {
    matches!(name, "user-agent" | "cookie" | "cookie2")
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// `Retry-After`: delay in seconds or an HTTP date. Dates in the past mean no delay.
fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let when = jiff::fmt::rfc2822::parse(value).ok()?.timestamp().as_millisecond();
    let now = i64::try_from(unix_ms(SystemTime::now())).ok()?;
    Some(Duration::from_millis(u64::try_from(when.saturating_sub(now)).unwrap_or(0)))
}

// ---- block detection ----------------------------------------------------------------------

/// Status rules (unless the status is allowed): 429; any 403; 503 with `cf-mitigated`.
fn is_status_block(status: u16, headers: &[(String, String)], allowed: &[u16]) -> bool {
    if allowed.contains(&status) {
        return false;
    }
    match status {
        429 | 403 => true,
        503 => header_value(headers, "cf-mitigated").is_some(),
        _ => false,
    }
}

/// Complete block rule: status rules, or a challenge marker in the first 8 kB of the body.
///
/// The body markers are not applied to an archived copy (a response with a `Memento-Datetime`
/// header, RFC 7089 - e.g. a Wayback Machine `id_` playback): its body is a page recorded years
/// ago, not the server's answer to us. A challenge page that happened to be archived must not
/// put the archive into a cool-down; the archive crate recognises it with
/// [`is_challenge_page`] and treats it as unusable content. Status rules still apply.
fn is_block(status: u16, headers: &[(String, String)], body: &[u8], allowed: &[u16]) -> bool {
    let archived_copy = header_value(headers, "memento-datetime").is_some();
    is_status_block(status, headers, allowed) || (!archived_copy && has_challenge_marker(body))
}

/// `true` when the first 8 kB of `body` contain one of the challenge / CAPTCHA / bot-wall
/// markers that [`Http::send`] treats as a block (see `docs/ARCHITECTURE.md` 3.1).
///
/// For callers that receive archived pages, whose bodies `send` does not check.
pub fn is_challenge_page(body: &[u8]) -> bool {
    has_challenge_marker(body)
}

/// Challenge / CAPTCHA / bot-wall markers in the first 8 kB.
///
/// `/cdn-cgi/challenge-platform/` only counts when it is not one of Cloudflare's passive
/// `/cdn-cgi/challenge-platform/scripts/...` beacons, which Cloudflare injects into ordinary
/// pages of the sites it serves (seen in small error pages that are no challenge).
pub(crate) fn has_challenge_marker(body: &[u8]) -> bool {
    const MARKERS: [&[u8]; 6] = [
        b"Just a moment...",
        b"Attention Required! | Cloudflare",
        b"cf-challenge",
        b"captcha-delivery.com",
        b"g-recaptcha",
        b"hcaptcha",
    ];
    const PLATFORM: &[u8] = b"/cdn-cgi/challenge-platform/";
    let head = body.get(..body.len().min(MARKER_WINDOW)).unwrap_or(body);
    if MARKERS.iter().any(|m| contains(head, m)) {
        return true;
    }
    let mut rest = head;
    while let Some(i) = find(rest, PLATFORM) {
        let after = rest.get(i + PLATFORM.len()..).unwrap_or(&[]);
        let passive = after.starts_with(b"scripts/")
            || (after.len() > 4 && after.starts_with(b"h/") && after[3] == b'/' && after[4..].starts_with(b"scripts/"));
        if !passive {
            return true;
        }
        rest = after;
    }
    contains(head, b"Access Denied") && (contains_ci(head, b"akamai") || contains_ci(head, b"edgesuite"))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle).is_some()
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

// ---- politeness ---------------------------------------------------------------------------

/// Per-host queue: at most `max_concurrent` requests in flight, starts at least `min_interval`
/// apart, served in arrival order (tokio's semaphore and mutex are fair).
struct Gate {
    min_interval: Duration,
    slots: Arc<Semaphore>,
    last_start: tokio::sync::Mutex<Option<Instant>>,
}

impl Gate {
    /// `last_start`: the host's last request start in an earlier queue, if any.
    fn new(policy: HostPolicy, last_start: Option<Instant>) -> Gate {
        Gate {
            min_interval: policy.min_interval,
            slots: Arc::new(Semaphore::new(policy.max_concurrent.clamp(1, Semaphore::MAX_PERMITS))),
            last_start: tokio::sync::Mutex::new(last_start),
        }
    }

    /// The last request start, for handing over to a replacement queue. While a request holds
    /// the spacing lock it is about to start, so "now" is the conservative answer then.
    fn last_start_hint(&self) -> Option<Instant> {
        match self.last_start.try_lock() {
            Ok(last) => *last,
            Err(_) => Some(Instant::now()),
        }
    }

    /// Waits for a slot and for the spacing; the returned permit frees the slot when dropped.
    async fn enter(&self) -> Option<OwnedSemaphorePermit> {
        // The semaphore is never closed; `None` would only mean "no limit" and cannot happen.
        let permit = self.slots.clone().acquire_owned().await.ok();
        let mut last = self.last_start.lock().await;
        if let Some(previous) = *last
            && !self.min_interval.is_zero()
            && let Some(next) = previous.checked_add(self.min_interval)
        {
            tokio::time::sleep_until(tokio::time::Instant::from_std(next)).await;
        }
        *last = Some(Instant::now());
        permit
    }
}

// ---- persistence ----------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct BlockFile {
    hosts: HashMap<String, BlockRecord>,
}

#[derive(Serialize, Deserialize)]
struct BlockRecord {
    until_unix_ms: u64,
    status: Option<u16>,
}

/// Reads the block list of an earlier run. The file is untrusted input: an end time beyond what
/// `SystemTime` can hold, or further away than the longest cool-down this client ever starts
/// (`longest`), is cut down to `now + longest`, so a damaged file (or a clock that was set back)
/// can neither crash the start nor shut a platform out for good.
fn load_blocks(cache_dir: &Path, longest: Duration) -> HashMap<String, BlockEntry> {
    let path = cache_dir.join("blocked.json");
    let Ok(data) = std::fs::read(&path) else { return HashMap::new() };
    let file: BlockFile = match serde_json::from_slice(&data) {
        Ok(f) => f,
        Err(e) => {
            log::warn!("ignoring unreadable block list {}: {e}", path.display());
            return HashMap::new();
        }
    };
    let now = SystemTime::now();
    let latest = now.checked_add(longest).unwrap_or(now);
    file.hosts
        .into_iter()
        .map(|(host, r)| {
            let until = UNIX_EPOCH.checked_add(Duration::from_millis(r.until_unix_ms)).unwrap_or(latest).min(latest);
            (host, BlockEntry { until, status: r.status })
        })
        .filter(|(_, b)| b.until > now)
        .collect()
}

#[derive(Serialize, Deserialize)]
struct CacheMeta {
    method: String,
    request_url: String,
    body_hash: String,
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
    fetched_unix_ms: u64,
    expires_unix_ms: u64,
}

/// Cache file layout: magic, little-endian u32 length of the JSON metadata, metadata, body.
struct CacheEntry;

impl CacheEntry {
    const MAGIC: &'static [u8; 8] = b"WMPCWHC1";

    fn encode(meta: &CacheMeta, body: &[u8]) -> Option<Vec<u8>> {
        let json = serde_json::to_vec(meta).ok()?;
        let len = u32::try_from(json.len()).ok()?;
        let mut out = Vec::with_capacity(Self::MAGIC.len() + 4 + json.len() + body.len());
        out.extend_from_slice(Self::MAGIC);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(body);
        Some(out)
    }

    fn decode(data: &[u8]) -> Option<(CacheMeta, &[u8])> {
        let rest = data.strip_prefix(Self::MAGIC.as_slice())?;
        let len_bytes: [u8; 4] = rest.get(..4)?.try_into().ok()?;
        let len = usize::try_from(u32::from_le_bytes(len_bytes)).ok()?;
        let json = rest.get(4..4 + len)?;
        let body = rest.get(4 + len..)?;
        let meta: CacheMeta = serde_json::from_slice(json).ok()?;
        Some((meta, body))
    }
}

/// Writes `data` to `path` via a temporary file in the same directory and a rename.
fn write_atomic(path: &Path, data: &[u8], unique: &str) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("path without a directory"))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("entry");
    let temp = dir.join(format!(".{name}.{unique}.tmp"));
    std::fs::write(&temp, data)?;
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

fn unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn body_hash(body: Option<&[u8]>) -> String {
    let mut h = Fnv64::new();
    h.write(body.unwrap_or(&[]));
    format!("{:016x}", h.finish())
}

/// FNV-1a, 64 bit: stable across Rust versions and platforms (unlike `DefaultHasher`).
struct Fnv64(u64);

impl Fnv64 {
    fn new() -> Self {
        Fnv64(0xcbf2_9ce4_8422_2325)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    #[test]
    fn fnv_is_the_reference_fnv1a() {
        let mut f = Fnv64::new();
        f.write(b"a");
        assert_eq!(f.finish(), 0xaf63_dc4c_8601_ec8c);
        let mut f = Fnv64::new();
        f.write(b"foobar");
        assert_eq!(f.finish(), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn cache_key_covers_method_url_and_body() {
        let a = Request::post("https://x.test/api", "q=1", "text/plain");
        let b = Request::post("https://x.test/api", "q=2", "text/plain");
        let g = Request::get("https://x.test/api");
        assert_ne!(a.cache_key(), b.cache_key());
        assert_ne!(a.cache_key(), g.cache_key());
        assert_eq!(a.cache_key(), Request::post("https://x.test/api", "q=1", "text/plain").cache_key());
        // Headers are not part of the cache key, but of the coalescing key.
        let with_header = Request::get("https://x.test/api").header("accept-language", "de");
        assert_eq!(g.cache_key(), with_header.cache_key());
        assert_ne!(g.flight_key(), with_header.flight_key());
    }

    #[test]
    fn status_rules() {
        assert!(is_status_block(429, &[], &[]));
        assert!(is_status_block(403, &[], &[]));
        assert!(is_status_block(503, &h(&[("cf-mitigated", "challenge")]), &[]));
        assert!(!is_status_block(503, &[], &[]));
        assert!(!is_status_block(404, &[], &[]));
        assert!(!is_status_block(403, &[], &[403]));
        assert!(!is_status_block(429, &[], &[429]));
    }

    #[test]
    fn markers_only_in_the_first_8_kb() {
        let mut body = vec![b' '; MARKER_WINDOW];
        body.extend_from_slice(b"g-recaptcha");
        assert!(!has_challenge_marker(&body));
        assert!(has_challenge_marker(b"<div class=\"g-recaptcha\"></div>"));
        assert!(has_challenge_marker(b"<script src=\"/cdn-cgi/challenge-platform/h/g/orchestrate/chl_page/v1\">"));
        assert!(!has_challenge_marker(b"<script>var u='/cdn-cgi/challenge-platform/scripts/jsd/main.js'</script>"));
        assert!(!has_challenge_marker(
            b"<script src='/cdn-cgi/challenge-platform/h/b/scripts/jsd/abc/main.js'></script>"
        ));
        assert!(has_challenge_marker(b"<H1>Access Denied</H1> https://errors.edgesuite.net/18.1"));
        assert!(!has_challenge_marker(b"<H1>Access Denied</H1> please log in"));
    }

    #[test]
    fn retry_after_forms() {
        assert_eq!(parse_retry_after("120"), Some(Duration::from_secs(120)));
        assert_eq!(parse_retry_after(" 0 "), Some(Duration::ZERO));
        assert_eq!(parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
        let future = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(3600);
        let text = jiff::fmt::rfc2822::DateTimePrinter::new().timestamp_to_rfc9110_string(&future).unwrap();
        let d = parse_retry_after(&text).unwrap();
        assert!(d > Duration::from_secs(3590) && d <= Duration::from_secs(3600), "{d:?} from {text}");
        assert_eq!(parse_retry_after("soon"), None);
    }

    #[test]
    fn backoff_sequence() {
        let s: Vec<u64> = (0..6).map(|a| backoff(a).as_secs()).collect();
        assert_eq!(s, vec![1, 3, 9, 27, 30, 30]);
    }

    #[test]
    fn cache_entry_round_trip_and_corruption() {
        let meta = CacheMeta {
            method: "GET".into(),
            request_url: "https://x.test/".into(),
            body_hash: body_hash(None),
            status: 200,
            url: "https://x.test/".into(),
            headers: h(&[("content-type", "text/html")]),
            fetched_unix_ms: 1,
            expires_unix_ms: 2,
        };
        let data = CacheEntry::encode(&meta, b"hello").unwrap();
        let (m, body) = CacheEntry::decode(&data).unwrap();
        assert_eq!((m.status, body), (200, b"hello".as_slice()));
        assert!(CacheEntry::decode(&data[..10]).is_none());
        assert!(CacheEntry::decode(b"garbage").is_none());
        let mut broken = data.clone();
        broken[14] = b'#';
        assert!(CacheEntry::decode(&broken).is_none());
    }

    #[test]
    fn invalid_urls() {
        assert!(matches!(parse_url("ftp://x.test/"), Err(HttpError::InvalidUrl(_))));
        assert!(matches!(parse_url("not a url"), Err(HttpError::InvalidUrl(_))));
        assert!(parse_url("https://geizhals.de/?fs=5600x").is_ok());
    }
}

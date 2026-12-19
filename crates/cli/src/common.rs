//! Pieces shared by the commands: errors, output, snapshot loading, small formatters.

use serde::Serialize;
use std::future::Future;
use std::path::{Path, PathBuf};
use wmpcw_engine::{EngineConfig, Pricer};
use wmpcw_model::{Date, HardwareSnapshot, HistoryDepth, RegionSource, SkipReason};

/// Why a command did not finish.
#[derive(Debug)]
pub enum CliError {
    /// The command line is wrong (exit code 2).
    Usage(String),
    /// The command ran but failed (exit code 1).
    Failed(String),
}

impl From<String> for CliError {
    fn from(message: String) -> Self {
        CliError::Failed(message)
    }
}

/// What a command prints on stdout and the exit code it wants.
#[derive(Debug)]
pub struct Output {
    pub text: String,
    pub code: i32,
}

impl Output {
    /// Success (exit code 0).
    pub fn ok(text: String) -> Self {
        Output { text, code: 0 }
    }
}

pub type CmdResult = Result<Output, CliError>;

/// Shorthand for a usage error.
pub fn usage(message: impl Into<String>) -> CliError {
    CliError::Usage(message.into())
}

/// Refuses stray words after a command that takes no arguments (`wmpcw scan extra`), instead of
/// silently ignoring them.
pub fn no_arguments(parsed: &crate::args::Parsed) -> Result<(), CliError> {
    match parsed.positionals.first() {
        None => Ok(()),
        Some(word) => Err(usage(format!("takes no arguments, only options (got '{word}')"))),
    }
}

/// The cache folder: `--cache-dir` or the standard per-user folder.
pub fn cache_dir(explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(wmpcw_core::paths::cache_dir)
}

/// The engine's pricing logic with the given cache folder. Nothing is saved besides the cache.
pub fn make_pricer(cache_dir: Option<PathBuf>) -> Result<Pricer, CliError> {
    let config = EngineConfig { data_dir: None, cache_dir, snapshot: None, country: None };
    Ok(Pricer::new(&config)?)
}

/// Logs (at `-v`) how many requests went to the network and how many came from the cache.
pub fn log_http_stats(pricer: &Pricer) {
    let stats = pricer.http().stats();
    log::info!(
        "HTTP: {} network requests, {} cache hits, {} refused (cool-down), {:.1} kB downloaded",
        stats.network_requests,
        stats.cache_hits,
        stats.refused_blocked,
        stats.bytes_downloaded as f64 / 1024.0
    );
}

/// Runs a future to the end on a small multi-thread runtime (two workers, like the engine).
pub fn block_on<F: Future>(future: F) -> Result<F::Output, CliError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| CliError::Failed(format!("cannot start the async runtime: {e}")))?;
    Ok(runtime.block_on(future))
}

/// Reads a hardware snapshot saved as JSON.
pub fn load_snapshot(path: &Path) -> Result<HardwareSnapshot, CliError> {
    let text = std::fs::read_to_string(path).map_err(|e| CliError::Failed(format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|e| CliError::Failed(format!("{} is not a hardware snapshot: {e}", path.display())))
}

/// The snapshot from `--snapshot FILE`, or a scan of this machine.
pub fn snapshot_or_scan(path: Option<PathBuf>) -> Result<HardwareSnapshot, CliError> {
    match path {
        Some(p) => load_snapshot(&p),
        None => Ok(wmpcw_hardware::scan()),
    }
}

/// Pretty JSON plus a final newline.
pub fn json_text<T: Serialize>(value: &T) -> Result<String, CliError> {
    let mut text = serde_json::to_string_pretty(value).map_err(|e| CliError::Failed(format!("JSON output: {e}")))?;
    text.push('\n');
    Ok(text)
}

/// Today in the local time zone.
pub fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// Human wording for how far back a platform tells prices.
pub fn history_text(depth: HistoryDepth) -> String {
    match depth {
        HistoryDepth::None => "current prices only".to_string(),
        HistoryDepth::Days(days) => format!("own history, about {days} days"),
        HistoryDepth::Full => "own history, complete".to_string(),
        HistoryDepth::ArchiveOnly => "web archive copies only".to_string(),
    }
}

/// Human wording for how the region was found.
pub fn source_text(source: RegionSource) -> &'static str {
    match source {
        RegionSource::IpGeolocation => "IP address",
        RegionSource::SystemLocale => "Windows region setting (IP lookup failed)",
        RegionSource::Manual => "the --country option",
        RegionSource::Default => "default (nothing could be detected)",
    }
}

/// Human wording for why a part is not priced.
pub fn skip_text(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::IntegratedGraphics => "integrated graphics",
        SkipReason::Onboard => "onboard part",
        SkipReason::OemOnly => "OEM-only part",
        SkipReason::Unidentified => "not identified",
        SkipReason::ExcludedByUser => "left out by the user",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_cache_dir_wins() {
        assert_eq!(cache_dir(Some(PathBuf::from("x"))), Some(PathBuf::from("x")));
    }

    #[test]
    fn texts_are_filled() {
        assert_eq!(history_text(HistoryDepth::Days(730)), "own history, about 730 days");
        assert!(source_text(RegionSource::IpGeolocation).contains("IP"));
        assert_eq!(skip_text(SkipReason::Onboard), "onboard part");
    }

    #[test]
    fn missing_snapshot_is_a_clear_error() {
        let err = load_snapshot(Path::new("does-not-exist.json")).unwrap_err();
        assert!(matches!(err, CliError::Failed(m) if m.contains("does-not-exist.json")));
    }

    #[test]
    fn snapshot_json_round_trips() {
        let snapshot = HardwareSnapshot::default();
        let text = json_text(&snapshot).unwrap();
        let back: HardwareSnapshot = serde_json::from_str(&text).unwrap();
        assert_eq!(back, snapshot);
    }
}

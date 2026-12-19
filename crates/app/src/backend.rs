//! The one place that decides which backend the window talks to.
//!
//! * default: the real engine (`wmpcw-engine`), started lazily by the first command, so the
//!   window paints its first frame before the engine thread, its runtime or its HTTP client
//!   exist;
//! * `--demo`: the built-in demo backend with made-up data.

use crate::cli::Options;
use crate::demo::{DemoBackend, DemoConfig};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use wmpcw_engine::{EngineConfig, EngineHandle};
use wmpcw_model::{Backend, Command, Event, HardwareSnapshot, NoticeLevel, Waker};

/// Creates the backend for the given options. `waker` repaints the window after events.
pub fn create(options: &Options, waker: Waker) -> Box<dyn Backend> {
    if options.demo {
        if let Some(snapshot) = &options.snapshot {
            log::warn!("--snapshot {} is ignored: the demo backend has its own made-up PC", snapshot.display());
        }
        return Box::new(DemoBackend::new(waker, DemoConfig::default()));
    }
    match engine_config(options) {
        Ok(config) => Box::new(LazyEngine::new(config, waker)),
        Err(message) => {
            log::error!("{message}");
            Box::new(Unavailable::new(message, waker))
        }
    }
}

/// `true` when the backend made by [`create`] shows made-up data.
pub fn is_demo(options: &Options) -> bool {
    options.demo
}

/// `true` when `--country` was handed to the backend at creation, so the window must not send
/// `SetCountry` for it (that would start a second pricing run).
pub fn takes_country_at_start(options: &Options) -> bool {
    !options.demo
}

/// Maps the command line onto the engine's start-up options.
///
/// `--snapshot` prices someone else's (or a recorded) PC: nothing is saved then, so the
/// user's own manual parts and chosen products are neither shown nor overwritten.
fn engine_config(options: &Options) -> Result<EngineConfig, String> {
    let mut config = EngineConfig::for_user();
    config.country = options.country;
    if let Some(path) = &options.snapshot {
        config.snapshot = Some(read_snapshot(path)?);
        config.data_dir = None;
    }
    if config.cache_dir.is_none() {
        log::warn!("no per-user cache folder (LOCALAPPDATA unset): every start asks the platforms again");
    }
    Ok(config)
}

/// Reads a hardware snapshot written by `wmpcw scan --json`.
fn read_snapshot(path: &Path) -> Result<HardwareSnapshot, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("cannot read the snapshot {}: {e}", path.display()))?;
    parse_snapshot(path, &text)
}

/// Parses the text of a snapshot file.
fn parse_snapshot(path: &Path, text: &str) -> Result<HardwareSnapshot, String> {
    serde_json::from_str(text).map_err(|e| format!("{} is not a hardware snapshot: {e}", path.display()))
}

/// The real engine, spawned by the first command.
///
/// `wmpcw_engine::spawn` itself only starts a thread, but that thread immediately builds the
/// async runtime and the HTTP client (TLS roots); deferring the spawn to the first command
/// (`Start`, sent after the first frame) keeps all of that off the start-up path.
struct LazyEngine {
    config: EngineConfig,
    waker: Waker,
    handle: OnceLock<EngineHandle>,
}

impl LazyEngine {
    fn new(config: EngineConfig, waker: Waker) -> LazyEngine {
        LazyEngine { config, waker, handle: OnceLock::new() }
    }

    fn handle(&self) -> &EngineHandle {
        self.handle.get_or_init(|| {
            log::debug!("starting the engine");
            wmpcw_engine::spawn(self.config.clone(), self.waker.clone())
        })
    }
}

impl Backend for LazyEngine {
    fn send(&self, command: Command) {
        self.handle().send(command);
    }

    fn try_recv(&self) -> Option<Event> {
        // Before the first command there is no engine and nothing to receive.
        self.handle.get()?.try_recv()
    }
}

/// Stands in for the engine when it cannot be started as asked (an unreadable `--snapshot`):
/// answers `Start` with an error notice instead of silently scanning this PC.
struct Unavailable {
    message: String,
    waker: Waker,
    queue: Mutex<VecDeque<Event>>,
}

impl Unavailable {
    fn new(message: String, waker: Waker) -> Unavailable {
        Unavailable { message, waker, queue: Mutex::new(VecDeque::new()) }
    }
}

impl Backend for Unavailable {
    fn send(&self, command: Command) {
        if !matches!(command, Command::Start) {
            return;
        }
        if let Ok(mut queue) = self.queue.lock() {
            queue.push_back(Event::Notice {
                level: NoticeLevel::Error,
                key: "engine-failed".into(),
                message: self.message.clone(),
            });
        }
        (self.waker)();
    }

    fn try_recv(&self) -> Option<Event> {
        self.queue.lock().ok()?.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn options(args: &[&str]) -> Options {
        Options::parse(args.iter().copied()).expect("valid options")
    }

    #[test]
    fn country_goes_into_the_engine_config() {
        let config = engine_config(&options(&["--country", "at"])).expect("config");
        assert_eq!(config.country.map(|c| c.code().to_string()), Some("AT".to_string()));
        assert!(config.snapshot.is_none());
        assert!(takes_country_at_start(&options(&["--country", "at"])));
        assert!(!takes_country_at_start(&options(&["--demo", "--country", "at"])));
    }

    #[test]
    fn snapshot_is_read_and_disables_saving() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("snap.json");
        let snapshot = HardwareSnapshot::default();
        std::fs::write(&path, serde_json::to_string(&snapshot).expect("json")).expect("write");
        let arg = path.to_string_lossy().to_string();
        let config = engine_config(&options(&["--snapshot", &arg])).expect("config");
        assert_eq!(config.snapshot, Some(snapshot));
        assert!(config.data_dir.is_none());
    }

    #[test]
    fn bad_snapshots_are_reported_not_replaced_by_a_scan() {
        let missing = PathBuf::from("does-not-exist/snap.json");
        let err = read_snapshot(&missing).expect_err("missing file");
        assert!(err.contains("cannot read the snapshot"), "{err}");
        let err = parse_snapshot(&missing, "{ not json").expect_err("bad json");
        assert!(err.contains("is not a hardware snapshot"), "{err}");

        let woken = Arc::new(AtomicUsize::new(0));
        let counter = woken.clone();
        let backend = Unavailable::new("broken".into(), Arc::new(move || _ = counter.fetch_add(1, Ordering::SeqCst)));
        backend.send(Command::ScanHardware);
        assert!(backend.try_recv().is_none());
        backend.send(Command::Start);
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        match backend.try_recv() {
            Some(Event::Notice { level: NoticeLevel::Error, message, .. }) => assert_eq!(message, "broken"),
            other => panic!("unexpected {other:?}"),
        }
        assert!(backend.try_recv().is_none());
    }

    #[test]
    fn the_engine_is_not_started_before_the_first_command() {
        let backend = LazyEngine::new(EngineConfig::default(), Arc::new(|| {}));
        assert!(backend.try_recv().is_none());
        assert!(backend.handle.get().is_none());
    }
}

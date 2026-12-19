//! A tiny `log::Log` implementation that writes to stderr (`-v`, `-vv`, `-vvv`).

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::io::Write;
use std::sync::OnceLock;
use std::time::Instant;

struct Logger {
    started: Instant,
    /// Level for the application's own crates (`wmpcw_*`).
    own: LevelFilter,
    /// Level for every other crate (HTTP stack ...).
    other: LevelFilter,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Level for the application's own crates for a given number of `-v`.
fn own_level(verbose: u8) -> LevelFilter {
    match verbose {
        0 => LevelFilter::Error,
        1 => LevelFilter::Info,
        2 => LevelFilter::Debug,
        _ => LevelFilter::Trace,
    }
}

/// Level for every other crate: errors only by default (like the application's own crates),
/// warnings from `-v` on, debug output with `-vvv`.
fn other_level(verbose: u8) -> LevelFilter {
    match verbose {
        0 => LevelFilter::Error,
        1 | 2 => LevelFilter::Warn,
        _ => LevelFilter::Debug,
    }
}

/// Installs the logger. Without `-v` only errors are shown; `-v` adds progress (info), `-vv` debug
/// output of the application's crates, `-vvv` also the libraries' own logging.
pub fn init(verbose: u8) {
    let own = own_level(verbose);
    let other = other_level(verbose);
    let logger = LOGGER.get_or_init(|| Logger { started: Instant::now(), own, other });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(own.max(other));
    }
}

impl Logger {
    fn filter_for(&self, target: &str) -> LevelFilter {
        if target.starts_with("wmpcw") { self.own } else { self.other }
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.filter_for(metadata.target())
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = match record.level() {
            Level::Error => "ERROR",
            Level::Warn => "WARN ",
            Level::Info => "INFO ",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        };
        let seconds = self.started.elapsed().as_secs_f64();
        // A closed stderr is not worth failing for.
        let _ = writeln!(std::io::stderr().lock(), "[{seconds:7.3}s {level} {}] {}", record.target(), record.args());
    }

    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_verbosity() {
        assert_eq!(own_level(0), LevelFilter::Error);
        assert_eq!(own_level(1), LevelFilter::Info);
        assert_eq!(own_level(2), LevelFilter::Debug);
        assert_eq!(own_level(9), LevelFilter::Trace);
        // without -v a library warning must not appear either ("errors only")
        assert_eq!(other_level(0), LevelFilter::Error);
        assert_eq!(other_level(1), LevelFilter::Warn);
        assert_eq!(other_level(3), LevelFilter::Debug);
    }

    #[test]
    fn own_and_foreign_targets_are_filtered_separately() {
        let logger = Logger { started: Instant::now(), own: LevelFilter::Info, other: LevelFilter::Warn };
        let meta = |level, target| Metadata::builder().level(level).target(target).build();
        assert!(logger.enabled(&meta(Level::Info, "wmpcw_engine::pricing")));
        assert!(!logger.enabled(&meta(Level::Debug, "wmpcw_engine")));
        assert!(!logger.enabled(&meta(Level::Info, "reqwest::connect")));
        assert!(logger.enabled(&meta(Level::Warn, "reqwest::connect")));
    }
}

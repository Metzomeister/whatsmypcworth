//! A minimal `log` backend: one line per record on stderr, with the time since start.
//!
//! The released exe has no console, so this output is only visible when stderr is redirected
//! (`WhatsMyPCWorth.exe -v 2> log.txt`). Warnings and errors are always written; `--verbose`
//! adds the rest. Engine code never logs serial numbers or addresses (ARCHITECTURE R7).

use log::{LevelFilter, Log, Metadata, Record};
use std::io::Write;
use std::sync::OnceLock;
use std::time::Instant;

struct StderrLogger {
    start: Instant,
    level: LevelFilter,
}

static LOGGER: OnceLock<StderrLogger> = OnceLock::new();

/// Installs the logger once; later calls change nothing.
pub fn init(level: LevelFilter) {
    let logger = LOGGER.get_or_init(|| StderrLogger { start: Instant::now(), level });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(logger.level);
    }
}

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // Other crates' debug chatter (winit, glutin, rustls ...) only from warnings up.
        metadata.level() <= self.level
            && (metadata.level() <= log::Level::Warn || metadata.target().starts_with("wmpcw") || is_app(metadata))
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let elapsed = self.start.elapsed();
        // A closed or missing stderr is not worth failing over.
        let _ = writeln!(
            std::io::stderr().lock(),
            "{:>4}.{:03} {:<5} {}: {}",
            elapsed.as_secs(),
            elapsed.subsec_millis(),
            record.level(),
            record.target(),
            record.args()
        );
    }

    fn flush(&self) {}
}

fn is_app(metadata: &Metadata<'_>) -> bool {
    metadata.target().starts_with("WhatsMyPCWorth") || metadata.target().starts_with("whats_my_pc_worth")
}

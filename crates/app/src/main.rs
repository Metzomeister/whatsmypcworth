//! What's My PC Worth? - the desktop application.
//!
//! Scans the PC, prices every part on the platforms of the user's country and shows the total.
//! The window talks to a backend through `wmpcw_model::protocol`; see `backend.rs` for which.

// No console window for the shipped exe (debug builds keep it for logs).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod cli;
mod demo;
mod i18n;
mod icons;
mod images;
mod logger;
mod platform;
mod state;
mod theme;
mod ui;

use std::process::ExitCode;
use std::time::Instant;

fn main() -> ExitCode {
    let started = Instant::now();
    let options = match cli::Options::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("{err}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    if options.help {
        print!("{}", cli::USAGE);
        return ExitCode::SUCCESS;
    }
    logger::init(if options.verbose { log::LevelFilter::Debug } else { log::LevelFilter::Warn });

    // One window per user session. `--screenshot` runs are automated checks that open and
    // close on their own; they may run next to an open window.
    if options.screenshot.is_none() {
        let titles = [i18n::T::AppTitle.get(i18n::Lang::En), i18n::T::AppTitle.get(i18n::Lang::De)];
        if platform::claim_single_instance(&titles) == platform::Instance::AlreadyRunning {
            log::info!("already running; brought the open window to the front");
            return ExitCode::SUCCESS;
        }
    }

    match ui::run(options, started) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("What's My PC Worth? could not open its window: {err}");
            ExitCode::FAILURE
        }
    }
}

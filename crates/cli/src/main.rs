//! `wmpcw`: the command-line front end of *What's My PC Worth?*.
//!
//! Scans this PC, identifies its parts, finds them on the price platforms of the user's country
//! and prints what they cost today or on a past day. Plain text, or JSON with `--json`.
//! See `wmpcw --help`.

mod args;
mod common;
mod help;
mod hw;
mod logger;
mod net;
mod price;
mod table;

use args::{Parsed, Spec};
use common::{CliError, CmdResult};
use std::io::Write;

/// Exit code of a command line that could not be understood.
const EXIT_USAGE: i32 = 2;

type Handler = fn(&Parsed) -> CmdResult;

/// The commands: name, accepted options, implementation.
const COMMANDS: &[(&str, Spec, Handler)] = &[
    ("scan", hw::SCAN_SPEC, hw::scan),
    ("identify", hw::IDENTIFY_SPEC, hw::identify),
    ("region", net::REGION_SPEC, net::region),
    ("providers", net::PROVIDERS_SPEC, net::providers),
    ("search", net::SEARCH_SPEC, net::search),
    ("price", price::PRICE_SPEC, price::price),
    ("price-url", price::PRICE_URL_SPEC, price::price_url),
];

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&argv));
}

/// Runs one command line and returns the exit code.
fn run(argv: &[String]) -> i32 {
    // Options before the command word (`wmpcw -v price`) work as well as after it.
    let takes_value = |option: &str| COMMANDS.iter().any(|(_, spec, _)| spec.values.contains(&option));
    let Some(at) = args::find_command(argv, takes_value) else {
        return match argv.iter().map(String::as_str).find(|a| matches!(*a, "-V" | "--version")) {
            Some(_) => print_out(concat!("wmpcw ", env!("CARGO_PKG_VERSION"), "\n")),
            None if argv.iter().any(|a| a == "-h" || a == "--help") => print_out(help::MAIN),
            None if argv.is_empty() => {
                eprint!("{}", help::MAIN);
                EXIT_USAGE
            }
            None => fail_usage(
                &argv
                    .iter()
                    .find(|a| a.starts_with('-'))
                    .map_or_else(|| "missing command".to_string(), |a| format!("unknown option {a}")),
            ),
        };
    };
    let name = argv[at].as_str();
    let mut rest: Vec<String> = argv[..at].to_vec();
    rest.extend_from_slice(&argv[at + 1..]);

    if name == "help" {
        let topic = rest.iter().find(|a| !a.starts_with('-'));
        return match topic {
            None => print_out(help::MAIN),
            Some(t) => match help::for_command(t) {
                Some(text) => print_out(text),
                None => fail_usage(&format!("no help for unknown command '{t}'")),
            },
        };
    }
    let Some((_, spec, handler)) = COMMANDS.iter().find(|(n, _, _)| *n == name) else {
        return fail_usage(&format!("unknown command '{name}'"));
    };
    let parsed = match args::parse(spec, &rest) {
        Ok(p) => p,
        Err(message) => return fail_usage(&format!("{name}: {message}")),
    };
    if parsed.help {
        return print_out(help::for_command(name).unwrap_or(help::MAIN));
    }
    logger::init(parsed.verbose);
    match handler(&parsed) {
        Ok(output) => {
            let written = print_out(&output.text);
            if written != 0 { written } else { output.code }
        }
        Err(CliError::Usage(message)) => fail_usage(&format!("{name}: {message}")),
        Err(CliError::Failed(message)) => {
            eprintln!("wmpcw {name}: {message}");
            1
        }
    }
}

/// Writes to stdout; a closed pipe (`wmpcw price | head`) ends quietly.
fn print_out(text: &str) -> i32 {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(e) => {
            eprintln!("wmpcw: cannot write the output: {e}");
            1
        }
    }
}

fn fail_usage(message: &str) -> i32 {
    eprintln!("wmpcw: {message}\nTry 'wmpcw --help'.");
    EXIT_USAGE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_args(list: &[&str]) -> i32 {
        run(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn usage_errors_exit_with_two() {
        assert_eq!(run_args(&[]), 2);
        assert_eq!(run_args(&["frobnicate"]), 2);
        assert_eq!(run_args(&["price", "--nope"]), 2);
        assert_eq!(run_args(&["price", "--country", "ZZZZ"]), 2);
        assert_eq!(run_args(&["price", "--date", "tomorrow"]), 2);
        assert_eq!(run_args(&["search", "geizhals"]), 2);
        assert_eq!(run_args(&["-x"]), 2);
        assert_eq!(run_args(&["help", "frobnicate"]), 2);
        // stray words are refused instead of being silently ignored (no scan, no network)
        assert_eq!(run_args(&["scan", "extra"]), 2);
        assert_eq!(run_args(&["identify", "pc.json"]), 2);
        assert_eq!(run_args(&["region", "DE"]), 2);
        // a command option before the command word: its value is not taken for the command
        assert_eq!(run_args(&["--country", "ZZZZ", "price"]), 2);
        assert_eq!(run_args(&["--date", "nope", "price"]), 2);
    }

    #[test]
    fn help_and_version_exit_with_zero() {
        assert_eq!(run_args(&["--help"]), 0);
        assert_eq!(run_args(&["-V"]), 0);
        assert_eq!(run_args(&["help"]), 0);
        assert_eq!(run_args(&["help", "price"]), 0);
        assert_eq!(run_args(&["price", "--help"]), 0);
        assert_eq!(run_args(&["-v", "scan", "-h"]), 0);
    }

    #[test]
    fn every_command_has_help_and_a_unique_name() {
        let mut names: Vec<&str> = COMMANDS.iter().map(|(n, _, _)| *n).collect();
        for n in &names {
            assert!(help::for_command(n).is_some(), "{n}");
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), COMMANDS.len());
    }
}

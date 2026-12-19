//! A small hand-written argument parser: long options with a value (`--country DE` or
//! `--country=DE`), switches (`--json`), repeated `-v`, positional arguments and `--` to end the
//! options. Every command declares which options it knows; anything else is a usage error.

use std::path::PathBuf;
use wmpcw_model::{Country, Date};

/// The options one command accepts (the global ones are always accepted in addition).
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    /// Options that take a value, e.g. `--country`.
    pub values: &'static [&'static str],
    /// Options without a value, e.g. `--json`.
    pub switches: &'static [&'static str],
}

/// Options every command accepts.
const GLOBAL_VALUES: &[&str] = &["--cache-dir"];
const GLOBAL_SWITCHES: &[&str] = &["--help", "-h", "--verbose"];

/// The parsed command line of one command.
#[derive(Debug, Default)]
pub struct Parsed {
    /// Arguments that are not options, in order.
    pub positionals: Vec<String>,
    pub(crate) values: Vec<(String, String)>,
    pub(crate) switches: Vec<String>,
    /// How often `-v` / `--verbose` was given.
    pub verbose: u8,
    /// `-h` / `--help` was given.
    pub help: bool,
}

impl Parsed {
    /// The (last) value of an option, `None` when it was not given.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Whether a switch was given.
    pub fn switch(&self, name: &str) -> bool {
        self.switches.iter().any(|s| s == name)
    }

    /// `--country XX` as a country; `Ok(None)` when absent.
    pub fn country(&self, name: &str) -> Result<Option<Country>, String> {
        self.value(name).map(parse_country).transpose()
    }

    /// `--date YYYY-MM-DD` as a date; `Ok(None)` when absent.
    pub fn date(&self, name: &str) -> Result<Option<Date>, String> {
        self.value(name).map(parse_date).transpose()
    }

    /// `--cache-dir DIR`; `None` when absent (use the standard folder).
    pub fn cache_dir(&self) -> Option<PathBuf> {
        self.value("--cache-dir").map(PathBuf::from)
    }

    /// `--snapshot FILE`; `None` when absent.
    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.value(name).map(PathBuf::from)
    }
}

/// A two-letter country code (case does not matter).
pub fn parse_country(text: &str) -> Result<Country, String> {
    Country::parse(text.trim()).ok_or_else(|| format!("'{text}' is not a known country code (try DE, US, GB, JP ...)"))
}

/// A calendar day as `YYYY-MM-DD`.
pub fn parse_date(text: &str) -> Result<Date, String> {
    text.trim().parse::<Date>().map_err(|e| format!("'{text}' is not a date (expected YYYY-MM-DD): {e}"))
}

/// Parses `args` (everything after the command name) against `spec`.
pub fn parse(spec: &Spec, args: &[String]) -> Result<Parsed, String> {
    let mut out = Parsed::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            out.positionals.extend(iter.by_ref().cloned());
            break;
        }
        // `-v`, `-vv`, `-vvv`
        if arg.len() > 1 && arg.starts_with('-') && !arg.starts_with("--") && arg[1..].chars().all(|c| c == 'v') {
            out.verbose = out.verbose.saturating_add(u8::try_from(arg.len() - 1).unwrap_or(u8::MAX));
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (format!("--{n}"), Some(v.to_string())),
                None => (arg.clone(), None),
            };
            if is_value_option(spec, &name) {
                let value = match inline {
                    Some(v) => v,
                    None => iter.next().cloned().ok_or_else(|| format!("{name} needs a value"))?,
                };
                out.values.push((name, value));
            } else if is_switch(spec, &name) {
                if inline.is_some() {
                    return Err(format!("{name} does not take a value"));
                }
                match name.as_str() {
                    "--help" => out.help = true,
                    "--verbose" => out.verbose = out.verbose.saturating_add(1),
                    _ => out.switches.push(name),
                }
            } else {
                return Err(format!("unknown option {name}"));
            }
            continue;
        }
        if arg == "-h" {
            out.help = true;
            continue;
        }
        if arg.len() > 1 && arg.starts_with('-') {
            return Err(format!("unknown option {arg}"));
        }
        out.positionals.push(arg.clone());
    }
    Ok(out)
}

fn is_value_option(spec: &Spec, name: &str) -> bool {
    spec.values.contains(&name) || GLOBAL_VALUES.contains(&name)
}

fn is_switch(spec: &Spec, name: &str) -> bool {
    spec.switches.contains(&name) || GLOBAL_SWITCHES.contains(&name)
}

/// Where the command word is in `args` (after the program name), skipping leading options and
/// the values they take. `None` when there is no command.
///
/// `takes_value` says which options take a separate value (`--country DE price` must not mistake
/// `DE` for the command); the options themselves are checked later against the command's spec.
pub fn find_command(args: &[String], takes_value: impl Fn(&str) -> bool) -> Option<usize> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if arg == "--" {
            return None;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            if takes_value(arg) || GLOBAL_VALUES.contains(&arg.as_str()) {
                i += 1;
            }
            i += 1;
            continue;
        }
        return Some(i);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: Spec = Spec { values: &["--country", "--date"], switches: &["--json"] };

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn values_switches_and_positionals() {
        let p = parse(&SPEC, &args(&["a", "--country", "DE", "--json", "b", "--date=2021-06-18"])).unwrap();
        assert_eq!(p.positionals, ["a", "b"]);
        assert_eq!(p.value("--country"), Some("DE"));
        assert!(p.switch("--json"));
        assert_eq!(p.date("--date").unwrap().unwrap().to_string(), "2021-06-18");
        assert_eq!(p.country("--country").unwrap(), Country::parse("DE"));
    }

    #[test]
    fn verbose_counts_and_help() {
        let p = parse(&SPEC, &args(&["-vv", "-v", "--verbose", "-h"])).unwrap();
        assert_eq!(p.verbose, 4);
        assert!(p.help);
    }

    #[test]
    fn double_dash_ends_options() {
        let p = parse(&SPEC, &args(&["--", "-v", "--json"])).unwrap();
        assert_eq!(p.positionals, ["-v", "--json"]);
        assert!(!p.switch("--json"));
        assert_eq!(p.verbose, 0);
    }

    #[test]
    fn errors_are_helpful() {
        assert!(parse(&SPEC, &args(&["--nope"])).unwrap_err().contains("unknown option --nope"));
        assert!(parse(&SPEC, &args(&["-x"])).unwrap_err().contains("unknown option -x"));
        assert!(parse(&SPEC, &args(&["--country"])).unwrap_err().contains("needs a value"));
        assert!(parse(&SPEC, &args(&["--json=1"])).unwrap_err().contains("does not take a value"));
        assert!(parse_country("ZZZZ").is_err());
        assert!(parse_date("2021-13-40").is_err());
        assert!(parse_date("yesterday").is_err());
    }

    #[test]
    fn last_value_wins() {
        let p = parse(&SPEC, &args(&["--country", "DE", "--country", "us"])).unwrap();
        assert_eq!(p.country("--country").unwrap(), Country::parse("US"));
    }

    #[test]
    fn command_is_found_after_global_options() {
        let none = |_: &str| false;
        assert_eq!(find_command(&args(&["-v", "price", "--json"]), none), Some(1));
        assert_eq!(find_command(&args(&["--cache-dir", "x", "scan"]), none), Some(2));
        assert_eq!(find_command(&args(&["--help"]), none), None);
        assert_eq!(find_command(&[], none), None);
        // a command option with its value before the command word
        let country = |a: &str| a == "--country";
        assert_eq!(find_command(&args(&["--country", "DE", "price"]), country), Some(2));
        assert_eq!(find_command(&args(&["--country=DE", "price"]), country), Some(1));
    }
}

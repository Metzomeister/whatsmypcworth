//! Command-line options of the desktop application.

use crate::i18n::Lang;
use std::path::PathBuf;
use wmpcw_model::{Country, Date};

/// Which colour scheme to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Dark,
    Light,
}

/// Everything the command line can set.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Options {
    /// Use the built-in demo backend (made-up data, no network).
    pub demo: bool,
    /// Interface language; `None` = Windows UI language.
    pub lang: Option<Lang>,
    /// Price as of this day instead of today.
    pub date: Option<Date>,
    /// Price in this country instead of the detected one.
    pub country: Option<Country>,
    /// Colour scheme; `None` = follow the system.
    pub theme: Option<ThemeChoice>,
    /// Inner window size in points.
    pub size: Option<[f32; 2]>,
    /// Extra interface scale on top of the Windows display scaling (0.25 to 3).
    pub zoom: Option<f32>,
    /// A saved hardware snapshot to price instead of scanning (real engine only).
    pub snapshot: Option<PathBuf>,
    /// Render, wait until the backend is idle (at most 60 s), save the window as PNG and exit.
    pub screenshot: Option<PathBuf>,
    /// Open the details of the n-th part (counting from 1) once the parts are known.
    pub open_details: Option<usize>,
    /// Open the product chooser of the n-th part (counting from 1) once the parts are known.
    pub open_chooser: Option<usize>,
    /// Print start-up timings (process start to first frame, to engine idle) to stderr.
    pub timing: bool,
    /// Log what the application and the engine do to stderr.
    pub verbose: bool,
    /// Print the usage text and exit.
    pub help: bool,
}

/// Usage text for `--help` and argument errors.
pub const USAGE: &str = "\
What's My PC Worth?

Usage: WhatsMyPCWorth [options]

  --demo                   built-in demo data (no network, made-up prices)
  --lang de|en             interface language (default: Windows UI language)
  --country XX             price in this country (ISO code, e.g. DE, AT, GB, US)
  --date YYYY-MM-DD        price as of this day
  --theme <mode>           colour scheme: dark, light or system (default: follow Windows)
  --size WxH               window size, e.g. 1280x800
  --zoom <factor>          extra interface scale, e.g. 1.5 (simulates higher display scaling)
  --snapshot <file.json>   price a saved hardware snapshot (real engine only)
  --screenshot <file.png>  render until idle (max 60 s), save the window as PNG, exit
  --open-details <n>       open the details of part n (1 = first part)
  --open-chooser <n>       open the product chooser of part n (1 = first part)
  --timing                 print start-up timings to stderr
  --verbose, -v            log to stderr
  --help                   show this text
";

impl Options {
    /// Parses the arguments after the program name.
    pub fn parse<I, S>(args: I) -> Result<Options, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut opts = Options::default();
        let mut args = args.into_iter().map(Into::into);
        while let Some(arg) = args.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
                _ => (arg.clone(), None),
            };
            let mut value = |name: &str| -> Result<String, String> {
                inline.clone().or_else(|| args.next()).ok_or_else(|| format!("{name} needs a value"))
            };
            match flag.as_str() {
                "--demo" => opts.demo = true,
                "--help" | "-h" | "/?" => opts.help = true,
                "--timing" => opts.timing = true,
                "--verbose" | "-v" => opts.verbose = true,
                "--lang" => {
                    let v = value("--lang")?;
                    opts.lang = Some(Lang::parse(&v).ok_or_else(|| format!("unknown language {v:?} (de or en)"))?);
                }
                "--country" => {
                    let v = value("--country")?;
                    opts.country = Some(Country::parse(&v).ok_or_else(|| format!("invalid country code {v:?}"))?);
                }
                "--date" => {
                    let v = value("--date")?;
                    let date: Date = v.trim().parse().map_err(|_| format!("invalid date {v:?} (YYYY-MM-DD)"))?;
                    if date > jiff::ZonedDateTime::now().date() {
                        return Err(format!("{v:?} lies in the future; prices are known only up to today"));
                    }
                    opts.date = Some(date);
                }
                "--theme" => {
                    let v = value("--theme")?;
                    opts.theme = Some(match v.trim().to_ascii_lowercase().as_str() {
                        "dark" => ThemeChoice::Dark,
                        "light" => ThemeChoice::Light,
                        "system" => ThemeChoice::System,
                        _ => return Err(format!("unknown theme {v:?} (dark, light or system)")),
                    });
                }
                "--size" => {
                    let v = value("--size")?;
                    opts.size = Some(parse_size(&v).ok_or_else(|| format!("invalid size {v:?} (e.g. 1280x800)"))?);
                }
                "--zoom" => {
                    let v = value("--zoom")?;
                    let zoom: f32 = v.trim().parse().map_err(|_| format!("invalid zoom {v:?}"))?;
                    if !(0.25..=3.0).contains(&zoom) {
                        return Err(format!("zoom {v:?} out of range (0.25 to 3)"));
                    }
                    opts.zoom = Some(zoom);
                }
                "--snapshot" => opts.snapshot = Some(PathBuf::from(value("--snapshot")?)),
                "--screenshot" => opts.screenshot = Some(PathBuf::from(value("--screenshot")?)),
                "--open-details" => opts.open_details = Some(parse_index(&value("--open-details")?)?),
                "--open-chooser" => opts.open_chooser = Some(parse_index(&value("--open-chooser")?)?),
                other => return Err(format!("unknown option {other:?}")),
            }
        }
        Ok(opts)
    }
}

fn parse_size(text: &str) -> Option<[f32; 2]> {
    let (w, h) = text.trim().to_ascii_lowercase().split_once('x').map(|(w, h)| (w.to_string(), h.to_string()))?;
    let w: u32 = w.trim().parse().ok()?;
    let h: u32 = h.trim().parse().ok()?;
    ((320..=10_000).contains(&w) && (240..=10_000).contains(&h)).then_some([w as f32, h as f32])
}

fn parse_index(text: &str) -> Result<usize, String> {
    match text.trim().parse::<usize>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!("invalid part number {text:?} (1 = first part)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_flags() {
        let opts = Options::parse([
            "--demo",
            "--lang",
            "de",
            "--country=at",
            "--date",
            "2024-06-30",
            "--theme",
            "light",
            "--size",
            "900x700",
            "--screenshot",
            "out.png",
            "--open-details",
            "2",
            "--open-chooser=3",
            "--timing",
            "-v",
        ])
        .unwrap();
        assert!(opts.demo);
        assert_eq!(opts.lang, Some(Lang::De));
        assert_eq!(opts.country, Country::parse("AT"));
        assert_eq!(opts.date, Some(jiff::civil::date(2024, 6, 30)));
        assert_eq!(opts.theme, Some(ThemeChoice::Light));
        assert_eq!(opts.size, Some([900.0, 700.0]));
        assert_eq!(opts.screenshot, Some(PathBuf::from("out.png")));
        assert_eq!(opts.open_details, Some(2));
        assert_eq!(opts.open_chooser, Some(3));
        assert!(opts.timing && opts.verbose);
    }

    #[test]
    fn rejects_bad_values() {
        assert!(Options::parse(["--lang", "fr"]).is_err());
        assert!(Options::parse(["--date", "2024-13-01"]).is_err());
        assert!(Options::parse(["--date", "2999-01-01"]).is_err(), "no prices from the future");
        assert!(Options::parse(["--size", "12x"]).is_err());
        assert!(Options::parse(["--size", "100x100"]).is_err());
        assert!(Options::parse(["--open-details", "0"]).is_err());
        assert!(Options::parse(["--country"]).is_err());
        assert!(Options::parse(["--bogus"]).is_err());
        assert!(Options::parse(["--zoom", "9"]).is_err());
        assert_eq!(Options::parse(["--zoom", "1.5"]).unwrap().zoom, Some(1.5));
    }

    #[test]
    fn empty_is_default() {
        assert_eq!(Options::parse(Vec::<String>::new()).unwrap(), Options::default());
    }
}

//! String cleaning and the tokenizer shared by detected strings, queries and candidate titles.

use regex::Regex;

/// Compiles a regex literal once (R6). The patterns are literals of this crate, so a failure
/// is a programming error that every test run would reveal immediately.
macro_rules! re {
    ($pat:expr) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pat).expect("regex literal of wmpcw-identify is valid"));
        &*RE
    }};
}
pub(crate) use re;

/// Strings that firmware and drivers use when they have nothing to say (compared lower-case).
const PLACEHOLDERS: &[&str] = &[
    "",
    "-",
    "--",
    ".",
    "x.x",
    "none",
    "null",
    "empty",
    "unknown",
    "undefined",
    "undefined0",
    "not specified",
    "not applicable",
    "not available",
    "n/a",
    "na",
    "default",
    "default string",
    "to be filled by o.e.m.",
    "to be filled by o.e.m",
    "to be filled by oem",
    "system product name",
    "system manufacturer",
    "system version",
    "system serial number",
    "base board product name",
    "base_board_manufacturer",
    "base board manufacturer",
    "base board serial number",
    "type2 - board product name1",
    "type2 - board vendor name1",
    "chassis manufacturer",
    "oem",
    "o.e.m.",
    "invalid",
    "rev x.0x",
    "123456789012345678",
    "0123456789",
    "1234567890",
    "manufacturer00",
    "modulepartnumber00",
    "partnum0",
    "ssd",
];

/// Folds the Unicode variants that real data contains onto plain ASCII where that is
/// unambiguous: full-width Latin letters and digits (Japanese/Chinese titles), the many
/// space characters, dashes and the multiplication sign. NUL and other control characters
/// become spaces, trademark signs disappear.
pub(crate) fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let mapped = match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(' '),
            '\u{3000}' | '\u{00A0}' | '\u{2000}'..='\u{200B}' | '\u{202F}' | '\u{205F}' | '\u{FEFF}' => ' ',
            '\u{00D7}' | '\u{2715}' | '\u{2716}' => 'x',
            '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{FE63}' => '-',
            '\u{00AE}' | '\u{2122}' | '\u{00A9}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        };
        out.push(mapped);
    }
    out
}

/// Collapses runs of whitespace into one space and trims.
pub(crate) fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Removes `(R)`, `(TM)`, `(C)` in any case.
pub(crate) fn strip_marks(s: &str) -> String {
    re!(r"(?i)\((?:r|tm|c)\)").replace_all(s, " ").into_owned()
}

/// Common cleaning for every raw string: Unicode folding, trademark marks, whitespace, and
/// placeholder detection. Returns `None` for strings that carry no information.
pub(crate) fn clean(raw: &str) -> Option<String> {
    let s = collapse_ws(&strip_marks(&fold(raw)));
    if is_placeholder(&s) { None } else { Some(s) }
}

/// [`clean`] for optional fields.
pub(crate) fn clean_opt(raw: Option<&str>) -> Option<String> {
    raw.and_then(clean)
}

fn is_placeholder(s: &str) -> bool {
    let low = s.to_lowercase();
    if PLACEHOLDERS.contains(&low.as_str()) {
        return true;
    }
    if low.chars().all(|c| c == '0' || c == ' ' || c == '.') {
        return true;
    }
    let mut chars = low.chars();
    if let Some(first) = chars.next() {
        let count = low.chars().count();
        if count >= 6 && chars.all(|c| c == first) {
            return true;
        }
    }
    false
}

/// Only the ASCII letters and digits of `s`, lower-case: `100-100000065BOX` -> `100100000065box`.
/// Used for part-number containment tests only.
pub(crate) fn squash(s: &str) -> String {
    fold(s).chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// Canonical capacity token in decimal GB: `cap1000` for 1 TB, 1000 GB and 1024 GB.
pub(crate) fn cap_token(gb: u64) -> String {
    format!("cap{}", snap_cap(gb))
}

/// Snaps a capacity in GB to the nominal terabyte sizes when within 2.5 % (1024 GB -> 1 TB;
/// 960 GB stays a size of its own).
pub(crate) fn snap_cap(gb: u64) -> u64 {
    for nominal in [1000u64, 2000, 4000, 8000, 16000] {
        if gb.abs_diff(nominal) * 1000 <= nominal * 25 {
            return nominal;
        }
    }
    gb
}

/// The class of a character for token splitting.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    /// ASCII letters/digits and Latin letters with diacritics (`ä`, `ø`, `é`).
    Latin,
    /// Any other letter or digit (CJK, Cyrillic, ...).
    Other,
    Separator,
}

fn char_class(c: char) -> CharClass {
    if c.is_ascii_alphanumeric() || (c.is_alphabetic() && (c as u32) < 0x250) {
        CharClass::Latin
    } else if c.is_alphanumeric() {
        CharClass::Other
    } else {
        CharClass::Separator
    }
}

fn parse_u64(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 12 {
        return None;
    }
    s.parse().ok()
}

/// Decimal capacities such as `1.0TB`, `1,5 TB` or the German thousands form `1.000 GB`.
fn replace_decimal_caps(s: &str) -> String {
    re!(r"\b(\d{1,6})[.,](\d{1,3})\s*(tb|gb)\b")
        .replace_all(s, |c: &regex::Captures| {
            let whole = c.get(1).map_or("", |m| m.as_str());
            let frac = c.get(2).map_or("", |m| m.as_str());
            let unit = c.get(3).map_or("", |m| m.as_str());
            let (Some(w), Some(f)) = (parse_u64(whole), parse_u64(frac)) else {
                return c.get(0).map_or(String::new(), |m| m.as_str().to_string());
            };
            let gb = if unit == "gb" && frac.len() == 3 {
                // `1.000 GB`: a thousands separator, not a decimal point
                w * 1000 + f
            } else {
                let scale = 10u64.pow(frac.len() as u32);
                let unit_mb = if unit == "tb" { 1_000_000 } else { 1_000 };
                ((w * scale + f) * unit_mb / scale + 500) / 1000
            };
            format!(" {} ", cap_token(gb))
        })
        .into_owned()
}

/// Splits `s` into raw tokens: runs of Latin letters/digits or runs of other letters, split
/// at every separator and at each change between the two.
fn raw_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_class = CharClass::Separator;
    for c in s.chars() {
        let class = char_class(c);
        if class != cur_class && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if class != CharClass::Separator {
            cur.push(c);
        }
        cur_class = class;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Expands one raw token into normalised tokens (fused GPU names, capacities, units).
fn expand_token(t: &str, out: &mut Vec<String>) {
    if let Some(c) = re!(r"^(rtx|gtx|gt|rx|mx|hd|arc)(\d{3,4})([a-z]*)$").captures(t) {
        for i in 1..=3 {
            if let Some(m) = c.get(i).filter(|m| !m.as_str().is_empty()) {
                out.push(m.as_str().to_string());
            }
        }
        return;
    }
    if let Some(c) = re!(r"^(\d{3,4})(ti|xtx|xt|super|gre)$").captures(t) {
        out.extend([c[1].to_string(), c[2].to_string()]);
        return;
    }
    if let Some(c) = re!(r"^(\d{1,7})(gb|tb)$").captures(t)
        && let Some(n) = parse_u64(&c[1])
    {
        out.push(cap_token(if &c[2] == "tb" { n * 1000 } else { n }));
        return;
    }
    if let Some(c) = re!(r"^(\d{1,6})g$").captures(t) {
        // only memory/drive sizes: `5700G` and `3000G` are processors
        const SIZES: &[u64] = &[
            2, 4, 6, 8, 10, 12, 16, 20, 24, 32, 48, 64, 96, 120, 128, 240, 250, 256, 480, 500, 512, 960, 1000, 1024,
            2000, 2048, 4000, 4096, 8000,
        ];
        if let Some(n) = parse_u64(&c[1]).filter(|n| SIZES.contains(n)) {
            out.push(cap_token(n));
            return;
        }
    }
    if let Some(c) = re!(r"^(\d{3,5})(mhz|mts|mt|mbps)$").captures(t) {
        out.push(c[1].to_string());
        return;
    }
    if let Some(c) = re!(r"^(ryzen)([3579])$").captures(t) {
        out.extend([c[1].to_string(), c[2].to_string()]);
        return;
    }
    if let Some(c) = re!(r"^(\d{1,2})x(\d{1,4})(gb|g)?$").captures(t) {
        out.push(c[1].to_string());
        out.push("x".to_string());
        match (parse_u64(&c[2]), c.get(3)) {
            (Some(n), Some(_)) => out.push(cap_token(n)),
            _ => out.push(c[2].to_string()),
        }
        return;
    }
    if let Some(c) = re!(r"^(\d{1,4})(gb|g)x(\d{1,2})$").captures(t)
        && let Some(n) = parse_u64(&c[1])
    {
        out.extend([cap_token(n), "x".to_string(), c[3].to_string()]);
        return;
    }
    out.push(t.to_string());
}

/// Lower-cases and normalises `s` for tokenising (shared by [`tokens`] and the scorer's
/// marker search).
pub(crate) fn normalise_text(s: &str) -> String {
    let s = fold(s).to_lowercase();
    let s = strip_marks(&s);
    let s = s
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("wi-fi", "wifi");
    collapse_ws(&s)
}

/// The tokenizer (notes §6 with the verified fixes). Identical for detected strings,
/// queries and candidate titles.
///
/// * lower-case, Unicode-folded, trademark signs removed;
/// * fused GPU names split: `rtx3070ti` -> `rtx 3070 ti`, `3060Ti` -> `3060 ti`;
/// * capacities become `cap<GB>` tokens: `1 TB` = `1TB` = `1000GB` = `1024GB` -> `cap1000`;
/// * speeds lose their unit: `3200MHz` -> `3200`; watts are joined: `750 W` -> `750w`;
/// * module layouts are split: `2x8GB` -> `2 x cap8`, `8GBx2` -> `cap8 x 2`.
pub fn tokens(s: &str) -> Vec<String> {
    let s = replace_decimal_caps(&normalise_text(s));
    let mut expanded = Vec::new();
    for t in raw_tokens(&s) {
        expand_token(&t, &mut expanded);
    }
    // merge "<digits> <unit>" pairs
    let mut out: Vec<String> = Vec::with_capacity(expanded.len());
    let mut i = 0;
    while i < expanded.len() {
        let t = &expanded[i];
        let next = expanded.get(i + 1).map(String::as_str);
        if t.chars().all(|c| c.is_ascii_digit())
            && let Some(n) = parse_u64(t)
        {
            match next {
                Some("gb") => {
                    out.push(cap_token(n));
                    i += 2;
                    continue;
                }
                Some("tb") => {
                    out.push(cap_token(n * 1000));
                    i += 2;
                    continue;
                }
                Some("w") => {
                    out.push(format!("{n}w"));
                    i += 2;
                    continue;
                }
                Some("mhz") | Some("mt") | Some("mts") => {
                    out.push(t.clone());
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(t.clone());
        i += 1;
    }
    out
}

/// `true` when the token contains an ASCII digit.
pub(crate) fn has_digit(t: &str) -> bool {
    t.bytes().any(|b| b.is_ascii_digit())
}

/// `true` for capacity tokens (`cap16`).
pub(crate) fn is_cap(t: &str) -> bool {
    t.len() > 3 && t.starts_with("cap") && t[3..].bytes().all(|b| b.is_ascii_digit())
}

/// Formats a decimal GB capacity the way shops do: `1TB`, `1.5TB`, `500GB`.
pub(crate) fn fmt_cap(gb: u64) -> String {
    if gb >= 1000 && gb.is_multiple_of(1000) {
        format!("{}TB", gb / 1000)
    } else if gb >= 1000 && gb.is_multiple_of(100) {
        format!("{}.{}TB", gb / 1000, (gb % 1000) / 100)
    } else {
        format!("{gb}GB")
    }
}

/// Upper-case first letter of every word (for all-caps brand strings).
pub(crate) fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Removes every match of `re` and collapses whitespace.
pub(crate) fn remove(re: &Regex, s: &str) -> String {
    collapse_ws(&re.replace_all(s, " "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Vec<String> {
        tokens(s)
    }

    #[test]
    fn tokenizer_examples_from_the_notes() {
        assert_eq!(t("rtx3070ti"), ["rtx", "3070", "ti"]);
        assert_eq!(t("RTX 3060Ti"), ["rtx", "3060", "ti"]);
        assert_eq!(t("RX 6700XT"), ["rx", "6700", "xt"]);
        assert_eq!(t("B550-F"), ["b550", "f"]);
        assert_eq!(t("B550M"), ["b550m"]);
        assert_eq!(t("i5-12400F"), t("i5 12400F"));
        for s in ["1 TB", "1TB", "1000GB", "1024GB", "1.0TB", "1,0 TB", "1.000 GB"] {
            assert_eq!(t(s), ["cap1000"], "{s}");
        }
        assert_eq!(t("5600X"), ["5600x"]);
        assert_ne!(t("5600X"), t("5600XT"));
        assert_eq!(t("3200MHz"), ["3200"]);
        assert_eq!(t("750 W"), ["750w"]);
        assert_eq!(t("(2x8GB)"), ["2", "x", "cap8"]);
        assert_eq!(t("8GB×2枚"), ["cap8", "x", "2", "枚"]);
        assert_eq!(t("Ryzen5 5600X"), ["ryzen", "5", "5600x"]);
        assert_eq!(t("Intel® Core™ i5"), ["intel", "core", "i5"]);
        assert_eq!(t("ＲＴＸ３０７０"), ["rtx", "3070"]);
        assert_eq!(t("ROG STRIX B550-F GAMING (WI-FI)"), ["rog", "strix", "b550", "f", "gaming", "wifi"]);
        assert_eq!(t("m/køler"), ["m", "køler"]);
        assert_eq!(t("ゲーミングPC"), ["ゲーミング", "pc"]);
    }

    #[test]
    fn cleaning_and_placeholders() {
        assert_eq!(clean("  Intel(R) Core(TM) i5-14600K  ").as_deref(), Some("Intel Core i5-14600K"));
        assert_eq!(clean("To Be Filled By O.E.M."), None);
        assert_eq!(clean("Default string"), None);
        assert_eq!(clean("000000000"), None);
        assert_eq!(clean("XXXXXXXXXXXX"), None);
        assert_eq!(clean("7600 Series         ").as_deref(), Some("7600 Series"));
        assert_eq!(clean("AMD Ryzen 5 5600X\u{0}\u{0}junk").as_deref(), Some("AMD Ryzen 5 5600X junk"));
    }

    #[test]
    fn capacity_formatting() {
        assert_eq!(fmt_cap(1000), "1TB");
        assert_eq!(fmt_cap(1500), "1.5TB");
        assert_eq!(fmt_cap(512), "512GB");
        assert_eq!(snap_cap(1024), 1000);
        assert_eq!(snap_cap(960), 960);
    }
}

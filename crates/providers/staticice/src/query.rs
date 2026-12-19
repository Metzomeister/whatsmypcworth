//! Queries: StaticICE is a listing search, so a "product" of this crate is a normalised query.
//!
//! * [`Query::parse`] turns free text into tokens (the same rules for every entry point), so the same
//!   words always give the same `ProductRef::id`.
//! * [`Query::matches`] is the conservative title filter: StaticICE matches every token as a
//!   *substring* of the retailer title, which lets short tokens hit inside unrelated words
//!   (`ti` in "Edition", `5600` in "5600X"). The filter keeps a row only when every token stands
//!   as a whole word.
//! * Address helpers build the search address and read a query back out of an address.

use std::fmt::Write as _;

/// Host all requests go to (the one `robots.txt` and the research notes were checked against).
pub(crate) const HOST: &str = "www.staticice.com.au";

/// Search address path; `redirect.cgi` is never requested (robots.txt disallows it).
const SEARCH_PATH: &str = "/cgi-bin/search.cgi";

/// More words than this only make a search return nothing (every token must be a substring).
const MAX_INCLUDE: usize = 8;
const MAX_EXCLUDE: usize = 4;

/// Tokens that come from trade-mark signs ("Core(TM)", "Ryzen(R)") and never appear in shop titles.
const NOISE_TOKENS: [&str; 2] = ["r", "tm"];

/// Title words that mark a row as something other than the part itself (second-hand goods,
/// complete PCs and bundles that merely contain the part). A row with one of them is dropped,
/// unless the query itself uses the word.
const OTHER_PRODUCT_WORDS: [&str; 18] = [
    "refurbished",
    "refurb",
    "used",
    "pre-owned",
    "preowned",
    "second hand",
    "secondhand",
    "open box",
    "ex-demo",
    "ex demo",
    "bundle",
    "combo",
    "gaming pc",
    "desktop pc",
    "gaming desktop",
    "laptop",
    "notebook",
    "damaged",
];

/// A normalised search: words that must appear and words that must not (`-word`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Query {
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Query {
    /// Normalises free text: lower case, everything but letters, digits, `-` and `.` becomes a
    /// separator, a leading `-` marks an excluded word, edge dots and dashes are trimmed, noise and
    /// repeated words are dropped. `None` when no word is left.
    pub(crate) fn parse(text: &str) -> Option<Query> {
        let mapped: String = text
            .chars()
            .flat_map(char::to_lowercase)
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '.' { c } else { ' ' })
            .collect();
        let mut include: Vec<String> = Vec::new();
        let mut exclude: Vec<String> = Vec::new();
        for raw in mapped.split_whitespace() {
            let negated = raw.len() > 1 && raw.starts_with('-');
            let word = raw.trim_matches(|c| c == '-' || c == '.');
            if word.is_empty() || NOISE_TOKENS.contains(&word) {
                continue;
            }
            let (list, cap) = if negated { (&mut exclude, MAX_EXCLUDE) } else { (&mut include, MAX_INCLUDE) };
            if list.len() < cap && !list.iter().any(|w| w == word) {
                list.push(word.to_string());
            }
        }
        exclude.retain(|w| !include.contains(w));
        if include.is_empty() { None } else { Some(Query { include, exclude }) }
    }

    /// The stable product id: the words, then the excluded words with a leading `-`.
    pub(crate) fn id(&self) -> String {
        let mut parts: Vec<String> = self.include.clone();
        parts.extend(self.exclude.iter().map(|w| format!("-{w}")));
        parts.join(" ")
    }

    /// The first word that must appear (the archive is searched by it).
    pub(crate) fn first_word(&self) -> &str {
        self.include.first().map_or("", String::as_str)
    }

    /// Address of the search page, cheapest first (`spos=3`), first result page.
    pub(crate) fn search_url(&self) -> String {
        format!("https://{HOST}{SEARCH_PATH}?q={}&spos=3", encode_component(&self.id()))
    }

    /// Whether the title shows the product this query stands for: every word is a whole word of
    /// the title, no excluded word is, and the title is not marked as second-hand / bundle / complete PC.
    pub(crate) fn matches(&self, title: &str) -> bool {
        let lower = title.to_lowercase();
        self.include.iter().all(|w| contains_word(&lower, w))
            && !self.exclude.iter().any(|w| contains_word(&lower, w))
            && !OTHER_PRODUCT_WORDS.iter().any(|phrase| contains_word(&lower, phrase) && !self.mentions(phrase))
    }

    /// Whether the query itself uses one of the words of `phrase`. Notebook memory is sold as
    /// "laptop memory", so a query for SO-DIMM accepts the words laptop / notebook.
    fn mentions(&self, phrase: &str) -> bool {
        let uses = |word: &str| self.include.iter().any(|i| i == word);
        phrase.split([' ', '-']).any(uses)
            || (matches!(phrase, "laptop" | "notebook") && (uses("sodimm") || uses("so-dimm")))
    }
}

/// `needle` occurs in `hay` as a whole word. Both are lower case.
///
/// The right side must be the end or a non-alphanumeric character. The left side too, with one
/// exception: a word of three or more characters that starts with a digit may follow letters
/// (`RTX3070` for "3070"), which retailers write often. A word of letters only may be followed by
/// digits for the same reason (`rtx` in `RTX3070`).
fn contains_word(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let letters_only = needle.chars().count() >= 2 && needle.chars().all(|c| c.is_ascii_alphabetic());
    let digit_start = needle.starts_with(|c: char| c.is_ascii_digit()) && needle.chars().count() >= 3;
    hay.match_indices(needle).any(|(at, _)| {
        let before = hay.get(..at).and_then(|s| s.chars().next_back());
        let after = hay.get(at + needle.len()..).and_then(|s| s.chars().next());
        let right_ok =
            after.is_none_or(|c| !c.is_alphanumeric()) || (letters_only && after.is_some_and(|c| c.is_ascii_digit()));
        let left_ok = before.is_none_or(|c| !c.is_alphanumeric())
            || (digit_start && before.is_some_and(|c| c.is_ascii_alphabetic()));
        left_ok && right_ok
    })
}

/// Percent-encodes everything but unreserved characters (`%20` for a space).
pub(crate) fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Decodes `%XX` escapes (and `+` as a space when `plus_is_space`); invalid escapes stay as they are,
/// bytes that are not UTF-8 become U+FFFD.
pub(crate) fn decode_component(text: &str, plus_is_space: bool) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let escape = (b == b'%')
            .then(|| {
                let hi = bytes.get(i + 1).and_then(|c| char::from(*c).to_digit(16))?;
                let lo = bytes.get(i + 2).and_then(|c| char::from(*c).to_digit(16))?;
                u8::try_from(hi * 16 + lo).ok()
            })
            .flatten();
        match (escape, b) {
            (Some(decoded), _) => {
                out.push(decoded);
                i += 3;
            }
            (None, b'+') if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of query parameter `key` of an address (`&amp;` counts as `&`), decoded.
pub(crate) fn query_param(url: &str, key: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    query
        .split('&')
        .map(|pair| pair.strip_prefix("amp;").unwrap_or(pair))
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| decode_component(v, true))
}

/// Host (lower case, without port) and path of an `http(s)` address.
fn host_and_path(url: &str) -> Option<(String, &str)> {
    let rest = url.trim();
    let rest = rest.strip_prefix("https://").or_else(|| rest.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = rest.get(..end)?;
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    Some((host, rest.get(end..).unwrap_or("")))
}

/// Reads the query out of a StaticICE Australia search address (live or archived original).
/// Other StaticICE countries (`.co.nz`, `.co.uk`, `.com`) are not served by this crate.
pub(crate) fn query_from_url(url: &str) -> Option<Query> {
    let (host, rest) = host_and_path(url)?;
    if host != "staticice.com.au" && host != HOST {
        return None;
    }
    let path = rest.split(['?', '#']).next().unwrap_or("");
    if !path.eq_ignore_ascii_case(SEARCH_PATH) {
        return None;
    }
    Query::parse(&query_param(url, "q")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Query {
        Query::parse(text).expect("query")
    }

    #[test]
    fn normalises_text() {
        assert_eq!(q("  AMD Ryzen(TM) 5  5600X, ").id(), "amd ryzen 5 5600x");
        assert_eq!(q("Samsung 970 EVO Plus 1TB (MZ-V7S1T0BW/AM)").id(), "samsung 970 evo plus 1tb mz-v7s1t0bw am");
        assert_eq!(q("tomahawk -b560 -B760 ryzen ryzen").id(), "tomahawk ryzen -b560 -b760");
        assert_eq!(q("Intel(R) Core(TM) i5-12400F").id(), "intel core i5-12400f");
        assert_eq!(q("5600x -5600x").id(), "5600x");
        assert!(Query::parse("  - . ").is_none());
        assert!(Query::parse("").is_none());
        let long = q("a1 b2 c3 d4 e5 f6 g7 h8 i9 j10");
        assert_eq!(long.id().split(' ').count(), MAX_INCLUDE);
    }

    #[test]
    fn id_is_stable_under_reparse() {
        let first = q("Ryzen 5 5600X -Edition");
        assert_eq!(q(&first.id()), first);
    }

    #[test]
    fn search_url_is_encoded_and_cheapest_first() {
        assert_eq!(
            q("ryzen 5 5600x").search_url(),
            "https://www.staticice.com.au/cgi-bin/search.cgi?q=ryzen%205%205600x&spos=3"
        );
        assert_eq!(
            q("b550 -b560").search_url(),
            "https://www.staticice.com.au/cgi-bin/search.cgi?q=b550%20-b560&spos=3"
        );
        assert!(q("grafikkarte ü").search_url().contains("%C3%BC"));
    }

    #[test]
    fn whole_word_matching() {
        let query = q("ryzen 5 5600x");
        assert!(query.matches("AMD Ryzen 5 5600X 6 Core 12 Thread (100-100000065BOX)"));
        assert!(!query.matches("AMD Ryzen 5 5600XT 6 Core"), "5600XT is a different CPU");
        assert!(!query.matches("AMD Ryzen 7 5800X"));
        assert!(!q("rtx 3060 ti oc").matches("Razer Orochi V2 Edition"), "short tokens must not hit inside words");
        assert!(q("rtx 3070").matches("Gigabyte GeForce RTX3070 Gaming OC"), "digits may follow letters");
        assert!(!q("rtx 3070").matches("Gigabyte GeForce RTX 3070Ti Gaming"), "3070Ti is another card");
        assert!(q("mz-v7s1t0bw").matches("Samsung 970 EVO Plus 1TB MZ-V7S1T0BW/AM"));
        assert!(!q("5600").matches("Ryzen 5 5600X"));
    }

    #[test]
    fn exclusion_and_other_products() {
        assert!(!q("tomahawk -b560").matches("MSI MAG B560 Tomahawk WiFi"));
        assert!(q("tomahawk -b560").matches("MSI MAG B550 Tomahawk"));
        let query = q("ryzen 5 5600x");
        assert!(!query.matches("Gaming PC Bundle Ryzen 5 5600X RTX 3060"));
        assert!(!query.matches("Refurbished AMD Ryzen 5 5600X"));
        assert!(!query.matches("Ryzen 5 5600X Laptop"));
        assert!(!query.matches("(Carton Damaged) AMD Ryzen 5 5600X Processor"));
        assert!(q("crucial 16gb sodimm").matches("Crucial 16GB DDR4 SODIMM Laptop Memory"));
        assert!(!q("crucial 16gb").matches("Crucial 16GB DDR4 SODIMM Laptop Memory"));
        assert!(q("ryzen 5 5600x bundle").matches("Ryzen 5 5600X Bundle with cooler"), "the query may ask for it");
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(decode_component("Computer%20%26%20Parts%20Land", false), "Computer & Parts Land");
        assert_eq!(decode_component("a+b%2Bc", true), "a b+c");
        assert_eq!(decode_component("100%", false), "100%");
        assert_eq!(decode_component("%zz", false), "%zz");
        assert_eq!(decode_component("%C3%BC", false), "ü");
    }

    #[test]
    fn reads_queries_from_addresses() {
        let parsed =
            query_from_url("https://www.staticice.com.au/cgi-bin/search.cgi?q=Ryzen+5+5600X&spos=3").expect("url");
        assert_eq!(parsed.id(), "ryzen 5 5600x");
        let archived =
            query_from_url("http://staticice.com.au:80/cgi-bin/search.cgi?q=ryzen%205%205600x&start=21&links=20")
                .expect("url");
        assert_eq!(archived, parsed);
        assert!(query_from_url("https://www.staticice.co.nz/cgi-bin/search.cgi?q=ryzen").is_none());
        assert!(query_from_url("https://www.staticice.com.au/about.html?q=ryzen").is_none());
        assert!(query_from_url("https://example.com/cgi-bin/search.cgi?q=ryzen").is_none());
        assert!(query_from_url("https://www.staticice.com.au/cgi-bin/search.cgi").is_none());
        assert!(query_from_url("not a url").is_none());
        assert_eq!(query_param("https://x/y?a=1&amp;b=two%20words", "b").as_deref(), Some("two words"));
    }
}

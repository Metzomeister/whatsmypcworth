//! Which listings of a search result belong to the searched product.
//!
//! BigGo and PChome return listings, not catalogue products: a search for `Ryzen 5 5600X` also
//! brings the 5600XT, CPU + mainboard bundles, used items, complete PCs and mainboards whose
//! title says "supports Ryzen 5 5600X". The price statistics must only see the product itself,
//! so every listing title is checked against the query. The filter is deliberately
//! conservative: losing a genuine offer costs little (there are usually many), letting a bundle
//! or a different model in falsifies the price.
//!
//! A title is accepted when
//! 1. every *required* query token occurs as a whole token of the title (tokens are runs of
//!    ASCII letters and digits after folding full-width forms and case; `1 TB`/`1T` become
//!    `1tb`, `16G` becomes `16gb`; glued tokens are also read as their parts: `RTX5060` as
//!    `RTX 5060`, `4060Ti` as `4060 Ti`, `990PRO` as `990 PRO`). Required are the tokens of two
//!    or more characters (so the `5` in `Ryzen 5 5600X` is optional) except the series words
//!    titles often leave out (`GeForce`, `Radeon`, `Core`); a glued query token is required
//!    through its parts. Brand names are also satisfied by their Chinese name (`Samsung` by
//!    `三星`). Non-ASCII words of the query (CJK words, not symbols like `®`) must occur verbatim;
//! 2. no query token is directly followed by a variant word the query does not contain
//!    (`Ti`, `Super`, `XT`, `XTX`, `X3D`, `Plus`, `Pro`, `Max`, `Ultra`): `RTX 4060` does not
//!    accept `RTX 4060 Ti`, `970 EVO` does not accept `970 EVO Plus`. For mainboards the Wi-Fi
//!    words (`WIFI`, `WIFI6`, `WIFI6E`, `WIFI7`, `Wi`-Fi) count as variant words too: `B550M-K`
//!    and `B550M-K WIFI` are different boards with different prices;
//! 3. it is not a bundle or multi-pack (`+`, `組合`, `套餐`, `超值組`, `套裝`, `合購`, `組裝`,
//!    `2入`, `兩入` ...), not used or refurbished (`二手`, `中古`, `拆機`, `福利品`, `整新`,
//!    `展示`, `成新`, `良品`, `健康度`, `故障`, `零件`, `瑕疵`, `空盒`, `used`, `refurb...`), not a
//!    complete computer
//!    (`主機` other than `主機板`, `桌機`, `筆電`, `筆記型`, `準系統`, `一體機`, `電競電腦` ...,
//!    PChome's `(DIY)` prefix) and not a typical accessory (`散熱膏`, `貼紙`, `保護殼`, `保護套`);
//! 4. for a known component kind, it does not name another kind's product: a mainboard
//!    (`主機板`, `主板`, `母板`) unless a mainboard is searched, a graphics card (`顯示卡`, `顯卡`)
//!    unless a graphics card or a power supply (whose titles name the cards they feed) is searched;
//! 5. no compatibility word (`支援`, `適用`, `相容`, `兼容`, `專用`, `對應`, `for`) comes before
//!    the first model token of the query (a model token contains a digit): "X370 mainboard
//!    支援 Ryzen 5 5600X" is a mainboard, not the CPU.

use std::sync::LazyLock;

use regex::Regex;
use wmpcw_model::ComponentKind;

/// Words that turn a model into a different model when they follow it.
const VARIANT_WORDS: &[&str] = &["ti", "super", "xt", "xtx", "x3d", "plus", "pro", "max", "ultra"];

/// Words that turn a mainboard into a different mainboard when they follow its model (rule 2).
/// Only used for mainboards: network cards, for example, name their Wi-Fi standard.
const BOARD_VARIANT_WORDS: &[&str] = &["wifi", "wifi6", "wifi6e", "wifi7", "wi"];

/// Query words that titles often leave out (`Intel i5-12400F`, `MSI RTX 4060`): not required.
const OPTIONAL_WORDS: &[&str] = &["geforce", "radeon", "core"];

/// Letter prefixes that titles glue to the model number (`RTX5060`, `RX7600`).
const GLUED_PREFIXES: &[&str] = &["rtx", "gtx", "rx", "gt", "arc"];

/// Brand tokens and the other ways Taiwanese titles write them (Chinese name, short form).
const BRAND_ALIASES: &[(&str, &[&str])] = &[
    ("amd", &["超微"]),
    ("intel", &["英特爾"]),
    ("nvidia", &["輝達"]),
    ("asus", &["華碩"]),
    ("gigabyte", &["技嘉"]),
    ("msi", &["微星"]),
    ("asrock", &["華擎"]),
    ("biostar", &["映泰"]),
    ("samsung", &["三星"]),
    ("kingston", &["金士頓"]),
    ("crucial", &["美光"]),
    ("micron", &["美光"]),
    ("seagate", &["希捷"]),
    ("western", &["威騰", "wd"]),
    ("digital", &["威騰", "wd"]),
    ("wd", &["威騰"]),
    ("toshiba", &["東芝"]),
    ("kioxia", &["鎧俠"]),
    ("sandisk", &["晟碟"]),
    ("adata", &["威剛"]),
    ("transcend", &["創見"]),
    ("lexar", &["雷克沙"]),
    ("apacer", &["宇瞻"]),
    ("patriot", &["博帝"]),
    ("team", &["十銓"]),
    ("teamgroup", &["十銓"]),
    ("skill", &["芝奇"]),
    ("gskill", &["芝奇"]),
    ("corsair", &["海盜船"]),
    ("seasonic", &["海韻"]),
    ("fsp", &["全漢"]),
    ("thermaltake", &["曜越"]),
    ("antec", &["安鈦克"]),
    ("cooler", &["酷碼"]),
    ("master", &["酷碼"]),
    ("deepcool", &["九州風神"]),
    ("lian", &["聯力"]),
    ("li", &["聯力"]),
    ("zotac", &["索泰"]),
    ("galax", &["影馳"]),
    ("sapphire", &["藍寶石"]),
    ("powercolor", &["撼訊"]),
    ("colorful", &["七彩虹"]),
    ("hp", &["惠普"]),
    ("lenovo", &["聯想"]),
    ("acer", &["宏碁"]),
    ("dell", &["戴爾"]),
];

/// Bundles, multi-packs, used goods, complete computers and accessories (rule 3).
static EXCLUDED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\+|組合|套餐|超值組|套裝|合購|組裝|[2-9二三四五六兩]\s*入",
        r"|二手|中古|拆機|福利品|整新|展示|成新|良品|健康度|故障|零件|瑕疵|空盒|\bused\b|\brefurb",
        r"|桌機|筆電|筆記型|準系統|一體機|電競電腦|電玩電腦|桌上型電腦|\(diy\)",
        r"|散熱膏|貼紙|保護殼|保護套",
    ))
    .expect("valid regex")
});

/// Compatibility words (rule 5).
static COMPAT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"支援|適用|相容|兼容|專用|對應|\bfor\b").expect("valid regex"));

/// `16g`, `1t`, `2tb`: capacities, normalised to `16gb` / `1tb`.
static CAPACITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+)(t|tb|g|gb)$").expect("valid regex"));

/// One token of a normalised text, with its byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
    text: String,
    start: usize,
    /// A glued token that is followed by its parts (`rtx4060` before `rtx` and `4060`).
    split: bool,
}

/// Folds full-width ASCII forms and the ideographic space to ASCII and lower-cases.
fn normalise(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            other => other,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// Runs of ASCII letters and digits of an already normalised text, with capacities merged
/// (`1 tb` -> `1tb`, `16g` -> `16gb`) and glued tokens additionally split into their parts
/// (see [`push_with_parts`]).
fn tokens(norm: &str) -> Vec<Token> {
    let mut raw: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in norm.char_indices() {
        if c.is_ascii_alphanumeric() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            raw.push((s, i));
        }
    }
    if let Some(s) = start {
        raw.push((s, norm.len()));
    }

    let mut out: Vec<Token> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while let Some(&(s, e)) = raw.get(i) {
        let text = norm.get(s..e).unwrap_or_default();
        // "1 TB": a number followed (after whitespace only) by a capacity unit.
        if text.bytes().all(|b| b.is_ascii_digit())
            && let Some(&(ns, ne)) = raw.get(i + 1)
            && norm.get(e..ns).is_some_and(|gap| gap.trim().is_empty())
            && let Some(unit) = norm.get(ns..ne)
            && matches!(unit, "t" | "tb" | "g" | "gb")
        {
            out.push(Token { text: canonical_capacity(&format!("{text}{unit}")), start: s, split: false });
            i += 2;
            continue;
        }
        push_with_parts(&mut out, text, s);
        i += 1;
    }
    out
}

/// Pushes `text` (a raw token starting at byte `start`) and, when it is glued, its parts after
/// it: `rtx5060` -> `rtx5060`, `rtx`, `5060`; `4060ti` -> `4060ti`, `4060`, `ti`;
/// `rtx4060ti` -> `rtx4060ti`, `rtx`, `4060ti`, `4060`, `ti`. A glued token is marked `split`.
fn push_with_parts(out: &mut Vec<Token>, text: &str, start: usize) {
    let at = out.len();
    out.push(Token { text: canonical_capacity(text), start, split: false });
    // "rtx5060" is also "rtx" + "5060".
    if let Some(prefix) = GLUED_PREFIXES.iter().find(|p| text.len() > p.len() && text.starts_with(*p))
        && let Some(rest) = text.get(prefix.len()..)
        && rest.starts_with(|c: char| c.is_ascii_digit())
    {
        out.push(Token { text: (*prefix).to_string(), start, split: false });
        push_with_parts(out, rest, start + prefix.len());
    } else if let Some(digits_end) = text.find(|c: char| !c.is_ascii_digit())
        && digits_end >= 3
        && let (Some(number), Some(variant)) = (text.get(..digits_end), text.get(digits_end..))
        && VARIANT_WORDS.contains(&variant)
    {
        // "4060ti" is also "4060" + "ti", "990pro" is "990" + "pro".
        out.push(Token { text: number.to_string(), start, split: false });
        out.push(Token { text: variant.to_string(), start: start + digits_end, split: false });
    }
    if out.len() > at + 1
        && let Some(glued) = out.get_mut(at)
    {
        glued.split = true;
    }
}

fn canonical_capacity(token: &str) -> String {
    match CAPACITY.captures(token) {
        Some(c) => {
            let digits = c.get(1).map_or("", |m| m.as_str());
            let unit = if c.get(2).is_some_and(|m| m.as_str().starts_with('t')) { "tb" } else { "gb" };
            format!("{digits}{unit}")
        }
        None => token.to_string(),
    }
}

/// A query token that a title must contain.
#[derive(Clone, Debug)]
struct Required {
    token: String,
    /// Other spellings (brand names): non-ASCII ones are searched as substrings, ASCII ones as tokens.
    aliases: &'static [&'static str],
}

/// The relevance filter for one query and component kind (see the module documentation).
#[derive(Clone, Debug)]
pub struct TitleFilter {
    required: Vec<Required>,
    /// Non-ASCII words of the query that must occur verbatim.
    required_text: Vec<String>,
    /// All tokens of the query (also the optional ones).
    query_tokens: Vec<String>,
    /// First required token containing a digit.
    anchor: Option<String>,
    kind: Option<ComponentKind>,
}

impl TitleFilter {
    /// Builds the filter for `query`. `kind` `None` or [`ComponentKind::Other`] disables the
    /// cross-kind rule.
    pub fn new(query: &str, kind: Option<ComponentKind>) -> Self {
        let norm = normalise(query);
        let all_tokens = tokens(&norm);
        let query_tokens: Vec<String> = all_tokens.iter().map(|t| t.text.clone()).collect();
        let mut required: Vec<Required> = Vec::new();
        // A glued query token (`RTX4070`) is required through its parts only, so that titles
        // writing `RTX 4070` match too.
        for t in all_tokens.iter().filter(|t| !t.split).map(|t| &t.text) {
            if t.len() < 2 || OPTIONAL_WORDS.contains(&t.as_str()) || required.iter().any(|r| &r.token == t) {
                continue;
            }
            let aliases = BRAND_ALIASES.iter().find(|(b, _)| b == t).map_or(&[][..], |(_, a)| *a);
            required.push(Required { token: t.clone(), aliases });
        }
        // A query of single characters only: all of them are required.
        if required.is_empty() {
            for t in all_tokens.iter().filter(|t| !t.split).map(|t| &t.text) {
                if !required.iter().any(|r| &r.token == t) {
                    required.push(Required { token: t.clone(), aliases: &[] });
                }
            }
        }
        // Only words of letters (CJK included): symbols such as `®`, `™` or `–` in a query are
        // not something a title has to repeat.
        let required_text = norm
            .split(|c: char| c.is_ascii() || !c.is_alphanumeric())
            .filter(|w| w.chars().any(char::is_alphabetic))
            .map(str::to_string)
            .collect();
        let anchor = required.iter().map(|r| &r.token).find(|t| t.bytes().any(|b| b.is_ascii_digit())).cloned();
        let kind = kind.filter(|k| *k != ComponentKind::Other);
        TitleFilter { required, required_text, query_tokens, anchor, kind }
    }

    /// `true` when the listing title is the searched product (rules 1-5).
    pub fn accepts(&self, title: &str) -> bool {
        let norm = normalise(title);
        if self.required.is_empty() && self.required_text.is_empty() {
            return false;
        }
        let toks = tokens(&norm);
        let has_token = |t: &str| toks.iter().any(|x| x.text == t);

        // Rule 1: every required token (or a brand alias) and every non-ASCII query word.
        for r in &self.required {
            let found = has_token(&r.token)
                || r.aliases.iter().any(|a| if a.is_ascii() { has_token(a) } else { norm.contains(a) });
            if !found {
                return false;
            }
        }
        if !self.required_text.iter().all(|w| norm.contains(w.as_str())) {
            return false;
        }

        // Rule 2: a query token directly followed by a variant word the query lacks. All query
        // tokens count, also the single characters: in `B550M-K WIFI` the `k` precedes `wifi`.
        for (i, t) in toks.iter().enumerate() {
            if !self.query_tokens.contains(&t.text) {
                continue;
            }
            if let Some(next) = toks.get(i + 1)
                && self.is_variant_word(&next.text)
                && !self.query_tokens.contains(&next.text)
            {
                return false;
            }
        }

        // Rule 3: bundles, multi-packs, used goods, computers, accessories.
        if EXCLUDED.is_match(&norm) || names_computer(&norm) {
            return false;
        }

        // Rule 4: another kind's product.
        if let Some(kind) = self.kind {
            if kind != ComponentKind::Motherboard && ["主機板", "主板", "母板"].iter().any(|w| norm.contains(w))
            {
                return false;
            }
            // Power supplies name the graphics cards they feed (`顯示卡 12V-2x6`): not a GPU listing.
            if !matches!(kind, ComponentKind::Gpu | ComponentKind::PowerSupply)
                && ["顯示卡", "顯卡"].iter().any(|w| norm.contains(w))
            {
                return false;
            }
        }

        // Rule 5: "supports <model>".
        if let Some(anchor) = &self.anchor
            && let Some(first) = toks.iter().find(|t| &t.text == anchor)
            && COMPAT.find(&norm).is_some_and(|m| m.start() < first.start)
        {
            return false;
        }
        true
    }
}

impl TitleFilter {
    /// A word that names another model when it follows a model token (rule 2).
    fn is_variant_word(&self, word: &str) -> bool {
        VARIANT_WORDS.contains(&word)
            || (self.kind == Some(ComponentKind::Motherboard) && BOARD_VARIANT_WORDS.contains(&word))
    }
}

/// `主機` (a computer) that is not part of `主機板` (a mainboard).
fn names_computer(norm: &str) -> bool {
    norm.match_indices("主機").any(|(i, m)| !norm.get(i + m.len()..).is_some_and(|rest| rest.starts_with('板')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<String> {
        tokens(&normalise(s)).into_iter().map(|t| t.text).collect()
    }

    #[test]
    fn tokenizer_folds_width_case_and_capacities() {
        assert_eq!(toks("Ｒｙｚｅｎ 5-5600X"), ["ryzen", "5", "5600x"]);
        assert_eq!(toks("970 EVO Plus 1 TB"), ["970", "evo", "plus", "1tb"]);
        assert_eq!(toks("1T 16G 2TB"), ["1tb", "16gb", "2tb"]);
        assert_eq!(toks("RTX5060電競"), ["rtx5060", "rtx", "5060"]);
        assert_eq!(toks("RTX4060Ti"), ["rtx4060ti", "rtx", "4060ti", "4060", "ti"]);
        assert_eq!(toks("990PRO 5800X3D 5600X"), ["990pro", "990", "pro", "5800x3d", "5800", "x3d", "5600x"]);
        // Not glued model numbers: units, short numbers, plain suffixes.
        assert_eq!(toks("16g 1tb a770 12400f"), ["16gb", "1tb", "a770", "12400f"]);
        assert_eq!(toks("三星970"), ["970"]);
    }

    #[test]
    fn accepts_the_cpu_and_rejects_neighbours() {
        let f = TitleFilter::new("Ryzen 5 5600X", Some(ComponentKind::Cpu));
        assert!(f.accepts("AMD 超微 Ryzen 5 5600X MPK 6核/12緒 處理器《3.7GHz/35M/65W/AM4》"));
        assert!(f.accepts("【AMD 超微】Ryzen 5-5600X MPK 六核心處理器(3.7GHz)"));
        assert!(!f.accepts("AMD Ryzen 5 5600XT MPK"));
        assert!(!f.accepts("AMD Ryzen 7 5800X3D"));
        assert!(!f.accepts("【GIGABYTE 技嘉】C+M 組合套餐 AMD Ryzen 5 5600X MPK 處理器+技嘉 B550M GAMING X WIFI"));
        assert!(!f.accepts("新華碩PRIME X370 PRO 主板 支援Ryzen 5 5600X 成色極佳"));
        assert!(!f.accepts("二手 AMD Ryzen 5 5600X"));
        assert!(!f.accepts("[板卡超值組] 微星RTX 5060 8G VENTUS 3X OC顯示卡+微星PRO B550M-P 主機板+AMD Ryzen 5 5600X"));
        // Missing the model token entirely.
        assert!(!f.accepts("AMD Ryzen 5 7500F"));
    }

    #[test]
    fn series_words_are_optional() {
        let f = TitleFilter::new("Intel Core i5-12400F", Some(ComponentKind::Cpu));
        assert!(f.accepts("Intel 英特爾 i5-12400F 六核心 中央處理器"));
        let f = TitleFilter::new("ASUS Dual GeForce RTX 3060 V2 OC", Some(ComponentKind::Gpu));
        assert!(f.accepts("華碩 ASUS DUAL RTX3060 O12G V2 OC 顯示卡"));
        assert!(!f.accepts("華碩 ASUS DUAL RTX3060 Ti V2 OC 顯示卡"));
    }

    #[test]
    fn variant_words_and_brand_aliases() {
        let f = TitleFilter::new("Samsung 970 EVO Plus 1TB", Some(ComponentKind::Storage));
        assert!(f.accepts("三星 970 EVO Plus 1T NVMe M.2 固態硬碟 (MZ-V7S1T0BW)"));
        assert!(!f.accepts("Samsung 三星 990 EVO Plus 1TB NVMe M.2 2280 PCIe 固態硬碟 (MZ-V9S1T0BW)"));
        let f = TitleFilter::new("Samsung 970 EVO 1TB", Some(ComponentKind::Storage));
        assert!(!f.accepts("Samsung 970 EVO Plus 1TB"));
        let f = TitleFilter::new("RTX 4060", Some(ComponentKind::Gpu));
        assert!(f.accepts("MSI 微星 GeForce RTX4060 VENTUS 2X BLACK 8G OC 顯示卡"));
        assert!(!f.accepts("MSI RTX 4060 Ti VENTUS 2X 8G 顯示卡"));
    }

    #[test]
    fn computers_and_cross_kind() {
        let f = TitleFilter::new("RTX 3050", Some(ComponentKind::Gpu));
        assert!(!f.accepts("ASUS 華碩 (DIY)獵豹J83B(R5-3400G/A520/16G/512G M.2/RTX 3050)"));
        assert!(!f.accepts("RTX 3050 電競主機"));
        let f = TitleFilter::new("ASUS PRIME B550M-K", Some(ComponentKind::Motherboard));
        assert!(f.accepts("ASUS 華碩 PRIME B550M-K 主機板 支援 Ryzen 5000"));
        // The Wi-Fi model is another board.
        assert!(!f.accepts("ASUS 華碩 PRIME B550M-K WIFI 主機板 支援 Ryzen 5000"));
        assert!(!f.accepts("ASUS 華碩 PRIME B550M-K Wi-Fi 主機板"));
        let f = TitleFilter::new("ASUS PRIME B550M-K WIFI", Some(ComponentKind::Motherboard));
        assert!(f.accepts("ASUS 華碩 PRIME B550M-K WIFI 主機板 支援 Ryzen 5000"));
        // Other kinds name their Wi-Fi standard after the model.
        let f = TitleFilter::new("TP-Link Archer TX50E", Some(ComponentKind::NetworkCard));
        assert!(f.accepts("TP-Link Archer TX50E WiFi 6 AX3000 藍牙5.2 PCIe 無線網卡"));
        let f = TitleFilter::new("ASUS PRIME B550M-K", Some(ComponentKind::Cpu));
        assert!(!f.accepts("ASUS 華碩 PRIME B550M-K WIFI 主機板"));
        // Unknown kind: no cross-kind rule.
        let f = TitleFilter::new("ASUS PRIME B550M-K", None);
        assert!(f.accepts("ASUS 華碩 PRIME B550M-K WIFI 主機板"));
    }

    #[test]
    fn glued_queries_and_glued_variants() {
        // A glued query must match spaced titles (it used to require the glued token itself).
        let f = TitleFilter::new("RTX4070", Some(ComponentKind::Gpu));
        assert!(f.accepts("MSI 微星 GeForce RTX 4070 VENTUS 2X 12G OC 顯示卡"));
        assert!(f.accepts("技嘉 RTX4070 WINDFORCE OC 12G 顯示卡"));
        assert!(!f.accepts("技嘉 RTX4070SUPER WINDFORCE OC 12G 顯示卡"));
        assert!(!f.accepts("技嘉 RTX 4070Ti WINDFORCE OC 12G 顯示卡"));
        // Glued variant suffixes are read as the variant.
        let f = TitleFilter::new("Radeon RX 9070 XT", Some(ComponentKind::Gpu));
        assert!(f.accepts("華碩 ASUS PRIME RX9070XT O16G 顯示卡"));
        assert!(!f.accepts("華碩 ASUS PRIME RX9070 O16G 顯示卡"));
        let f = TitleFilter::new("Radeon RX 9070", Some(ComponentKind::Gpu));
        assert!(!f.accepts("華碩 ASUS PRIME RX9070XT O16G 顯示卡"));
        let f = TitleFilter::new("Samsung 990 PRO 2TB", Some(ComponentKind::Storage));
        assert!(f.accepts("Samsung 三星 990PRO 2TB NVMe M.2 PCIe 4.0 固態硬碟"));
        let f = TitleFilter::new("Ryzen 7 5800X3D", Some(ComponentKind::Cpu));
        assert!(f.accepts("AMD Ryzen 7 5800X3D 八核心處理器"));
        assert!(!f.accepts("AMD Ryzen 7 5800X 八核心處理器"));
    }

    #[test]
    fn query_symbols_are_not_required_text() {
        let f = TitleFilter::new("Intel® Core™ i5-12400F", Some(ComponentKind::Cpu));
        assert!(f.accepts("Intel 英特爾 Core i5-12400F 中央處理器 盒裝"));
    }

    #[test]
    fn power_supplies_may_name_graphics_cards() {
        let f = TitleFilter::new("Corsair RM850x", Some(ComponentKind::PowerSupply));
        assert!(f.accepts("海盜船 Corsair RM850x 850W 金牌 全模組 電源供應器 (12V-2x6 顯示卡接頭)"));
        let f = TitleFilter::new("Corsair RM850x", Some(ComponentKind::Cpu));
        assert!(!f.accepts("海盜船 Corsair RM850x 850W 金牌 全模組 電源供應器 (12V-2x6 顯示卡接頭)"));
    }

    #[test]
    fn non_ascii_query_words_and_degenerate_queries() {
        let f = TitleFilter::new("海盜船 RM750x", None);
        assert!(f.accepts("海盜船 Corsair RM750x 電源供應器"));
        assert!(!f.accepts("Corsair RM750x 電源供應器"));
        let f = TitleFilter::new("   ", None);
        assert!(!f.accepts("anything"));
    }
}

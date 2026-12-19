//! Finding products without ZOL's search: listing pages of a category, a manufacturer and a
//! filter (research/china/NOTES.md §1.8).
//!
//! `search.zol.com.cn` is closed by its robots.txt (`Disallow: *`), so it is not used. The
//! product library's own listing pages are allowed: `/<category>/` (all makers),
//! `/<category>/<maker>/` and `/<category>/<maker>/s<filter>/` (e.g. `/vga/msi/s8467/` = MSI
//! RTX 3070 cards). They are sorted by popularity, 48 products per page; only the first page is
//! read. Maker slugs are not predictable (Crucial = `yingruida`), so they come from the tables
//! below, which were read off ZOL's own category pages (fixtures `category_*.gbk.html`,
//! `research/china/samples`). An unknown slug would answer HTTP 502, so nothing is guessed.

use crate::page::{Reference, yuan};
use crate::urls::{absolute, list_url};
use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::extract::{decode_entities, strip_tags};
use wmpcw_model::ComponentKind;

/// One product of a listing page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    pub id: u64,
    pub category: String,
    /// Clean product name (the marketing blurb after it is removed).
    pub title: String,
    /// Thumbnail (500x375) as listed.
    pub image_url: Option<String>,
    pub reference: Option<Reference>,
    /// Web-shop prices shown under the item (JD, Tmall), hundredths of a yuan.
    pub shop_prices: Vec<i64>,
}

impl ListItem {
    /// The lowest price the list shows for the item.
    pub fn price_hint(&self) -> Option<i64> {
        self.shop_prices.iter().copied().chain(self.reference.as_ref().and_then(Reference::price)).min()
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid regex")
}

static ITEM_ID: LazyLock<Regex> = LazyLock::new(|| re(r#"data-follow-id="p(\d+)""#));
static ITEM_LINK: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?s)<h3><a href="(?:https?:)?(?://detail\.zol\.com\.cn)?/([a-z_]+)/index(\d+)\.shtml"[^>]*>(.*?)</a>"#)
});
static ITEM_IMAGE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?:\.src|src)="((?:https?:)?//[a-z0-9]+\.zol-img\.com\.cn/product/[^"]+)""#));
static ITEM_REFERENCE: LazyLock<Regex> = LazyLock::new(|| re(r#"class="price-type"[^>]*>([^<]*)<"#));
static ITEM_SHOP_PRICE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"class="itemsub-b2c[^"]*"[^>]*>(?:\s*<img[^>]*>)?\s*((?:&yen;|￥|¥)\s*[\d,]+)"#));
static BLURB: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<span[^>]*>.*?</span>"));

/// Reads the products of a listing page (`<li data-follow-id="p<ID>">` items) in page order.
/// A page without the product grid gives an empty list.
pub fn parse_list(html: &str) -> Vec<ListItem> {
    let Some(grid) = html.find(r#"id="J_PicMode""#) else { return Vec::new() };
    let grid = html.get(grid..).unwrap_or("");
    let grid = match grid.find("</ul>") {
        Some(end) => grid.get(..end).unwrap_or(grid),
        None => grid,
    };
    let starts: Vec<usize> = ITEM_ID.find_iter(grid).map(|m| m.start()).collect();
    let mut items = Vec::new();
    for (n, &at) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(grid.len());
        let Some(block) = grid.get(at..end) else { continue };
        let Some(id) = ITEM_ID.captures(block).and_then(|c| c.get(1)?.as_str().parse::<u64>().ok()) else { continue };
        let Some(link) = ITEM_LINK.captures(block) else { continue };
        if link.get(2).and_then(|m| m.as_str().parse::<u64>().ok()) != Some(id) {
            continue;
        }
        let category = link.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
        let inner = link.get(3).map(|m| m.as_str()).unwrap_or("");
        let title = strip_tags(&BLURB.replace_all(inner, " ")).trim().to_string();
        if title.is_empty() {
            continue;
        }
        let image_url = ITEM_IMAGE.captures(block).and_then(|c| absolute(c.get(1)?.as_str()));
        let reference = ITEM_REFERENCE.captures(block).and_then(|c| {
            let text = decode_entities(c.get(1)?.as_str()).trim().to_string();
            match yuan(&text) {
                Some(cents) if text.chars().all(|ch| ch.is_ascii_digit() || ch == ',') => Some(Reference::Price(cents)),
                _ if !text.is_empty() => Some(Reference::Status(text)),
                _ => None,
            }
        });
        let shop_prices = ITEM_SHOP_PRICE.captures_iter(block).filter_map(|c| yuan(c.get(1)?.as_str())).collect();
        items.push(ListItem { id, category, title, image_url, reference, shop_prices });
    }
    items
}

// ---- query -> listing page ------------------------------------------------------------------

/// Words of a text for matching: lower case ASCII letters and digits; everything else
/// (Chinese characters, punctuation, full-width brackets) separates words. `wi fi` becomes
/// `wifi`.
pub fn tokens(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in lower.chars() {
        if c.is_ascii_alphanumeric() {
            word.push(c);
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    let mut joined: Vec<String> = Vec::with_capacity(out.len());
    for w in out {
        if w == "fi" && joined.last().is_some_and(|l| l == "wi") {
            if let Some(last) = joined.last_mut() {
                *last = "wifi".to_string();
            }
        } else {
            joined.push(w);
        }
    }
    joined
}

/// Model words: those with a digit and at least three characters (`5600x`, `12400f`, `3070`,
/// `b550`, `750w`, `16gb`). Short ones (`5` of "Ryzen 5", `6` of "6-Core") are too common.
pub fn model_tokens(tokens: &[String]) -> Vec<&str> {
    tokens.iter().map(String::as_str).filter(|t| t.len() >= 3 && t.bytes().any(|b| b.is_ascii_digit())).collect()
}

/// The ZOL category of a component kind. Storage is split by drive type; kinds ZOL has no
/// matching category for give `None`.
pub fn category_for(kind: ComponentKind, text: &str) -> Option<&'static str> {
    Some(match kind {
        ComponentKind::Cpu => "cpu",
        ComponentKind::Gpu => "vga",
        ComponentKind::Motherboard => "motherboard",
        ComponentKind::Memory => "memory",
        ComponentKind::Storage if is_hard_drive(text) => "hard_drives",
        ComponentKind::Storage => "solid_state_drive",
        ComponentKind::PowerSupply => "power",
        ComponentKind::Cooler => "cooling_product",
        _ => return None,
    })
}

fn is_hard_drive(text: &str) -> bool {
    static HDD: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?i)\b(?:hdd|\d{4,5}\s*rpm|barracuda|ironwolf|skyhawk|exos|wd\s*(?:blue|red|purple|gold|black)\s+\d+\s*tb|st\d{3,5}(?:dm|vn|ne|nm|vx)\d{3})\b",
        )
    });
    HDD.is_match(text) && !text.to_ascii_lowercase().contains("ssd")
}

/// Maker slugs per category: `(category, slug, aliases)`. Aliases are word sequences as
/// produced by [`tokens`]. Only slugs seen on ZOL's own pages are listed.
const MAKERS: &[(&str, &str, &[&str])] = &[
    // Brand lines name the maker too: identify's queries keep the maker, manual entries often
    // drop it ("Ryzen 5 5600X"). "core" is not an alias: AMD names say "6-Core".
    ("cpu", "amd", &["amd", "ryzen", "athlon", "threadripper", "epyc"]),
    ("cpu", "intel", &["intel", "pentium", "celeron", "xeon"]),
    // vga: fixture category_vga.gbk.html
    ("vga", "asus", &["asus", "rog", "tuf"]),
    ("vga", "msi", &["msi"]),
    ("vga", "gigabyte", &["gigabyte", "aorus"]),
    ("vga", "colorful", &["colorful"]),
    ("vga", "galaxy", &["galax", "galaxy"]),
    ("vga", "zotac", &["zotac"]),
    ("vga", "gainward", &["gainward"]),
    ("vga", "maxsun", &["maxsun"]),
    ("vga", "sapphire", &["sapphire"]),
    ("vga", "powercolor", &["powercolor"]),
    ("vga", "inno3d", &["inno3d"]),
    ("vga", "leadtek", &["leadtek"]),
    ("vga", "yeston", &["yeston"]),
    ("vga", "xfx", &["xfx"]),
    ("vga", "asrock", &["asrock"]),
    ("vga", "evga", &["evga"]),
    ("vga", "pny", &["pny"]),
    ("vga", "palit", &["palit"]),
    ("vga", "manli", &["manli"]),
    ("vga", "sparkle", &["sparkle"]),
    ("vga", "his", &["his"]),
    ("vga", "gunnir", &["gunnir"]),
    ("vga", "biostar", &["biostar"]),
    ("vga", "nvidia", &["nvidia"]),
    ("vga", "amd", &["amd", "radeon"]),
    ("vga", "intel", &["intel"]),
    // motherboard: research/china/verify/out/list_mb_msi.html
    ("motherboard", "asus", &["asus", "rog", "tuf"]),
    ("motherboard", "gigabyte", &["gigabyte", "aorus"]),
    ("motherboard", "msi", &["msi"]),
    ("motherboard", "colorful", &["colorful"]),
    ("motherboard", "biostar", &["biostar"]),
    ("motherboard", "maxsun", &["maxsun"]),
    ("motherboard", "soyo", &["soyo"]),
    ("motherboard", "onda", &["onda"]),
    ("motherboard", "asrock", &["asrock"]),
    ("motherboard", "galaxy", &["galax", "galaxy"]),
    ("motherboard", "evga", &["evga"]),
    ("motherboard", "nzxt", &["nzxt"]),
    ("motherboard", "supermicro", &["supermicro"]),
    // memory: research/china/samples/zol_list_memory_ddr4_3200_s8132.gbk.html
    ("memory", "corsair", &["corsair"]),
    ("memory", "kingston", &["kingston", "hyperx"]),
    ("memory", "gskill", &["gskill", "g skill"]),
    ("memory", "samsung", &["samsung"]),
    ("memory", "yingruida", &["crucial"]),
    ("memory", "adata", &["adata", "xpg"]),
    ("memory", "apacer", &["apacer"]),
    ("memory", "colorful", &["colorful"]),
    ("memory", "galaxy", &["galax", "galaxy"]),
    ("memory", "geil", &["geil"]),
    ("memory", "gloway", &["gloway"]),
    ("memory", "kingtiger", &["kingtiger"]),
    ("memory", "klevv", &["klevv"]),
    ("memory", "transcend", &["transcend"]),
    ("memory", "asgardasgard", &["asgard"]),
    // solid_state_drive: fixture category_solid_state_drive.gbk.html
    ("solid_state_drive", "samsung", &["samsung"]),
    ("solid_state_drive", "yingruida", &["crucial"]),
    ("solid_state_drive", "microna", &["micron"]),
    ("solid_state_drive", "wd", &["wd", "western digital", "wdc", "sandisk professional"]),
    ("solid_state_drive", "sandisk", &["sandisk"]),
    ("solid_state_drive", "kingston", &["kingston"]),
    ("solid_state_drive", "corsair", &["corsair"]),
    ("solid_state_drive", "seagate", &["seagate"]),
    ("solid_state_drive", "toshiba", &["toshiba"]),
    ("solid_state_drive", "kioxia", &["kioxia"]),
    ("solid_state_drive", "lexar", &["lexar"]),
    ("solid_state_drive", "intel", &["intel"]),
    ("solid_state_drive", "solidigm", &["solidigm"]),
    ("solid_state_drive", "adata", &["adata", "xpg"]),
    ("solid_state_drive", "hynixcn", &["hynix", "sk hynix"]),
    ("solid_state_drive", "plextor", &["plextor"]),
    ("solid_state_drive", "transcend", &["transcend"]),
    ("solid_state_drive", "pny", &["pny"]),
    ("solid_state_drive", "gigabyte", &["gigabyte", "aorus"]),
    ("solid_state_drive", "msi", &["msi"]),
    ("solid_state_drive", "hp", &["hp"]),
    ("solid_state_drive", "lenovo", &["lenovo"]),
    ("solid_state_drive", "netac", &["netac"]),
    ("solid_state_drive", "teclast", &["teclast"]),
    ("solid_state_drive", "colorful", &["colorful"]),
    ("solid_state_drive", "galaxy", &["galax", "galaxy"]),
    ("solid_state_drive", "zhitai", &["zhitai"]),
    ("solid_state_drive", "apacer", &["apacer"]),
    ("solid_state_drive", "ocz", &["ocz"]),
    ("solid_state_drive", "aigo", &["aigo"]),
    // power: research/china/samples/zol_list_power_manufacturer_beqiuite.gbk.html
    ("power", "corsair", &["corsair"]),
    ("power", "seasonic", &["seasonic"]),
    ("power", "beqiuite", &["be quiet", "bequiet"]),
    ("power", "coolermaster", &["cooler master", "coolermaster"]),
    ("power", "tt", &["thermaltake"]),
    ("power", "fsp", &["fsp"]),
    ("power", "superflower", &["super flower", "superflower"]),
    ("power", "evga", &["evga"]),
    ("power", "nzxt", &["nzxt"]),
    ("power", "antec", &["antec"]),
    ("power", "silverstone", &["silverstone"]),
    ("power", "fractaldesign", &["fractal design", "fractal"]),
    ("power", "deepcool", &["deepcool"]),
    ("power", "msi", &["msi"]),
    ("power", "asus", &["asus", "rog", "tuf"]),
    ("power", "gigabyte", &["gigabyte", "aorus"]),
    ("power", "enermax", &["enermax"]),
    ("power", "phanteks", &["phanteks"]),
    ("power", "montech", &["montech"]),
    ("power", "huntkey", &["huntkey"]),
    ("power", "segotepcolorful", &["segotep"]),
    ("power", "adata", &["adata", "xpg"]),
    ("power", "thermalright", &["thermalright"]),
    ("power", "zalman", &["zalman"]),
    ("power", "inwin", &["inwin", "in win"]),
    ("power", "gamemax", &["gamemax"]),
    ("power", "aigo", &["aigo"]),
];

/// Graphics chip filters of `/vga/` (fixture category_vga.gbk.html): word sequence -> filter.
const VGA_CHIPS: &[(&str, &str)] = &[
    ("rtx 5090 d", "s11096"),
    ("rtx 5080", "s11094"),
    ("rtx 5070 ti", "s11069"),
    ("rtx 5070", "s11071"),
    ("rtx 5060 ti", "s11070"),
    ("rtx 5060", "s11072"),
    ("rtx 5050", "s11095"),
    ("rtx 4090 d", "s11026"),
    ("rtx 4090", "s10074"),
    ("rtx 4080 super", "s11033"),
    ("rtx 4080", "s10075"),
    ("rtx 4070 ti super", "s11035"),
    ("rtx 4070 ti", "s10085"),
    ("rtx 4070 super", "s11034"),
    ("rtx 4070", "s10739"),
    ("rtx 4060 ti", "s10916"),
    ("rtx 4060", "s10917"),
    ("rtx 3090 ti", "s9593"),
    ("rtx 3090", "s8469"),
    ("rtx 3080 ti", "s9043"),
    ("rtx 3080", "s8468"),
    ("rtx 3070 ti", "s9044"),
    ("rtx 3070", "s8467"),
    ("rtx 3060 ti", "s8716"),
    ("rtx 3060", "s8802"),
    ("rtx 3050", "s9299"),
    ("rtx 2080 ti", "s7835"),
    ("rtx 2080 super", "s8240"),
    ("rtx 2080", "s7834"),
    ("rtx 2070 super", "s8241"),
    ("rtx 2070", "s7836"),
    ("rtx 2060 super", "s8242"),
    ("rtx 2060", "s7996"),
    ("gtx 1660 ti", "s8020"),
    ("gtx 1660 super", "s8289"),
    ("gtx 1660", "s8049"),
    ("gtx 1650 super", "s8291"),
    ("gtx 1650", "s8078"),
    ("rx 9070 xt", "s11098"),
    ("rx 9070 gre", "s11099"),
    ("rx 9070", "s11097"),
    ("rx 7900 xtx", "s10741"),
    ("rx 7900 xt", "s10742"),
    ("rx 7800 xt", "s10941"),
    ("rx 7700 xt", "s10942"),
    ("rx 6950 xt", "s9619"),
    ("rx 6900 xt", "s8488"),
    ("rx 6800 xt", "s8486"),
    ("rx 6800", "s8487"),
    ("rx 6750 xt", "s9620"),
    ("rx 6700 xt", "s8952"),
    ("rx 6650 xt", "s9621"),
    ("rx 6600 xt", "s9179"),
    ("rx 6600", "s9180"),
    ("rx 6500 xt", "s9363"),
    ("rx 5700 xt", "s8238"),
    ("rx 5700", "s8239"),
    ("rx 5600 xt", "s8380"),
    ("rx 5500 xt", "s8321"),
];

/// Chipset filters of `/motherboard/` (verified: `/motherboard/msi/s8446/` = MSI B550 boards).
const BOARD_CHIPSETS: &[(&str, &str)] = &[("b550", "s8446")];

/// Every `(category, maker slug)` the router may use.
pub fn maker_slugs() -> impl Iterator<Item = (&'static str, &'static str)> {
    MAKERS.iter().map(|(category, slug, _)| (*category, *slug))
}

/// Every graphics chip filter (`s8467` ...) the router may use.
pub fn vga_chip_filters() -> impl Iterator<Item = &'static str> {
    VGA_CHIPS.iter().map(|(_, filter)| *filter)
}

/// Word sequences with glued suffixes split (`1660ti` -> `1660 ti`, `4070ti` -> `4070 ti`).
fn split_suffixes(tokens: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(tokens.len() + 2);
    for t in tokens {
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        let (num, rest) = t.split_at(digits);
        if digits >= 3 && matches!(rest, "ti" | "xt" | "xtx" | "super" | "gre") {
            out.push(num.to_string());
            out.push(rest.to_string());
        } else {
            out.push(t.clone());
        }
    }
    out
}

/// `true` when `needle` (space separated words) occurs as consecutive words in `hay`.
fn contains_words(hay: &[String], needle: &str) -> bool {
    let words: Vec<&str> = needle.split(' ').collect();
    !words.is_empty() && hay.windows(words.len()).any(|w| w.iter().zip(&words).all(|(a, b)| a == b))
}

/// Position of the first word of the first maker alias found in the query.
fn find_maker(category: &str, words: &[String]) -> Option<&'static str> {
    let mut best: Option<(usize, &'static str)> = None;
    for (cat, slug, aliases) in MAKERS {
        if *cat != category {
            continue;
        }
        for alias in *aliases {
            let parts: Vec<&str> = alias.split(' ').collect();
            let pos = words.windows(parts.len()).position(|w| w.iter().zip(&parts).all(|(a, b)| a == b));
            if let Some(pos) = pos
                && best.is_none_or(|(p, _)| pos < p)
            {
                best = Some((pos, slug));
            }
        }
    }
    best.map(|(_, slug)| slug)
}

/// The most specific filter whose words all occur in the query (longest match wins).
fn find_filter(table: &'static [(&'static str, &'static str)], words: &[String]) -> Option<&'static str> {
    table
        .iter()
        .filter(|(key, _)| contains_words(words, key))
        .max_by_key(|(key, _)| key.len())
        .map(|(_, filter)| *filter)
}

/// The listing page to look a product up on: category, maker (when the query names a known
/// one) and chip / chipset filter (graphics cards, a few boards).
pub fn list_path(kind: ComponentKind, text: &str) -> Option<String> {
    let category = category_for(kind, text)?;
    let words = split_suffixes(&tokens(text));
    let maker = find_maker(category, &words);
    let filter = match category {
        "vga" => find_filter(VGA_CHIPS, &words),
        "motherboard" => find_filter(BOARD_CHIPSETS, &words),
        _ => None,
    };
    let mut path = category.to_string();
    if let Some(maker) = maker {
        path.push('/');
        path.push_str(maker);
    }
    if let Some(filter) = filter {
        path.push('/');
        path.push_str(filter);
    }
    Some(path)
}

/// Address of [`list_path`].
pub fn list_address(kind: ComponentKind, text: &str) -> Option<String> {
    list_path(kind, text).map(|p| list_url(&p))
}

/// Keeps the listed products that share a model word with the query, at most `max`. Order:
/// more shared model words first, then more shared other words (`gaming`, `trio`), then fewer
/// title words the query lacks, then list order. A query without model words keeps the list
/// order.
///
/// A listing page is not a search result: it holds 48 products of a maker, most of them not
/// the one asked for. Without this pre-selection the first `max` of them would be returned
/// and the product asked for would often be cut off. The engine still scores what is returned.
pub fn select<'a>(items: &'a [ListItem], query: &str, max: usize) -> Vec<&'a ListItem> {
    let query_tokens = split_suffixes(&tokens(query));
    let wanted = model_tokens(&query_tokens);
    if wanted.is_empty() {
        return items.iter().take(max).collect();
    }
    let mut hits: Vec<((usize, usize, usize), &ListItem)> = items
        .iter()
        .filter_map(|item| {
            let words = split_suffixes(&tokens(&item.title));
            let shared = wanted.iter().filter(|w| words.iter().any(|t| t == *w)).count();
            let other = query_tokens.iter().filter(|q| !wanted.contains(&q.as_str()) && words.contains(q)).count();
            let extra = words.iter().filter(|w| !query_tokens.contains(w)).count();
            (shared > 0).then_some(((shared, other, extra), item))
        })
        .collect();
    hits.sort_by_key(|((shared, other, extra), _)| (std::cmp::Reverse(*shared), std::cmp::Reverse(*other), *extra));
    hits.into_iter().take(max).map(|(_, item)| item).collect()
}

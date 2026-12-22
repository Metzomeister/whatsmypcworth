//! Match scoring: how well a shop or platform title names a component (notes §6, §7).
//!
//! The scorer works from the [`Component`] alone (name, vendor, part number, attributes), so it
//! scores detected, restored and manually entered components the same way. Every rule returns
//! either a penalty or "reject" (score 0); the result is clamped to 0..=100.

use std::collections::HashSet;

use wmpcw_model::component::attr;
use wmpcw_model::{Component, ComponentKind, QueryKind, SearchQuery};

use crate::memory::{self, PnKind};
use crate::plan::{memory_unit, without_brand};
use crate::text::{has_digit, is_cap, normalise_text, re, squash, tokens};
use crate::vendor::{self, PartnerKind};
use crate::{cpu, gpu, storage};

/// A normalised product title.
pub(crate) struct Title {
    pub toks: Vec<String>,
    pub set: HashSet<String>,
    /// Lower-case, folded, whitespace-collapsed text for marker regexes.
    pub low: String,
    /// ASCII alphanumerics only, for part numbers.
    pub sq: String,
}

impl Title {
    pub fn new(title: &str) -> Self {
        let toks = tokens(title);
        let set = toks.iter().cloned().collect();
        let low = normalise_text(title).split_whitespace().collect::<Vec<_>>().join(" ");
        Title { toks, set, low, sq: squash(title) }
    }

    fn has(&self, t: &str) -> bool {
        self.set.contains(t)
    }

    /// Capacities named in the title, in GB.
    fn caps(&self) -> Vec<u64> {
        self.toks.iter().filter(|t| is_cap(t)).filter_map(|t| t.get(3..).and_then(|n| n.parse().ok())).collect()
    }
}

/// Scoring context from [`crate::rank_candidates`]: the query narrows what must match.
#[derive(Clone, Copy, Default)]
pub(crate) struct Ctx<'a> {
    pub query: Option<&'a SearchQuery>,
}

impl Ctx<'_> {
    fn generic(&self) -> bool {
        self.query.is_some_and(|q| q.kind == QueryKind::Generic)
    }
}

/// Internal result of a kind rule: a score, or certainly another product.
type Rule = Option<i32>;

const REJECT: Rule = None;

/// Words that say nothing about the product identity (excluded from coverage).
const FILLER: &[&str] = &[
    "edition",
    "series",
    "with",
    "the",
    "for",
    "and",
    "und",
    "graphics",
    "card",
    "processor",
    "desktop",
    "gaming",
    "boxed",
    "box",
    "tray",
    "retail",
    "version",
    "black",
    "white",
    "schwarz",
    "weiss",
];

/// The score of `title` (and `mpn`) for `c`.
pub(crate) fn score(c: &Component, title: &str, mpn: Option<&str>, ctx: Ctx) -> u8 {
    let t = Title::new(title);
    if t.toks.is_empty() {
        return 0;
    }
    let mpn = mpn.map(str::trim).filter(|m| squash(m).len() >= 3);
    if hard_reject(c, &t) {
        return 0;
    }
    let condition = match condition(&t) {
        Some(p) => p,
        None => return 0,
    };
    let rule = match c.kind {
        ComponentKind::Cpu => cpu_rule(c, &t, mpn, ctx),
        ComponentKind::Gpu => gpu_rule(c, &t, mpn, ctx),
        ComponentKind::Motherboard => board_rule(c, &t, mpn, ctx),
        ComponentKind::Memory => memory_rule(c, &t, mpn),
        ComponentKind::Storage => storage_rule(c, &t, mpn),
        _ => generic_rule(c, &t, mpn, ctx),
    };
    let Some(mut s) = rule else {
        return 0;
    };
    s -= condition;
    s -= packaging(c, &t);
    let extra = t.toks.len().saturating_sub(16);
    s -= i32::try_from(extra.min(10)).unwrap_or(10);
    u8::try_from(s.clamp(0, 100)).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// Markers shared by all kinds

/// Used, refurbished and defective goods. `None` = defective (reject), else the penalty.
fn condition(t: &Title) -> Option<i32> {
    let defective = re!(
        r"\b(defekt|defekte?s?|defective|defect|broken|faulty|kaputt|for parts|spares or repair|not working|bastler|bastlerware|ersatzteilspender|défectueux|defectueux|en panne|pour pièces|pour pieces|hors service|trasig|guasto|rotto|averiado|uszkodzony)\b"
    );
    if defective.is_match(&t.low) || ["ジャンク", "故障", "瑕疵", "坏了", "损坏"].iter().any(|m| t.low.contains(m))
    {
        return None;
    }
    let used = re!(
        r"\b(gebraucht|used|pre-owned|preowned|second hand|secondhand|occasion|d'occasion|begagnad|begagnade|brugt|brukt|gebruikt|usato|usado|używany|uzywany|b-ware|bware|generalüberholt|generalueberholt|refurbished|refurb|renewed|reconditionné|reconditionne|reconditioned|recertified|wiederaufbereitet|ricondizionato|reacondicionado|odnowiony|renoverad|vorführware|vorfuehrware|vorführgerät|ex-demo|open box|openbox|ausstellungsstück|retourware|rückläufer)\b"
    );
    let used_cjk = [
        "中古",
        "訳あり",
        "再生品",
        "整備済",
        "展示品",
        "開封品",
        "アウトレット",
        "難あり",
        "二手",
        "拆机",
        "翻新",
        "矿卡",
        "官翻",
        "準新品",
    ];
    if used.is_match(&t.low) || used_cjk.iter().any(|m| t.low.contains(m)) {
        return Some(50);
    }
    Some(0)
}

/// Tray/OEM/bulk packaging and multipacks.
fn packaging(c: &Component, t: &Title) -> i32 {
    let mut p = 0;
    if re!(r"\btray\b|トレイ|散片").is_match(&t.low) {
        p += 3;
    }
    if re!(r"\b(oem|bulk)\b").is_match(&t.low) {
        p += 3;
    }
    let pack = re!(
        r"(?:\b(\d{1,3})\s*(?:er[- ]?pack|-?pack|pcs|stück|stk|units?|pieces|piece)\b|(\d{1,3})\s*(?:ユニット|個セット|個入|台セット))"
    );
    let pack_count = |cap: &regex::Captures| -> u32 {
        cap.get(1).or_else(|| cap.get(2)).and_then(|m| m.as_str().parse().ok()).unwrap_or(1)
    };
    // a pack the user asked for is not a penalty
    let wanted_pack = pack.captures(&normalise_text(&c.name)).map(|cap| pack_count(&cap));
    for cap in pack.captures_iter(&t.low) {
        let n = pack_count(&cap);
        let kit_modules = if c.kind == ComponentKind::Memory { memory_unit(c).map_or(0, |u| u.modules) } else { 0 };
        if n >= 2 && n != kit_modules && Some(n) != wanted_pack {
            p += 50;
            break;
        }
    }
    p
}

/// Bundles, complete systems, notebooks, accessories and other categories.
fn hard_reject(c: &Component, t: &Title) -> bool {
    let k = c.kind;
    let low = t.low.as_str();
    let main_part = matches!(k, ComponentKind::Cpu | ComponentKind::Gpu | ComponentKind::Motherboard);
    // bundles
    if re!(r"\b(bundle|combo|kombo|aufrüstkit|aufruestkit|aufrüst-kit|upgrade[- ]kit|set mit|mit mainboard|mit motherboard|pc[- ]kit)\b").is_match(low)
        || ["マザーボード付き", "マザーボードセット", "cpuセット", "套装", "套餐", "板u套"].iter().any(|m| low.contains(m))
        || (main_part && re!(r"\s\+\s").is_match(low))
    {
        return true;
    }
    // complete systems and notebooks
    let notebook = re!(
        r"\b(notebook|laptop|ultrabook|netbook|chromebook|macbook|ordinateur portable|pc portable|bärbar|bærbar|portátil|portatile|laptopa)\b"
    )
    .is_match(low)
        || ["ノートpc", "ノートパソコン", "笔记本"].iter().any(|m| low.contains(m));
    let notebook_ok = k == ComponentKind::Storage
        || (k == ComponentKind::Memory && c.attr(attr::FORM_FACTOR) == Some("SODIMM"))
        || matches!(k, ComponentKind::Fan | ComponentKind::Cooler | ComponentKind::Other);
    if notebook && !notebook_ok {
        return true;
    }
    let system = re!(
        r"\b(gaming[- ]?pc|komplett[- ]?pc|fertig[- ]?pc|desktop[- ]?pc|tower[- ]?pc|mini[- ]?pc|office[- ]?pc|multimedia[- ]?pc|pc[- ]system|pc gamer|gamer[- ]pc|gaming computer|desktop computer|gaming desktop|ordinateur de bureau|speldator|stationär dator|thinkstation|thinkcentre|optiplex|prodesk|elitedesk|all[- ]in[- ]one|barebone|windows ?1[01] (home|pro|installiert)|(vorinstalliert\w*|inkl\.?)\s+windows ?1[01]|win ?1[01] (home|pro))\b"
    )
    .is_match(low)
        || ["ゲーミングpc", "デスクトップpc", "ゲーミングデスクトップ", "デスクトップパソコン", "整机", "台式机", "台式电脑", "游戏主机"]
            .iter()
            .any(|m| low.contains(m));
    // "workstation graphics card" is how professional cards are sold
    let system = system || (k != ComponentKind::Gpu && re!(r"\bworkstation\b").is_match(low));
    if system && k != ComponentKind::Other {
        return true;
    }
    // accessories named after the product
    // "Kabel-Management" / "cable management" is a feature of modular power supplies, not a cable
    let accessory_low = re!(r"\b(kabel|cable)[- ]?management\b").replace_all(low, " ");
    let accessory = re!(
        r"\b(wasserkühler|wasserkuehler|water ?block|waterblock|eisblock|riser|anti-sag|stütze|halterung|bracket|io[- ]shield|i/o[- ]shield|blende|sticker|aufkleber|skin|antenna|antenne|ersatzlüfter|replacement fan|lüfter für|fan for|gpu fan|kabel|cable|adapter|adaptateur|ersatzteil)\b"
    )
    .is_match(&accessory_low)
        || ["水冷ブロック", "水冷头", "支架", "アンテナ", "ケーブル", "交換用", "互換"].iter().any(|m| low.contains(m));
    // a backplate is an accessory unless the title describes a card with its own memory
    let backplate = re!(r"\bbackplate\b").is_match(low) || ["バックプレート", "背板"].iter().any(|m| low.contains(m));
    let card_specs = re!(r"\bgddr\d").is_match(low) || t.caps().iter().any(|g| *g <= 48);
    let accessory = accessory || (backplate && !card_specs);
    let accessory_ok = matches!(
        k,
        ComponentKind::NetworkCard
            | ComponentKind::ExpansionCard
            | ComponentKind::Cooler
            | ComponentKind::Fan
            | ComponentKind::Other
    );
    if accessory && !accessory_ok {
        return true;
    }
    if k != ComponentKind::Storage && k != ComponentKind::Cooler && re!(r"\b(kühlkörper|kuehlkoerper)\b").is_match(low)
    {
        return true;
    }
    // other product categories
    let psu = re!(r"\b(netzteil|power supply|psu|alimentation|nätaggregat|strømforsyning|voeding)\b").is_match(low)
        || ["電源ユニット", "电源"].iter().any(|m| low.contains(m));
    if psu && k != ComponentKind::PowerSupply && k != ComponentKind::Other {
        return true;
    }
    let cooler = re!(r"\b(cpu[- ]?kühler|cpu[- ]?cooler|cpu[- ]?kuehler|aio|wasserkühlung|liquid cooler|kühler|kuehler|cooler|heatsink|ventilateur|lüfter)\b").is_match(low)
        || ["cpuクーラー", "散热器", "クーラー"].iter().any(|m| low.contains(m));
    match k {
        ComponentKind::Gpu => {
            // "Triple Fan", "3 Lüfter" describe the card; a cooler or fan on its own does not.
            let fan_ok =
                re!(r"\b(triple|dual|twin|two|three|[1-4]\s*x?)[- ]?(fan|fans|lüfter|axial-lüfter)\b").is_match(low);
            // a GDDR marker means a card that names its cooler, unless it is phrased as a part "for" a card
            let named_cooler = re!(r"\bgddr\d").is_match(low)
                && !re!(r"\b(für|for|pour|compatible|kompatibel|passend)\b").is_match(low);
            if cooler && !fan_ok && !named_cooler {
                return true;
            }
            // Japanese fan listings: "冷却ファン" (cooling fan), "GPUファン", "交換ファン" ...
            if ["冷却ファン", "gpuファン", "交換ファン", "ファンのみ", "ビデオカードファン", "4ピン"].iter().any(|m| low.contains(m)) {
                return true;
            }
            if re!(r"\b(prozessor|processor|processeur|cpu|mainboard|motherboard)\b").is_match(low)
                || ["マザーボード", "主板", "cpu"].iter().any(|m| low.contains(m))
            {
                return true;
            }
        }
        ComponentKind::Cpu => {
            // A boxed processor names its cooler (`boxed ohne Kühler`, `with Wraith Stealth
            // Cooler`, `inkl. Kühler`): those phrases say nothing about the product category.
            let stripped = re!(
                r"\b(mit|ohne|with|without|w/o|w/|sans|avec|inkl\.?|incl\.?|including|inklusive|includes)\s+(\S+\s+){0,3}?(cpu[- ]?)?(kühler|kuehler|cooler|lüfter|fan|ventirad|ventilateur)\b"
            )
            .replace_all(low, " ");
            let cooler_left = re!(r"\b(cpu[- ]?kühler|cpu[- ]?cooler|cpu[- ]?kuehler|aio|wasserkühlung|liquid cooler|kühler|kuehler|cooler|heatsink|ventilateur|lüfter)\b")
                .is_match(&stripped)
                || ["cpuクーラー", "散热器", "クーラー"].iter().any(|m| stripped.contains(m));
            // a cooler sold "for" a processor
            if cooler_left && re!(r"\b(für|for|pour|compatible|kompatibel|passend)\b|用").is_match(&stripped) {
                return true;
            }
            // thermal accessories and coolers that never come with a processor
            if re!(r"\b(liquid freezer|wärmeleitpaste|waermeleitpaste|thermal paste|thermal compound|wärmeleitpad|thermal pad|kontaktrahmen|contact frame|delid|delid-die-mate|socket protector|mounting kit|montagekit|montage-kit|tower-kühler|aio|wasserkühlung|liquid cooler|cpu[- ]?kühler|cpu[- ]?cooler)\b")
                .is_match(&stripped)
            {
                return true;
            }
            if re!(r"\b(grafikkarte|graphics card|video card|carte graphique|grafikkort|mainboard|motherboard|carte mère|geforce|rtx|gtx|arbeitsspeicher)\b").is_match(low)
                || ["マザーボード", "主板", "显卡", "グラフィックボード"].iter().any(|m| low.contains(m))
            {
                return true;
            }
        }
        ComponentKind::Motherboard => {
            if re!(r"\b(grafikkarte|graphics card|geforce|arbeitsspeicher)\b").is_match(low)
                || re!(r"\b(cpu[- ]?kühler|cpu[- ]?cooler)\b").is_match(low)
                || ["显卡", "グラフィックボード", "cpuクーラー"].iter().any(|m| low.contains(m))
            {
                return true;
            }
        }
        ComponentKind::Memory => {
            if re!(r"\b(ram[- ]?kühler|ram[- ]?cooler|memory cooler|cpu[- ]?kühler|cpu[- ]?cooler|aio|wasserkühlung)\b").is_match(low)
                || re!(r"\b(grafikkarte|mainboard|motherboard|ssd|nvme|festplatte|prozessor|processor)\b").is_match(low)
            {
                return true;
            }
        }
        ComponentKind::Storage
            if (re!(r"\b(extern|externe|externes|external|portable|usb[- ]stick|stick|speicherkarte|memory card|microsd|micro sd|microsdxc|microsdhc|sdxc|sdhc|cfexpress|gehäuse|enclosure|arbeitsspeicher|so-dimm|sodimm|dimm|docking)\b").is_match(low)
                || ["外付け", "ポータブル", "移动硬盘", "microsd", "sdカード", "u盘"].iter().any(|m| low.contains(m)))
            => {
                return true;
            }
        _ => {}
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Helpers

/// Squashed part-number match: the component's number is in the title, or the platform's number
/// agrees with it. `Some(false)` = the platform shows a different number.
fn pn_match(pn: &str, t: &Title, mpn: Option<&str>) -> Option<bool> {
    let p = squash(pn);
    if p.len() < 5 {
        return None;
    }
    if t.sq.contains(&p) {
        return Some(true);
    }
    match mpn.map(squash).filter(|m| m.len() >= 5) {
        Some(m) if m.contains(&p) || p.contains(&m) => Some(true),
        Some(_) => Some(false),
        None => None,
    }
}

/// Coverage penalty: -20 x the share of identifying tokens of `text` missing from the title.
fn coverage(text: &str, brand: Option<&str>, t: &Title) -> i32 {
    let skip: Vec<String> = brand.map(tokens).unwrap_or_default();
    let want: Vec<String> =
        tokens(text).into_iter().filter(|w| !skip.contains(w) && !FILLER.contains(&w.as_str()) && !is_cap(w)).collect();
    if want.is_empty() {
        return 0;
    }
    let missing = want.iter().filter(|w| !t.has(w)).count();
    i32::try_from(missing * 20 / want.len()).unwrap_or(20)
}

/// The text coverage is measured against: the query (narrowed) or the component name.
fn coverage_text<'a>(c: &'a Component, ctx: &Ctx<'a>) -> &'a str {
    match ctx.query {
        Some(q) if q.kind != QueryKind::PartNumber => q.text.as_str(),
        _ => c.name.as_str(),
    }
}

/// Brand named in the title?
fn brand_present(brand: &str, t: &Title) -> bool {
    vendor::present(brand, &t.set, &t.low, &t.sq)
}

/// Wattages named in a title: `750W`, `750 W`, `750 Watt`.
fn title_watts(t: &Title) -> Vec<u64> {
    re!(r"\b(\d{2,4})\s*(?:watts?|w)\b").captures_iter(&t.low).filter_map(|c| c[1].parse().ok()).collect()
}

/// The words of `name` that carry a digit must be in the title: token-exact, or squashed for
/// words with separators (`NH-U12A`). Returns `false` when one is missing.
fn digit_words_present(name: &str, t: &Title) -> bool {
    let words: Vec<&str> = name.split_whitespace().collect();
    let title_watts = title_watts(t);
    words.iter().enumerate().all(|(i, word)| {
        // "850 W" / "850 Watt": the number and its unit are separate words; compare the wattage
        if word.chars().all(|ch| ch.is_ascii_digit())
            && words.get(i + 1).is_some_and(|u| matches!(u.to_lowercase().as_str(), "w" | "watt" | "watts"))
        {
            return word.parse::<u64>().is_ok_and(|w| title_watts.contains(&w));
        }
        if matches!(word.to_lowercase().as_str(), "w" | "watt" | "watts") && i > 0 {
            return true;
        }
        let toks = tokens(word);
        if !toks.iter().any(|x| has_digit(x)) || toks.iter().all(|x| is_cap(x) || x.ends_with('w') && x.len() <= 5) {
            return true;
        }
        let token_ok = toks.iter().filter(|x| !is_cap(x)).all(|x| t.has(x));
        let sq = squash(word);
        let has_sep = word.chars().any(|ch| matches!(ch, '-' | '/' | '.' | '_'));
        token_ok || (has_sep && sq.len() >= 5 && t.sq.contains(&sq))
    })
}

// ---------------------------------------------------------------------------------------------
// Processors

fn cpu_rule(c: &Component, t: &Title, mpn: Option<&str>, ctx: Ctx) -> Rule {
    let Some(model) = cpu::parse(&c.name) else {
        return generic_rule(c, t, mpn, ctx);
    };
    let display_toks = tokens(&model.display);
    let is_must = |x: &str| has_digit(x) && (x.len() >= 3 || (x.len() == 2 && !re!(r"^i[3579]$").is_match(x)));
    let must: Vec<&String> = display_toks.iter().filter(|x| is_must(x)).collect();
    if must.is_empty() || !must.iter().all(|m| t.has(m)) {
        return REJECT;
    }
    // Xeon generations differ only in this token: an E3-1230 is not an E3-1230 v3.
    let generation = |x: &&String| re!(r"^v\d$").is_match(x);
    if display_toks.iter().any(|x| x == "xeon") && t.toks.iter().filter(generation).any(|v| !display_toks.contains(v)) {
        return REJECT;
    }
    // GPU words in a CPU title were handled by hard_reject; graphics-only suffix variants
    // (5600X vs 5600X3D, 12400 vs 12400F) differ in the must token itself.
    let mut s = 100;
    // family words: `Core`, `i5`, `Ryzen 5` ... (`R5` counts for `Ryzen 5`)
    let ryzen_alias = display_toks.first().is_some_and(|f| f == "ryzen")
        && display_toks.get(1).is_some_and(|n| t.has(&format!("r{n}")));
    let mut fam_missing = 0;
    for x in display_toks.iter().filter(|x| !is_must(x)) {
        if !t.has(x) && !ryzen_alias {
            fam_missing += if has_digit(x) { 20 } else { 10 };
        }
    }
    s -= fam_missing.min(30);
    if let Some(v) = c.vendor.as_deref()
        && !brand_present(v, t)
    {
        s -= 5;
    }
    s -= coverage(coverage_text(c, &ctx), c.vendor.as_deref(), t) / 2;
    Some(s)
}

// ---------------------------------------------------------------------------------------------
// Graphics cards

/// Tier words after each occurrence of the chip number in the title.
fn tiers_after(t: &Title, number: &str, nvidia: bool) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for (i, tok) in t.toks.iter().enumerate() {
        if tok != number {
            continue;
        }
        let mut tiers: Vec<String> = t
            .toks
            .iter()
            .skip(i + 1)
            .take(2)
            .take_while(|x| gpu::TIER_WORDS.contains(&x.as_str()) || (nvidia && x.as_str() == "d"))
            .cloned()
            .collect();
        tiers.sort();
        out.push(tiers);
    }
    out
}

/// A listing that names several chips (`RTX 3060 Ti 3070 3080 3090`) is an accessory or a
/// compatibility list.
fn multi_model(t: &Title, own: &[String]) -> bool {
    let others: HashSet<&String> = t
        .toks
        .iter()
        .filter(|x| x.len() == 4 && x.chars().all(|ch| ch.is_ascii_digit()) && (x.ends_with('0') || x.ends_with('5')))
        .filter(|x| !own.contains(x))
        .filter(|x| x.as_str() >= "1000" && x.as_str() <= "9999")
        .collect();
    others.len() >= 2
}

/// Variant words that make a different card of the same line.
const GPU_VARIANTS: &[&str] =
    &["pro", "ultra", "extreme", "master", "elite", "holo", "plus", "max", "se", "evo", "x3", "v2", "white", "w"];

/// Card-line words of the board partners. A title naming a line the card does not belong to
/// is another product, even when all of the card's own words are present (`GAMING X TRIO`
/// contains `GAMING X`). Words that also describe cards in general (`gaming`, `dual` as in
/// "dual fan", `oc`) are left out.
const GPU_LINE_WORDS: &[&str] = &[
    "trio",
    "ventus",
    "suprim",
    "mech",
    "armor",
    "eagle",
    "vision",
    "aero",
    "aorus",
    "strix",
    "tuf",
    "prime",
    "proart",
    "pulse",
    "nitro",
    "hellhound",
    "devil",
    "fighter",
    "reaper",
    "speedster",
    "merc",
    "qick",
    "swft",
    "phantom",
    "jetstream",
    "amp",
    "trinity",
    "ichill",
    "challenger",
    "taichi",
    "legend",
    "edge",
    "infinity",
    "xlr8",
    "verto",
    "epic",
    "sakura",
    "ghost",
    "stormx",
];

fn gpu_rule(c: &Component, t: &Title, mpn: Option<&str>, ctx: Ctx) -> Rule {
    let Some(chip) = gpu::chip_of(c.attr(attr::CHIP), &c.name) else {
        return generic_rule(c, t, mpn, ctx);
    };
    if !chip.number.iter().all(|n| t.has(n)) {
        return REJECT;
    }
    if !chip.family.iter().any(|f| t.has(f)) {
        return REJECT;
    }
    let mut want_tier = chip.tier.clone();
    want_tier.sort();
    let first = chip.number.first().map(String::as_str).unwrap_or("");
    let occurrences = tiers_after(t, first, chip.maker == "NVIDIA");
    if !occurrences.is_empty() && !occurrences.contains(&want_tier) {
        return REJECT;
    }
    if multi_model(t, &chip.number) {
        return REJECT;
    }
    if t.has("laptop") || t.has("mobile") || t.has("max-q") {
        return REJECT;
    }
    // memory size
    if let Some(vram) = c.attr_u64(attr::CAPACITY_BYTES).map(|b| b.saturating_add(536_870_912) / 1_073_741_824) {
        let caps: Vec<u64> = t.caps().into_iter().filter(|g| *g <= 48).collect();
        if !caps.is_empty() && !caps.contains(&vram) {
            return REJECT;
        }
    }
    let mut s = 100;
    let generic_query = ctx.generic();
    let brand = c.vendor.as_deref().filter(|v| vendor::partner_kind(v) != PartnerKind::Reference);
    if let Some(b) = brand
        && !brand_present(b, t)
    {
        let query_names_partner = ctx.query.is_some_and(|q| {
            generic_query
                && vendor::present(
                    b,
                    &tokens(&q.text).into_iter().collect(),
                    &normalise_text(&q.text),
                    &squash(&q.text),
                )
        });
        s -= if query_names_partner { 45 } else { 10 };
    }
    // card line (`Prime`, `Gaming X Trio`): only for named cards and non-generic searches
    let model_level = c.identity >= wmpcw_model::IdentityQuality::Model && !generic_query;
    if model_level {
        let line = gpu::card_line_tokens(&c.name, c.vendor.as_deref(), &chip);
        let own: HashSet<String> = tokens(&c.name).into_iter().collect();
        for (i, l) in line.iter().enumerate() {
            let ok = if l.len() == 1 {
                // single letters (`X` in `Gaming X Trio`) count only next to a neighbour
                let prev = i.checked_sub(1).and_then(|p| line.get(p));
                let next = line.get(i + 1);
                t.toks.windows(2).any(|w| {
                    (prev.is_some_and(|p| w[0] == *p) && w[1] == *l) || (next.is_some_and(|n| w[1] == *n) && w[0] == *l)
                }) || (prev.is_none() && next.is_none() && t.has(l))
            } else {
                t.has(l)
            };
            if !ok {
                s -= 45;
            }
        }
        for v in GPU_VARIANTS {
            if !own.contains(*v) && t.has(v) {
                s -= 45;
            }
        }
        // another card line of the same partner (`Gaming X` vs `Gaming X Trio`, `Pulse` vs
        // `Nitro+`): one penalty, however many such words the title has
        if GPU_LINE_WORDS.iter().any(|w| !own.contains(*w) && t.has(w)) {
            s -= 45;
        }
        let own_oc = own.contains("oc");
        if own_oc && !t.has("oc") {
            s -= 10;
        } else if !own_oc && t.has("oc") {
            s -= 5;
        }
    }
    s -= coverage(coverage_text(c, &ctx), c.vendor.as_deref(), t) / 2;
    Some(s)
}

// ---------------------------------------------------------------------------------------------
// Mainboards

/// Words that mark a different variant of the same board.
const BOARD_VARIANTS: &[&str] = &[
    "wifi",
    "wlan",
    "ii",
    "ax",
    "ac",
    "v2",
    "d4",
    "plus",
    "max",
    "pro",
    "ultra",
    "lite",
    "ice",
    "x",
    "e",
    "mega",
    "bluetooth",
    "7",
    "6e",
    // white editions (`Z790 AORUS ELITE AX-W`), counted only right after a line word
    "w",
];

/// Intel 600/700 chipsets come as DDR5 boards and as separate DDR4 boards whose names end in
/// `DDR4` / `D4` (`Z790 AORUS ELITE AX DDR4`, `PRIME B760-PLUS D4`).
fn has_ddr4_twin(chipset: &str) -> bool {
    re!(r"^[zbhqw][67]\d0$").is_match(chipset)
}

/// Series prefixes that titles often omit.
const BOARD_SERIES: &[&str] = &["rog", "mag", "mpg", "meg", "tuf", "aorus"];

fn board_rule(c: &Component, t: &Title, mpn: Option<&str>, ctx: Ctx) -> Rule {
    let brand = c.vendor.as_deref();
    let name_wo = without_brand(&c.name, brand);
    let own = tokens(&name_wo);
    let mut s = 100;
    if let Some(code) = c.attr(crate::BOARD_CODE) {
        // MSI board code (`MS-7C91`): the platform's number `7C91-069R` names the board
        let digits = squash(code.trim_start_matches("MS-").trim_start_matches("ms-"));
        if mpn.map(squash).is_some_and(|m| m.contains(&digits)) || t.sq.contains(&squash(code)) {
            return Some(95);
        }
        if own.iter().all(|x| x.starts_with("ms") || x == &digits) {
            // only the code is known and the title does not show it
            return REJECT;
        }
    }
    let chipset = c
        .attr(attr::CHIPSET)
        .map(str::to_lowercase)
        .or_else(|| crate::board::chipset(&name_wo).map(|x| x.to_lowercase()));
    let mut skip_idx: HashSet<usize> = HashSet::new();
    if let Some(cs) = &chipset {
        let Some(pos) = own.iter().position(|x| x == cs) else {
            return generic_rule(c, t, mpn, ctx);
        };
        skip_idx.insert(pos);
        if !t.has(cs) {
            return REJECT;
        }
        // single-letter suffix after the chipset (`B550-F`) must agree exactly
        let suffix = own.get(pos + 1).filter(|x| x.len() == 1 && x.chars().all(|ch| ch.is_ascii_alphabetic()));
        if suffix.is_some() {
            skip_idx.insert(pos + 1);
        }
        let title_suffixes: Vec<Option<&String>> = t
            .toks
            .iter()
            .enumerate()
            .filter(|(_, x)| *x == cs)
            .map(|(i, _)| t.toks.get(i + 1).filter(|x| x.len() == 1 && x.chars().all(|ch| ch.is_ascii_alphabetic())))
            .collect();
        if !title_suffixes.contains(&suffix) {
            return REJECT;
        }
    } else if !digit_words_present(&name_wo, t) {
        return REJECT;
    }
    // line words (`STRIX`, `GAMING`, `AORUS ELITE AX`)
    for (i, x) in own.iter().enumerate() {
        if skip_idx.contains(&i) || is_cap(x) {
            continue;
        }
        if !t.has(x) {
            s -= if BOARD_SERIES.contains(&x.as_str()) { 5 } else { 45 };
        }
    }
    // an `AX`/`AC`/`WiFi` board is already a Wi-Fi model: feature text such as "WiFi 6E" is no variant
    let own_wifi = own.iter().any(|x| matches!(x.as_str(), "ax" | "ac" | "wifi" | "wlan"));
    let mut wifi_hit = false;
    for v in BOARD_VARIANTS {
        if !own.iter().any(|x| x == v) && t.has(v) {
            if own_wifi && matches!(*v, "wifi" | "wlan" | "bluetooth" | "6e" | "7") {
                continue;
            }
            // `7` and `e` only count right after `wifi` / the chipset
            if (*v == "7" || *v == "6e")
                && !t.low.contains(&format!("wifi {v}"))
                && !t.low.contains(&format!("wifi{v}"))
            {
                continue;
            }
            if *v == "e" || *v == "x" || *v == "w" {
                let after_line = t.toks.windows(2).any(|w| w[1] == *v && own.contains(&w[0]));
                if !after_line {
                    continue;
                }
            }
            // "WiFi 6E" / "WiFi 7" is one variant signal, not two
            if matches!(*v, "wifi" | "wlan" | "6e" | "7") {
                if wifi_hit {
                    continue;
                }
                wifi_hit = true;
            }
            s -= 45;
        }
    }
    // the DDR4 twin of a DDR5 board ("d4" itself is already a variant word above)
    let own_ddr4 = own.iter().any(|x| x == "ddr4" || x == "d4");
    if !own_ddr4 && chipset.as_deref().is_some_and(has_ddr4_twin) && t.has("ddr4") {
        s -= 45;
    }
    if let Some(b) = brand
        && !brand_present(b, t)
    {
        s -= 10;
    }
    Some(s)
}

// ---------------------------------------------------------------------------------------------
// Memory

/// Module layout in a title: `(count, module GB)` from `2x8GB`, `8GB x 2`, `8GB 2枚組`, `Kit of 2`.
fn layout(t: &Title) -> (Option<u32>, Option<u64>) {
    let mut count = None;
    let mut module = None;
    for w in t.toks.windows(3) {
        if w[1] != "x" {
            continue;
        }
        let n = |s: &str| s.parse::<u32>().ok().filter(|n| (1..=16).contains(n));
        let g = |s: &str| if is_cap(s) { s.get(3..).and_then(|x| x.parse::<u64>().ok()) } else { None };
        if let (Some(n), Some(g)) = (n(&w[0]), g(&w[2])) {
            count = Some(n);
            module = Some(g);
        } else if let (Some(g), Some(n)) = (g(&w[0]), n(&w[2])) {
            count = Some(n);
            module = Some(g);
        }
    }
    // `2x 16 GB` (fused count) and `16 GB x2`
    for w in t.toks.windows(2) {
        let g = |s: &str| if is_cap(s) { s.get(3..).and_then(|x| x.parse::<u64>().ok()) } else { None };
        if let (Some(c), Some(gb)) = (re!(r"^(\d{1,2})x$").captures(&w[0]), g(&w[1])) {
            count = c[1].parse().ok();
            module = Some(gb);
        } else if let (Some(gb), Some(c)) = (g(&w[0]), re!(r"^x(\d{1,2})$").captures(&w[1])) {
            count = c[1].parse().ok();
            module = Some(gb);
        }
    }
    if count.is_none() {
        if let Some(c) = re!(r"(\d{1,2})\s*枚").captures(&t.low) {
            count = c[1].parse().ok();
        } else if let Some(c) = re!(
            r"\b(?:kit of|kit à|kit de|set of)\s*(\d{1,2})\b|\b(\d)er[- ]?kit\b|\b(dual|quad)[- ]?kit\b|\b(\d)[- ]kit\b"
        )
        .captures(&t.low)
        {
            count = c
                .get(1)
                .or_else(|| c.get(2))
                .or_else(|| c.get(4))
                .and_then(|m| m.as_str().parse().ok())
                .or_else(|| c.get(3).map(|m| if m.as_str() == "dual" { 2 } else { 4 }));
        }
    }
    (count, module)
}

/// Standard DDR speeds; `PC4-21300` (= 2666) maps to the nearest one.
const DDR_SPEEDS: &[u32] = &[
    1066, 1333, 1600, 1866, 2133, 2400, 2666, 2933, 3000, 3200, 3466, 3600, 3733, 3800, 4000, 4133, 4266, 4400, 4600,
    4800, 5200, 5600, 6000, 6200, 6400, 6600, 6800, 7000, 7200, 7600, 8000, 8200, 8400, 8800,
];

fn nearest_speed(n: u32) -> u32 {
    DDR_SPEEDS.iter().copied().min_by_key(|s| s.abs_diff(n)).unwrap_or(n)
}

/// DDR speeds named in a title (`3200`, `DDR4-3200`, `PC4-25600`).
fn speeds(t: &Title) -> Vec<u32> {
    let mut out = Vec::new();
    for (i, x) in t.toks.iter().enumerate() {
        let Ok(n) = x.parse::<u32>() else {
            continue;
        };
        if x.len() == 4 && (1000..=10000).contains(&n) && DDR_SPEEDS.contains(&n) {
            out.push(n);
        }
        let after_pc = i > 0 && t.toks.get(i - 1).is_some_and(|p| re!(r"^pc[345]$").is_match(p));
        if x.len() == 5 && after_pc && (8000..=80000).contains(&n) {
            out.push(nearest_speed(n / 8));
        }
    }
    out
}

fn memory_rule(c: &Component, t: &Title, mpn: Option<&str>) -> Rule {
    let Some(unit) = memory_unit(c) else {
        return generic_rule(c, t, mpn, Ctx::default());
    };
    let brand = c.vendor.as_deref();
    // form factor
    let title_sodimm = t.has("sodimm")
        || t.low.contains("so-dimm")
        || t.low.contains("so dimm")
        || t.low.contains("260pin")
        || t.low.contains("262pin");
    if title_sodimm != unit.sodimm && (title_sodimm || t.has("udimm") || t.low.contains("288pin")) {
        return REJECT;
    }
    // generation
    let gens: Vec<String> = t
        .toks
        .iter()
        .filter_map(|x| {
            if re!(r"^(lp)?ddr\d[xe]?$").is_match(x) {
                Some(x.to_uppercase())
            } else {
                re!(r"^pc([345])$").captures(x).map(|m| format!("DDR{}", &m[1]))
            }
        })
        .collect();
    let mut s = 0;
    if let Some(d) = &unit.ddr {
        if !gens.is_empty() && !gens.contains(d) {
            return REJECT;
        }
        if gens.is_empty() {
            s -= 10;
        }
    }
    // speed
    let sp = speeds(t);
    if let Some(own) = unit.speed {
        if !sp.is_empty() && !sp.contains(&own) {
            return REJECT;
        }
        if sp.is_empty() {
            s -= 10;
        }
    }
    // capacity and layout
    let caps = t.caps();
    let (count, module) = layout(t);
    if let (Some(n), Some(g)) = (count, module)
        && (n != unit.modules || g != unit.module_gb)
    {
        return REJECT;
    }
    if let Some(n) = count
        && n != unit.modules
        && !(n == 1 && unit.modules == 1)
    {
        return REJECT;
    }
    let total_named = caps.contains(&unit.unit_gb);
    let module_named = caps.contains(&unit.module_gb);
    // a total alone (`16 GB DDR4-3200`) is also how single 16 GB modules are listed
    let kit_evidence = unit.modules > 1 && (count == Some(unit.modules) || t.has("kit"));
    if !caps.is_empty() && !total_named && !(module_named && count == Some(unit.modules)) {
        return REJECT;
    }
    if caps.is_empty() {
        s -= 20;
    }

    // part numbers
    let decoded = c.part_number.as_deref().map(|pn| (pn, memory::decode(brand, pn, unit.modules)));
    let retail_pn = decoded.filter(|(_, d)| !matches!(d.kind, PnKind::Junk | PnKind::KingstonSpd));
    if let Some((pn, decoded)) = retail_pn {
        let unit_pn = match decoded.kind {
            PnKind::ModuleOfKit | PnKind::ModuleWithKitPrefix if unit.modules > 1 => decoded.retail.clone(),
            _ => Some(pn.to_string()),
        };
        if let Some(u) = unit_pn.as_deref() {
            match pn_match(u, t, mpn) {
                Some(true) => return Some(100),
                Some(false) if decoded.kind != PnKind::Unknown => return REJECT,
                _ => {}
            }
        }
        if unit.modules > 1
            && let Some(m) = decoded.module.as_deref().filter(|m| Some(*m) != unit_pn.as_deref())
            && pn_match(m, t, None) == Some(true)
        {
            return Some(if kit_evidence { 90 } else { 50 });
        }
        if corsair_relaxed(pn, &t.sq.to_ascii_uppercase()) {
            return Some(85 + s.max(-25));
        }
    }
    // specification only
    if let Some(b) = brand {
        if !brand_present(b, t) {
            s -= 45;
        }
    } else {
        s -= 20;
    }
    if unit.modules > 1 && !kit_evidence {
        s -= 10;
    }
    Some(65 + s.max(-65))
}

/// Corsair numbers name the same kit with another version letter or colour suffix:
/// `CMK16GX4M2B3200C16` ~ `CMK16GX4M2E3200C16W`. Compares the numbers without the version letter.
fn corsair_relaxed(pn: &str, title_sq_upper: &str) -> bool {
    let rx = re!(r"(CM[A-Z]{1,4})(\d+)GX(\d)M(\d)[A-Z](\d{4,5})C(\d{2})");
    let key = |c: &regex::Captures| -> Vec<String> {
        (1..=6).map(|i| c.get(i).map_or("", |m| m.as_str()).to_string()).collect()
    };
    let Some(own) = rx.captures(pn).filter(|c| c.get(0).is_some_and(|m| m.start() == 0)).map(|c| key(&c)) else {
        return false;
    };
    rx.captures_iter(title_sq_upper).any(|c| key(&c) == own)
}

// ---------------------------------------------------------------------------------------------
// Drives

const STORAGE_VARIANTS: &[&str] = &["plus", "pro", "evo", "qvo", "x", "se", "max", "heatsink", "ultra"];

fn storage_rule(c: &Component, t: &Title, mpn: Option<&str>) -> Rule {
    let brand = c.vendor.as_deref();
    let gb = c.attr_u64(attr::CAPACITY_BYTES).map(storage::bytes_to_gb);
    let caps = t.caps();
    if let Some(pn) = c.part_number.as_deref() {
        match pn_match(pn, t, mpn) {
            Some(true) => {
                if let Some(g) = gb {
                    // Samsung prefixes carry the capacity; others too, but check a stated size
                    if !caps.is_empty() && !caps.contains(&g) {
                        return REJECT;
                    }
                }
                return Some(100);
            }
            Some(false) => return REJECT,
            None => {}
        }
    }
    if let Some(g) = gb
        && !caps.is_empty()
        && !caps.contains(&g)
    {
        return REJECT;
    }
    let cap_penalty = if gb.is_some() && caps.is_empty() { 20 } else { 0 };
    let brand_ok = brand.is_none_or(|b| brand_present(b, t));
    // model words (`970 EVO Plus`, `SN850X`)
    let name_wo = without_brand(&c.name, brand);
    let own: Vec<String> = tokens(&name_wo).into_iter().filter(|x| !is_cap(x)).collect();
    let digits_ok = !own.is_empty() && digit_words_present(&name_wo, t);
    if digits_ok {
        let mut s = 100 - cap_penalty;
        for x in own.iter().filter(|x| !has_digit(x)) {
            if !t.has(x) {
                s -= 45;
            }
        }
        for v in STORAGE_VARIANTS {
            if !own.iter().any(|x| x == v)
                && t.has(v)
                && !(*v == "x" && t.toks.windows(2).any(|w| w[1] == "x" && w[0].chars().all(|ch| ch.is_ascii_digit())))
            {
                s -= 45;
            }
        }
        if !brand_ok {
            s -= 20;
        }
        return Some(s);
    }
    // the title omits the part number: brand + series + capacity
    if let Some(series) = c.part_number.as_deref().and_then(|pn| storage::series_of(brand, pn)) {
        let st = tokens(&series);
        let consecutive = t.toks.windows(st.len().max(1)).any(|w| w == st.as_slice());
        if brand_ok && consecutive && gb.is_some_and(|g| caps.contains(&g)) {
            let s = 65;
            for v in STORAGE_VARIANTS {
                if !st.iter().any(|x| x == v) && t.has(v) {
                    return REJECT;
                }
            }
            return Some(s);
        }
    }
    REJECT
}

// ---------------------------------------------------------------------------------------------
// Everything else (PSUs, coolers, add-in cards, manual entries that parse as nothing)

fn generic_rule(c: &Component, t: &Title, mpn: Option<&str>, ctx: Ctx) -> Rule {
    let brand = c.vendor.clone().or_else(|| vendor::leading_brand(&c.name));
    if let Some(pn) = c.part_number.as_deref() {
        match pn_match(pn, t, mpn) {
            Some(true) => return Some(100),
            Some(false) if matches!(c.kind, ComponentKind::Storage | ComponentKind::Memory) => return REJECT,
            _ => {}
        }
    }
    let name_wo = without_brand(&c.name, brand.as_deref());
    // "1x 12-Pin High Power" must not stand in for the 12 of "Pure Power 12".
    let plugless = (c.kind == ComponentKind::PowerSupply).then(|| {
        Title::new(&re!(r"\b\d+\s*x\b|\b\d+(?:\s*\+\s*\d+)*\s*-?\s*(?:pins?|polig)\b").replace_all(&t.low, " "))
    });
    if !digit_words_present(&name_wo, plugless.as_ref().unwrap_or(t)) {
        return REJECT;
    }
    if !tokens(&name_wo).iter().any(|x| has_digit(x)) {
        // no model number at all: all words must be there
        if tokens(&name_wo).iter().any(|x| !t.has(x)) {
            return REJECT;
        }
    }
    let mut s = 100;
    // PSU wattage must agree
    if c.kind == ComponentKind::PowerSupply
        && let Some(w) = c.attr_u64(attr::WATTS)
    {
        let ws = title_watts(t);
        if !ws.is_empty() && !ws.contains(&w) {
            return REJECT;
        }
    }
    if matches!(c.kind, ComponentKind::PowerSupply | ComponentKind::Cooler) {
        let own = tokens(&name_wo);
        // "Pure Power 12 M" (modular) and "Pure Power 12" are different products.
        let modular = |toks: &[String]| toks.iter().any(|x| x == "m");
        // So are "NH-D15" and its successor "NH-D15 G2".
        let successor = t.toks.iter().any(|x| re!(r"^g\d$").is_match(x) && !own.contains(x));
        if successor || (c.kind == ComponentKind::PowerSupply && modular(&own) != modular(&t.toks)) {
            s -= 45;
        }
    }
    if let Some(b) = brand.as_deref()
        && !brand_present(b, t)
    {
        s -= 20;
    }
    s -= coverage(coverage_text(c, &ctx), brand.as_deref(), t);
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::ComponentId;

    fn manual(kind: ComponentKind, name: &str, watts: Option<&str>) -> Component {
        let mut c = crate::manual_component(ComponentId::new("t"), kind, name, 1);
        if let Some(w) = watts {
            c.attrs.insert(attr::WATTS.to_string(), w.to_string());
        }
        c
    }

    fn sc(c: &Component, title: &str) -> i32 {
        i32::from(score(c, title, None, Ctx::default()))
    }

    #[test]
    fn psu_watts_with_space_or_word() {
        let accept = i32::from(crate::ACCEPT_SCORE);
        let spaced = manual(ComponentKind::PowerSupply, "be quiet! Pure Power 12 M 850 W", None);
        assert!(sc(&spaced, "be quiet! Pure Power 12 M 850W") >= accept);
        assert!(sc(&spaced, "be quiet! Pure Power 12 M 850 W ATX 3.0") >= accept);
        assert!(sc(&spaced, "be quiet! Pure Power 12 M 850 Watt") >= accept);
        assert!(sc(&spaced, "be quiet! Pure Power 12 M 750W") < accept);
        assert!(sc(&spaced, "be quiet! Pure Power 12 M 750 Watt") < accept);
        let watt = manual(ComponentKind::PowerSupply, "be quiet! Straight Power 11 750 Watt", None);
        assert!(sc(&watt, "be quiet! Straight Power 11 750W") >= accept);
        let fused = manual(ComponentKind::PowerSupply, "be quiet! Straight Power 11 750W", None);
        assert!(sc(&fused, "be quiet! Straight Power 11 750 Watt") >= accept);
        assert!(sc(&fused, "be quiet! Straight Power 11 850 Watt") < accept);
        assert!(sc(&fused, "be quiet! Straight Power 11 850 W") < accept);
    }

    #[test]
    fn cable_management_is_not_a_cable_accessory() {
        let accept = i32::from(crate::ACCEPT_SCORE);
        let psu = manual(ComponentKind::PowerSupply, "NZXT C1000 Gold ATX 3.1", None);
        let title = "NZXT C1000 Gold ATX 3.1, PC-Netzteil | schwarz, 1x 16-Pin Grafikkarten Stecker, 6x PCIe, Kabel-Management, 1000 Watt";
        assert!(sc(&psu, title) >= accept);
        assert!(sc(&psu, "NZXT C1000 Gold ATX 3.1 Cable Management 1000W") >= accept);
        // a real cable stays an accessory
        assert!(sc(&psu, "NZXT C1000 Gold ATX 3.1 Kabel, 1000 Watt") < accept);
        assert!(sc(&psu, "NZXT C1000 Gold ATX 3.1 Adapter 1000W") < accept);
    }

    #[test]
    fn requested_pack_is_not_penalised() {
        let accept = i32::from(crate::ACCEPT_SCORE);
        let five = manual(ComponentKind::Fan, "Arctic P12 PWM PST 5er-Pack", None);
        assert!(sc(&five, "Arctic P12 PWM PST 5er-Pack") >= accept);
        // a single fan or another pack size is another product
        assert!(sc(&five, "Arctic P12 PWM PST") < accept);
        assert!(sc(&five, "Arctic P12 PWM PST 3er-Pack") < accept);
        // nothing typed about a pack: the multipack stays penalised
        let single = manual(ComponentKind::Fan, "Arctic P12 PWM PST", None);
        assert!(sc(&single, "Arctic P12 PWM PST") >= accept);
        assert!(sc(&single, "Arctic P12 PWM PST 5er-Pack") < accept);
    }

    #[test]
    fn corsair_relaxed_numbers() {
        assert!(corsair_relaxed("CMK16GX4M2B3200C16", "CORSAIRDIMM16GBCMK16GX4M2E3200C16W"));
        assert!(!corsair_relaxed("CMK16GX4M2B3200C16", "CMK32GX4M2E3200C16"));
        assert!(!corsair_relaxed("CMK16GX4M2B3200C16", "CMK16GX4M2B3600C18"));
    }

    #[test]
    fn a_xeon_of_another_generation_is_rejected() {
        let make = |name: &str| {
            crate::manual_component(wmpcw_model::ComponentId::new("cpu"), wmpcw_model::ComponentKind::Cpu, name, 1)
        };
        let s = |name: &str, title: &str| i32::from(score(&make(name), title, None, Ctx::default()));
        assert_eq!(s("Intel Xeon E3-1230", "Intel Xeon E3-1230 v3, 4C/8T, 3.30GHz, tray"), 0);
        assert_eq!(s("Intel Xeon E3-1230 v2", "Intel Xeon E3-1230 v3, 4C/8T, 3.30GHz, tray"), 0);
        assert!(s("Intel Xeon E3-1230 v2", "Intel Xeon E3-1230 v2, 4C/8T, 3.30GHz, tray") >= 60);
    }

    #[test]
    fn similar_power_supplies_and_coolers_are_told_apart() {
        let accept = i32::from(crate::ACCEPT_SCORE);
        let psu = |n: &str| manual(ComponentKind::PowerSupply, n, Some("850"));
        let m13 =
            "be quiet! Pure Power 13 M 850W, PC-Netzteil | schwarz, 1x 12-Pin High Power, Kabel-Management, 850 Watt";
        let p12 = "be quiet! Pure Power 12 850W, PC-Netzteil | schwarz, 1x 12-Pin High Power, 850 Watt";
        let m12 =
            "be quiet! Pure Power 12 M 850W, PC-Netzteil | schwarz, 1x 12-Pin High Power, Kabel-Management, 850 Watt";
        for name in ["be quiet! Pure Power 12 M 850 W", "be quiet! Pure Power 12 M 850W"] {
            assert!(sc(&psu(name), m13) < accept);
            assert!(sc(&psu(name), p12) < accept);
            assert!(sc(&psu(name), m12) >= accept);
        }
        assert!(sc(&psu("be quiet! Pure Power 12 850W"), m12) < accept);
        assert!(sc(&psu("be quiet! Pure Power 12 850W"), p12) >= accept);
        assert!(
            sc(&psu("Corsair RM850x"), "Corsair RM850x 2024 850W Gold, PC-Netzteil | schwarz, 1x 12+4 Pin") >= accept
        );
        let d15 = manual(ComponentKind::Cooler, "Noctua NH-D15", None);
        assert!(sc(&d15, "Noctua NH-D15") >= accept);
        assert!(sc(&d15, "Noctua NH-D15 G2 LBC") < accept);
        assert!(sc(&manual(ComponentKind::Cooler, "Noctua NH-D15 G2", None), "Noctua NH-D15 G2") >= accept);
    }

    #[test]
    fn typed_watts_are_searched_the_way_shops_write_them() {
        let query = |name: &str| crate::search_plan(&manual(ComponentKind::PowerSupply, name, None))[0].text.clone();
        assert_eq!(query("be quiet! Pure Power 12 M 850 W"), "be quiet! Pure Power 12 M 850W");
        assert_eq!(query("Corsair RM850x 850 Watt"), "Corsair RM850x 850W");
        assert_eq!(query("Noctua NH-D15"), "Noctua NH-D15");
    }
}

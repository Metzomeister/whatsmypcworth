//! `region`, `providers` and `search`: where the user is, which platforms serve there, and a
//! look into one platform's search.

use crate::args::{Parsed, Spec, parse_country};
use crate::common::{
    CliError, CmdResult, Output, block_on, cache_dir, history_text, json_text, log_http_stats, make_pricer,
    no_arguments, source_text, usage,
};
use crate::table::{Column, Table, key_values};
use serde_json::json;
use wmpcw_model::{ComponentId, ComponentKind, ProductCandidate, QueryKind, SearchQuery};

pub const REGION_SPEC: Spec = Spec { values: &[], switches: &["--json"] };
pub const PROVIDERS_SPEC: Spec = Spec { values: &["--country"], switches: &["--json"] };
pub const SEARCH_SPEC: Spec = Spec { values: &["--kind"], switches: &["--json"] };

/// `wmpcw region [--json]`: the country by IP address (Windows setting as fallback).
pub fn region(parsed: &Parsed) -> CmdResult {
    no_arguments(parsed)?;
    let pricer = make_pricer(cache_dir(parsed.cache_dir()))?;
    let region = block_on(wmpcw_geo::detect_region(pricer.http()))?;
    let system = wmpcw_geo::system_country();
    let country = region.country;
    if parsed.switch("--json") {
        return Ok(Output::ok(json_text(&json!({
            "country": country,
            "name": country.name(),
            "currency": country.currency(),
            "source": region.source,
            "system_country": system,
        }))?));
    }
    let pairs = [
        ("Country", format!("{} ({})", country.code(), country.name())),
        ("Currency", country.currency().to_string()),
        ("Source", source_text(region.source).to_string()),
        ("Windows region", system.map_or_else(|| "unknown".to_string(), |c| format!("{} ({})", c.code(), c.name()))),
    ];
    Ok(Output::ok(key_values(&pairs)))
}

/// Where a platform is asked on behalf of a country.
#[derive(Clone, Copy)]
struct Market {
    country: wmpcw_model::Country,
    currency: wmpcw_model::Currency,
    searchable: bool,
}

/// `wmpcw providers [--country XX] [--json]`
pub fn providers(parsed: &Parsed) -> CmdResult {
    no_arguments(parsed)?;
    let country = parsed.country("--country").map_err(CliError::Usage)?;
    let pricer = make_pricer(cache_dir(parsed.cache_dir()))?;
    let json = parsed.switch("--json");
    match country {
        Some(country) => {
            let context = pricer.context(country, None);
            // For a fallback platform the market it is asked in (and its currency) is the
            // reference market, not `country`, which it does not serve.
            let rows: Vec<(&wmpcw_model::ProviderSummary, Option<Market>)> = context
                .providers
                .iter()
                .map(|s| {
                    let market = pricer.registry().by_id(&s.id).and_then(|p| {
                        let asked = pricer.registry().market_for(p.as_ref(), country);
                        p.currency(asked).map(|currency| Market {
                            country: asked,
                            currency,
                            searchable: p.info().searchable,
                        })
                    });
                    (s, market)
                })
                .collect();
            if json {
                let list: Vec<_> = rows
                    .iter()
                    .map(|(s, m)| {
                        json!({
                            "id": s.id, "name": s.name, "homepage": s.homepage, "history": s.history,
                            "fallback": s.fallback,
                            "market": m.map(|m| m.country),
                            "currency": m.map(|m| m.currency),
                            "searchable": m.map(|m| m.searchable),
                        })
                    })
                    .collect();
                return Ok(Output::ok(json_text(&json!({
                    "country": country, "currency": context.currency, "providers": list,
                }))?));
            }
            let mut t = Table::new(vec![
                Column::right("#"),
                Column::left("id"),
                Column::left("name"),
                Column::left("role"),
                Column::left("market"),
                Column::left("search"),
                Column::left("history"),
                Column::left("homepage"),
            ]);
            for (i, (s, m)) in rows.iter().enumerate() {
                t.row([
                    (i + 1).to_string(),
                    s.id.clone(),
                    s.name.clone(),
                    if s.fallback { "fallback (prices converted)".to_string() } else { "local".to_string() },
                    m.map_or_else(String::new, |m| format!("{} {}", m.country, m.currency)),
                    m.map_or("", |m| if m.searchable { "yes" } else { "no (pin by address)" }).to_string(),
                    history_text(s.history),
                    s.homepage.clone(),
                ]);
            }
            let mut out = format!(
                "Price platforms for {} ({}), prices in {}, most preferred first\n\n",
                country.name(),
                country.code(),
                context.currency
            );
            out.push_str(&t.render());
            Ok(Output::ok(out))
        }
        None => {
            let all = pricer.registry().all();
            if json {
                let list: Vec<_> = all
                    .iter()
                    .map(|p| {
                        let i = p.info();
                        let markets: Vec<_> =
                            i.markets.iter().map(|m| json!({"country": m.country, "currency": m.currency})).collect();
                        json!({
                            "id": i.id, "name": i.name, "homepage": i.homepage, "history": i.history,
                            "searchable": i.searchable, "markets": markets,
                        })
                    })
                    .collect();
                return Ok(Output::ok(json_text(&list)?));
            }
            let mut t = Table::new(vec![
                Column::left("id"),
                Column::left("name"),
                Column::left("search"),
                Column::left("history"),
                Column::left("countries"),
            ]);
            for p in all {
                let i = p.info();
                let mut countries: Vec<String> = i.markets.iter().map(|m| m.country.to_string()).collect();
                countries.sort();
                t.row([
                    i.id.to_string(),
                    i.name.to_string(),
                    (if i.searchable { "yes" } else { "no" }).to_string(),
                    history_text(i.history),
                    countries.join(" "),
                ]);
            }
            Ok(Output::ok(t.render()))
        }
    }
}

/// Guesses the part category of a search text (the platforms use it to narrow the search).
///
/// The order matters: mainboard names often carry the memory type or "M.2" (`MSI PRO B760M-A
/// DDR4`), so a chipset word wins over those; drive words (`SSD`, `NVMe`) win over a chipset-like
/// model number (`Kingston A400 SSD`).
pub fn guess_kind(text: &str) -> ComponentKind {
    let t = text.to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |needles: &[&str]| needles.iter().any(|n| t.contains(n));
    let word = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if has(&["ryzen", "threadripper", "xeon", "core i", "core ultra", "athlon", "pentium", "celeron", "epyc"]) {
        ComponentKind::Cpu
    } else if has(&["geforce", "rtx", "gtx", "radeon", "arc a", "arc b", "quadro"]) || words.iter().any(|w| is_rx(w)) {
        ComponentKind::Gpu
    } else if has(&["netzteil", "power supply", "straight power", "focus gx"]) || word(&["psu", "rm750", "rm850"]) {
        ComponentKind::PowerSupply
    } else if has(&["cooler", "kühler", "kuehler", "noctua", "wasserkühlung", "liquid freezer"]) || word(&["aio"]) {
        ComponentKind::Cooler
    } else if has(&["mainboard", "motherboard"]) {
        ComponentKind::Motherboard
    } else if has(&["ssd", "nvme", "hdd", "barracuda", "ironwolf", "festplatte"]) {
        // before the chipset check: `Kingston A400 SSD` is a drive, not an A-series board
        ComponentKind::Storage
    } else if has(&["lga1700", "lga1851", "lga1200"]) || word(&["am4", "am5"]) || words.iter().any(|w| is_chipset(w)) {
        ComponentKind::Motherboard
    } else if has(&["ddr3", "ddr4", "ddr5", "dimm"]) {
        ComponentKind::Memory
    } else if has(&["m.2"]) {
        ComponentKind::Storage
    } else {
        ComponentKind::Other
    }
}

/// `rx`, `rx7800`, `rx580`: AMD graphics as a word of its own.
fn is_rx(word: &str) -> bool {
    word.strip_prefix("rx").is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// A mainboard chipset as a word: `b650`, `b650e`, `z790`, `x870e`, `h610m`, `a620`.
fn is_chipset(word: &str) -> bool {
    let mut chars = word.chars();
    let family = chars.next().is_some_and(|c| matches!(c, 'a' | 'b' | 'h' | 'q' | 'w' | 'x' | 'z'));
    let rest: &str = chars.as_str();
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let suffix = rest.get(digits..).unwrap_or("");
    family && digits == 3 && suffix.len() <= 1 && suffix.chars().all(|c| c.is_ascii_lowercase())
}

fn parse_kind(text: Option<&str>, query: &str) -> Result<ComponentKind, CliError> {
    match text {
        None => Ok(guess_kind(query)),
        Some(key) if key.eq_ignore_ascii_case("auto") => Ok(guess_kind(query)),
        Some(key) => ComponentKind::from_key(&key.to_lowercase()).ok_or_else(|| {
            let known: Vec<&str> = ComponentKind::ALL.iter().map(|k| k.key()).collect();
            usage(format!("'{key}' is not a part kind; use one of: auto, {}", known.join(", ")))
        }),
    }
}

/// `wmpcw search <provider> <country> <text...> [--kind K] [--json]`
pub fn search(parsed: &Parsed) -> CmdResult {
    let [provider_id, country_text, words @ ..] = parsed.positionals.as_slice() else {
        return Err(usage(
            "usage: wmpcw search <provider> <country> <text...>   (for example: search geizhals DE Ryzen 5 5600X)",
        ));
    };
    if words.is_empty() {
        return Err(usage("search needs a text to look for"));
    }
    let country = parse_country(country_text).map_err(CliError::Usage)?;
    let text = words.join(" ");
    let kind = parse_kind(parsed.value("--kind"), &text)?;

    let pricer = make_pricer(cache_dir(parsed.cache_dir()))?;
    let Some(provider) = pricer.registry().by_id(provider_id) else {
        let ids: Vec<&str> = pricer.registry().all().iter().map(|p| p.info().id).collect();
        return Err(usage(format!("unknown platform '{provider_id}'; known: {}", ids.join(", "))));
    };
    if !provider.info().searchable {
        return Err(usage(format!(
            "{} has no product search; price one of its product pages with 'wmpcw price-url <address>'",
            provider.info().name
        )));
    }
    let Some(currency) = provider.currency(country) else {
        let served: Vec<String> = provider.info().markets.iter().map(|m| m.country.to_string()).collect();
        return Err(usage(format!(
            "{} does not serve {country}; it serves: {}",
            provider.info().name,
            served.join(" ")
        )));
    };
    log::info!("searching {} ({country}, {currency}) for {text:?} as {}", provider.info().id, kind.key());
    let query = SearchQuery::new(wmpcw_identify::search_text(&text), QueryKind::Model);
    let found = block_on(provider.search(country, &query, kind))?
        .map_err(|e| CliError::Failed(format!("{}: {e}", provider.info().name)));
    log_http_stats(&pricer);
    let found = found?;

    // The platform returns its own order and no scores; the score shown here is the
    // application's own "is this the product I typed" rating.
    let probe = wmpcw_identify::manual_component(ComponentId::new("search"), kind, &text, 1);
    let scored: Vec<(u8, &ProductCandidate)> =
        found.iter().map(|c| (wmpcw_identify::score(&probe, &c.title, c.mpn.as_deref()), c)).collect();

    if parsed.switch("--json") {
        let list: Vec<_> = scored.iter().map(|(score, c)| json!({"score": score, "candidate": c})).collect();
        return Ok(Output::ok(json_text(&json!({
            "provider": provider.info().id, "country": country, "currency": currency,
            "query": text, "kind": kind.key(), "results": list,
        }))?));
    }
    let style = country.number_style();
    let mut out = format!(
        "{} {} for \"{}\" (category {}): {} result(s)\n\n",
        provider.info().name,
        country.code(),
        text,
        kind.key(),
        found.len()
    );
    if !found.is_empty() {
        let mut t = Table::new(vec![
            Column::right("#"),
            Column::right("score"),
            Column::left("title").max(70),
            Column::right("price"),
            Column::left("part no."),
            Column::left("address"),
        ]);
        for (i, (score, c)) in scored.iter().enumerate() {
            t.row([
                (i + 1).to_string(),
                score.to_string(),
                c.title.clone(),
                c.price_hint.map_or_else(|| "-".to_string(), |m| m.format(style)),
                c.mpn.clone().unwrap_or_default(),
                c.product.url.clone(),
            ]);
        }
        out.push_str(&t.render());
        out.push_str(&format!(
            "\nscore: how well the title matches \"{text}\" (the application accepts {} and up)\n",
            wmpcw_identify::ACCEPT_SCORE
        ));
    }
    Ok(Output::ok(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_guessed_from_typical_names() {
        assert_eq!(guess_kind("Ryzen 5 5600X"), ComponentKind::Cpu);
        assert_eq!(guess_kind("Intel Core i5-14600K"), ComponentKind::Cpu);
        assert_eq!(guess_kind("GeForce RTX 4070 Super"), ComponentKind::Gpu);
        assert_eq!(guess_kind("Radeon RX 9070 XT"), ComponentKind::Gpu);
        assert_eq!(guess_kind("Corsair Vengeance DDR5-6000 32GB"), ComponentKind::Memory);
        assert_eq!(guess_kind("Samsung 970 EVO Plus NVMe 1TB"), ComponentKind::Storage);
        assert_eq!(guess_kind("MSI MAG B650 Tomahawk"), ComponentKind::Motherboard);
        assert_eq!(guess_kind("be quiet! Straight Power 11 750W"), ComponentKind::PowerSupply);
        assert_eq!(guess_kind("something odd"), ComponentKind::Other);
    }

    #[test]
    fn mainboards_with_memory_or_m2_in_the_name_are_mainboards() {
        assert_eq!(guess_kind("MSI PRO B760M-A DDR4"), ComponentKind::Motherboard);
        assert_eq!(guess_kind("Gigabyte Z790 AORUS ELITE AX DDR5"), ComponentKind::Motherboard);
        assert_eq!(guess_kind("ASUS ROG Strix X870E-E Gaming WiFi"), ComponentKind::Motherboard);
        assert_eq!(guess_kind("ASRock A620M-HDV/M.2+"), ComponentKind::Motherboard);
        assert_eq!(guess_kind("ASUS Prime H610M-E D4"), ComponentKind::Motherboard);
        // memory and drives stay what they are
        assert_eq!(guess_kind("Kingston FURY Beast DIMM 32GB, DDR5-6000"), ComponentKind::Memory);
        assert_eq!(guess_kind("WD_BLACK SN850X NVMe SSD 2TB"), ComponentKind::Storage);
        assert_eq!(guess_kind("Crucial T500 SSD 1TB, M.2"), ComponentKind::Storage);
        assert_eq!(guess_kind("Kingston A400 SSD 480GB"), ComponentKind::Storage);
        assert_eq!(guess_kind("Samsung 990 PRO M.2"), ComponentKind::Storage);
        // graphics written without a space, coolers that name a socket
        assert_eq!(guess_kind("Sapphire Pulse RX7800XT"), ComponentKind::Gpu);
        assert_eq!(guess_kind("Noctua NH-D15 chromax.black AM5"), ComponentKind::Cooler);
        assert_eq!(guess_kind("Arctic Liquid Freezer III 360 A-RGB"), ComponentKind::Cooler);
        // "aio" and "psu" only as words of their own
        assert_eq!(guess_kind("Corsair RM850x PSU"), ComponentKind::PowerSupply);
        assert_eq!(guess_kind("Radio module"), ComponentKind::Other);
    }

    #[test]
    fn explicit_kind_overrides_the_guess() {
        assert_eq!(parse_kind(Some("gpu"), "Ryzen").unwrap(), ComponentKind::Gpu);
        assert_eq!(parse_kind(Some("auto"), "Ryzen 5").unwrap(), ComponentKind::Cpu);
        assert_eq!(parse_kind(Some("AUTO"), "Ryzen 5").unwrap(), ComponentKind::Cpu);
        assert_eq!(parse_kind(Some("GPU"), "Ryzen").unwrap(), ComponentKind::Gpu);
        assert_eq!(parse_kind(None, "RTX 4090").unwrap(), ComponentKind::Gpu);
        assert!(matches!(parse_kind(Some("toaster"), "x"), Err(CliError::Usage(m)) if m.contains("psu")));
    }

    #[test]
    fn search_needs_its_arguments() {
        let parsed =
            |list: &[&str]| Parsed { positionals: list.iter().map(|s| s.to_string()).collect(), ..Parsed::default() };
        assert!(matches!(search(&parsed(&[])), Err(CliError::Usage(_))));
        assert!(matches!(search(&parsed(&["geizhals", "DE"])), Err(CliError::Usage(_))));
        assert!(matches!(search(&parsed(&["geizhals", "ZZZZ", "x"])), Err(CliError::Usage(_))));
    }

    #[test]
    fn a_platform_without_search_is_a_usage_error_without_a_request() {
        let cache = std::env::temp_dir().join("wmpcw-cli-test-no-search");
        let parsed = Parsed {
            positionals: ["pcpartpicker", "US", "ryzen"].iter().map(|s| s.to_string()).collect(),
            values: vec![("--cache-dir".into(), cache.display().to_string())],
            ..Parsed::default()
        };
        assert!(matches!(search(&parsed), Err(CliError::Usage(m)) if m.contains("price-url")));
    }
}

//! The made-up gaming PC of the demo backend and how its parts are priced.
//!
//! Prices follow smooth, deterministic curves over time so that a past day, the history chart
//! and today's price agree with each other. Nothing here touches the network.

use std::collections::BTreeMap;
use wmpcw_model::component::attr;
use wmpcw_model::{
    Component, ComponentId, ComponentKind, ComponentPricing, Conversion, Country, Currency, Date, HistoryDepth,
    HistoryPoint, IdentityQuality, MatchedProduct, Money, Offer, Origin, PlatformPrice, PriceHistory, PriceQuote,
    PriceState, PriceStatus, ProductCandidate, ProductRef, ProviderSummary, QuoteBasis, SkipReason,
};

/// Where past prices of a part come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Past {
    /// The platform's own daily history.
    History,
    /// Web-archive copies of the product page.
    Archive,
    /// Nothing recorded.
    NoData,
}

/// How the demo answers for one part.
#[derive(Clone, Debug, PartialEq)]
pub enum Behaviour {
    /// Sold in every market. `eur_cents` is today's cheapest price in Germany.
    Market { eur_cents: i64, released: Date, premium: f64, past: Past, platforms: u8, title: String },
    /// Only listed in the US market: every other market gets a converted price.
    UsOnly { usd_cents: i64, released: Date, premium: f64, title: String },
    /// Matched, but no shop has offered it since `last_offer`.
    Discontinued { eur_cents: i64, released: Date, last_offer: Date, title: String },
    /// No platform lists it.
    NoMatch,
    /// Every platform failed.
    Failed(String),
    /// Not priced on purpose.
    Skip,
}

/// A part of the demo PC with its pricing behaviour.
#[derive(Clone, Debug)]
pub struct Part {
    pub component: Component,
    pub behaviour: Behaviour,
    /// Behaviour before the user pinned a product (restored by `Unpin`).
    pub automatic: Option<Behaviour>,
    /// The skip reason before the user excluded the part.
    pub skip_before_exclude: Option<SkipReason>,
}

impl Part {
    fn new(component: Component, behaviour: Behaviour) -> Part {
        Part { component, behaviour, automatic: None, skip_before_exclude: None }
    }

    pub fn is_pinned(&self) -> bool {
        self.automatic.is_some()
    }
}

fn date(y: i16, m: i8, d: i8) -> Date {
    jiff::civil::date(y, m, d)
}

#[allow(clippy::too_many_arguments)]
fn component(
    id: &str,
    kind: ComponentKind,
    vendor: &str,
    name: &str,
    part_number: Option<&str>,
    summary: &str,
    attrs: &[(&str, &str)],
    identity: IdentityQuality,
    raw: &[(&str, &str)],
) -> Component {
    Component {
        id: ComponentId::new(id),
        kind,
        vendor: Some(vendor.to_string()),
        name: name.to_string(),
        part_number: part_number.map(str::to_string),
        quantity: 1,
        summary: summary.to_string(),
        attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
        origin: Origin::Detected,
        identity,
        skip: None,
        raw: raw.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    }
}

/// The detected parts of the demo gaming PC.
pub fn detected_parts() -> Vec<Part> {
    use ComponentKind as K;
    use IdentityQuality as Q;
    let mut igpu = component(
        "gpu-1",
        K::Gpu,
        "AMD",
        "AMD Radeon Graphics (integrated)",
        None,
        "Built into the Ryzen 7 9800X3D",
        &[(attr::CHIP, "Radeon Graphics")],
        Q::Generic,
        &[("Adapter (DXGI)", "AMD Radeon(TM) Graphics"), ("PCI id", "1002:13C0 rev C5"), ("Shared memory", "16 GB")],
    );
    igpu.skip = Some(SkipReason::IntegratedGraphics);
    vec![
        Part::new(
            component(
                "cpu-0",
                K::Cpu,
                "AMD",
                "AMD Ryzen 7 9800X3D",
                Some("100-100001084WOF"),
                "8 cores · 16 threads · AM5",
                &[(attr::CORES, "8"), (attr::THREADS, "16"), (attr::SOCKET, "AM5")],
                Q::Exact,
                &[
                    ("CPUID brand string", "AMD Ryzen 7 9800X3D 8-Core Processor"),
                    ("Family / model / stepping", "1Ah / 44h / 0"),
                    ("Socket (SMBIOS)", "AM5"),
                    ("Max. speed (SMBIOS)", "5200 MHz"),
                ],
            ),
            Behaviour::Market {
                eur_cents: 44900,
                released: date(2024, 11, 7),
                premium: 0.14,
                past: Past::History,
                platforms: 2,
                title: "AMD Ryzen 7 9800X3D, 8C/16T, 4.70-5.20GHz, boxed without cooler".into(),
            },
        ),
        Part::new(
            component(
                "gpu-0",
                K::Gpu,
                "ASUS",
                "ASUS Prime Radeon RX 9070 XT OC",
                Some("90YV0L70-M0NA00"),
                "16 GB GDDR6 · PCIe 5.0 x16",
                &[(attr::CHIP, "Radeon RX 9070 XT"), (attr::CAPACITY_BYTES, "17179869184")],
                Q::Model,
                &[
                    ("Adapter (DXGI)", "AMD Radeon RX 9070 XT"),
                    ("PCI id", "1002:7550 rev C0"),
                    ("Subsystem", "1043:05C3 (ASUS)"),
                    ("Dedicated video memory", "16 304 MB"),
                    ("Driver", "32.0.21025.1024"),
                ],
            ),
            Behaviour::Market {
                eur_cents: 66900,
                released: date(2025, 3, 6),
                premium: 0.18,
                past: Past::History,
                platforms: 2,
                title: "ASUS Prime Radeon RX 9070 XT OC, 16GB GDDR6, HDMI, 3x DP".into(),
            },
        ),
        Part::new(igpu, Behaviour::Skip),
        Part::new(
            component(
                "board",
                K::Motherboard,
                "MSI",
                "MSI MAG X870 TOMAHAWK WIFI",
                Some("7E51-001R"),
                "AM5 · X870 · ATX",
                &[(attr::SOCKET, "AM5"), (attr::CHIPSET, "X870")],
                Q::Model,
                &[
                    ("Baseboard manufacturer (SMBIOS)", "Micro-Star International Co., Ltd."),
                    ("Baseboard product (SMBIOS)", "MAG X870 TOMAHAWK WIFI (MS-7E51)"),
                    ("BIOS", "2.A50 (2026-09-12)"),
                ],
            ),
            Behaviour::UsOnly {
                usd_cents: 27999,
                released: date(2024, 10, 1),
                premium: 0.10,
                title: "MSI MAG X870 TOMAHAWK WIFI AM5 ATX Motherboard".into(),
            },
        ),
        Part::new(
            component(
                "ram-0",
                K::Memory,
                "G.Skill",
                "G.Skill Trident Z5 Neo RGB 32 GB (2 × 16 GB) DDR5-6000",
                Some("F5-6000J3038F16GX2-TZ5NR"),
                "2 modules · DDR5-6000 · CL30",
                &[
                    (attr::CAPACITY_BYTES, "34359738368"),
                    (attr::MODULE_COUNT, "2"),
                    (attr::MEMORY_TYPE, "DDR5"),
                    (attr::SPEED_MTS, "6000"),
                ],
                Q::Exact,
                &[
                    ("Module 1 (SPD)", "F5-6000J3038F16G · 16 GB · DDR5 · 6000 MT/s (EXPO)"),
                    ("Module 2 (SPD)", "F5-6000J3038F16G · 16 GB · DDR5 · 6000 MT/s (EXPO)"),
                    ("Slots", "DIMMA2, DIMMB2"),
                ],
            ),
            Behaviour::Market {
                eur_cents: 21990,
                released: date(2022, 11, 15),
                premium: -0.35,
                past: Past::Archive,
                platforms: 1,
                title: "G.Skill Trident Z5 Neo RGB DIMM Kit 32GB, DDR5-6000, CL30-38-38-96".into(),
            },
        ),
        Part::new(
            component(
                "disk-0",
                K::Storage,
                "Samsung",
                "Samsung 990 PRO 2 TB",
                Some("MZ-V9P2T0BW"),
                "NVMe · PCIe 4.0 · M.2 2280 · 2 TB",
                &[(attr::CAPACITY_BYTES, "2000398934016"), (attr::INTERFACE, "NVMe"), (attr::MEDIA, "SSD")],
                Q::Exact,
                &[("Model (storage query)", "Samsung SSD 990 PRO 2TB"), ("Firmware", "4B2QJXD7"), ("Bus", "NVMe")],
            ),
            Behaviour::Market {
                eur_cents: 16490,
                released: date(2022, 10, 17),
                premium: 0.35,
                past: Past::History,
                platforms: 2,
                title: "Samsung SSD 990 PRO 2TB, M.2 (MZ-V9P2T0BW)".into(),
            },
        ),
        Part::new(
            component(
                "disk-1",
                K::Storage,
                "WD",
                "WD Blue 4 TB (WD40EZAZ)",
                Some("WD40EZAZ"),
                "SATA · HDD · 4 TB",
                &[(attr::CAPACITY_BYTES, "4000787030016"), (attr::INTERFACE, "SATA"), (attr::MEDIA, "HDD")],
                Q::Exact,
                &[("Model (storage query)", "WDC WD40EZAZ-00SF3B0"), ("Firmware", "80.00A80"), ("Bus", "SATA")],
            ),
            Behaviour::Discontinued {
                eur_cents: 7990,
                released: date(2019, 3, 1),
                last_offer: date(2026, 7, 31),
                title: "Western Digital WD Blue 4TB, SATA 6Gb/s (WD40EZAZ)".into(),
            },
        ),
        Part::new(
            component(
                "network-0",
                K::NetworkCard,
                "TP-Link",
                "TP-Link Archer TX55E",
                None,
                "Wi-Fi 6 · Bluetooth 5.2 · PCIe x1",
                &[],
                Q::Model,
                &[("PCI id", "8086:2725 (Intel Wi-Fi 6E AX210)"), ("Subsystem", "7259:0124 (TP-Link)")],
            ),
            Behaviour::NoMatch,
        ),
        Part::new(
            component(
                "expansion-0",
                K::ExpansionCard,
                "Elgato",
                "Elgato 4K60 Pro MK.2",
                Some("10GAG9901"),
                "Capture card · PCIe x4",
                &[],
                Q::Exact,
                &[("PCI id", "12AB:0380"), ("Subsystem", "1CFA:000E (Corsair / Elgato)")],
            ),
            Behaviour::Failed(
                "geizhals.de: HTTP 503 Service Unavailable; alternate.de: no answer within 20 s".to_string(),
            ),
        ),
    ]
}

/// The parts the demo user added by hand (the scan cannot see them).
pub fn manual_parts() -> Vec<Part> {
    vec![
        manual_part(1, ComponentKind::PowerSupply, "be quiet! Pure Power 12 M 850W", 1),
        manual_part(2, ComponentKind::Cooler, "Arctic Liquid Freezer III 360 A-RGB", 1),
        manual_part(3, ComponentKind::Fan, "Arctic P14 PWM PST", 3),
    ]
}

/// A part typed in by the user. Known demo models get their own curve; other text is priced
/// with a typical price for the kind, or not matched when the text is too short to search for.
pub fn manual_part(n: u32, kind: ComponentKind, text: &str, quantity: u32) -> Part {
    let text = text.trim();
    let vendor = text.split_whitespace().next().unwrap_or("").to_string();
    let component = Component {
        id: ComponentId::new(format!("manual-{n}")),
        kind,
        vendor: (!vendor.is_empty()).then_some(vendor),
        name: text.to_string(),
        part_number: None,
        quantity: quantity.max(1),
        summary: String::new(),
        attrs: BTreeMap::new(),
        origin: Origin::Manual,
        identity: IdentityQuality::Model,
        skip: None,
        raw: vec![("Entered by you".to_string(), text.to_string())],
    };
    let lower = text.to_lowercase();
    let behaviour = if text.chars().filter(|c| c.is_alphanumeric()).count() < 3 {
        Behaviour::NoMatch
    } else if lower.contains("pure power 12 m 850") {
        Behaviour::Market {
            eur_cents: 10990,
            released: date(2023, 2, 1),
            premium: 0.15,
            past: Past::History,
            platforms: 2,
            title: "be quiet! Pure Power 12 M 850W ATX 3.0 (BN344)".into(),
        }
    } else if lower.contains("liquid freezer iii 360") {
        Behaviour::Market {
            eur_cents: 9490,
            released: date(2024, 4, 15),
            premium: 0.10,
            past: Past::History,
            platforms: 2,
            title: "Arctic Liquid Freezer III 360 A-RGB, black".into(),
        }
    } else if lower.contains("p14 pwm pst") {
        Behaviour::Market {
            eur_cents: 1249,
            released: date(2019, 6, 1),
            premium: 0.20,
            past: Past::NoData,
            platforms: 1,
            title: "Arctic P14 PWM PST, 140mm".into(),
        }
    } else {
        Behaviour::Market {
            eur_cents: typical_eur_cents(kind),
            released: date(2023, 1, 10),
            premium: 0.12,
            past: Past::History,
            platforms: 1,
            title: text.to_string(),
        }
    };
    Part::new(component, behaviour)
}

fn typical_eur_cents(kind: ComponentKind) -> i64 {
    match kind {
        ComponentKind::Cpu => 24900,
        ComponentKind::Gpu => 44900,
        ComponentKind::Motherboard => 17900,
        ComponentKind::Memory => 11900,
        ComponentKind::Storage => 8990,
        ComponentKind::PowerSupply => 9990,
        ComponentKind::Cooler => 4990,
        ComponentKind::Fan => 1490,
        ComponentKind::OpticalDrive => 2490,
        _ => 5990,
    }
}

// ------------------------------------------------------------------------------------------
// Markets

/// One country's price platforms as the demo knows them.
#[derive(Clone, Debug)]
pub struct Market {
    pub country: Country,
    pub currency: Currency,
    /// Own platforms first, reference markets (fallback) after.
    pub providers: Vec<ProviderSummary>,
    /// `false` when the country has no platform of its own and German prices are converted.
    pub native: bool,
    merchants: [&'static str; 5],
    /// Local price level relative to Germany.
    markup: f64,
    title_suffix: &'static str,
}

fn provider(id: &str, name: &str, homepage: &str, history: HistoryDepth, fallback: bool) -> ProviderSummary {
    ProviderSummary { id: id.to_string(), name: name.to_string(), homepage: homepage.to_string(), history, fallback }
}

fn geizhals_de(fallback: bool) -> ProviderSummary {
    provider("geizhals", "Geizhals", "https://geizhals.de", HistoryDepth::Full, fallback)
}

fn pangoly(fallback: bool) -> ProviderSummary {
    provider("pangoly", "Pangoly", "https://pangoly.com", HistoryDepth::Days(365), fallback)
}

/// The demo's market for a country.
pub fn market(country: Country) -> Market {
    let code = country.code().to_string();
    let currency = country.currency();
    let de_merchants = ["Mindfactory", "Alternate", "Caseking", "Cyberport", "Proshop"];
    let (providers, native, merchants, markup, title_suffix) = match code.as_str() {
        "DE" => (
            vec![
                geizhals_de(false),
                provider("alternate", "Alternate", "https://www.alternate.de", HistoryDepth::None, false),
                pangoly(true),
            ],
            true,
            de_merchants,
            1.0,
            "",
        ),
        "AT" => (
            vec![
                provider("geizhals", "Geizhals", "https://geizhals.at", HistoryDepth::Full, false),
                provider("alternate", "Alternate", "https://www.alternate.at", HistoryDepth::None, false),
                pangoly(true),
            ],
            true,
            ["Cyberport.at", "e-tec", "DiTech", "Alza.at", "Proshop.at"],
            1.025,
            "",
        ),
        "GB" => (
            vec![provider("pricespy", "PriceSpy", "https://pricespy.co.uk", HistoryDepth::Full, false), pangoly(true)],
            true,
            ["Scan", "Overclockers UK", "Ebuyer", "CCL", "Box.co.uk"],
            0.98,
            "",
        ),
        "SE" => (
            vec![provider("pricespy", "Prisjakt", "https://www.prisjakt.nu", HistoryDepth::Full, false), pangoly(true)],
            true,
            ["Inet", "Komplett", "Webhallen", "Proshop", "Elgiganten"],
            1.06,
            "",
        ),
        "US" => (vec![pangoly(false)], true, ["Newegg", "Amazon", "B&H Photo", "Micro Center", "Best Buy"], 0.93, ""),
        "JP" => (
            vec![provider("kakaku", "価格.com", "https://kakaku.com", HistoryDepth::Days(730), false), pangoly(true)],
            true,
            ["ドスパラ", "ツクモ", "パソコン工房", "Amazon.co.jp", "ビックカメラ"],
            1.04,
            " 国内正規品",
        ),
        _ => (vec![geizhals_de(true), pangoly(true)], false, de_merchants, 1.0, ""),
    };
    Market { country, currency, providers, native, merchants, markup, title_suffix }
}

/// Fixed demo exchange rates: units of `currency` per euro.
pub fn eur_rate(currency: Currency) -> f64 {
    match currency.code() {
        "EUR" => 1.0,
        "USD" => 1.08,
        "GBP" => 0.85,
        "CHF" => 0.94,
        "CAD" => 1.50,
        "AUD" => 1.65,
        "NZD" => 1.80,
        "CNY" => 7.80,
        "JPY" => 162.0,
        "KRW" => 1500.0,
        "TWD" => 34.5,
        "HKD" => 8.40,
        "SGD" => 1.45,
        "INR" => 92.0,
        "BRL" => 6.20,
        "MXN" => 19.5,
        "PLN" => 4.30,
        "CZK" => 25.2,
        "HUF" => 405.0,
        "RON" => 4.97,
        "BGN" => 1.956,
        "SEK" => 11.4,
        "NOK" => 11.6,
        "DKK" => 7.46,
        "TRY" => 37.0,
        "UAH" => 45.0,
        "RUB" => 100.0,
        "ZAR" => 19.8,
        "AED" => 3.97,
        "SAR" => 4.05,
        "ILS" => 4.00,
        "THB" => 37.0,
        "MYR" => 4.80,
        "IDR" => 17_500.0,
        "PHP" => 61.0,
        "VND" => 27_000.0,
        _ => 1.08,
    }
}

/// Cents of `currency` for a price, rounded the way shops price (whole units for currencies
/// without decimals, otherwise to ten cents).
fn money(amount_major: f64, currency: Currency) -> Money {
    let cents = (amount_major * 100.0).round();
    let cents = if currency.display_decimals() == 0 { (cents / 100.0).round() * 100.0 } else { cents };
    Money::from_major(cents / 100.0, currency)
}

/// A search page on the platform; opening it in the browser shows real results for the title.
fn search_url(provider: &ProviderSummary, title: &str) -> String {
    let query = url_query(title);
    match provider.id.as_str() {
        "geizhals" => format!("{}/?fs={query}", provider.homepage),
        "alternate" => format!("{}/listing.xhtml?q={query}", provider.homepage),
        "pricespy" => format!("{}/search?search={query}", provider.homepage),
        "kakaku" => format!("{}/search_results/{query}/", provider.homepage),
        _ => format!("{}/search?q={query}", provider.homepage),
    }
}

fn url_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Small deterministic number from a text, for stable variations.
pub fn seed(text: &str) -> u32 {
    // FNV-1a, 32 bit.
    let mut h: u32 = 0x811c_9dc5;
    for b in text.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn days(a: Date, b: Date) -> f64 {
    f64::from((b - a).get_days())
}

/// Price level (1.0 = today) of a part on `day`: a launch premium that fades, plus slow waves.
fn level(released: Date, premium: f64, today: Date, day: Date, seed: u32) -> f64 {
    let phase = f64::from(seed % 628) / 100.0;
    let curve = |d: Date| {
        let age = days(released, d).max(0.0);
        let launch = 1.0 + premium * (-age / 240.0).exp();
        let epoch = days(date(2000, 1, 1), d);
        let waves = 1.0 + 0.025 * (epoch / 17.0 + phase).sin() + 0.012 * (epoch / 5.3 + 2.0 * phase).sin();
        launch * waves
    };
    curve(day) / curve(today)
}

/// Everything needed to price parts in one run.
pub struct Run<'a> {
    pub market: &'a Market,
    pub today: Date,
    /// `None` = today.
    pub date: Option<Date>,
}

impl Run<'_> {
    fn day(&self) -> Date {
        self.date.unwrap_or(self.today)
    }
}

/// The result of pricing one part.
pub fn price(part: &Part, run: &Run<'_>) -> ComponentPricing {
    let id = part.component.id.as_str();
    let s = seed(id);
    let day = run.day();
    let image = Some(picture_url(part.component.kind, s % 4));
    match &part.behaviour {
        Behaviour::Skip => done(None, PriceStatus::Skipped(part.component.skip.unwrap_or(SkipReason::Onboard))),
        Behaviour::NoMatch => done(None, PriceStatus::NoMatch),
        Behaviour::Failed(message) => done(None, PriceStatus::Failed { message: message.clone() }),
        Behaviour::Market { eur_cents, released, premium, past, platforms, title } => {
            let level = level(*released, *premium, run.today, day, s);
            let eur = *eur_cents as f64 / 100.0 * level;
            let (provider, source) = primary(run.market);
            let title = format!("{title}{}", run.market.title_suffix);
            let product = product_ref(&provider, id, &title);
            let matched = matched(&product, &title, image.clone(), part);
            if day < *released {
                let first = *eur_cents as f64 / 100.0 * self::level(*released, *premium, run.today, *released, s);
                let first_price = local_price(run.market, first, source).0;
                return done(
                    Some(matched),
                    PriceStatus::NotYetAvailable { first_listed: Some(*released), first_price: Some(first_price) },
                );
            }
            let past_kind = if run.date.is_none() { None } else { Some(*past) };
            match past_kind {
                Some(Past::NoData) => done(
                    Some(matched),
                    PriceStatus::NoData {
                        reason: format!("{} recorded no price within 30 days of that day", provider.name),
                    },
                ),
                _ => {
                    let quote = quote(run, part, &provider, source, product, title, image, eur, past_kind, *platforms);
                    done(Some(matched), PriceStatus::Priced(quote))
                }
            }
        }
        Behaviour::UsOnly { usd_cents, released, premium, title } => {
            let level = level(*released, *premium, run.today, day, s);
            let usd = *usd_cents as f64 / 100.0 * level;
            let us = pangoly(run.market.country != Country::US);
            let product = product_ref(&us, id, title);
            let matched = matched(&product, title, image.clone(), part);
            if day < *released {
                return done(
                    Some(matched),
                    PriceStatus::NotYetAvailable { first_listed: Some(*released), first_price: None },
                );
            }
            if run.date.is_some() && days(day, run.today) > 365.0 {
                return done(
                    Some(matched),
                    PriceStatus::NoData { reason: "Pangoly keeps prices for 365 days; that day is older".to_string() },
                );
            }
            let past_kind = run.date.map(|_| Past::History);
            let eur = usd / eur_rate(Currency::USD);
            let quote = us_quote(run, &us, product, title.clone(), image, eur, past_kind);
            done(Some(matched), PriceStatus::Priced(quote))
        }
        Behaviour::Discontinued { eur_cents, released, last_offer, title } => {
            let (provider, source) = primary(run.market);
            let product = product_ref(&provider, id, title);
            let matched = matched(&product, title, image.clone(), part);
            if day < *released {
                return done(
                    Some(matched),
                    PriceStatus::NotYetAvailable { first_listed: Some(*released), first_price: None },
                );
            }
            if day > *last_offer {
                let reason =
                    format!("{} lists the product, but no shop has offered it since {last_offer}", provider.name);
                return done(Some(matched), PriceStatus::NoData { reason });
            }
            let eur = *eur_cents as f64 / 100.0 * level(*released, 0.2, *last_offer, day, s);
            let quote = quote(run, part, &provider, source, product, title.clone(), image, eur, Some(Past::History), 1);
            done(Some(matched), PriceStatus::Priced(quote))
        }
    }
}

fn done(matched: Option<MatchedProduct>, status: PriceStatus) -> ComponentPricing {
    ComponentPricing { matched, state: PriceState::Done(status) }
}

/// The URL of a generated demo picture.
pub fn picture_url(kind: ComponentKind, variant: u32) -> String {
    format!("demo://picture/{}/{variant}", kind.key())
}

/// The platform that prices a market and the country its prices come from.
fn primary(market: &Market) -> (ProviderSummary, Option<Country>) {
    match market.providers.first() {
        Some(p) if market.native => (p.clone(), None),
        _ => (geizhals_de(true), Some(Country::DE)),
    }
}

fn product_ref(provider: &ProviderSummary, id: &str, title: &str) -> ProductRef {
    ProductRef { provider: provider.id.clone(), id: format!("demo-{id}"), url: search_url(provider, title) }
}

fn matched(product: &ProductRef, title: &str, image_url: Option<String>, part: &Part) -> MatchedProduct {
    let score = match part.component.identity {
        IdentityQuality::Exact => 98,
        IdentityQuality::Model => 91,
        IdentityQuality::Generic => 74,
        IdentityQuality::Unknown => 40,
    };
    MatchedProduct { product: product.clone(), title: title.to_string(), image_url, score, pinned: part.is_pinned() }
}

/// Converts a German euro price to the market: `(local price, conversion if any)`.
fn local_price(market: &Market, eur: f64, source: Option<Country>) -> (Money, Option<(Money, f64)>) {
    let rate = eur_rate(market.currency);
    match source {
        None => (money(eur * rate * market.markup, market.currency), None),
        Some(_) => {
            let original = money(eur, Currency::EUR);
            (money(original.major() * rate, market.currency), Some((original, rate)))
        }
    }
}

const OFFER_STEPS: [f64; 5] = [1.0, 1.012, 1.027, 1.041, 1.068];

fn offers(market: &Market, lowest: Money, title: &str, provider: &ProviderSummary) -> Vec<Offer> {
    OFFER_STEPS
        .iter()
        .zip(market.merchants)
        .enumerate()
        .map(|(i, (step, merchant))| Offer {
            merchant: merchant.to_string(),
            price: money(lowest.major() * step, lowest.currency),
            url: Some(search_url(provider, title)),
            in_stock: Some(i != 3),
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn quote(
    run: &Run<'_>,
    part: &Part,
    provider: &ProviderSummary,
    source: Option<Country>,
    product: ProductRef,
    title: String,
    image: Option<String>,
    eur: f64,
    past: Option<Past>,
    platform_count: u8,
) -> PriceQuote {
    let day = run.day();
    let (lowest, conv) = local_price(run.market, eur, source);
    let conversion = conv.map(|(original, rate)| Conversion {
        source_country: Country::DE,
        original_lowest: original,
        rate,
        rate_date: day,
    });
    let s = seed(part.component.id.as_str());
    let (basis, offers, average, offer_count) = match past {
        None => {
            let offers = offers(run.market, lowest, &title, provider);
            let average = Money::mean(offers.iter().map(|o| o.price));
            (QuoteBasis::LiveOffers, offers, average, Some(5 + s % 19))
        }
        Some(Past::Archive) => {
            let captured = day.checked_sub(jiff::Span::new().days(i64::from(s % 9) + 1)).unwrap_or(day);
            let url = format!(
                "https://web.archive.org/web/{:04}{:02}{:02}120000/{}",
                captured.year(),
                captured.month(),
                captured.day(),
                product.url
            );
            let offers = offers(run.market, lowest, &title, provider);
            let average = Money::mean(offers.iter().map(|o| o.price));
            (QuoteBasis::ArchiveSnapshot { captured, url }, offers, average, Some(4 + s % 11))
        }
        Some(_) => (QuoteBasis::PriceHistory, Vec::new(), None, None),
    };
    let mut platforms =
        vec![PlatformPrice { product: product.clone(), lowest, average, offer_count, basis: basis.clone(), date: day }];
    // A second platform of the same market, only for live prices (it has no history).
    if platform_count >= 2
        && past.is_none()
        && run.market.native
        && let Some(second) = run.market.providers.iter().filter(|p| !p.fallback).nth(1)
    {
        let second_lowest = money(lowest.major() * 1.016, lowest.currency);
        let second_avg = average.map(|a| money(a.major() * 1.009, a.currency));
        platforms.push(PlatformPrice {
            product: product_ref(second, part.component.id.as_str(), &title),
            lowest: second_lowest,
            average: second_avg,
            offer_count: Some(3 + s % 5),
            basis: QuoteBasis::LiveOffers,
            date: day,
        });
    }
    let combined_average = if platforms.iter().all(|p| p.average.is_some()) {
        Money::mean(platforms.iter().filter_map(|p| p.average))
    } else {
        average
    };
    let combined_count = platforms.iter().filter_map(|p| p.offer_count).reduce(|a, b| a + b);
    PriceQuote {
        product,
        title: Some(title),
        image_url: image,
        date: day,
        lowest,
        average: combined_average,
        offer_count: combined_count,
        offers,
        basis,
        conversion,
        platforms,
    }
}

fn us_quote(
    run: &Run<'_>,
    us: &ProviderSummary,
    product: ProductRef,
    title: String,
    image: Option<String>,
    eur: f64,
    past: Option<Past>,
) -> PriceQuote {
    let day = run.day();
    let us_market = market(Country::US);
    let usd = money(eur * eur_rate(Currency::USD) * us_market.markup, Currency::USD);
    let (lowest, conversion) = if run.market.country == Country::US {
        (usd, None)
    } else {
        let rate = eur_rate(run.market.currency) / eur_rate(Currency::USD);
        let converted = money(usd.major() * rate, run.market.currency);
        (converted, Some(Conversion { source_country: Country::US, original_lowest: usd, rate, rate_date: day }))
    };
    let (basis, offers, average) = match past {
        None => {
            let local = offers(&us_market, usd, &title, us);
            let factor = lowest.major() / usd.major().max(0.01);
            let offers: Vec<Offer> = if conversion.is_some() {
                local
                    .into_iter()
                    .map(|o| Offer { price: money(o.price.major() * factor, lowest.currency), ..o })
                    .collect()
            } else {
                local
            };
            let average = Money::mean(offers.iter().map(|o| o.price));
            (QuoteBasis::LiveOffers, offers, average)
        }
        Some(_) => (QuoteBasis::PriceHistory, Vec::new(), None),
    };
    let platforms = vec![PlatformPrice {
        product: product.clone(),
        lowest,
        average,
        offer_count: Some(5),
        basis: basis.clone(),
        date: day,
    }];
    PriceQuote {
        product,
        title: Some(title),
        image_url: image,
        date: day,
        lowest,
        average,
        offer_count: Some(5),
        offers,
        basis,
        conversion,
        platforms,
    }
}

/// A made-up price for every day of a product's life.
type PriceCurve = Box<dyn Fn(Date) -> Money>;

/// The price history of the product matched to a part, in the run's currency.
pub fn history(part: &Part, market: &Market, today: Date) -> Result<PriceHistory, String> {
    let s = seed(part.component.id.as_str());
    let (released, end, step, product, series): (Date, Date, i64, ProductRef, PriceCurve) = match &part.behaviour {
        Behaviour::Market { eur_cents, released, premium, past, title, .. } => {
            if *past == Past::NoData {
                return Err("the platform keeps no price history for this product".to_string());
            }
            let (provider, source) = primary(market);
            let (eur_cents, released, premium) = (*eur_cents, *released, *premium);
            let m = market.clone();
            let step = if *past == Past::Archive { 23 } else { 3 };
            (
                released,
                today,
                step,
                product_ref(&provider, part.component.id.as_str(), title),
                Box::new(move |d| {
                    let eur = eur_cents as f64 / 100.0 * level(released, premium, today, d, s);
                    local_price(&m, eur, source).0
                }),
            )
        }
        Behaviour::UsOnly { usd_cents, released, premium, title } => {
            let us = pangoly(market.country != Country::US);
            let rate = eur_rate(market.currency) / eur_rate(Currency::USD);
            let (usd_cents, released, premium, currency) = (*usd_cents, *released, *premium, market.currency);
            let start = today.checked_sub(jiff::Span::new().days(365)).unwrap_or(today).max(released);
            (
                start,
                today,
                3,
                product_ref(&us, part.component.id.as_str(), title),
                Box::new(move |d| {
                    let usd = usd_cents as f64 / 100.0 * level(released, premium, today, d, s);
                    money(usd * rate, currency)
                }),
            )
        }
        Behaviour::Discontinued { eur_cents, released, last_offer, title } => {
            let (provider, source) = primary(market);
            let m = market.clone();
            let (eur_cents, released, last_offer) = (*eur_cents, *released, *last_offer);
            (
                released,
                last_offer,
                4,
                product_ref(&provider, part.component.id.as_str(), title),
                Box::new(move |d| {
                    let eur = eur_cents as f64 / 100.0 * level(released, 0.2, last_offer, d, s);
                    local_price(&m, eur, source).0
                }),
            )
        }
        Behaviour::NoMatch => return Err("no product was matched".to_string()),
        Behaviour::Failed(message) => return Err(message.clone()),
        Behaviour::Skip => return Err("this part is not priced".to_string()),
    };
    let start = released.max(today.checked_sub(jiff::Span::new().days(3 * 365)).unwrap_or(released));
    let mut points = Vec::new();
    let mut day = start;
    while day <= end {
        points.push(HistoryPoint { date: day, lowest: series(day) });
        match day.checked_add(jiff::Span::new().days(step)) {
            Ok(next) => day = next,
            Err(_) => break,
        }
    }
    Ok(PriceHistory { product, currency: market.currency, points, first_listed: Some(released) })
}

/// Search results for the product chooser: plausible variants around the typed text.
pub fn search(part: &Part, market: &Market, query: &str) -> Vec<ProductCandidate> {
    let query = query.trim();
    if query.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return Vec::new();
    }
    const VARIANTS: [(&str, f64, u8); 6] = [
        ("", 1.0, 97),
        (" – retail box", 1.04, 86),
        (" – tray / bulk", 0.93, 72),
        (" – B-stock", 0.84, 61),
        (" – bundle", 1.21, 44),
        (" – refurbished", 0.77, 30),
    ];
    let base_eur = match &part.behaviour {
        Behaviour::Market { eur_cents, .. } | Behaviour::Discontinued { eur_cents, .. } => *eur_cents,
        Behaviour::UsOnly { usd_cents, .. } => (*usd_cents as f64 / eur_rate(Currency::USD)) as i64,
        _ => typical_eur_cents(part.component.kind),
    };
    let (provider, source) = primary(market);
    let s = seed(query);
    VARIANTS
        .iter()
        .enumerate()
        .map(|(i, (suffix, factor, score))| {
            let title = format!("{query}{suffix}");
            let eur = base_eur as f64 / 100.0 * factor;
            let price = local_price(market, eur, source).0;
            ProductCandidate {
                product: ProductRef {
                    provider: provider.id.clone(),
                    id: format!("demo-search-{:08x}-{i}", s),
                    url: search_url(&provider, &title),
                },
                title,
                image_url: Some(picture_url(part.component.kind, (s + i as u32) % 4)),
                price_hint: (i != 4).then_some(price),
                mpn: Some(format!("{}-{:04}", part.component.kind.key().to_uppercase(), (s >> 8) % 10_000 + i as u32)),
                gtin: None,
                score: *score,
            }
        })
        .collect()
}

/// Price platforms whose product pages the demo accepts as a pasted address.
const KNOWN_HOSTS: &[&str] = &[
    "geizhals.de",
    "geizhals.at",
    "geizhals.eu",
    "alternate.de",
    "alternate.at",
    "pricespy.co.uk",
    "prisjakt.nu",
    "pangoly.com",
    "pcpartpicker.com",
    "kakaku.com",
    "zbozi.cz",
    "akakce.com",
    "enuri.com",
    "canadacomputers.com",
    "zol.com.cn",
    "staticice.com.au",
    "biggo.com.tw",
    "pchome.com.tw",
];

/// The product behind a pasted address, if it belongs to a known platform.
pub fn candidate_from_url(part: &Part, market: &Market, url: &str) -> Option<ProductCandidate> {
    let trimmed = url.trim();
    let rest = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let host = host.trim_start_matches("www.");
    if !KNOWN_HOSTS.contains(&host) {
        return None;
    }
    let path = path.split(['?', '#']).next().unwrap_or("");
    let slug = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    let slug = slug.split('.').next().unwrap_or(slug);
    let words: Vec<String> = slug
        .split(['-', '_', '+'])
        // Drop empty pieces and Geizhals-style product ids such as `a3412345`.
        .filter(|w| {
            let id_like = w.len() > 1 && w.starts_with('a') && w.chars().skip(1).all(|c| c.is_ascii_digit());
            !w.is_empty() && !id_like
        })
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        })
        .collect();
    let title = if words.is_empty() { format!("{} ({host})", part.component.name) } else { words.join(" ") };
    let mut candidates = search(part, market, &part.component.name);
    let first = candidates.drain(..).next()?;
    Some(ProductCandidate {
        product: ProductRef {
            provider: host.split('.').next().unwrap_or(host).to_string(),
            id: format!("url-{:08x}", seed(trimmed)),
            url: trimmed.to_string(),
        },
        title,
        score: 100,
        ..first
    })
}

/// The behaviour of a part once the user pinned `candidate`.
pub fn pinned_behaviour(part: &Part, market: &Market, candidate: &ProductCandidate) -> Behaviour {
    let released = match &part.behaviour {
        Behaviour::Market { released, .. }
        | Behaviour::UsOnly { released, .. }
        | Behaviour::Discontinued { released, .. } => *released,
        _ => date(2023, 1, 10),
    };
    let eur_cents = match candidate.price_hint {
        Some(p) if p.currency == market.currency => {
            let divisor = eur_rate(market.currency) * if market.native { market.markup } else { 1.0 };
            (p.cents as f64 / divisor).round() as i64
        }
        _ => typical_eur_cents(part.component.kind),
    };
    Behaviour::Market {
        eur_cents,
        released,
        premium: 0.12,
        past: Past::History,
        platforms: 1,
        title: candidate.title.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: &str) -> Part {
        detected_parts().into_iter().chain(manual_parts()).find(|p| p.component.id.as_str() == id).unwrap()
    }

    fn status(p: &ComponentPricing) -> &PriceStatus {
        match &p.state {
            PriceState::Done(s) => s,
            other => panic!("not done: {other:?}"),
        }
    }

    const TODAY: Date = jiff::civil::date(2026, 12, 19);

    #[test]
    fn today_in_germany_covers_the_live_states() {
        let m = market(Country::DE);
        let run = Run { market: &m, today: TODAY, date: None };
        let cpu = price(&part("cpu-0"), &run);
        let PriceStatus::Priced(q) = status(&cpu) else { panic!("cpu not priced") };
        assert_eq!(q.lowest, Money::new(44900, Currency::EUR));
        assert_eq!(q.platforms.len(), 2);
        assert_eq!(q.offers.len(), 5);
        assert_eq!(q.basis, QuoteBasis::LiveOffers);
        assert!(q.average.unwrap().cents > q.lowest.cents);
        assert!(q.conversion.is_none());

        let board = price(&part("board"), &run);
        let PriceStatus::Priced(q) = status(&board) else { panic!("board not priced") };
        let conv = q.conversion.as_ref().expect("converted from the US");
        assert_eq!(conv.source_country, Country::US);
        assert_eq!(conv.original_lowest.currency, Currency::USD);
        assert_eq!(q.lowest.currency, Currency::EUR);

        assert!(matches!(status(&price(&part("disk-1"), &run)), PriceStatus::NoData { .. }));
        assert_eq!(status(&price(&part("network-0"), &run)), &PriceStatus::NoMatch);
        assert!(matches!(status(&price(&part("expansion-0"), &run)), PriceStatus::Failed { .. }));
        assert_eq!(status(&price(&part("gpu-1"), &run)), &PriceStatus::Skipped(SkipReason::IntegratedGraphics));
    }

    #[test]
    fn a_past_day_covers_history_archive_and_not_yet_available() {
        let m = market(Country::DE);
        let run = Run { market: &m, today: TODAY, date: Some(date(2024, 6, 30)) };
        assert!(matches!(status(&price(&part("cpu-0"), &run)), PriceStatus::NotYetAvailable { .. }));
        let ram = price(&part("ram-0"), &run);
        let PriceStatus::Priced(q) = status(&ram) else { panic!("ram not priced") };
        assert!(matches!(q.basis, QuoteBasis::ArchiveSnapshot { captured, .. } if captured < date(2024, 6, 30)));
        let ssd = price(&part("disk-0"), &run);
        let PriceStatus::Priced(q) = status(&ssd) else { panic!("ssd not priced") };
        assert_eq!(q.basis, QuoteBasis::PriceHistory);
        assert!(q.offers.is_empty());
        assert_eq!(q.date, date(2024, 6, 30));
        let hdd = price(&part("disk-1"), &run);
        assert!(matches!(status(&hdd), PriceStatus::Priced(_)), "the HDD was still sold then");
        assert!(matches!(status(&price(&part("manual-3"), &run)), PriceStatus::NoData { .. }));
    }

    #[test]
    fn other_countries_convert_or_use_their_own_platforms() {
        let fr = market(Country::parse("FR").unwrap());
        assert!(!fr.native);
        let run = Run { market: &fr, today: TODAY, date: None };
        let PriceStatus::Priced(q) = status(&price(&part("cpu-0"), &run)).clone() else { panic!() };
        assert_eq!(q.conversion.as_ref().map(|c| c.source_country), Some(Country::DE));

        let jp = market(Country::JP);
        let run = Run { market: &jp, today: TODAY, date: None };
        let PriceStatus::Priced(q) = status(&price(&part("cpu-0"), &run)).clone() else { panic!() };
        assert_eq!(q.lowest.currency, Currency::JPY);
        assert_eq!(q.lowest.cents % 100, 0, "yen prices are whole units");
        assert!(q.conversion.is_none());
    }

    #[test]
    fn history_matches_todays_price_and_is_sorted() {
        let m = market(Country::DE);
        let h = history(&part("cpu-0"), &m, TODAY).unwrap();
        assert!(h.points.windows(2).all(|w| w[0].date < w[1].date));
        assert_eq!(h.points.first().map(|p| p.date), Some(date(2024, 11, 7)));
        assert!(history(&part("network-0"), &m, TODAY).is_err());
        assert!(history(&part("manual-3"), &m, TODAY).is_err());
    }

    #[test]
    fn search_and_pasted_addresses() {
        let m = market(Country::DE);
        let p = part("gpu-0");
        let hits = search(&p, &m, "RX 9070 XT");
        assert_eq!(hits.len(), 6);
        assert!(hits.iter().all(|c| c.image_url.is_some()));
        assert!(hits.windows(2).all(|w| w[0].score > w[1].score));
        assert!(search(&p, &m, " ").is_empty());

        let c =
            candidate_from_url(&p, &m, "https://geizhals.de/asus-prime-radeon-rx-9070-xt-oc-a3412345.html").unwrap();
        assert_eq!(c.title, "Asus Prime Radeon Rx 9070 Xt Oc");
        assert!(candidate_from_url(&p, &m, "https://example.com/x").is_none());
        assert!(candidate_from_url(&p, &m, "not a url").is_none());
    }

    #[test]
    fn manual_text_too_short_is_not_matched() {
        assert_eq!(manual_part(9, ComponentKind::Fan, " x ", 2).behaviour, Behaviour::NoMatch);
        assert_eq!(manual_part(9, ComponentKind::Fan, "Noctua NF-A12x25", 0).component.quantity, 1);
    }
}

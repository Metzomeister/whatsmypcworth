//! User-interface languages, the translation table and language-specific date formatting.

use wmpcw_model::{ComponentKind, Country, Date, SkipReason};

/// A language the user interface is available in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    De,
}

impl Lang {
    /// Parses `en` / `de` (case-insensitive).
    pub fn parse(text: &str) -> Option<Lang> {
        match text.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Lang::En),
            "de" | "german" | "deutsch" => Some(Lang::De),
            _ => None,
        }
    }

    /// The language of the Windows user interface (German if it is German, English otherwise).
    pub fn from_system() -> Lang {
        system_ui_language()
    }
}

#[cfg(windows)]
fn system_ui_language() -> Lang {
    // SAFETY: GetUserDefaultUILanguage has no parameters, no preconditions and only reads the
    // current user's language setting.
    let lang_id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    // PRIMARYLANGID: the low 10 bits; LANG_GERMAN = 0x07.
    if lang_id & 0x3ff == 0x07 { Lang::De } else { Lang::En }
}

#[cfg(not(windows))]
fn system_ui_language() -> Lang {
    let var = std::env::var("LC_ALL").or_else(|_| std::env::var("LANG")).unwrap_or_default();
    if var.to_ascii_lowercase().starts_with("de") { Lang::De } else { Lang::En }
}

macro_rules! texts {
    ($($key:ident => $en:expr, $de:expr;)*) => {
        /// Every text of the user interface. Placeholders are written `{name}` and filled by [`fill`].
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum T { $($key,)* }

        impl T {
            /// All keys, for completeness tests.
            #[cfg(test)]
            pub const ALL: &'static [T] = &[$(T::$key,)*];

            /// The text in the given language.
            pub fn get(self, lang: Lang) -> &'static str {
                match lang {
                    Lang::En => match self { $(T::$key => $en,)* },
                    Lang::De => match self { $(T::$key => $de,)* },
                }
            }
        }
    };
}

texts! {
    AppTitle => "What's My PC Worth?", "Was ist mein PC wert?";
    Demo => "Demo", "Demo";
    DemoTooltip => "Demo mode: every part, price and picture is made up. Nothing is downloaded.",
        "Demo-Modus: Alle Teile, Preise und Bilder sind erfunden. Es wird nichts heruntergeladen.";
    // ---- header
    Today => "Today", "Heute";
    PastDay => "Past day", "Früherer Tag";
    QuickChoices => "Quick choices", "Schnellauswahl";
    OneMonthAgo => "1 month ago", "Vor 1 Monat";
    SixMonthsAgo => "6 months ago", "Vor 6 Monaten";
    OneYearAgo => "1 year ago", "Vor 1 Jahr";
    TwoYearsAgo => "2 years ago", "Vor 2 Jahren";
    ThreeYearsAgo => "3 years ago", "Vor 3 Jahren";
    DateTooltip => "Price the PC as of another day", "Den PC zum Preis eines anderen Tages bewerten";
    RefreshTooltip => "Ask the price platforms again (F5)", "Preisportale erneut abfragen (F5)";
    CountryTooltip => "Country whose price platforms are used", "Land, dessen Preisportale genutzt werden";
    CountrySearchHint => "Search country", "Land suchen";
    DetectCountry => "Detect from my internet connection", "Aus meiner Internetverbindung ermitteln";
    DetectingRegion => "Finding your country…", "Ermittle dein Land…";
    SourceIp => "Detected from your internet address", "Aus deiner Internetadresse ermittelt";
    SourceLocale => "Taken from the Windows region setting", "Aus der Windows-Regionseinstellung übernommen";
    SourceManual => "Chosen by you", "Von dir gewählt";
    SourceDefault => "Default (country could not be found)", "Standard (Land nicht ermittelbar)";
    Menu => "More", "Mehr";
    Language => "Language", "Sprache";
    Theme => "Appearance", "Darstellung";
    ThemeSystem => "System", "System";
    ThemeDark => "Dark", "Dunkel";
    ThemeLight => "Light", "Hell";
    ScanAgain => "Scan hardware again", "Hardware neu erkennen";
    ClearCache => "Delete downloaded data", "Heruntergeladene Daten löschen";
    Updating => "Updating prices…", "Aktualisiere Preise…";
    // ---- summary
    WorthToday => "Your PC is worth today", "Dein PC ist heute wert";
    WorthOn => "Your PC was worth on {date}", "Dein PC war am {date} wert";
    Cheapest => "cheapest", "günstigster Preis";
    Typical => "typical", "üblich";
    TypicalIncompleteHint => "Some parts have no typical price; their cheapest price is used.",
        "Für einige Teile gibt es keinen üblichen Preis; ihr günstigster Preis zählt.";
    PartsPriced => "{n} of {m} parts priced", "{n} von {m} Teilen bewertet";
    PricesFrom => "Prices from", "Preise von";
    ReferenceMarkets => "for missing parts: {platforms} (converted)", "für fehlende Teile: {platforms} (umgerechnet)";
    StillPricing => "still pricing…", "wird noch bewertet…";
    MoreThanToday => "{amount} more than today", "{amount} mehr als heute";
    LessThanToday => "{amount} less than today", "{amount} weniger als heute";
    SameAsToday => "same as today", "gleich wie heute";
    ComparedOne => "1 part compared", "1 Teil verglichen";
    ComparedMany => "{n} parts compared", "{n} Teile verglichen";
    ComparedHint => "Only parts with a price on both days are compared; the totals themselves cover different parts.",
        "Verglichen werden nur Teile mit einem Preis an beiden Tagen; die Summen selbst umfassen unterschiedliche Teile.";
    HintConverted => "Some prices converted from {currencies}", "Einige Preise umgerechnet aus {currencies}";
    HintNotYetOne => "1 part was not on sale yet", "1 Teil war noch nicht erhältlich";
    HintNotYetMany => "{n} parts were not on sale yet", "{n} Teile waren noch nicht erhältlich";
    HintArchiveOne => "1 price from a web-archive copy", "1 Preis aus einer Web-Archiv-Kopie";
    HintArchiveMany => "{n} prices from web-archive copies", "{n} Preise aus Web-Archiv-Kopien";
    HintMissingOne => "1 part without a price", "1 Teil ohne Preis";
    HintMissingMany => "{n} parts without a price", "{n} Teile ohne Preis";
    HintTypicalIncomplete => "Typical price incomplete", "Üblicher Preis unvollständig";
    NoPricesYet => "No prices yet", "Noch keine Preise";
    NoPricesForDay => "No price was found for this day", "Für diesen Tag wurde kein Preis gefunden";
    // ---- list
    Parts => "Parts", "Bauteile";
    ScannedIn => "detected in {ms} ms", "erkannt in {ms} ms";
    Scanning => "Detecting your hardware…", "Erkenne deine Hardware…";
    ScanningHint => "This takes a moment. Prices appear as soon as they arrive.",
        "Das dauert einen Moment. Preise erscheinen, sobald sie da sind.";
    NoParts => "No parts found", "Keine Bauteile gefunden";
    NoPartsHint => "The scan found nothing it could price. Add parts by hand below or scan again.",
        "Die Erkennung hat nichts Bewertbares gefunden. Füge Teile unten von Hand hinzu oder erkenne neu.";
    WaitingForStart => "Starting…", "Starte…";
    AddedByYou => "added by you", "von dir hinzugefügt";
    YourChoice => "your choice", "deine Wahl";
    Excluded => "left out", "nicht gezählt";
    ChooseProduct => "Choose product", "Produkt wählen";
    Details => "Details", "Details";
    Retry => "Try again", "Erneut versuchen";
    IncludeAgain => "Count again", "Wieder zählen";
    LeaveOut => "Leave out of the total", "Nicht in der Summe zählen";
    Remove => "Remove", "Entfernen";
    Quantity => "Quantity", "Anzahl";
    AutoMatch => "Match automatically again", "Wieder automatisch zuordnen";
    MoreActions => "More actions", "Weitere Aktionen";
    OpenProductPage => "Open the product page in the browser", "Produktseite im Browser öffnen";
    // ---- statuses
    StIdle => "Waiting", "Wartet";
    StSearching => "Searching the price platforms…", "Suche auf den Preisportalen…";
    StFetching => "Loading prices…", "Lade Preise…";
    StShopsOn => "{n} shops · {platforms}", "{n} Shops · {platforms}";
    StShopOn => "1 shop · {platforms}", "1 Shop · {platforms}";
    StOn => "on {platforms}", "auf {platforms}";
    StHistory => "Price history of {platform} · {date}", "Preisverlauf von {platform} · {date}";
    StArchive => "Web-archive copy of {date} · {platform}", "Web-Archiv-Kopie vom {date} · {platform}";
    StConverted => "converted from {currency} ({country})", "umgerechnet aus {currency} ({country})";
    StOtherCountry => "price from another country ({country})", "Preis aus einem anderen Land ({country})";
    StNotYet => "Not on sale yet on that day", "An dem Tag noch nicht erhältlich";
    StFirstListed => "first listed {date}", "erstmals gelistet am {date}";
    StNoData => "No price known for that day", "Für den Tag ist kein Preis bekannt";
    StNoDataToday => "No price known right now", "Derzeit ist kein Preis bekannt";
    StNoMatch => "Not found on the platforms of {country}", "Auf den Portalen für {country} nicht gefunden";
    StNoMatchHint => "Choose the product yourself to price it.", "Wähle das Produkt selbst, um es zu bewerten.";
    StFailed => "Prices could not be loaded", "Preise konnten nicht geladen werden";
    SkipIntegrated => "Built into the processor – not sold separately", "Im Prozessor eingebaut – nicht einzeln erhältlich";
    SkipOnboard => "Part of the mainboard – not sold separately", "Teil des Mainboards – nicht einzeln erhältlich";
    SkipOem => "Only sold inside complete PCs", "Nur in Komplett-PCs verbaut";
    SkipUnidentified => "Not enough information to find it", "Zu wenig Angaben, um es zu finden";
    SkipExcluded => "Left out of the total by you", "Von dir aus der Summe genommen";
    // ---- add a part
    AddPartTitle => "Add a part the scan cannot see", "Teil hinzufügen, das die Erkennung nicht sieht";
    AddPartHint => "Power supplies, air coolers and case fans do not report themselves to the PC.",
        "Netzteile, Luftkühler und Gehäuselüfter melden sich nicht beim PC.";
    AddPartNameHint => "Brand and model, e.g. {example}", "Marke und Modell, z. B. {example}";
    Add => "Add", "Hinzufügen";
    Cancel => "Cancel", "Abbrechen";
    PsuHintTitle => "Your power supply is missing", "Dein Netzteil fehlt";
    PsuHintText => "Power supplies cannot be read by software – almost none report their model to the PC. Add yours so the total is complete.",
        "Netzteile lassen sich per Software nicht auslesen – fast keines meldet sein Modell an den PC. Füge deins hinzu, damit die Summe vollständig ist.";
    AddPsu => "Add power supply", "Netzteil hinzufügen";
    // ---- chooser
    ChooserTitle => "Choose the product", "Produkt wählen";
    ChooserFor => "for {name}", "für {name}";
    Search => "Search", "Suchen";
    SearchHint => "Product name or part number", "Produktname oder Teilenummer";
    Searching => "Searching…", "Suche…";
    SearchEnterName => "Enter a name and press Search.", "Gib einen Namen ein und klicke auf Suchen.";
    NoResults => "Nothing found. Try fewer or other words.", "Nichts gefunden. Versuche weniger oder andere Wörter.";
    SearchFailed => "The search failed", "Die Suche ist fehlgeschlagen";
    UseThis => "Use this", "Übernehmen";
    Current => "current", "aktuell";
    Match => "{n} % match", "{n} % Treffer";
    PasteAddress => "Or paste the address of a product page", "Oder füge die Adresse einer Produktseite ein";
    PasteHint => "https://…", "https://…";
    UseAddress => "Use address", "Adresse verwenden";
    Close => "Close", "Schließen";
    // ---- details
    DetailsPrice => "Price", "Preis";
    DetailsOffers => "Cheapest offers", "Günstigste Angebote";
    DetailsPlatforms => "Price platforms", "Preisportale";
    DetailsHistory => "Price history", "Preisverlauf";
    DetailsRaw => "Detected by the scan", "Von der Erkennung gelesen";
    DetailsFacts => "Part", "Bauteil";
    NoOffers => "No individual offers for this price.", "Für diesen Preis gibt es keine einzelnen Angebote.";
    HistoryLoading => "Loading the price history…", "Lade den Preisverlauf…";
    HistoryFailed => "No price history: {reason}", "Kein Preisverlauf: {reason}";
    HistoryEmpty => "The platform has no recorded prices for this product.", "Das Portal hat keine Preise für dieses Produkt gespeichert.";
    HistoryFirstListed => "First listed {date}", "Erstmals gelistet am {date}";
    ColMerchant => "Shop", "Shop";
    ColStock => "Availability", "Verfügbarkeit";
    ColPrice => "Price", "Preis";
    ColPlatform => "Platform", "Portal";
    ColOffers => "Offers", "Angebote";
    ColBasis => "Based on", "Grundlage";
    InStock => "in stock", "lieferbar";
    NotInStock => "not in stock", "nicht lieferbar";
    Unknown => "unknown", "unbekannt";
    BasisLive => "current offers", "aktuelle Angebote";
    BasisHistory => "price history", "Preisverlauf";
    BasisArchive => "web archive", "Web-Archiv";
    ConversionNote => "Taken from the {country} market: {original}, converted at {rate} ({date}). An estimate.",
        "Vom Markt in {country} übernommen: {original}, umgerechnet mit {rate} ({date}). Eine Schätzung.";
    OtherCountryNote => "Price from another country ({country}). An estimate.",
        "Preis aus einem anderen Land ({country}). Eine Schätzung.";
    ArchiveNote => "Copy captured {date}", "Kopie vom {date}";
    OpenArchive => "Open the archived copy", "Archivierte Kopie öffnen";
    FactKind => "Kind", "Art";
    FactPartNumber => "Part number", "Teilenummer";
    FactIdentity => "Identified by", "Erkannt über";
    FactOrigin => "Source", "Herkunft";
    FactMatch => "Match quality", "Treffergüte";
    IdExact => "part number", "Teilenummer";
    IdModel => "brand and model", "Marke und Modell";
    IdGeneric => "product class only", "nur Produktklasse";
    IdUnknown => "not identified", "nicht erkannt";
    OriginDetected => "detected", "erkannt";
    OriginManual => "added by you", "von dir hinzugefügt";
    CopyTooltip => "Copy the detected strings to the clipboard", "Gelesene Angaben in die Zwischenablage kopieren";
    FailedDetail => "Error", "Fehler";
    // ---- notices
    NoticePinUrlUnknown => "This address does not belong to a supported price platform.",
        "Diese Adresse gehört zu keinem unterstützten Preisportal.";
    NoticeCacheCleared => "Downloaded data was deleted.", "Heruntergeladene Daten wurden gelöscht.";
    NoticeBlocked => "A price platform refused requests and is paused for a while.",
        "Ein Preisportal hat Anfragen abgelehnt und wird eine Weile pausiert.";
    NoticeManualEmpty => "Type the name of the part to add it.", "Gib den Namen des Teils ein, um es hinzuzufügen.";
    NoticeSaveFailed => "Cannot save your changes", "Deine Änderungen konnten nicht gespeichert werden";
    NoticeCacheFailed => "Cannot clear the cache", "Der Zwischenspeicher konnte nicht geleert werden";
    Dismiss => "Dismiss", "Ausblenden";
    // ---- component kinds
    KindCpu => "Processor", "Prozessor";
    KindGpu => "Graphics card", "Grafikkarte";
    KindBoard => "Mainboard", "Mainboard";
    KindMemory => "Memory", "Arbeitsspeicher";
    KindStorage => "Drive", "Laufwerk";
    KindPsu => "Power supply", "Netzteil";
    KindCooler => "CPU cooler", "CPU-Kühler";
    KindOptical => "Optical drive", "Optisches Laufwerk";
    KindNetwork => "Network card", "Netzwerkkarte";
    KindSound => "Sound card", "Soundkarte";
    KindExpansion => "Expansion card", "Erweiterungskarte";
    KindFan => "Case fans", "Gehäuselüfter";
    KindOther => "Other part", "Sonstiges Teil";
}

/// Replaces `{name}` placeholders in `template` with the given values.
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                match args.iter().find(|(k, _)| *k == name) {
                    Some((_, v)) => out.push_str(v),
                    None => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Name of a component kind.
pub fn kind_name(kind: ComponentKind) -> T {
    match kind {
        ComponentKind::Cpu => T::KindCpu,
        ComponentKind::Gpu => T::KindGpu,
        ComponentKind::Motherboard => T::KindBoard,
        ComponentKind::Memory => T::KindMemory,
        ComponentKind::Storage => T::KindStorage,
        ComponentKind::PowerSupply => T::KindPsu,
        ComponentKind::Cooler => T::KindCooler,
        ComponentKind::OpticalDrive => T::KindOptical,
        ComponentKind::NetworkCard => T::KindNetwork,
        ComponentKind::SoundCard => T::KindSound,
        ComponentKind::ExpansionCard => T::KindExpansion,
        ComponentKind::Fan => T::KindFan,
        ComponentKind::Other => T::KindOther,
    }
}

/// Explanation why a component is not priced.
pub fn skip_text(reason: SkipReason) -> T {
    match reason {
        SkipReason::IntegratedGraphics => T::SkipIntegrated,
        SkipReason::Onboard => T::SkipOnboard,
        SkipReason::OemOnly => T::SkipOem,
        SkipReason::Unidentified => T::SkipUnidentified,
        SkipReason::ExcludedByUser => T::SkipExcluded,
    }
}

/// German country names (the model only knows the English ones).
const COUNTRY_DE: &[(&str, &str)] = &[
    ("AE", "Vereinigte Arabische Emirate"),
    ("AR", "Argentinien"),
    ("AT", "Österreich"),
    ("AU", "Australien"),
    ("BE", "Belgien"),
    ("BG", "Bulgarien"),
    ("BR", "Brasilien"),
    ("CA", "Kanada"),
    ("CH", "Schweiz"),
    ("CL", "Chile"),
    ("CN", "China"),
    ("CZ", "Tschechien"),
    ("DE", "Deutschland"),
    ("DK", "Dänemark"),
    ("EE", "Estland"),
    ("ES", "Spanien"),
    ("FI", "Finnland"),
    ("FR", "Frankreich"),
    ("GB", "Vereinigtes Königreich"),
    ("GR", "Griechenland"),
    ("HK", "Hongkong"),
    ("HR", "Kroatien"),
    ("HU", "Ungarn"),
    ("ID", "Indonesien"),
    ("IE", "Irland"),
    ("IL", "Israel"),
    ("IN", "Indien"),
    ("IT", "Italien"),
    ("JP", "Japan"),
    ("KR", "Südkorea"),
    ("LT", "Litauen"),
    ("LU", "Luxemburg"),
    ("LV", "Lettland"),
    ("MX", "Mexiko"),
    ("MY", "Malaysia"),
    ("NL", "Niederlande"),
    ("NO", "Norwegen"),
    ("NZ", "Neuseeland"),
    ("PH", "Philippinen"),
    ("PL", "Polen"),
    ("PT", "Portugal"),
    ("RO", "Rumänien"),
    ("RU", "Russland"),
    ("SA", "Saudi-Arabien"),
    ("SE", "Schweden"),
    ("SG", "Singapur"),
    ("SI", "Slowenien"),
    ("SK", "Slowakei"),
    ("TH", "Thailand"),
    ("TR", "Türkei"),
    ("TW", "Taiwan"),
    ("UA", "Ukraine"),
    ("US", "Vereinigte Staaten"),
    ("VN", "Vietnam"),
    ("ZA", "Südafrika"),
];

/// The name of a country in the interface language.
pub fn country_name(lang: Lang, country: &Country) -> &str {
    if lang == Lang::De {
        let code = country.code();
        if let Some((_, name)) = COUNTRY_DE.iter().find(|(c, _)| *c == code) {
            return name;
        }
    }
    country.name()
}

const MONTHS_EN: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const MONTHS_DE: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

fn month_name(lang: Lang, date: Date) -> &'static str {
    let idx = usize::try_from(date.month() - 1).unwrap_or(0).min(11);
    match lang {
        Lang::En => MONTHS_EN[idx],
        Lang::De => MONTHS_DE[idx],
    }
}

/// A compact date: `19.12.2026` (German) or `19 Dec 2026` (English).
pub fn date_short(lang: Lang, date: Date) -> String {
    match lang {
        Lang::De => format!("{:02}.{:02}.{}", date.day(), date.month(), date.year()),
        Lang::En => {
            let month = month_name(lang, date);
            format!("{} {} {}", date.day(), month.get(..3).unwrap_or(month), date.year())
        }
    }
}

/// A written-out date: `19. Dezember 2026` (German) or `19 December 2026` (English).
pub fn date_long(lang: Lang, date: Date) -> String {
    match lang {
        Lang::De => format!("{}. {} {}", date.day(), month_name(lang, date), date.year()),
        Lang::En => format!("{} {} {}", date.day(), month_name(lang, date), date.year()),
    }
}

/// Month and year for chart axes: `Mar 2025` / `Mär 2025`.
pub fn month_year(lang: Lang, date: Date) -> String {
    let short: String = month_name(lang, date).chars().take(3).collect();
    format!("{short} {}", date.year())
}

/// `strftime`-style format for the date picker button.
pub fn picker_format(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "%d.%m.%Y",
        Lang::En => "%-d %b %Y",
    }
}

/// Joins a list the way the language does: `a, b and c` / `a, b und c`.
pub fn join_list(lang: Lang, items: &[&str]) -> String {
    let and = match lang {
        Lang::En => " and ",
        Lang::De => " und ",
    };
    match items {
        [] => String::new(),
        [one] => (*one).to_string(),
        [init @ .., last] => format!("{}{and}{last}", init.join(", ")),
    }
}

/// Fixed phrases of the identification (English) and their German texts.
const SUMMARY_DE: &[(&str, &str)] = &[
    ("Entered by hand", "Von Hand eingegeben"),
    ("Only the board code is known", "Nur der Platinencode ist bekannt"),
    ("The firmware does not name the mainboard model", "Die Firmware nennt das Mainboard-Modell nicht"),
    (
        "Mainboard of a pre-built system, not sold separately",
        "Mainboard eines Komplettsystems, nicht einzeln erhältlich",
    ),
    ("Recognised by its USB id", "Über die USB-Kennung erkannt"),
    (
        "Only the product family is known; pick the exact model to price it",
        "Nur die Produktfamilie ist bekannt; wähle das genaue Modell, um einen Preis zu finden",
    ),
    ("Integrated graphics, part of the processor", "Integrierte Grafik, Teil des Prozessors"),
    ("Graphics model not recognised", "Grafikmodell nicht erkannt"),
    ("laptop graphics, not sold separately", "Notebook-Grafik, nicht einzeln erhältlich"),
    ("driver reports only the model family", "Treiber meldet nur die Modellfamilie"),
    ("no graphics driver installed", "kein Grafiktreiber installiert"),
    ("soldered laptop processor, not sold separately", "aufgelöteter Notebook-Prozessor, nicht einzeln erhältlich"),
    ("soldered memory, not sold separately", "aufgelöteter Arbeitsspeicher, nicht einzeln erhältlich"),
    ("brand and part number unknown", "Marke und Teilenummer unbekannt"),
    ("Network card", "Netzwerkkarte"),
    ("Sound card", "Soundkarte"),
    ("Add-in card", "Steckkarte"),
    ("Add-in device", "Zusatzgerät"),
    ("exact retail product unknown", "genaues Handelsprodukt unbekannt"),
    ("Optical drive", "Optisches Laufwerk"),
    ("drive", "Laufwerk"),
    ("drive model not recognised", "Laufwerksmodell nicht erkannt"),
    ("the RAID driver hides the exact model", "der RAID-Treiber verbirgt das genaue Modell"),
    ("Samsung OEM drive", "OEM-Laufwerk von Samsung"),
    ("Kioxia OEM client drive, no retail part number", "OEM-Laufwerk von Kioxia, ohne Teilenummer für den Handel"),
];

/// Translates one part of a summary; `None` when it is not known (it is then shown as it is).
fn summary_part_de(part: &str) -> Option<String> {
    if let Some((_, de)) = SUMMARY_DE.iter().find(|(en, _)| *en == part) {
        return Some((*de).to_string());
    }
    let count =
        |suffix: &str| part.strip_suffix(suffix).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if let Some(n) = count(" cores") {
        return Some(format!("{n} Kerne"));
    }
    if let Some(n) = count(" threads") {
        return Some(format!("{n} Threads"));
    }
    if let Some(n) = count(" kits") {
        return Some(format!("{n} Kits"));
    }
    if let Some(cs) = part.strip_prefix("Chipset ") {
        return Some(format!("Chipsatz {cs}"));
    }
    if let Some(bus) = part.strip_suffix(" drive").filter(|b| matches!(*b, "NVMe" | "SATA" | "SAS" | "USB")) {
        return Some(format!("{bus}-Laufwerk"));
    }
    if let Some(brand) = part.strip_suffix(" OEM drive, no retail part number") {
        return Some(format!("OEM-Laufwerk von {brand}, ohne Teilenummer für den Handel"));
    }
    if let Some(retail) = part.strip_prefix("Samsung OEM drive, retail equivalent ") {
        // e.g. `970 EVO class (PM981)`
        return Some(format!("OEM-Laufwerk von Samsung, vergleichbar mit {}", retail.replacen(" class", "", 1)));
    }
    if let Some(model) = part.strip_prefix("WD OEM drive (").and_then(|r| r.strip_suffix("), not sold at retail")) {
        return Some(format!("OEM-Laufwerk von WD ({model}), nicht im Handel erhältlich"));
    }
    if let Some(p) = part.strip_suffix(" OEM card, not sold separately") {
        return Some(format!("{p}-OEM-Karte, nicht einzeln erhältlich"));
    }
    if let Some(x) = part.strip_prefix("Mainboard of the ").and_then(|r| r.strip_suffix(", not sold separately")) {
        return Some(format!("Mainboard des Systems {x}, nicht einzeln erhältlich"));
    }
    None
}

/// The one-line summary of a part (the identification writes it in English) in the UI language.
/// Parts are separated by ` · `; unknown parts, model names and numbers stay as they are.
pub fn summary_text(lang: Lang, summary: &str) -> String {
    match lang {
        Lang::En => summary.to_string(),
        Lang::De => summary
            .split(" · ")
            .map(|part| summary_part_de(part).unwrap_or_else(|| part.to_string()))
            .collect::<Vec<_>>()
            .join(" · "),
    }
}

/// The label of a detected raw value in the UI language.
pub fn raw_label(lang: Lang, key: &str) -> String {
    match (lang, key) {
        (Lang::De, "Entered text") => "Eingegebener Text".to_string(),
        _ => key.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(text: &str) -> Vec<&str> {
        let mut names: Vec<&str> =
            text.split('{').skip(1).filter_map(|part| part.split_once('}').map(|(name, _)| name)).collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn every_text_exists_in_both_languages_with_the_same_placeholders() {
        for key in T::ALL {
            let en = key.get(Lang::En);
            let de = key.get(Lang::De);
            assert!(!en.trim().is_empty(), "{key:?} has no English text");
            assert!(!de.trim().is_empty(), "{key:?} has no German text");
            assert_eq!(placeholders(en), placeholders(de), "{key:?} placeholders differ");
        }
    }

    #[test]
    fn fill_replaces_known_and_keeps_unknown_placeholders() {
        assert_eq!(fill("{n} of {m} parts", &[("n", "3"), ("m", "9")]), "3 of 9 parts");
        assert_eq!(fill("a {x} b", &[]), "a {x} b");
        assert_eq!(fill("open { brace", &[]), "open { brace");
        assert_eq!(fill("Größe {n} €", &[("n", "5")]), "Größe 5 €");
    }

    #[test]
    fn summaries_are_translated_part_by_part() {
        assert_eq!(summary_text(Lang::De, "Entered by hand"), "Von Hand eingegeben");
        assert_eq!(summary_text(Lang::De, "6 cores · 12 threads · AM5"), "6 Kerne · 12 Threads · AM5");
        assert_eq!(summary_text(Lang::En, "6 cores · 12 threads"), "6 cores · 12 threads");
        assert_eq!(summary_text(Lang::De, "2 x 16 GB · DDR5"), "2 x 16 GB · DDR5");
        assert_eq!(raw_label(Lang::De, "Entered text"), "Eingegebener Text");
        for (en, de) in [
            ("Optical drive", "Optisches Laufwerk"),
            ("1 TB · NVMe drive · drive model not recognised", "1 TB · NVMe-Laufwerk · Laufwerksmodell nicht erkannt"),
            ("SK hynix OEM drive, no retail part number", "OEM-Laufwerk von SK hynix, ohne Teilenummer für den Handel"),
            (
                "Samsung OEM drive, retail equivalent 970 EVO class (PM981)",
                "OEM-Laufwerk von Samsung, vergleichbar mit 970 EVO (PM981)",
            ),
            (
                "WD OEM drive (PC SN730), not sold at retail",
                "OEM-Laufwerk von WD (PC SN730), nicht im Handel erhältlich",
            ),
        ] {
            assert_eq!(summary_text(Lang::De, en), de);
        }
    }

    #[test]
    fn dates_per_language() {
        let d = jiff::civil::date(2024, 3, 7);
        assert_eq!(date_short(Lang::De, d), "07.03.2024");
        assert_eq!(date_short(Lang::En, d), "7 Mar 2024");
        assert_eq!(date_long(Lang::De, d), "7. März 2024");
        assert_eq!(date_long(Lang::En, d), "7 March 2024");
        assert_eq!(month_year(Lang::De, d), "Mär 2024");
        assert_eq!(month_year(Lang::En, d), "Mar 2024");
    }

    #[test]
    fn country_names_per_language() {
        assert_eq!(country_name(Lang::De, &Country::AT), "Österreich");
        assert_eq!(country_name(Lang::En, &Country::AT), "Austria");
        // Every country of the model has a German name.
        for c in Country::all() {
            assert!(COUNTRY_DE.iter().any(|(code, _)| *code == c.code()), "{c:?} has no German name");
        }
    }

    #[test]
    fn language_parsing_and_lists() {
        assert_eq!(Lang::parse("DE"), Some(Lang::De));
        assert_eq!(Lang::parse(" en "), Some(Lang::En));
        assert_eq!(Lang::parse("fr"), None);
        assert_eq!(join_list(Lang::En, &["a", "b", "c"]), "a, b and c");
        assert_eq!(join_list(Lang::De, &["a", "b"]), "a und b");
        assert_eq!(join_list(Lang::De, &["a"]), "a");
    }
}

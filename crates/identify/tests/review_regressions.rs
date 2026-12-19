//! Regressions found in the independent review: wrong SKUs that were accepted, right products
//! that were rejected, and identification mistakes on real scanner output.
//!
//! Detected components come from the real scan of the development PC
//! (tests/fixtures/this_pc_snapshot.json) or from snapshots shaped like the scanner's output.

use wmpcw_identify::{ACCEPT_SCORE, identify, rank_candidates, score, search_plan};
use wmpcw_model::hardware::{PciIds, RawBoard, RawGpu};
use wmpcw_model::{
    Component, ComponentKind, Currency, HardwareSnapshot, Money, ProductCandidate, ProductRef, QueryKind, SearchQuery,
};

fn this_pc() -> HardwareSnapshot {
    serde_json::from_str(include_str!("fixtures/this_pc_snapshot.json")).unwrap_or_else(|e| panic!("fixture: {e}"))
}

fn part(snap: &HardwareSnapshot, kind: ComponentKind, name_contains: &str) -> Component {
    identify(snap)
        .into_iter()
        .find(|c| c.kind == kind && c.name.contains(name_contains))
        .unwrap_or_else(|| panic!("no {kind:?} named like {name_contains}"))
}

/// Asserts accept (`true`) / reject (`false`) for every title and lists all mismatches.
fn check(c: &Component, cases: &[(&str, bool)]) {
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(title, accept)| {
            let s = score(c, title, None);
            ((s >= ACCEPT_SCORE) != *accept)
                .then(|| format!("{s:3} expected {}: {title}", if *accept { "accept" } else { "reject" }))
        })
        .collect();
    assert!(wrong.is_empty(), "[{}]\n{}", c.name, wrong.join("\n"));
}

fn gpu_snapshot(name: &str, ids: (u16, u16, u16, u16), vram_gb: u64, partner: &str, card: &str) -> HardwareSnapshot {
    HardwareSnapshot {
        gpus: vec![RawGpu {
            name: name.into(),
            ids: Some(PciIds {
                vendor: ids.0,
                device: ids.1,
                subsys_vendor: ids.2,
                subsys_device: ids.3,
                revision: 0xa1,
            }),
            vram_bytes: Some(vram_gb << 30),
            chip_name: None,
            board_vendor: Some(partner.into()),
            card_name: Some(card.into()),
            integrated: false,
        }],
        ..Default::default()
    }
}

/// The DDR4 twin and the white `AX-W` edition of this PC's board are other products.
#[test]
fn board_twins_are_other_products() {
    let board = part(&this_pc(), ComponentKind::Motherboard, "Z790");
    check(
        &board,
        &[
            ("GIGABYTE Z790 AORUS Elite AX", true),
            ("GIGABYTE Z790 AORUS ELITE AX Rev. 1.0, Mainboard, ATX, DDR5", true),
            ("Gigabyte Z790 Aorus Elite AX DDR5 ATX motherboard - Intel Z790", true),
            ("GIGABYTE Z790 AORUS Elite AX (LGA 1700/ Intel Z790/ ATX/ DDR5/ WiFi 6E/ 2.5GbE LAN) Motherboard", true),
            ("GIGABYTE Z790 AORUS Elite AX WiFi 7 Bluetooth Mainboard", true),
            ("GIGABYTE Z790 AORUS Elite AX Mainboard, supports Windows 11 ready", true),
            ("GIGABYTE Z790 AORUS Elite AX DDR4", false),
            ("GIGABYTE Z790 AORUS ELITE AX DDR4 (rev. 1.0), Mainboard", false),
            ("GIGABYTE Z790 AORUS Elite AX-W", false),
            ("GIGABYTE Z790 AORUS Elite X AX", false),
            ("GIGABYTE Z790 AORUS Elite AX ICE", false),
            ("GIGABYTE B760 AORUS Elite AX", false),
        ],
    );
    // the DDR4 board itself must still match its own listings
    let ddr4 = HardwareSnapshot {
        board: Some(RawBoard {
            manufacturer: "Gigabyte Technology Co., Ltd.".into(),
            product: "Z790 AORUS ELITE AX DDR4".into(),
            version: None,
        }),
        ..Default::default()
    };
    let ddr4 = part(&ddr4, ComponentKind::Motherboard, "Z790");
    check(&ddr4, &[("GIGABYTE Z790 AORUS Elite AX DDR4", true), ("GIGABYTE Z790 AORUS Elite AX", false)]);
    // AM4 boards exist only with DDR4: a title stating DDR4 is the same board
    let b550 = HardwareSnapshot {
        board: Some(RawBoard {
            manufacturer: "Gigabyte Technology Co., Ltd.".into(),
            product: "B550 AORUS ELITE V2".into(),
            version: None,
        }),
        ..Default::default()
    };
    let b550 = part(&b550, ComponentKind::Motherboard, "B550");
    check(&b550, &[("Gigabyte B550 AORUS ELITE V2, Mainboard, ATX, DDR4", true)]);
}

/// Boxed processors name their cooler; coolers and thermal accessories name the processor.
#[test]
fn cpu_cooler_phrases_and_thermal_accessories() {
    let cpu = part(&this_pc(), ComponentKind::Cpu, "14600K");
    check(
        &cpu,
        &[
            ("Intel® Core™ i5-14600K, Prozessor | Boxed-Version ohne Kühler, für Sockel 1700", true),
            ("Intel Core i5-14600K, 6C+8c/20T, 3.50-5.30GHz, boxed ohne Kühler (BX8071514600K)", true),
            ("Intel Core i5 14600K 3.5GHz Socket 1700 Box without Cooler", true),
            ("Intel Core i5-14600K Tray (CM8071504821005)", true),
            ("Arctic Liquid Freezer III 360 for Intel Core i5-14600K", false),
            ("Thermal Grizzly Contact Frame für Intel Core i5-14600K", false),
            ("Noctua NH-U12S CPU-Kühler für Intel Core i5-14600K", false),
            ("be quiet! Dark Rock 5 Kühler für Intel Core i5-14600K", false),
            ("Intel Core i5-14600KF, 6C+8c/20T, boxed ohne Kühler", false),
            ("Intel Core i5-14600K (Gebraucht)", false),
        ],
    );
}

/// A card's fan count in the title describes the card; another card line is another card.
#[test]
fn gpu_fans_and_card_lines() {
    let gpu = part(&this_pc(), ComponentKind::Gpu, "9070");
    check(
        &gpu,
        &[
            ("ASUS Prime Radeon RX 9070 XT OC 16GB, Grafikkarte, 2x Lüfter", true),
            ("ASUS Prime Radeon RX 9070 XT OC 16GB, Grafikkarte, Triple Fan", true),
            ("ASUS Radeon RX 9070 XT Prime OC Edition 16 GB", true),
            ("ASUS TUF Gaming Radeon RX 9070 XT OC, 16GB GDDR6", false),
            ("ASUS Prime Radeon RX 9070 OC, 16GB GDDR6", false),
            ("Alphacool Core RX 9070 XT Prime mit Backplate", false),
        ],
    );

    // MSI RTX 3060 Ti GAMING X: GAMING X TRIO / GAMING Z TRIO / VENTUS are other cards
    let msi = gpu_snapshot(
        "NVIDIA GeForce RTX 3060 Ti",
        (0x10de, 0x2489, 0x1462, 0x397d),
        8,
        "MSI",
        "RTX 3060 Ti GAMING X 8G",
    );
    let msi = part(&msi, ComponentKind::Gpu, "3060");
    assert_eq!(msi.name, "MSI GeForce RTX 3060 Ti GAMING X 8G");
    check(
        &msi,
        &[
            ("MSI GeForce RTX 3060 Ti Gaming X 8G LHR, 8GB GDDR6, HDMI, 3x DP", true),
            ("MSI GeForce RTX 3060Ti Gaming X 8G", true),
            ("MSI GeForce RTX 3060 Ti Gaming X Trio 8G, 8GB GDDR6", false),
            ("MSI GeForce RTX 3060 Ti Gaming Z Trio 8G LHR", false),
            ("MSI GeForce RTX 3060 Ti Ventus 2X OC 8G", false),
            ("MSI GeForce RTX 3060 Gaming X 12G", false),
        ],
    );

    // Sapphire Pulse vs Nitro+, and the 6750 XT / 6700 neighbours
    let sapphire = gpu_snapshot(
        "AMD Radeon RX 6700 XT",
        (0x1002, 0x73df, 0x1da2, 0xe445),
        12,
        "Sapphire",
        "Sapphire Radeon RX 6700 XT Pulse",
    );
    let sapphire = part(&sapphire, ComponentKind::Gpu, "6700");
    check(
        &sapphire,
        &[
            ("Sapphire Pulse Radeon RX 6700 XT, 12GB GDDR6 (11306-02-20G)", true),
            ("Sapphire Pulse Radeon RX 6700XT 12GB", true),
            ("Sapphire Nitro+ Radeon RX 6700 XT, 12GB GDDR6", false),
            ("Sapphire Pulse Radeon RX 6750 XT, 12GB GDDR6", false),
            ("Sapphire Pulse Radeon RX 6700, 10GB GDDR6", false),
        ],
    );
    // a generic chip search takes any card line of the chip
    let q = SearchQuery::new("Radeon RX 6700 XT", QueryKind::Generic);
    let cand = |t: &str, cents: i64| ProductCandidate {
        product: ProductRef { provider: "test".into(), id: t.into(), url: String::new() },
        title: t.into(),
        image_url: None,
        price_hint: Currency::parse("EUR").map(|eur| Money::new(cents, eur)),
        mpn: None,
        gtin: None,
        score: 0,
    };
    let ranked = rank_candidates(
        &sapphire,
        &q,
        vec![
            cand("Sapphire Nitro+ Radeon RX 6700 XT, 12GB GDDR6", 41_900),
            cand("PowerColor Fighter Radeon RX 6700 XT, 12GB GDDR6", 36_900),
            cand("Sapphire Pulse Radeon RX 6750 XT, 12GB GDDR6", 35_900),
        ],
    );
    let titles: Vec<&str> = ranked.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        ["PowerColor Fighter Radeon RX 6700 XT, 12GB GDDR6", "Sapphire Nitro+ Radeon RX 6700 XT, 12GB GDDR6"]
    );
}

/// Drives with a known series are also searched as `<Vendor> <series> <cap>`, and shop titles
/// without the part number match through the series.
#[test]
fn series_query_for_drives() {
    let snap = this_pc();
    let wd = part(&snap, ComponentKind::Storage, "WDS100T3X0C");
    let last = search_plan(&wd).pop().unwrap_or_else(|| panic!("no queries"));
    assert_eq!((last.text.as_str(), last.kind), ("WD SN750 1TB", QueryKind::Model));
    check(
        &wd,
        &[
            ("WD_BLACK SN750 1 TB, SSD", true),
            ("WD_BLACK SN750 NVMe SSD 1TB, M.2 (WDS100T3X0C)", true),
            ("WD_BLACK SN750 SE 1 TB, SSD", false),
            ("WD_BLACK SN750 2 TB, SSD", false),
        ],
    );
    let crucial = part(&snap, ComponentKind::Storage, "CT1000P1SSD8");
    let last = search_plan(&crucial).pop().unwrap_or_else(|| panic!("no queries"));
    assert_eq!((last.text.as_str(), last.kind), ("Crucial P1 1TB", QueryKind::Model));
    check(&crucial, &[("Crucial P1 1TB, SSD", true), ("Crucial P3 1TB, SSD", false), ("Crucial P1 500GB", false)]);
}

/// A card title that names its cooler is still the card; a replacement cooler "for" a card is not.
#[test]
fn gpu_title_with_cooler_word() {
    use wmpcw_identify::manual_component;
    use wmpcw_model::ComponentId;
    let c = manual_component(ComponentId::new("g"), ComponentKind::Gpu, "ZOTAC GeForce RTX 3060 Twin Edge", 1);
    assert!(score(&c, "ZOTAC RTX 3060 Twin Edge 12GB GDDR6 IceStorm 2.0 Cooler", None) > 0);
    assert_eq!(score(&c, "Accelero Xtreme IV Kühler für ZOTAC RTX 3060 Twin Edge 12GB GDDR6", None), 0);
}

/// "Windows 11 ready" on a component listing is no complete system.
#[test]
fn windows_ready_is_not_a_system() {
    use wmpcw_identify::manual_component;
    use wmpcw_model::ComponentId;
    let c = manual_component(ComponentId::new("c"), ComponentKind::Cpu, "Intel Core i5-12400F", 1);
    assert!(score(&c, "Intel Core i5-12400F Prozessor Windows 11 ready", None) > 0);
    assert_eq!(score(&c, "Intel Core i5-12400F Gaming PC Windows 11 Home", None), 0);
}

//! Scoring against real product titles (tests/fixtures/score_cases.json), property-style checks
//! and `rank_candidates`.

mod common;

use common::{s, snapshot};
use serde_json::Value;
use wmpcw_identify::{ACCEPT_SCORE, identify, manual_component, rank_candidates, score, search_plan};
use wmpcw_model::{
    Component, ComponentId, ComponentKind, Currency, Money, ProductCandidate, ProductRef, QueryKind, SearchQuery,
};

const CASES: &str = include_str!("fixtures/score_cases.json");

fn component(spec: &Value) -> Option<Component> {
    let kind = s(spec, "kind")?;
    if kind == "manual" {
        let k = match s(spec, "manual")?.as_str() {
            "psu" => ComponentKind::PowerSupply,
            "cooler" => ComponentKind::Cooler,
            _ => ComponentKind::Other,
        };
        return Some(manual_component(ComponentId::new("manual-0"), k, &s(spec, "text")?, 1));
    }
    let raw = spec.get("raw")?;
    let (snap, k) = snapshot(&kind, raw);
    identify(&snap).into_iter().find(|c| c.kind == k)
}

fn load() -> (Value, Vec<Value>) {
    let doc: Value = serde_json::from_str(CASES).unwrap_or(Value::Null);
    let cases = doc.get("cases").and_then(Value::as_array).cloned().unwrap_or_default();
    (doc, cases)
}

#[test]
fn real_titles_accept_and_reject() {
    let (doc, cases) = load();
    assert!(cases.len() >= 60, "need at least 60 cases, have {}", cases.len());
    let comps = doc.get("components").cloned().unwrap_or(Value::Null);
    let mut wrong = Vec::new();
    let (mut accepts, mut rejects) = (0, 0);
    for c in &cases {
        let id = s(c, "component").unwrap_or_default();
        let title = s(c, "title").unwrap_or_default();
        let expect_accept = s(c, "expect").as_deref() == Some("accept");
        let Some(comp) = comps.get(&id).and_then(component) else {
            wrong.push(format!("{id}: component not built"));
            continue;
        };
        let got = score(&comp, &title, s(c, "mpn").as_deref());
        if expect_accept {
            accepts += 1;
        } else {
            rejects += 1;
        }
        if (got >= ACCEPT_SCORE) != expect_accept {
            wrong.push(format!(
                "[{id} = {}] expected {} got {got}: {title}",
                comp.name,
                if expect_accept { "accept" } else { "reject" }
            ));
        }
    }
    assert!(accepts >= 20 && rejects >= 20, "unbalanced fixture: {accepts} accept / {rejects} reject");
    assert!(wrong.is_empty(), "{} of {} cases wrong:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

/// Deterministic xorshift generator (no extra dependency).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        let n = items.len().max(1);
        items.get(usize::try_from(self.next() % n as u64).unwrap_or(0)).copied().unwrap_or("")
    }

    /// A random string of arbitrary Unicode scalar values, biased to interesting ones.
    fn text(&mut self, len: usize) -> String {
        const PIECES: &[&str] = &[
            "RTX",
            "3070",
            "Ti",
            " ",
            "-",
            "GB",
            "TB",
            "x",
            "2x8GB",
            "1.000",
            "₂",
            "ﾃｽﾄ",
            "中古",
            "®",
            "™",
            "(",
            ")",
            "\u{0}",
            "\u{feff}",
            "ß",
            "İ",
            "🎮",
            "/",
            "MS-",
            "CMK",
            "F4-",
            "DDR5",
            "999999999999999999999",
            "Ⅷ",
            "×",
            "枚",
            "PC4-",
            "\t",
            "&amp;",
            "&#x",
            ";",
        ];
        let mut out = String::new();
        for _ in 0..len {
            match self.next() % 3 {
                0 => out.push_str(self.pick(PIECES)),
                1 => {
                    let v = u32::try_from(self.next() % 0x11_0000).unwrap_or(0x41);
                    out.push(char::from_u32(v).unwrap_or('?'));
                }
                _ => out.push(char::from(b'0' + u8::try_from(self.next() % 75).unwrap_or(0))),
            }
        }
        out
    }
}

#[test]
fn arbitrary_text_never_panics() {
    let (doc, _) = load();
    let comps: Vec<Component> = doc
        .get("components")
        .and_then(Value::as_object)
        .map(|m| m.values().filter_map(component).collect())
        .unwrap_or_default();
    assert!(comps.len() >= 20);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let kinds = [
        ComponentKind::Cpu,
        ComponentKind::Gpu,
        ComponentKind::Motherboard,
        ComponentKind::Memory,
        ComponentKind::Storage,
        ComponentKind::PowerSupply,
        ComponentKind::Other,
    ];
    for i in 0..3000u64 {
        let len = usize::try_from(rng.next() % 40).unwrap_or(0);
        let text = rng.text(len);
        let mpn_len = usize::try_from(rng.next() % 6).unwrap_or(0);
        let mpn = rng.text(mpn_len);
        let c = &comps[usize::try_from(i % comps.len() as u64).unwrap_or(0)];
        let sc = score(c, &text, Some(&mpn));
        assert!(sc <= 100);
        // manual components from garbage text: build, plan, score, rank
        let k = kinds[usize::try_from(i % kinds.len() as u64).unwrap_or(0)];
        let m = manual_component(ComponentId::new("m"), k, &text, 0);
        assert_eq!(m.quantity, 1);
        let plan = search_plan(&m);
        let q = plan.first().cloned().unwrap_or_else(|| SearchQuery::new(text.clone(), QueryKind::Generic));
        let _ = score(&m, &rng.text(10), None);
        let ranked = rank_candidates(&m, &q, vec![candidate(&text, Some(100)), candidate(&rng.text(8), None)]);
        assert!(ranked.iter().all(|c| c.score >= ACCEPT_SCORE));
    }
    // restored components with absurd attributes (attrs are strings from disk)
    let huge = ["18446744073709551615", "0", "4294967296", "-1", "1e9", "", "99999999999999999999"];
    for (i, base) in comps.iter().enumerate() {
        for (j, v) in huge.iter().enumerate() {
            let mut c = base.clone();
            for key in ["capacity_bytes", "module_count", "module_bytes", "speed_mts", "watts", "chip", "memory_type"] {
                c.attrs.insert(key.into(), (*v).into());
            }
            c.quantity = [0, 1, 7, u32::MAX][j % 4];
            if i % 2 == 0 {
                c.part_number = Some(rng.text(5));
            }
            for q in search_plan(&c) {
                assert!(score(&c, &q.text, None) <= 100);
            }
            let _ = score(&c, &base.name, Some(v));
        }
    }
    // raw snapshot fields full of garbage
    for _ in 0..500 {
        let raw = serde_json::json!({
            "Name": rng.text(20), "Manufacturer": rng.text(6), "Product": rng.text(12), "PartNumber": rng.text(14),
            "Modules": rng.next() % 5, "ModuleGB": rng.next(), "Speed": rng.next() % 9000, "DDR": rng.text(4),
            "Model": rng.text(18), "SizeBytes": rng.next(), "VRAMBytes": rng.next(), "CardName": rng.text(10),
            "BoardVendor": rng.text(5), "PNPDeviceID": format!("PCI\\VEN_{}&DEV_{}&SUBSYS_{}", rng.text(4), rng.text(4), rng.text(8)),
        });
        for kind in ["cpu", "gpu", "board", "ram", "storage"] {
            let (snap, _) = snapshot(kind, &raw);
            for c in identify(&snap) {
                for q in search_plan(&c) {
                    assert!(!q.text.is_empty());
                    let _ = score(&c, &q.text, None);
                }
            }
        }
    }
}

#[test]
fn score_ignores_case_and_spacing() {
    let (doc, cases) = load();
    let comps = doc.get("components").cloned().unwrap_or(Value::Null);
    let mut checked = 0;
    for c in &cases {
        let Some(comp) = s(c, "component").and_then(|id| comps.get(&id).cloned()).as_ref().and_then(component) else {
            continue;
        };
        let title = s(c, "title").unwrap_or_default();
        let base = score(&comp, &title, None);
        let upper = score(&comp, &title.to_ascii_uppercase(), None);
        let lower = score(&comp, &title.to_ascii_lowercase(), None);
        let spaced = score(&comp, &format!("  {}  ", title.split(' ').collect::<Vec<_>>().join("   ")), None);
        assert_eq!((base, base, base), (upper, lower, spaced), "case/spacing changed the score of {title:?}");
        checked += 1;
    }
    assert!(checked >= 60);
}

fn candidate(title: &str, cents: Option<i64>) -> ProductCandidate {
    ProductCandidate {
        product: ProductRef { provider: "test".into(), id: title.into(), url: String::new() },
        title: title.into(),
        image_url: None,
        price_hint: cents.map(|c| Money::new(c, Currency::parse("EUR").unwrap_or_else(|| panic!("EUR")))),
        mpn: None,
        gtin: None,
        score: 0,
    }
}

fn gpu(name: &str, pnp: &str, vendor: &str, card: &str) -> Component {
    let raw = serde_json::json!({
        "Name": name, "PNPDeviceID": pnp, "VRAMBytes": 17_095_983_104u64, "BoardVendor": vendor, "CardName": card,
    });
    let (snap, _) = snapshot("gpu", &raw);
    identify(&snap).into_iter().next().unwrap_or_else(|| panic!("no gpu"))
}

#[test]
fn rank_generic_by_price_and_model_by_score() {
    let c = gpu(
        "AMD Radeon RX 9070 XT",
        "PCI\\VEN_1002&DEV_7550&SUBSYS_061A1043&REV_C0",
        "ASUSTeK Computer Inc.",
        "Prime Radeon RX 9070 XT OC Edition",
    );
    let cands = || {
        vec![
            candidate("ASUS Prime Radeon RX 9070 XT OC, 16GB GDDR6", Some(72_900)),
            candidate("ASUS TUF Gaming Radeon RX 9070 XT OC, 16GB GDDR6", Some(79_900)),
            candidate("Sapphire Pulse Radeon RX 9070 XT, 16GB GDDR6", Some(66_900)),
            candidate("PowerColor Reaper Radeon RX 9070 XT 16GB", None),
            candidate("ASUS Prime Radeon RX 9070 OC, 16GB GDDR6", Some(59_900)),
            candidate("ASUS Prime Radeon RX 9070 XT OC Generalüberholt", Some(55_000)),
        ]
    };
    let plan = search_plan(&c);
    assert_eq!(plan.len(), 3);

    // the full card name: only the Prime XT OC is the product
    let model = rank_candidates(&c, &plan[0], cands());
    let titles: Vec<&str> = model.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(titles, ["ASUS Prime Radeon RX 9070 XT OC, 16GB GDDR6"]);

    // partner + chip (generic): any ASUS 9070 XT, cheapest first
    let partner = rank_candidates(&c, &plan[1], cands());
    let titles: Vec<&str> = partner.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(
        titles,
        ["ASUS Prime Radeon RX 9070 XT OC, 16GB GDDR6", "ASUS TUF Gaming Radeon RX 9070 XT OC, 16GB GDDR6"]
    );

    // chip only (generic): every 9070 XT card, cheapest first, unknown price last
    let chip = rank_candidates(&c, &plan[2], cands());
    let titles: Vec<&str> = chip.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Sapphire Pulse Radeon RX 9070 XT, 16GB GDDR6",
            "ASUS Prime Radeon RX 9070 XT OC, 16GB GDDR6",
            "ASUS TUF Gaming Radeon RX 9070 XT OC, 16GB GDDR6",
            "PowerColor Reaper Radeon RX 9070 XT 16GB",
        ]
    );
    assert!(chip.iter().all(|x| x.score >= ACCEPT_SCORE));
}

#[test]
fn rank_part_number_query_best_first() {
    let raw = serde_json::json!({"Model": "CT1000MX500SSD1", "SizeBytes": 1_000_204_886_016u64, "BusType": "SATA"});
    let (snap, _) = snapshot("storage", &raw);
    let c = identify(&snap).into_iter().next().unwrap_or_else(|| panic!("no disk"));
    let q = SearchQuery::new("Crucial CT1000MX500SSD1", QueryKind::PartNumber);
    let mut with_mpn = candidate("Crucial MX500 1TB SATA SSD", Some(6_000));
    with_mpn.mpn = Some("CT2000MX500SSD1".into());
    let ranked = rank_candidates(
        &c,
        &q,
        vec![
            candidate("Crucial MX500 1TB, 2.5\" / SATA 6Gb/s, bulk (CT1000MX500SSD1Z)", Some(5_500)),
            candidate("Crucial MX500 1TB, 2.5\" / SATA 6Gb/s (CT1000MX500SSD1)", Some(5_900)),
            candidate("Crucial MX500 2TB (CT2000MX500SSD1)", Some(9_900)),
            with_mpn,
        ],
    );
    let titles: Vec<&str> = ranked.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Crucial MX500 1TB, 2.5\" / SATA 6Gb/s (CT1000MX500SSD1)",
            "Crucial MX500 1TB, 2.5\" / SATA 6Gb/s, bulk (CT1000MX500SSD1Z)"
        ]
    );
    assert!(ranked[0].score > ranked[1].score);
}

#[test]
fn manual_components_are_searched_as_typed() {
    let m = manual_component(
        ComponentId::new("manual-1"),
        ComponentKind::PowerSupply,
        "  be quiet! Straight Power 11 750W ",
        2,
    );
    assert_eq!(m.name, "be quiet! Straight Power 11 750W");
    assert_eq!(m.quantity, 2);
    assert_eq!(m.vendor.as_deref(), Some("be quiet!"));
    let plan = search_plan(&m);
    assert_eq!(plan, [SearchQuery::new("be quiet! Straight Power 11 750W", QueryKind::Model)]);
    assert!(score(&m, "be quiet! Straight Power 11 750W ATX 2.52", None) >= ACCEPT_SCORE);
    assert!(score(&m, "be quiet! Straight Power 11 850W", None) < ACCEPT_SCORE);
    assert!(score(&m, "be quiet! Straight Power 12 750W", None) < ACCEPT_SCORE);
}

fn built(kind: &str, raw: Value) -> Component {
    let (snap, k) = snapshot(kind, &raw);
    identify(&snap).into_iter().find(|c| c.kind == k).unwrap_or_else(|| panic!("no component for {raw}"))
}

/// The pairs the contract names explicitly must stay apart (titles in shop style).
#[test]
fn close_relatives_stay_apart() {
    let ok = |c: &Component, t: &str| assert!(score(c, t, None) >= ACCEPT_SCORE, "{} should accept {t:?}", c.name);
    let no = |c: &Component, t: &str| assert!(score(c, t, None) < ACCEPT_SCORE, "{} should reject {t:?}", c.name);

    let k = built("cpu", serde_json::json!({"Name": "Intel(R) Core(TM) i7-10700K CPU @ 3.80GHz"}));
    ok(&k, "Intel Core i7-10700K, 8C/16T, 3.80-5.10GHz, boxed ohne Kühler (BX8070110700K)");
    no(&k, "Intel Core i7-10700KF, 8C/16T, 3.80-5.10GHz, boxed ohne Kühler (BX8070110700KF)");
    let kf = built("cpu", serde_json::json!({"Name": "Intel(R) Core(TM) i7-10700KF CPU @ 3.80GHz"}));
    no(&kf, "Intel Core i7-10700K, 8C/16T, 3.80-5.10GHz, boxed ohne Kühler (BX8070110700K)");

    let g3060 = built("gpu", serde_json::json!({"Name": "NVIDIA GeForce RTX 3060", "VRAMBytes": 12_884_901_888u64}));
    ok(&g3060, "MSI GeForce RTX 3060 Ventus 2X 12G OC, 12GB GDDR6, HDMI, 3x DP (V397-022R)");
    no(&g3060, "MSI GeForce RTX 3060 Ti Ventus 2X OC, 8GB GDDR6, HDMI, 3x DP (V390-009R)");
    no(&g3060, "MSI GeForce RTX 3060 Ventus 2X 8G OC, 8GB GDDR6, HDMI, 3x DP (V397-050R)");
    let g3060ti = built("gpu", serde_json::json!({"Name": "NVIDIA GeForce RTX 3060 Ti"}));
    no(&g3060ti, "MSI GeForce RTX 3060 Ventus 2X 12G OC, 12GB GDDR6, HDMI, 3x DP (V397-022R)");
    ok(&g3060ti, "Gigabyte GeForce RTX 3060Ti Gaming OC 8GB GDDR6 Grafikkarte 2xHDMI, 2xDP");

    let rx6700 = built("gpu", serde_json::json!({"Name": "AMD Radeon RX 6700 XT"}));
    ok(&rx6700, "Sapphire Pulse Radeon RX 6700 XT, 12GB GDDR6, HDMI, 3x DP");
    no(&rx6700, "Sapphire Pulse Radeon RX 6750 XT, 12GB GDDR6, HDMI, 3x DP");
    no(&rx6700, "Sapphire Pulse Radeon RX 6700, 10GB GDDR6, HDMI, 3x DP");

    let b550 = built(
        "board",
        serde_json::json!({"Manufacturer": "Gigabyte Technology Co., Ltd.", "Product": "B550 AORUS ELITE V2"}),
    );
    ok(&b550, "GIGABYTE B550 AORUS ELITE V2, Mainboard");
    no(&b550, "GIGABYTE B550M AORUS ELITE, Mainboard | schwarz/grau");
    no(&b550, "GIGABYTE B550 AORUS ELITE AX V2, Mainboard");

    let ssd = built(
        "storage",
        serde_json::json!({"Model": "Samsung SSD 970 EVO Plus 1TB", "SizeBytes": 1_000_204_886_016u64}),
    );
    ok(&ssd, "Samsung SSD 970 EVO Plus 1TB, M.2 (MZ-V7S1T0BW)");
    no(&ssd, "Samsung SSD 970 EVO Plus 2TB, M.2 (MZ-V7S2T0BW)");
    no(&ssd, "Samsung SSD 970 EVO 1TB, M.2 (MZ-V7E1T0BW)");

    let kit3200 = built(
        "ram",
        serde_json::json!({"Manufacturer": "Unknown", "PartNumber": "CMK16GX4M2B3200C16", "Modules": 2, "ModuleGB": 8}),
    );
    no(&kit3200, "Corsair Vengeance LPX schwarz DIMM Kit 16GB, DDR4-3600, CL18-22-22-42 (CMK16GX4M2D3600C18)");
    no(&kit3200, "Corsair Vengeance LPX schwarz DIMM Kit 32GB, DDR4-3200, CL16-20-20-38 (CMK32GX4M2E3200C16)");
    no(&kit3200, "Corsair Vengeance LPX schwarz DIMM 8GB, DDR4-3200, CL16-20-20-38 (CMK8GX4M1E3200C16)");
    ok(&kit3200, "Corsair Vengeance LPX schwarz DIMM Kit 16GB, DDR4-3200, CL16-20-20-38 (CMK16GX4M2E3200C16)");
    let patriot = built(
        "ram",
        serde_json::json!({"Manufacturer": "Patriot Memory (PDP Systems)", "PartNumber": "7600 Series", "Modules": 2, "ModuleGB": 16, "Speed": 7600, "DDR": "DDR5"}),
    );
    ok(&patriot, "Patriot Viper Xtreme 5 RGB DIMM Kit 32GB, DDR5-7600, CL36-46-46-84, on-die ECC (PVXR532G76C36K)");
    no(&patriot, "Patriot Viper Xtreme 5 RGB DIMM Kit 48GB, DDR5-7600, CL36-48-48-84, on-die ECC (PVXR548G76C36K)");
    no(&patriot, "Patriot Viper Venom DIMM Kit 32GB, DDR5-6000, CL30-40-40-76, on-die ECC (PVV532G600C30K)");
}

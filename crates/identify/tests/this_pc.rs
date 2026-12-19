//! The development PC's ground truth: Intel Core i5-14600K, Gigabyte Z790 AORUS ELITE AX,
//! 2 x 16 GB Patriot DDR5-7600, ASUS Prime Radeon RX 9070 XT OC, three 1 TB NVMe drives,
//! onboard Realtek/Intel network, Wi-Fi and audio, the board's RGB Fusion USB controller,
//! no optical drive.
//!
//! The snapshot is the real output of the hardware scanner on that PC
//! (`cargo run -p wmpcw-hardware --example scan`, saved as tests/fixtures/this_pc_snapshot.json;
//! it carries no serial numbers).

use wmpcw_identify::{identify, search_plan};
use wmpcw_model::{ComponentKind, HardwareSnapshot, IdentityQuality, QueryKind, SkipReason};

pub fn this_pc() -> HardwareSnapshot {
    serde_json::from_str(include_str!("fixtures/this_pc_snapshot.json")).unwrap_or_else(|e| panic!("fixture: {e}"))
}

#[test]
fn identify_this_pc() {
    let list = identify(&this_pc());
    let got: Vec<(String, ComponentKind, String, u32, Option<SkipReason>)> =
        list.iter().map(|c| (c.id.0.clone(), c.kind, c.name.clone(), c.quantity, c.skip)).collect();
    let want = vec![
        ("cpu-0".to_string(), ComponentKind::Cpu, "Intel Core i5-14600K".to_string(), 1, None),
        ("gpu-0".into(), ComponentKind::Gpu, "ASUS Prime Radeon RX 9070 XT OC".into(), 1, None),
        ("board".into(), ComponentKind::Motherboard, "Gigabyte Z790 AORUS ELITE AX".into(), 1, None),
        ("ram-0".into(), ComponentKind::Memory, "Patriot 32 GB (2 x 16 GB) DDR5-7600".into(), 1, None),
        ("disk-0".into(), ComponentKind::Storage, "Crucial CT1000P1SSD8".into(), 1, None),
        ("disk-1".into(), ComponentKind::Storage, "Samsung 970 EVO Plus 1TB".into(), 1, None),
        ("disk-2".into(), ComponentKind::Storage, "WD WDS100T3X0C".into(), 1, None),
    ];
    // Onboard network / Wi-Fi / audio / USB / SATA controllers, the USB hubs, the Bluetooth
    // radio and the board's own RGB Fusion controller are not listed.
    assert_eq!(got, want);

    let by_id = |id: &str| list.iter().find(|c| c.id.0 == id).unwrap_or_else(|| panic!("{id} missing"));
    let cpu = by_id("cpu-0");
    assert_eq!(cpu.summary, "14 cores · 20 threads · LGA1700");
    assert_eq!(cpu.vendor.as_deref(), Some("Intel"));
    assert_eq!(cpu.attr("socket"), Some("LGA1700"));
    let gpu = by_id("gpu-0");
    assert_eq!(gpu.identity, IdentityQuality::Model);
    assert_eq!(gpu.vendor.as_deref(), Some("ASUS"));
    assert_eq!(gpu.attr("chip"), Some("Radeon RX 9070 XT"));
    assert_eq!(gpu.attr_u64("capacity_bytes"), Some(16 << 30));
    let ram = by_id("ram-0");
    assert_eq!((ram.attr("memory_type"), ram.attr_u64("speed_mts")), (Some("DDR5"), Some(7600)));
    assert_eq!((ram.attr_u64("module_count"), ram.attr_u64("capacity_bytes")), (Some(2), Some(32 << 30)));
    assert_eq!(ram.identity, IdentityQuality::Generic);
    assert_eq!(by_id("disk-1").part_number.as_deref(), Some("MZ-V7S1T0"));
    assert!(by_id("disk-2").summary.contains("SN750"));

    let queries = |id: &str| -> Vec<(String, QueryKind)> {
        search_plan(by_id(id)).into_iter().map(|q| (q.text, q.kind)).collect()
    };
    let q = |t: &str, k: QueryKind| (t.to_string(), k);
    assert_eq!(queries("cpu-0"), [q("Intel Core i5-14600K", QueryKind::Model), q("Core i5-14600K", QueryKind::Model)]);
    assert_eq!(
        queries("gpu-0"),
        [
            q("ASUS Prime Radeon RX 9070 XT OC", QueryKind::Model),
            q("ASUS Radeon RX 9070 XT", QueryKind::Generic),
            q("Radeon RX 9070 XT", QueryKind::Generic)
        ]
    );
    assert_eq!(queries("board"), [q("Gigabyte Z790 AORUS ELITE AX", QueryKind::Model)]);
    assert_eq!(queries("ram-0"), [q("Patriot DDR5-7600 32GB", QueryKind::Generic)]);
    assert_eq!(
        queries("disk-0"),
        [
            q("Crucial CT1000P1SSD8", QueryKind::PartNumber),
            q("CT1000P1SSD8", QueryKind::PartNumber),
            q("Crucial P1 1TB", QueryKind::Model)
        ]
    );
    assert_eq!(
        queries("disk-1"),
        [q("MZ-V7S1T0", QueryKind::PartNumber), q("Samsung 970 EVO Plus 1TB", QueryKind::Model)]
    );
    assert_eq!(
        queries("disk-2"),
        [
            q("WD WDS100T3X0C", QueryKind::PartNumber),
            q("WDS100T3X0C", QueryKind::PartNumber),
            q("WD SN750 1TB", QueryKind::Model)
        ]
    );
}

#[test]
fn ids_are_stable_across_scans() {
    let a = identify(&this_pc());
    let mut snap = this_pc();
    snap.disks.reverse();
    snap.memory.reverse();
    snap.usb.reverse();
    snap.pci.reverse();
    let b = identify(&snap);
    let ids = |l: &[wmpcw_model::Component]| l.iter().map(|c| (c.id.0.clone(), c.name.clone())).collect::<Vec<_>>();
    assert_eq!(ids(&a), ids(&b));
}

/// Without a graphics driver the scanner names the card by its PCI id database line, which
/// lists three chips. The card name from the subsystem entry must decide, not the first chip
/// of that line (which would price the cheaper RX 9070).
#[test]
fn driverless_gpu_keeps_the_exact_card() {
    let mut snap = this_pc();
    for g in &mut snap.gpus {
        g.name = "Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]".into();
        g.vram_bytes = None;
    }
    let list = identify(&snap);
    let gpu = list.iter().find(|c| c.kind == ComponentKind::Gpu).unwrap_or_else(|| panic!("no gpu"));
    assert_eq!(gpu.name, "ASUS Prime Radeon RX 9070 XT OC");
    assert_eq!(gpu.attr("chip"), Some("Radeon RX 9070 XT"));
    assert!(gpu.summary.contains("no graphics driver"), "{}", gpu.summary);

    // without a card name the line is ambiguous: listed, but not priced as some chip
    for g in &mut snap.gpus {
        g.card_name = None;
    }
    let list = identify(&snap);
    let gpu = list.iter().find(|c| c.kind == ComponentKind::Gpu).unwrap_or_else(|| panic!("no gpu"));
    assert_eq!(gpu.skip, Some(SkipReason::Unidentified), "{gpu:?}");
    assert!(search_plan(gpu).is_empty());
}

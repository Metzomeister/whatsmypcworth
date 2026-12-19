//! Prints what `identify` makes of a hardware snapshot: components, skip reasons and the
//! search plan of each. No network.
//!
//! ```text
//! cargo run -p wmpcw-identify --example live                    # this PC (saved scan)
//! cargo run -p wmpcw-identify --example live -- snapshot.json   # a saved HardwareSnapshot
//! cargo run -p wmpcw-identify --example live -- --scores        # score the fixture titles
//! ```

use wmpcw_identify::{identify, score, search_plan};
use wmpcw_model::hardware::{DiskBus, PciIds, RawBoard, RawCpu, RawDisk, RawGpu, RawMemoryModule};
use wmpcw_model::{ComponentKind, HardwareSnapshot};

/// This PC as the hardware scanner reported it (tests/fixtures/this_pc_snapshot.json).
fn this_pc() -> HardwareSnapshot {
    serde_json::from_str(include_str!("../tests/fixtures/this_pc_snapshot.json")).unwrap_or_default()
}

fn main() {
    let arg = std::env::args().nth(1);
    if arg.as_deref() == Some("--scores") {
        print_scores();
        return;
    }
    let snapshot = match arg {
        Some(path) => match std::fs::read_to_string(&path).map(|s| serde_json::from_str::<HardwareSnapshot>(&s)) {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return eprintln!("{path}: not a HardwareSnapshot: {e}"),
            Err(e) => return eprintln!("{path}: {e}"),
        },
        None => this_pc(),
    };
    for c in identify(&snapshot) {
        let skip = c.skip.map(|s| format!("  [skip: {s:?}]")).unwrap_or_default();
        println!("{:<8} {:<11} {} x{}  ({:?}){skip}", c.id.0, c.kind.key(), c.name, c.quantity, c.identity);
        if !c.summary.is_empty() {
            println!("         {}", c.summary);
        }
        if let Some(pn) = &c.part_number {
            println!("         part number: {pn}");
        }
        for q in search_plan(&c) {
            println!("         query {:?}: {}", q.kind, q.text);
        }
    }
}

/// Scores every title of tests/fixtures/score_cases.json against its component.
fn print_scores() {
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("../tests/fixtures/score_cases.json")).unwrap_or(serde_json::Value::Null);
    let Some(cases) = doc.get("cases").and_then(|c| c.as_array()) else {
        return;
    };
    let comps = doc.get("components").cloned().unwrap_or(serde_json::Value::Null);
    for case in cases {
        let id = case.get("component").and_then(|v| v.as_str()).unwrap_or("");
        let title = case.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let expect = case.get("expect").and_then(|v| v.as_str()).unwrap_or("");
        let Some(spec) = comps.get(id) else { continue };
        let Some(c) = component(spec) else { continue };
        println!("{:>3} {:<6} {:<12} {}", score(&c, title, None), expect, id, title);
    }
}

fn component(spec: &serde_json::Value) -> Option<wmpcw_model::Component> {
    let raw = spec.get("raw");
    let s = |k: &str| raw.and_then(|r| r.get(k)).and_then(|v| v.as_str()).map(str::to_string);
    let n = |k: &str| raw.and_then(|r| r.get(k)).and_then(|v| v.as_u64());
    let mut snap = HardwareSnapshot::default();
    let kind = match spec.get("kind").and_then(|v| v.as_str())? {
        "manual" => {
            let k = if spec.get("manual").and_then(|v| v.as_str()) == Some("psu") {
                ComponentKind::PowerSupply
            } else {
                ComponentKind::Cooler
            };
            let text = spec.get("text").and_then(|v| v.as_str())?;
            return Some(wmpcw_identify::manual_component(wmpcw_model::ComponentId::new("m"), k, text, 1));
        }
        "cpu" => {
            snap.cpus.push(RawCpu {
                brand: s("Name")?,
                vendor: s("Manufacturer").unwrap_or_default(),
                ..Default::default()
            });
            ComponentKind::Cpu
        }
        "gpu" => {
            let pnp = s("PNPDeviceID").unwrap_or_default();
            let hex = |key: &str, len: usize| {
                pnp.find(key)
                    .and_then(|i| pnp.get(i + key.len()..i + key.len() + len))
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
            };
            let ids = match (hex("VEN_", 4), hex("DEV_", 4), hex("SUBSYS_", 8)) {
                (Some(v), Some(d), Some(sub)) => Some(PciIds {
                    vendor: u16::try_from(v).ok()?,
                    device: u16::try_from(d).ok()?,
                    subsys_vendor: u16::try_from(sub & 0xFFFF).ok()?,
                    subsys_device: u16::try_from(sub >> 16).ok()?,
                    revision: 0,
                }),
                _ => None,
            };
            snap.gpus.push(RawGpu {
                name: s("Name")?,
                ids,
                vram_bytes: n("VRAMBytes"),
                board_vendor: s("BoardVendor"),
                card_name: s("CardName"),
                ..Default::default()
            });
            ComponentKind::Gpu
        }
        "board" => {
            snap.board = Some(RawBoard { manufacturer: s("Manufacturer")?, product: s("Product")?, version: None });
            ComponentKind::Motherboard
        }
        "ram" => {
            for _ in 0..n("Modules").unwrap_or(1) {
                snap.memory.push(RawMemoryModule {
                    manufacturer: s("Manufacturer"),
                    part_number: s("PartNumber"),
                    capacity_bytes: n("ModuleGB").unwrap_or(0) << 30,
                    form_factor: Some("DIMM".into()),
                    ..Default::default()
                });
            }
            ComponentKind::Memory
        }
        _ => {
            let bus = match s("BusType").as_deref() {
                Some("NVMe") => DiskBus::Nvme,
                Some("SATA") => DiskBus::Sata,
                _ => DiskBus::Other,
            };
            snap.disks.push(RawDisk {
                model: s("Model")?,
                size_bytes: n("SizeBytes").unwrap_or(0),
                bus,
                ..Default::default()
            });
            ComponentKind::Storage
        }
    };
    identify(&snap).into_iter().find(|c| c.kind == kind)
}

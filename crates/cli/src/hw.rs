//! `scan` and `identify`: what this PC is made of.

use crate::args::{Parsed, Spec};
use crate::common::{CmdResult, Output, json_text, no_arguments, skip_text, snapshot_or_scan};
use crate::table::{Column, Table, key_values};
use wmpcw_model::hardware::{RawDisk, RawGpu};
use wmpcw_model::{Component, HardwareSnapshot};

pub const SCAN_SPEC: Spec = Spec { values: &[], switches: &["--json"] };
pub const IDENTIFY_SPEC: Spec = Spec { values: &["--snapshot"], switches: &["--json", "--queries"] };

/// `wmpcw scan [--json]`
pub fn scan(parsed: &Parsed) -> CmdResult {
    no_arguments(parsed)?;
    let snapshot = wmpcw_hardware::scan();
    if parsed.switch("--json") {
        return Ok(Output::ok(json_text(&snapshot)?));
    }
    Ok(Output::ok(scan_text(&snapshot)))
}

/// `wmpcw identify [--snapshot f.json] [--queries] [--json]`
pub fn identify(parsed: &Parsed) -> CmdResult {
    no_arguments(parsed)?;
    let snapshot = snapshot_or_scan(parsed.path("--snapshot"))?;
    let components = wmpcw_identify::identify(&snapshot);
    if parsed.switch("--json") {
        return Ok(Output::ok(json_text(&components)?));
    }
    Ok(Output::ok(identify_text(&components, parsed.switch("--queries"))))
}

fn gib(bytes: u64) -> String {
    format!("{:.0} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// Marketing size: decimal units.
fn size_decimal(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1000.0 { format!("{:.2} TB", gb / 1000.0) } else { format!("{gb:.0} GB") }
}

fn opt(text: &Option<String>) -> String {
    text.clone().unwrap_or_default()
}

fn gpu_line(g: &RawGpu) -> Vec<String> {
    vec![
        g.name.clone(),
        g.vram_bytes.map(gib).unwrap_or_default(),
        g.board_vendor.clone().or_else(|| g.card_name.clone()).unwrap_or_default(),
        if g.integrated { "integrated".into() } else { "discrete".into() },
    ]
}

fn disk_line(d: &RawDisk) -> Vec<String> {
    vec![
        d.model.clone(),
        size_decimal(d.size_bytes),
        format!("{:?}", d.bus),
        format!("{:?}", d.media),
        opt(&d.firmware),
    ]
}

/// The snapshot as readable text.
fn scan_text(s: &HardwareSnapshot) -> String {
    let mut out = format!("Hardware scan: {:.1} ms, {} warning(s)\n\n", s.scan_ms, s.warnings.len());

    let mut head: Vec<(String, String)> = Vec::new();
    if let Some(sys) = &s.system {
        let name = [opt(&sys.manufacturer), opt(&sys.product_name)].join(" ").trim().to_string();
        head.push(("System".into(), name));
        if let Some(chassis) = sys.chassis_type {
            head.push(("Chassis type".into(), chassis.to_string()));
        }
    }
    if let Some(b) = &s.board {
        let version = b.version.as_deref().map(|v| format!(" ({v})")).unwrap_or_default();
        head.push(("Mainboard".into(), format!("{} {}{}", b.manufacturer, b.product, version)));
    }
    for (i, c) in s.cpus.iter().enumerate() {
        let label = if s.cpus.len() > 1 { format!("CPU {}", i + 1) } else { "CPU".to_string() };
        let cores = match (c.cores, c.threads) {
            (Some(c), Some(t)) => format!(", {c} cores / {t} threads"),
            _ => String::new(),
        };
        let socket = c.socket.as_deref().map(|s| format!(", socket {s}")).unwrap_or_default();
        head.push((label, format!("{}{cores}{socket}", c.brand)));
    }
    out.push_str(&key_values(&head));

    if !s.memory.is_empty() {
        let total: u64 = s.memory.iter().map(|m| m.capacity_bytes).sum();
        out.push_str(&format!("\nMemory modules ({} in total)\n", gib(total)));
        let mut t = Table::new(vec![
            Column::left("slot"),
            Column::left("maker"),
            Column::left("part number"),
            Column::right("size"),
            Column::left("type"),
            Column::right("rated MT/s"),
            Column::right("running MT/s"),
        ]);
        for m in &s.memory {
            t.row([
                opt(&m.slot),
                opt(&m.manufacturer),
                opt(&m.part_number),
                gib(m.capacity_bytes),
                opt(&m.memory_type),
                m.rated_speed_mts.map(|v| v.to_string()).unwrap_or_default(),
                m.configured_speed_mts.map(|v| v.to_string()).unwrap_or_default(),
            ]);
        }
        out.push_str(&t.render());
    }

    if !s.gpus.is_empty() {
        out.push_str("\nGraphics\n");
        let mut t =
            Table::new(vec![Column::left("name"), Column::right("vram"), Column::left("board"), Column::left("kind")]);
        for g in &s.gpus {
            t.row(gpu_line(g));
        }
        out.push_str(&t.render());
    }

    if !s.disks.is_empty() {
        out.push_str("\nDrives\n");
        let mut t = Table::new(vec![
            Column::left("model"),
            Column::right("size"),
            Column::left("bus"),
            Column::left("media"),
            Column::left("firmware"),
        ]);
        for d in &s.disks {
            t.row(disk_line(d));
        }
        out.push_str(&t.render());
    }

    if !s.pci.is_empty() {
        out.push_str(&format!("\nPCI devices that may be separate parts ({})\n", s.pci.len()));
        let mut t = Table::new(vec![Column::left("class"), Column::left("name").max(60), Column::left("where")]);
        for d in &s.pci {
            t.row([
                d.class.clone(),
                d.name.clone(),
                if d.onboard { "onboard".to_string() } else { "card".to_string() },
            ]);
        }
        out.push_str(&t.render());
    }

    if !s.usb.is_empty() {
        out.push_str(&format!("\nInternal USB devices ({})\n", s.usb.len()));
        let mut t = Table::new(vec![Column::left("id"), Column::left("name").max(60), Column::left("maker")]);
        for d in &s.usb {
            t.row([format!("{:04x}:{:04x}", d.vid, d.pid), d.name.clone(), opt(&d.manufacturer)]);
        }
        out.push_str(&t.render());
    }

    if !s.power_supplies.is_empty() {
        out.push_str("\nPower supplies reported by the firmware\n");
        for p in &s.power_supplies {
            let watts = p.max_power_watts.map(|w| format!(" ({w} W)")).unwrap_or_default();
            out.push_str(&format!("  {} {}{watts}\n", opt(&p.manufacturer), opt(&p.model)));
        }
    }
    if !s.optical.is_empty() {
        out.push_str("\nOptical drives\n");
        for o in &s.optical {
            out.push_str(&format!("  {}\n", o.model));
        }
    }
    if !s.warnings.is_empty() {
        out.push_str("\nWarnings\n");
        for w in &s.warnings {
            out.push_str(&format!("  {w}\n"));
        }
    }
    out
}

/// The identified components as a table; `queries` adds the search plan of each part.
fn identify_text(components: &[Component], queries: bool) -> String {
    let mut t = Table::new(vec![
        Column::left("id"),
        Column::left("kind"),
        Column::right("qty"),
        Column::left("name").max(52),
        Column::left("identity"),
        Column::left("status"),
        Column::left("detail").max(60),
    ]);
    for c in components {
        let status = c.skip.map_or("priceable", skip_text);
        t.row([
            c.id.as_str().to_string(),
            c.kind.key().to_string(),
            c.quantity.to_string(),
            c.name.clone(),
            format!("{:?}", c.identity),
            status.to_string(),
            c.summary.clone(),
        ]);
    }
    let mut out = t.render();
    if queries {
        out.push('\n');
        for c in components.iter().filter(|c| c.is_priceable()) {
            out.push_str(&format!("{}\n", c.id.as_str()));
            for q in wmpcw_identify::search_plan(c) {
                out.push_str(&format!("  {:<10} {}\n", format!("{:?}", q.kind), q.text));
            }
        }
    }
    let priceable = components.iter().filter(|c| c.is_priceable()).count();
    out.push_str(&format!("\n{} components, {} to be priced\n", components.len(), priceable));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::hardware::{RawCpu, RawMemoryModule};

    fn snapshot() -> HardwareSnapshot {
        HardwareSnapshot {
            cpus: vec![RawCpu {
                brand: "AMD Ryzen 5 5600X 6-Core Processor".into(),
                cores: Some(6),
                threads: Some(12),
                socket: Some("AM4".into()),
                ..RawCpu::default()
            }],
            memory: vec![RawMemoryModule {
                capacity_bytes: 16 << 30,
                memory_type: Some("DDR4".into()),
                ..RawMemoryModule::default()
            }],
            disks: vec![RawDisk {
                model: "Samsung SSD 970 EVO Plus 1TB".into(),
                size_bytes: 1_000_204_886_016,
                ..Default::default()
            }],
            warnings: vec!["something small".into()],
            ..HardwareSnapshot::default()
        }
    }

    #[test]
    fn scan_text_lists_the_parts() {
        let text = scan_text(&snapshot());
        assert!(text.contains("6 cores / 12 threads, socket AM4"), "{text}");
        assert!(text.contains("16 GiB"));
        assert!(text.contains("1.00 TB"));
        assert!(text.contains("something small"));
        assert!(text.lines().all(|l| l == l.trim_end()));
    }

    #[test]
    fn identify_text_has_a_status_per_part() {
        let components = wmpcw_identify::identify(&snapshot());
        let text = identify_text(&components, true);
        assert!(text.contains("cpu-0"), "{text}");
        assert!(text.contains("priceable"));
        assert!(text.contains("to be priced"));
    }

    #[test]
    fn sizes_use_the_right_units() {
        assert_eq!(gib(32 << 30), "32 GiB");
        assert_eq!(size_decimal(500_107_862_016), "500 GB");
        assert_eq!(size_decimal(2_000_398_934_016), "2.00 TB");
    }
}

//! Scans this PC and prints the snapshot as pretty JSON, then the timings.
//!
//! `cargo run -p wmpcw-hardware --example scan [-- --repeat N]`
//! With `--repeat N` the scan runs N more times and the wall-clock times are listed.

use std::time::Instant;

fn main() {
    let repeat: usize =
        std::env::args().skip_while(|a| a != "--repeat").nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);

    let start = Instant::now();
    let (snapshot, timings) = wmpcw_hardware::scan_with_timings();
    let wall = start.elapsed().as_secs_f64() * 1000.0;

    match serde_json::to_string_pretty(&snapshot) {
        Ok(json) => println!("{json}"),
        Err(e) => eprintln!("could not serialise the snapshot: {e}"),
    }
    let (deflated, inflated) = wmpcw_hardware::ids::table_sizes();
    eprintln!("first scan: {wall:.1} ms wall clock (includes inflating the id tables)");
    eprintln!("{timings:#?}");
    eprintln!("id tables: {deflated} bytes embedded, {inflated} bytes inflated");

    if repeat > 0 {
        let mut times = Vec::with_capacity(repeat);
        for _ in 0..repeat {
            let start = Instant::now();
            let (_, t) = wmpcw_hardware::scan_with_timings();
            times.push((start.elapsed().as_secs_f64() * 1000.0, t));
        }
        for (wall, t) in &times {
            eprintln!(
                "repeat: {wall:6.1} ms | smbios {:.1} cpuid {:.1} pci {:.1} usb {:.1} dxgi {:.1} storage {:.1} merge {:.2}",
                t.smbios_ms, t.cpuid_ms, t.pci_ms, t.usb_ms, t.dxgi_ms, t.storage_ms, t.merge_ms
            );
        }
    }
}

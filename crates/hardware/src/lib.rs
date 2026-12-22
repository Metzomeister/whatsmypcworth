//! Native hardware scanner.
//!
//! CONTRACT: signature is fixed (docs/ARCHITECTURE.md, "wmpcw-hardware").
//!
//! Sources (Windows, no WMI, no administrator rights), each read in its own thread:
//! raw SMBIOS + CPUID, SetupAPI PCI (+ display driver keys), SetupAPI USB, DXGI, storage
//! IOCTLs. Names for PCI/USB ids come from tables generated at build time from trimmed
//! copies of `pci.ids` / `usb.ids` in `data/`. Serial numbers, UUIDs, container ids and
//! device instance ids are never read into the result.

pub mod classify;
pub mod cpu;
pub mod ids;
pub mod known;
pub mod smbios;
pub mod storage;
#[cfg(windows)]
mod win;

use std::time::Instant;
use wmpcw_model::HardwareSnapshot;

/// How long each source took during one scan, in milliseconds (sources run in parallel, so
/// the total is close to the slowest one).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanTimings {
    pub total_ms: f32,
    pub smbios_ms: f32,
    pub cpuid_ms: f32,
    pub pci_ms: f32,
    pub usb_ms: f32,
    pub dxgi_ms: f32,
    pub storage_ms: f32,
    /// Inflating the PCI/USB name tables.
    pub id_tables_ms: f32,
    /// Combining and classifying the facts after all sources finished.
    pub merge_ms: f32,
}

/// Reads the installed hardware. Blocking, takes well under 100 ms, needs no administrator
/// rights, never panics: whatever cannot be read is left out and noted in
/// `HardwareSnapshot::warnings`. On operating systems other than Windows the snapshot is
/// empty apart from a warning.
pub fn scan() -> HardwareSnapshot {
    scan_with_timings().0
}

/// [`scan`] plus the time each source took.
pub fn scan_with_timings() -> (HardwareSnapshot, ScanTimings) {
    let start = Instant::now();
    let (mut snapshot, mut timings) = platform_scan();
    let total = elapsed_ms(start);
    snapshot.scan_ms = total;
    timings.total_ms = total;
    log::debug!("hardware scan: {timings:?}, {} warning(s)", snapshot.warnings.len());
    (snapshot, timings)
}

fn elapsed_ms(start: Instant) -> f32 {
    start.elapsed().as_secs_f32() * 1000.0
}

#[cfg(not(windows))]
fn platform_scan() -> (HardwareSnapshot, ScanTimings) {
    let snapshot = HardwareSnapshot {
        warnings: vec!["hardware detection is only available on Windows".to_owned()],
        ..HardwareSnapshot::default()
    };
    (snapshot, ScanTimings::default())
}

#[cfg(windows)]
fn platform_scan() -> (HardwareSnapshot, ScanTimings) {
    windows_scan::run()
}

#[cfg(windows)]
mod windows_scan {
    use super::{ScanTimings, elapsed_ms};
    use crate::classify::{self, PciPath, SlotInfo};
    use crate::smbios::SmbiosInfo;
    use crate::win::{self, DxgiAdapter, PciFunction, UsbDevice};
    use crate::{cpu, ids, known, smbios};
    use std::collections::{HashMap, HashSet};
    use std::thread::{Builder, Scope, ScopedJoinHandle};
    use std::time::Instant;
    use wmpcw_model::HardwareSnapshot;
    use wmpcw_model::hardware::{RawCpu, RawDisk, RawGpu, RawOptical, RawPciDevice, RawUsbDevice};

    type Timed<T> = (T, f32);

    fn timed<T>(job: fn() -> T) -> Timed<T> {
        let start = Instant::now();
        let value = job();
        (value, elapsed_ms(start))
    }

    /// A source running in its own thread, or (if the thread could not be started) its
    /// result computed in place.
    enum Job<'s, T> {
        Thread(ScopedJoinHandle<'s, Timed<T>>),
        Done(Timed<T>),
    }

    fn start<'s, T: Send + 's>(scope: &'s Scope<'s, '_>, name: &str, job: fn() -> T) -> Job<'s, T> {
        match Builder::new().name(format!("hwscan-{name}")).spawn_scoped(scope, move || timed(job)) {
            Ok(handle) => Job::Thread(handle),
            Err(_) => Job::Done(timed(job)),
        }
    }

    fn finish<T>(job: Job<'_, T>, what: &str, warnings: &mut Vec<String>) -> Option<Timed<T>> {
        match job {
            Job::Done(v) => Some(v),
            Job::Thread(handle) => match handle.join() {
                Ok(v) => Some(v),
                Err(_) => {
                    warnings.push(format!("reading the {what} failed unexpectedly"));
                    None
                }
            },
        }
    }

    type Storage = (Vec<RawDisk>, Vec<String>, Vec<RawOptical>);

    fn storage_job() -> Storage {
        let (disks, warnings) = win::disks();
        (disks, warnings, win::optical_drives())
    }

    struct CpuFacts {
        id: Option<cpu::CpuId>,
        counts: Option<(u32, u32)>,
    }

    fn cpu_job() -> CpuFacts {
        CpuFacts { id: cpu::read(), counts: win::core_counts() }
    }

    pub fn run() -> (HardwareSnapshot, ScanTimings) {
        let mut warnings = Vec::new();
        let mut timings = ScanTimings::default();
        let (pci, usb, dxgi, storage, tables, smbios_raw, cpu_facts) = std::thread::scope(|scope| {
            let pci = start(scope, "pci", win::pci_functions);
            let usb = start(scope, "usb", win::usb_devices);
            let dxgi = start(scope, "dxgi", win::dxgi_adapters);
            let storage = start(scope, "storage", storage_job);
            let tables = start(scope, "ids", ids::warm_up);
            // SMBIOS and CPUID take well under a millisecond: this thread does them.
            let smbios_raw = timed(win::read_smbios);
            let cpu_facts = timed(cpu_job);
            (
                finish(pci, "PCI devices", &mut warnings),
                finish(usb, "USB devices", &mut warnings),
                finish(dxgi, "graphics adapters", &mut warnings),
                finish(storage, "drives", &mut warnings),
                finish(tables, "PCI/USB name tables", &mut warnings),
                smbios_raw,
                cpu_facts,
            )
        });
        let merge_start = Instant::now();

        timings.smbios_ms = smbios_raw.1;
        let smbios = match smbios_raw.0.and_then(|raw| smbios::parse_raw_smbios_data(&raw).map_err(|e| e.to_string())) {
            Ok(info) => info,
            Err(e) => {
                warnings.push(e);
                SmbiosInfo::default()
            }
        };
        warnings.extend(smbios.warnings.iter().cloned());

        timings.cpuid_ms = cpu_facts.1;
        if let Some((ok, ms)) = tables {
            timings.id_tables_ms = ms;
            if !ok {
                warnings.push("the PCI/USB name tables are damaged; device names may be missing".to_owned());
            }
        }

        let mut snapshot = HardwareSnapshot {
            cpus: cpus(&smbios, cpu_facts.0, &mut warnings),
            board: smbios.board.clone(),
            system: smbios.system.clone().filter(|s| {
                s.manufacturer.is_some() || s.product_name.is_some() || s.family.is_some() || s.chassis_type.is_some()
            }),
            memory: smbios.memory.clone(),
            power_supplies: smbios.power_supplies.clone(),
            ..HardwareSnapshot::default()
        };
        if snapshot.board.is_none() {
            warnings.push("the mainboard could not be identified from the firmware tables".to_owned());
        }
        if snapshot.memory.is_empty() {
            warnings.push("no memory modules were found in the firmware tables".to_owned());
        }

        let adapters = match dxgi {
            Some((Ok(a), ms)) => {
                timings.dxgi_ms = ms;
                a
            }
            Some((Err(e), ms)) => {
                timings.dxgi_ms = ms;
                warnings.push(e);
                Vec::new()
            }
            None => Vec::new(),
        };

        match pci {
            Some((Ok(functions), ms)) => {
                timings.pci_ms = ms;
                let board_vendor = smbios.board.as_ref().and_then(|b| classify::board_pci_vendor(&b.manufacturer));
                let (gpus, devices) = classify_pci(&functions, &smbios, &adapters, board_vendor);
                snapshot.gpus = gpus;
                snapshot.pci = devices;
            }
            Some((Err(e), ms)) => {
                timings.pci_ms = ms;
                warnings.push(e);
                snapshot.gpus = gpus_from_dxgi(&adapters);
            }
            None => snapshot.gpus = gpus_from_dxgi(&adapters),
        }
        if snapshot.gpus.is_empty() {
            // e.g. a display adapter whose PCI function is hidden from this user
            snapshot.gpus = gpus_from_dxgi(&adapters);
        }
        if snapshot.gpus.is_empty() {
            warnings.push("no graphics adapter was found".to_owned());
        }

        match usb {
            Some((Ok(devices), ms)) => {
                timings.usb_ms = ms;
                snapshot.usb = usb_list(&devices);
            }
            Some((Err(e), ms)) => {
                timings.usb_ms = ms;
                warnings.push(e);
            }
            None => {}
        }

        if let Some(((disks, disk_warnings, optical), ms)) = storage {
            timings.storage_ms = ms;
            snapshot.disks = disks;
            snapshot.optical = optical;
            warnings.extend(disk_warnings);
        }
        if snapshot.disks.is_empty() {
            warnings.push("no internal drive was found".to_owned());
        }

        warnings.dedup();
        snapshot.warnings = warnings;
        timings.merge_ms = elapsed_ms(merge_start);
        (snapshot, timings)
    }

    fn cpus(smbios: &SmbiosInfo, facts: CpuFacts, warnings: &mut Vec<String>) -> Vec<RawCpu> {
        let id = facts.id;
        let from_cpuid = |brand_fallback: Option<&str>, vendor_fallback: Option<&str>| RawCpu {
            brand: id
                .as_ref()
                .and_then(|i| i.brand.clone())
                .or_else(|| brand_fallback.map(str::to_owned))
                .unwrap_or_default(),
            vendor: id
                .as_ref()
                .map(|i| i.vendor.clone())
                .filter(|v| !v.is_empty())
                .or_else(|| vendor_fallback.map(str::to_owned))
                .unwrap_or_default(),
            family: id.as_ref().map_or(0, |i| i.family),
            model: id.as_ref().map_or(0, |i| i.model),
            stepping: id.as_ref().map_or(0, |i| i.stepping),
            ..RawCpu::default()
        };
        let mut out: Vec<RawCpu> = smbios
            .processors
            .iter()
            .map(|p| RawCpu {
                socket: p.socket.clone(),
                cores: p.cores,
                threads: p.threads,
                ..from_cpuid(p.version.as_deref(), p.manufacturer.as_deref())
            })
            .collect();
        if out.is_empty() {
            out.push(from_cpuid(None, None));
        }
        // Counts from Windows when the firmware has none (single socket only: Windows counts
        // the whole machine).
        if let (Some((cores, threads)), [single]) = (facts.counts, out.as_mut_slice()) {
            single.cores = single.cores.or(Some(cores));
            single.threads = single.threads.or(Some(threads));
        }
        out.retain(|c| !c.brand.is_empty() || !c.vendor.is_empty());
        if out.is_empty() {
            warnings.push("the processor could not be identified".to_owned());
        }
        out
    }

    /// Splits PCI functions into graphics adapters and other possible parts.
    fn classify_pci(
        functions: &[PciFunction],
        smbios: &SmbiosInfo,
        adapters: &[DxgiAdapter],
        board_vendor: Option<u16>,
    ) -> (Vec<RawGpu>, Vec<RawPciDevice>) {
        // Bus number of every function by its location, to match slot addresses.
        let bus_by_path: HashMap<(u32, Vec<(u8, u8)>), u8> = functions
            .iter()
            .filter_map(|f| Some(((f.path.as_ref()?.root, f.path.as_ref()?.hops.clone()), f.bus?)))
            .collect();
        // (bus, device, function) of every present function, to check the firmware's slot table.
        let present: HashSet<(u8, u8, u8)> = functions
            .iter()
            .filter_map(|f| {
                let &(device, function) = f.path.as_ref()?.hops.last()?;
                Some((f.bus?, device, function))
            })
            .collect();
        let slots = SlotInfo::checked(&smbios.slots, &|b, d, f| present.contains(&(b, d, f)));
        let displays: Vec<&PciFunction> = functions
            .iter()
            .filter(|f| classify::is_display(f.class_code, f.setup_class.as_deref()))
            .filter(|f| !classify::is_software_adapter(f.ids.vendor, f.ids.device))
            .collect();

        // One graphics card per physical device: older dual-head cards expose a second display
        // function (class 03 80) next to the first one.
        let gpus = displays
            .iter()
            .filter(|f| {
                !displays.iter().any(|d| match (&d.path, &f.path) {
                    (Some(a), Some(b)) => a.same_device(b) && a.hops.last() < b.hops.last(),
                    _ => false,
                })
            })
            .map(|f| gpu_from(f, adapters))
            .collect();

        let mut devices: Vec<RawPciDevice> = functions
            .iter()
            .filter(|f| !classify::is_display(f.class_code, f.setup_class.as_deref()))
            .filter(|f| {
                // Extra functions of a graphics card (HDMI audio, USB-C) belong to the card.
                !displays.iter().any(|d| match (&d.path, &f.path) {
                    (Some(a), Some(b)) => a.same_device(b),
                    _ => false,
                })
            })
            .filter_map(|f| {
                let kind = classify::pci_kind(f.class_code, f.setup_class.as_deref(), f.ids.vendor)?;
                let bus_of = |n: usize| -> Option<u8> {
                    let path = f.path.as_ref()?;
                    bus_by_path.get(&(path.root, path.hops.get(..n)?.to_vec())).copied()
                };
                let onboard = classify::is_onboard(f.path.as_ref(), &slots, &bus_of, &f.ids, false, board_vendor)
                    || (!slots.usable() && classify::is_wifi_module(f.class_code, &f.ids));
                let names = ids::pci_names(f.ids.vendor, f.ids.device, f.ids.subsys_vendor, f.ids.subsys_device);
                let details = f.details.as_ref();
                Some(RawPciDevice {
                    class: f.setup_class.clone().unwrap_or_else(|| "Unknown".to_owned()),
                    name: details
                        .and_then(|d| d.name.clone())
                        .or_else(|| names.device.map(str::to_owned))
                        .unwrap_or_else(|| format!("PCI device {:04X}:{:04X}", f.ids.vendor, f.ids.device)),
                    manufacturer: details.and_then(|d| d.manufacturer.clone()).filter(|m| {
                        classify::is_real_manufacturer(m, details.and_then(|d| d.name.as_deref()), f.ids.vendor)
                    }),
                    ids: f.ids,
                    onboard,
                    vendor_name: names.vendor.map(str::to_owned),
                    device_name: names.device.map(str::to_owned),
                    subsystem_name: names.subsystem.map(str::to_owned),
                    kind_hint: Some(kind),
                })
            })
            .collect();
        devices.sort_by_key(|d| (d.onboard, d.ids.vendor, d.ids.device, d.ids.subsys_vendor, d.ids.subsys_device));
        (gpus, devices)
    }

    fn matching_adapter<'a>(adapters: &'a [DxgiAdapter], f: &PciFunction) -> Option<&'a DxgiAdapter> {
        let same_chip = |a: &&DxgiAdapter| a.vendor == f.ids.vendor && a.device == f.ids.device;
        adapters
            .iter()
            .filter(same_chip)
            .find(|a| a.subsys_vendor == f.ids.subsys_vendor && a.subsys_device == f.ids.subsys_device)
            .or_else(|| adapters.iter().find(same_chip))
    }

    fn gpu_from(f: &PciFunction, adapters: &[DxgiAdapter]) -> RawGpu {
        let adapter = matching_adapter(adapters, f);
        let driver = f.details.as_ref().and_then(|d| d.driver.as_ref());
        let names = ids::pci_names(f.ids.vendor, f.ids.device, f.ids.subsys_vendor, f.ids.subsys_device);
        // Without a graphics driver every Windows source says `Microsoft Basic Display
        // Adapter`; the PCI database then names the chip instead.
        let real = |n: &String| !classify::is_generic_gpu_name(n, f.ids.vendor);
        let name = adapter
            .map(|a| a.description.clone())
            .filter(real)
            .or_else(|| driver.and_then(|d| d.adapter_string.clone()).filter(real))
            .or_else(|| f.details.as_ref().and_then(|d| d.name.clone()).filter(real))
            .or_else(|| names.device.map(str::to_owned))
            .unwrap_or_else(|| format!("Graphics adapter {:04X}:{:04X}", f.ids.vendor, f.ids.device));
        let vram_bytes =
            driver.and_then(|d| d.vram_bytes).or_else(|| adapter.map(|a| a.dedicated_bytes).filter(|&b| b > 0));
        let integrated = classify::is_integrated_gpu(f.path.as_ref(), f.ids.vendor, &name);
        RawGpu {
            name,
            ids: Some(f.ids),
            vram_bytes,
            chip_name: names.device.map(str::to_owned),
            board_vendor: board_vendor_name(f.ids.subsys_vendor, names.subsystem_vendor),
            card_name: names.subsystem.map(str::to_owned),
            integrated,
        }
    }

    fn board_vendor_name(subsys_vendor: u16, db_name: Option<&'static str>) -> Option<String> {
        if subsys_vendor == 0 {
            return None;
        }
        classify::board_partner(subsys_vendor).or(db_name).map(str::to_owned)
    }

    /// Graphics adapters from DXGI alone (when the PCI enumeration failed).
    fn gpus_from_dxgi(adapters: &[DxgiAdapter]) -> Vec<RawGpu> {
        adapters
            .iter()
            .filter(|a| !a.software && !classify::is_software_adapter(a.vendor, a.device))
            .map(|a| {
                let names = ids::pci_names(a.vendor, a.device, a.subsys_vendor, a.subsys_device);
                let name = Some(a.description.clone())
                    .filter(|n| !classify::is_generic_gpu_name(n, a.vendor))
                    .or_else(|| names.device.map(str::to_owned))
                    .unwrap_or_else(|| format!("Graphics adapter {:04X}:{:04X}", a.vendor, a.device));
                RawGpu {
                    ids: Some(wmpcw_model::hardware::PciIds {
                        vendor: a.vendor,
                        device: a.device,
                        subsys_vendor: a.subsys_vendor,
                        subsys_device: a.subsys_device,
                        revision: 0,
                    }),
                    vram_bytes: Some(a.dedicated_bytes).filter(|&b| b > 0),
                    chip_name: names.device.map(str::to_owned),
                    board_vendor: board_vendor_name(a.subsys_vendor, names.subsystem_vendor),
                    card_name: names.subsystem.map(str::to_owned),
                    integrated: classify::is_integrated_gpu(None::<&PciPath>, a.vendor, &name),
                    name,
                }
            })
            .collect()
    }

    fn usb_list(devices: &[UsbDevice]) -> Vec<RawUsbDevice> {
        let mut out: Vec<RawUsbDevice> = devices
            .iter()
            .filter(|d| d.internal)
            .map(|d| {
                let (db_vendor, db_product) = ids::usb_names(d.id.vid, d.id.pid);
                let known = known::lookup(d.id.vid, d.id.pid);
                let name = d
                    .product
                    .clone()
                    .or_else(|| db_product.map(str::to_owned))
                    .or_else(|| d.driver_name.clone())
                    .or_else(|| known.map(|k| format!("{} {}", k.vendor, k.model)))
                    .unwrap_or_else(|| format!("USB device {:04X}:{:04X}", d.id.vid, d.id.pid));
                RawUsbDevice {
                    vid: d.id.vid,
                    pid: d.id.pid,
                    name,
                    manufacturer: db_vendor.map(str::to_owned).or_else(|| d.manufacturer.clone()),
                    known: known.map(known::KnownUsb::to_known_device),
                }
            })
            .collect();
        out.sort_by(|a, b| (a.vid, a.pid, &a.name).cmp(&(b.vid, b.pid, &b.name)));
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::smbios::Slot;
        use crate::win::{DisplayDriver, PciDetails};
        use wmpcw_model::hardware::PciIds;

        fn function(path: &str, bus: u8, class: (u8, u8), ids: (u16, u16, u16, u16), name: &str) -> PciFunction {
            PciFunction {
                ids: PciIds { vendor: ids.0, device: ids.1, subsys_vendor: ids.2, subsys_device: ids.3, revision: 0 },
                class_code: Some((class.0, class.1, Some(0))),
                setup_class: None,
                path: PciPath::parse(path),
                bus: Some(bus),
                details: Some(PciDetails {
                    name: Some(name.to_owned()),
                    manufacturer: None,
                    driver: Some(DisplayDriver::default()),
                }),
            }
        }

        /// A board like this PC: x16 slot J6B2 = root port 00:01.0, x1 slot = 00:1C.3.
        fn board(slots: Vec<Slot>) -> SmbiosInfo {
            SmbiosInfo { slots, ..SmbiosInfo::default() }
        }

        fn pc_functions() -> Vec<PciFunction> {
            vec![
                function("PCIROOT(0)#PCI(0100)", 0, (6, 4), (0x8086, 0xa70d, 0, 0), "root port"),
                function("PCIROOT(0)#PCI(1C02)", 0, (6, 4), (0x8086, 0x7a3a, 0, 0), "root port"),
                function("PCIROOT(0)#PCI(1C03)", 0, (6, 4), (0x8086, 0x7a3b, 0, 0), "root port"),
                // Graphics card with its HDMI audio function.
                function(
                    "PCIROOT(0)#PCI(0100)#PCI(0000)",
                    1,
                    (3, 0),
                    (0x1002, 0x7550, 0x1043, 0x061a),
                    "Microsoft Basic Display Adapter",
                ),
                function("PCIROOT(0)#PCI(0100)#PCI(0001)", 1, (4, 3), (0x1002, 0xab40, 0x1043, 0x061a), "HD Audio"),
                // Onboard NIC behind a non-slot root port, sound card in the x1 slot.
                function("PCIROOT(0)#PCI(1C02)#PCI(0000)", 9, (2, 0), (0x10ec, 0x8125, 0x1458, 0xe000), "Realtek NIC"),
                function(
                    "PCIROOT(0)#PCI(1C03)#PCI(0000)",
                    10,
                    (4, 3),
                    (0x1102, 0x0012, 0x1102, 0x0051),
                    "Sound Blaster",
                ),
            ]
        }

        #[test]
        fn cards_onboard_devices_and_driverless_gpu() {
            let slot = |device, function| Slot { designation: None, segment: 0, bus: 0, device, function };
            let smbios = board(vec![slot(1, 0), slot(0x1c, 3)]);
            let (gpus, devices) = classify_pci(&pc_functions(), &smbios, &[], Some(0x1458));
            assert_eq!(gpus.len(), 1);
            assert_eq!(gpus[0].name, "Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]", "no driver: chip name");
            assert_eq!(gpus[0].card_name.as_deref(), Some("Prime Radeon RX 9070 XT OC Edition"));
            assert!(!gpus[0].integrated);
            let summary: Vec<(&str, bool)> = devices.iter().map(|d| (d.name.as_str(), d.onboard)).collect();
            assert_eq!(summary, [("Sound Blaster", false), ("Realtek NIC", true)], "HDMI audio belongs to the card");
        }

        #[test]
        fn zeroed_slot_table_does_not_hide_cards() {
            let zero = Slot { designation: None, segment: 0, bus: 0, device: 0, function: 0 };
            let smbios = board(vec![zero.clone(), zero]);
            let (_, devices) = classify_pci(&pc_functions(), &smbios, &[], Some(0x1458));
            let card = devices.iter().find(|d| d.name == "Sound Blaster").expect("card");
            assert!(!card.onboard, "an untrusted slot table must not make a card onboard");
            let nic = devices.iter().find(|d| d.name == "Realtek NIC").expect("nic");
            assert!(nic.onboard, "subsystem vendor = board vendor");
        }

        #[test]
        fn second_display_function_is_not_a_second_card() {
            let mut functions = pc_functions();
            functions.push(function(
                "PCIROOT(0)#PCI(0100)#PCI(0002)",
                1,
                (3, 0x80),
                (0x1002, 0x7551, 0x1043, 0x061a),
                "secondary head",
            ));
            let (gpus, _) = classify_pci(&functions, &SmbiosInfo::default(), &[], None);
            assert_eq!(gpus.len(), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_never_panics_and_has_no_private_data() {
        let (snapshot, timings) = scan_with_timings();
        assert!(snapshot.scan_ms > 0.0);
        assert!(timings.total_ms >= timings.merge_ms);
        if cfg!(not(windows)) {
            assert_eq!(snapshot.warnings.len(), 1);
        }
        // The snapshot structs have no place for serials or ids; check the text anyway.
        let text = format!("{snapshot:?}").to_ascii_uppercase();
        for marker in ["PCI\\VEN_", "USB\\VID_", "&SUBSYS_", "&REV_", "FFFF-FFFF", "{0000"] {
            assert!(!text.contains(marker), "{marker} leaked into the snapshot");
        }
    }
}

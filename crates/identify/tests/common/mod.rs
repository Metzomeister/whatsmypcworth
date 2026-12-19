//! Shared test helpers: corpus-style raw fields -> `HardwareSnapshot`.
#![allow(dead_code)]

use serde_json::Value;
use wmpcw_model::hardware::{DiskBus, PciIds, RawBoard, RawCpu, RawDisk, RawGpu, RawMemoryModule, RawSystem};
use wmpcw_model::{ComponentKind, HardwareSnapshot};

pub fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

pub fn u(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}

/// `PCI\VEN_10DE&DEV_2484&SUBSYS_38901462&REV_A1\...` -> ids.
pub fn pnp(id: &str) -> Option<PciIds> {
    let hex = |key: &str, len: usize| -> Option<u32> {
        let at = id.find(key)? + key.len();
        u32::from_str_radix(id.get(at..at + len)?, 16).ok()
    };
    let subsys = hex("SUBSYS_", 8)?;
    Some(PciIds {
        vendor: u16::try_from(hex("VEN_", 4)?).ok()?,
        device: u16::try_from(hex("DEV_", 4)?).ok()?,
        subsys_vendor: u16::try_from(subsys & 0xFFFF).ok()?,
        subsys_device: u16::try_from(subsys >> 16).ok()?,
        revision: u8::try_from(hex("REV_", 2).unwrap_or(0)).ok()?,
    })
}

pub fn snapshot(kind: &str, raw: &Value) -> (HardwareSnapshot, ComponentKind) {
    let mut snap = HardwareSnapshot::default();
    let k = match kind {
        "cpu" => {
            snap.cpus.push(RawCpu {
                brand: s(raw, "Name").unwrap_or_default(),
                vendor: s(raw, "Manufacturer").unwrap_or_default(),
                ..Default::default()
            });
            ComponentKind::Cpu
        }
        "gpu" => {
            snap.gpus.push(RawGpu {
                name: s(raw, "Name").unwrap_or_default(),
                ids: s(raw, "PNPDeviceID").as_deref().and_then(pnp),
                vram_bytes: u(raw, "VRAMBytes"),
                board_vendor: s(raw, "BoardVendor"),
                card_name: s(raw, "CardName"),
                ..Default::default()
            });
            ComponentKind::Gpu
        }
        "board" => {
            snap.board = Some(RawBoard {
                manufacturer: s(raw, "Manufacturer").unwrap_or_default(),
                product: s(raw, "Product").unwrap_or_default(),
                version: None,
            });
            snap.system = s(raw, "SystemProduct").map(|p| RawSystem { product_name: Some(p), ..Default::default() });
            ComponentKind::Motherboard
        }
        "ram" => {
            let n = u(raw, "Modules").unwrap_or(1);
            for i in 0..n {
                snap.memory.push(RawMemoryModule {
                    slot: Some(format!("DIMM {i}")),
                    manufacturer: s(raw, "Manufacturer"),
                    part_number: s(raw, "PartNumber"),
                    capacity_bytes: u(raw, "ModuleGB").unwrap_or(0) << 30,
                    memory_type: s(raw, "DDR"),
                    rated_speed_mts: u(raw, "Speed").and_then(|x| u32::try_from(x).ok()),
                    form_factor: Some("DIMM".into()),
                    ..Default::default()
                });
            }
            ComponentKind::Memory
        }
        _ => {
            let bus = match s(raw, "BusType").as_deref() {
                Some("NVMe") => DiskBus::Nvme,
                Some("SATA") => DiskBus::Sata,
                Some("USB") => DiskBus::Usb,
                _ => DiskBus::Other,
            };
            snap.disks.push(RawDisk {
                model: s(raw, "Model").unwrap_or_default(),
                size_bytes: u(raw, "SizeBytes").unwrap_or(0),
                bus,
                ..Default::default()
            });
            ComponentKind::Storage
        }
    };
    (snap, k)
}

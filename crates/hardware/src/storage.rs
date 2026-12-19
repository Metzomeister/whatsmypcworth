//! Pure decoding of the storage IOCTL replies (`STORAGE_DEVICE_DESCRIPTOR`,
//! `DEVICE_SEEK_PENALTY_DESCRIPTOR`, `DISK_GEOMETRY_EX`) and the drive filter.
//!
//! The serial number offset of the device descriptor is deliberately never read.

use wmpcw_model::hardware::{DiskBus, DiskMedia, RawDisk};

/// Model-level fields of a `STORAGE_DEVICE_DESCRIPTOR`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceDescriptor {
    /// SCSI peripheral device type: 0 = disk, 5 = CD/DVD.
    pub device_type: u8,
    pub removable: bool,
    pub vendor: Option<String>,
    pub product: Option<String>,
    pub revision: Option<String>,
    /// `STORAGE_BUS_TYPE`.
    pub bus_type: u32,
}

fn u32_at(buf: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

fn u64_at(buf: &[u8], off: usize) -> Option<u64> {
    let b: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(b))
}

/// NUL-terminated ASCII string at `off` (0 = absent), trimmed.
fn c_string(buf: &[u8], off: u32) -> Option<String> {
    let off = usize::try_from(off).ok().filter(|&o| o != 0)?;
    let rest = buf.get(off..)?;
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    let s: String = rest.get(..end)?.iter().map(|&b| char::from(b)).collect();
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// Decodes the reply of `IOCTL_STORAGE_QUERY_PROPERTY(StorageDeviceProperty)`.
/// `buf` must be cut to the number of bytes the call returned.
pub fn parse_device_descriptor(buf: &[u8]) -> Option<DeviceDescriptor> {
    // Version, Size, DeviceType, DeviceTypeModifier, RemovableMedia, CommandQueueing,
    // VendorIdOffset @12, ProductIdOffset @16, ProductRevisionOffset @20,
    // SerialNumberOffset @24 (never read), BusType @28.
    let device_type = *buf.get(8)?;
    let removable = *buf.get(10)? != 0;
    let bus_type = u32_at(buf, 28)?;
    Some(DeviceDescriptor {
        device_type,
        removable,
        vendor: c_string(buf, u32_at(buf, 12)?),
        product: c_string(buf, u32_at(buf, 16)?),
        revision: c_string(buf, u32_at(buf, 20)?),
        bus_type,
    })
}

/// Decodes `DEVICE_SEEK_PENALTY_DESCRIPTOR.IncursSeekPenalty`.
pub fn parse_seek_penalty(buf: &[u8]) -> Option<bool> {
    buf.get(8).map(|&b| b != 0)
}

/// Decodes `DISK_GEOMETRY_EX.DiskSize` (after the 24-byte `DISK_GEOMETRY`).
pub fn parse_disk_size(buf: &[u8]) -> Option<u64> {
    u64_at(buf, 24).filter(|&s| s > 0)
}

/// What to do with a drive of a given bus type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusVerdict {
    Keep(DiskBus),
    /// Kept, but worth a warning (RAID volumes hide the real drives).
    KeepWithWarning(DiskBus),
    /// External, virtual or removable: not a part of the PC.
    Drop,
}

/// `STORAGE_BUS_TYPE` -> verdict: 3 ATA / 11 SATA / 17 NVMe / 10 SAS are drives inside the
/// PC; 8 RAID with a warning; 1 SCSI, 2 ATAPI, 5 SSA, 18 SCM and 19 UFS are internal drives of
/// other kinds. Not parts of this PC: 4 IEEE 1394 (external FireWire drives), 6 Fibre
/// Channel, 9 iSCSI and 20 NVMe over Fabrics (storage on another machine), 7 USB, 12 SD,
/// 13 MMC, 14/15 virtual disks, 16 Storage Spaces and unknown types.
pub fn bus_verdict(bus_type: u32) -> BusVerdict {
    match bus_type {
        17 => BusVerdict::Keep(DiskBus::Nvme),
        3 | 11 => BusVerdict::Keep(DiskBus::Sata),
        10 => BusVerdict::Keep(DiskBus::Sas),
        8 => BusVerdict::KeepWithWarning(DiskBus::Raid),
        1 | 2 | 5 | 18 | 19 => BusVerdict::Keep(DiskBus::Other),
        _ => BusVerdict::Drop,
    }
}

/// Builds the disk entry for a physical drive, or `None` for drives that are not internal
/// parts (USB, virtual, removable media). The second value is a warning, if any.
pub fn disk_from(
    desc: &DeviceDescriptor,
    seek_penalty: Option<bool>,
    size_bytes: Option<u64>,
) -> (Option<RawDisk>, Option<String>) {
    if desc.removable || desc.device_type != 0 {
        return (None, None);
    }
    let (bus, warning) = match bus_verdict(desc.bus_type) {
        BusVerdict::Drop => return (None, None),
        BusVerdict::Keep(bus) => (bus, None),
        BusVerdict::KeepWithWarning(bus) => {
            (bus, Some("a RAID volume was found; the drives inside it cannot be identified".to_owned()))
        }
    };
    // `ATA` (SATA behind a SCSI translation layer) and `NVMe` name the protocol, not a maker.
    let vendor = desc.vendor.clone().filter(|v| !v.eq_ignore_ascii_case("ATA") && !v.eq_ignore_ascii_case("NVMe"));
    let Some(model) = desc.product.clone() else {
        return (None, Some("a drive reported no model name and was left out".to_owned()));
    };
    let media = match (bus, seek_penalty) {
        (DiskBus::Nvme, _) | (_, Some(false)) => DiskMedia::Ssd,
        (_, Some(true)) => DiskMedia::Hdd,
        _ => DiskMedia::Unknown,
    };
    let disk =
        RawDisk { model, vendor, firmware: desc.revision.clone(), size_bytes: size_bytes.unwrap_or(0), bus, media };
    (Some(disk), warning)
}

/// Model text of an optical drive (`vendor product`), or `None` for virtual / external
/// drives (mounted ISO images, USB drives).
pub fn optical_model(desc: &DeviceDescriptor) -> Option<String> {
    if desc.device_type != 5 || matches!(desc.bus_type, 7 | 14 | 15) {
        return None;
    }
    let product = desc.product.clone()?;
    Some(match &desc.vendor {
        Some(v) if !product.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase()) => format!("{v} {product}"),
        _ => product,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A descriptor as Windows returns it for this PC's first NVMe drive (serial blanked).
    fn samsung_descriptor() -> Vec<u8> {
        let mut b = vec![0u8; 36];
        b[0..4].copy_from_slice(&1u32.to_le_bytes());
        b[8] = 0; // disk
        b[10] = 0; // not removable
        let product_off = b.len() as u32;
        b.extend_from_slice(b"Samsung SSD 970 EVO Plus 1TB\0");
        let rev_off = b.len() as u32;
        b.extend_from_slice(b"4B2QEXM7\0");
        let serial_off = b.len() as u32;
        b.extend_from_slice(b"S00000000000000\0");
        b[12..16].copy_from_slice(&0u32.to_le_bytes()); // no vendor for NVMe
        b[16..20].copy_from_slice(&product_off.to_le_bytes());
        b[20..24].copy_from_slice(&rev_off.to_le_bytes());
        b[24..28].copy_from_slice(&serial_off.to_le_bytes());
        b[28..32].copy_from_slice(&17u32.to_le_bytes());
        let size = b.len() as u32;
        b[4..8].copy_from_slice(&size.to_le_bytes());
        b
    }

    #[test]
    fn nvme_drive() {
        let d = parse_device_descriptor(&samsung_descriptor()).expect("descriptor");
        assert_eq!(d.product.as_deref(), Some("Samsung SSD 970 EVO Plus 1TB"));
        assert_eq!(d.vendor, None);
        assert_eq!(d.bus_type, 17);
        let (disk, warning) = disk_from(&d, Some(false), Some(1_000_204_886_016));
        let disk = disk.expect("disk");
        assert_eq!(warning, None);
        assert_eq!(disk.model, "Samsung SSD 970 EVO Plus 1TB");
        assert_eq!(disk.firmware.as_deref(), Some("4B2QEXM7"));
        assert_eq!((disk.bus, disk.media, disk.size_bytes), (DiskBus::Nvme, DiskMedia::Ssd, 1_000_204_886_016));
        assert!(!format!("{disk:?}").contains("S0000"), "serial must never be read");
    }

    #[test]
    fn sata_hdd_usb_and_virtual() {
        let mut d = DeviceDescriptor {
            device_type: 0,
            removable: false,
            vendor: Some("ATA".into()),
            product: Some("ST2000DM008-2FR102".into()),
            revision: Some("0001".into()),
            bus_type: 11,
        };
        let disk = disk_from(&d, Some(true), Some(2_000_398_934_016)).0.expect("hdd");
        assert_eq!((disk.vendor, disk.bus, disk.media), (None, DiskBus::Sata, DiskMedia::Hdd));
        d.bus_type = 7;
        assert_eq!(disk_from(&d, None, None).0, None, "USB drives are peripherals");
        d.bus_type = 15;
        assert_eq!(disk_from(&d, None, None).0, None, "VHDs are virtual");
        d.bus_type = 8;
        let (raid, warning) = disk_from(&d, None, None);
        assert_eq!(raid.map(|r| r.bus), Some(DiskBus::Raid));
        assert!(warning.is_some());
        d.bus_type = 11;
        d.removable = true;
        assert_eq!(disk_from(&d, None, None).0, None);
    }

    #[test]
    fn network_and_firewire_drives_are_not_parts() {
        let mut d = DeviceDescriptor { product: Some("LIO-ORG disk0".into()), ..DeviceDescriptor::default() };
        for (bus, what) in [(9, "iSCSI"), (6, "Fibre Channel"), (20, "NVMe-oF"), (4, "FireWire"), (16, "Spaces")] {
            d.bus_type = bus;
            assert_eq!(disk_from(&d, Some(false), Some(1 << 40)).0, None, "{what} drives are not in the case");
        }
        d.bus_type = 1;
        let disk = disk_from(&d, Some(false), Some(1 << 40)).0.expect("SCSI drive behind a controller");
        assert_eq!((disk.bus, disk.media), (DiskBus::Other, DiskMedia::Ssd));
    }

    #[test]
    fn short_and_broken_buffers() {
        assert_eq!(parse_device_descriptor(&[]), None);
        assert_eq!(parse_device_descriptor(&[0; 31]), None);
        let mut b = samsung_descriptor();
        b[16..20].copy_from_slice(&5000u32.to_le_bytes()); // offset beyond the buffer
        assert_eq!(parse_device_descriptor(&b).and_then(|d| d.product), None);
        let mut unterminated = samsung_descriptor();
        unterminated.truncate(60);
        assert!(parse_device_descriptor(&unterminated).is_some());
        assert_eq!(parse_seek_penalty(&[0; 8]), None);
        assert_eq!(parse_seek_penalty(&[0, 0, 0, 0, 0, 0, 0, 0, 1]), Some(true));
        let mut geo = vec![0u8; 32];
        geo[24..32].copy_from_slice(&1_000_204_886_016u64.to_le_bytes());
        assert_eq!(parse_disk_size(&geo), Some(1_000_204_886_016));
        assert_eq!(parse_disk_size(&geo[..30]), None);
    }

    #[test]
    fn optical() {
        let d = DeviceDescriptor {
            device_type: 5,
            removable: true,
            vendor: Some("HL-DT-ST".into()),
            product: Some("DVDRAM GH24NSD1".into()),
            revision: None,
            bus_type: 11,
        };
        assert_eq!(optical_model(&d).as_deref(), Some("HL-DT-ST DVDRAM GH24NSD1"));
        let iso = DeviceDescriptor { bus_type: 15, ..d.clone() };
        assert_eq!(optical_model(&iso), None);
        let disk = DeviceDescriptor { device_type: 0, ..d };
        assert_eq!(optical_model(&disk), None);
    }
}

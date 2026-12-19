//! Generates the compact PCI/USB id -> name tables from the trimmed `data/pci.ids` and
//! `data/usb.ids` (see `data/trim_ids.py`), plus the JEDEC JEP106 manufacturer names.
//!
//! Output: `$OUT_DIR/ids.bin.deflate`, a raw-deflate compressed blob that `src/ids.rs`
//! inflates once at run time, plus `$OUT_DIR/ids_meta.rs` with its uncompressed size.
//!
//! Blob layout (all integers little endian), every list sorted by key:
//! ```text
//! b"WMID" u32 version
//! u32 n, n x (u16 vendor, u32 span)                       PCI vendors
//! u32 n, n x (u32 vendor<<16|device, u32 span, u32 first) PCI devices; `first` = index of
//!                                                         the device's first subsystem
//! u32 n, n x (u32 subvendor<<16|subdevice, u32 span)      PCI subsystems, grouped by device
//! u32 n, n x (u16 vendor, u32 span)                       USB vendors
//! u32 n, n x (u32 vendor<<16|product, u32 span)           USB products
//! u32 n, n x (u16 bank<<8|code, u32 span)                 JEDEC JEP106 manufacturers
//!                                                         (bank = continuation count,
//!                                                         code without parity bit)
//! u32 len, len bytes                                      UTF-8 string pool
//! ```
//! `span` = `offset << 8 | length` into the string pool (names are cut to 255 bytes).

use std::collections::HashMap;
use std::error::Error;
use std::fmt::Write as _;
use std::path::PathBuf;

const VERSION: u32 = 2;

#[derive(Default)]
struct Pool {
    bytes: Vec<u8>,
    seen: HashMap<String, u32>,
}

impl Pool {
    fn add(&mut self, name: &str) -> Result<u32, Box<dyn Error>> {
        let name = cut(name.trim(), 255);
        if let Some(&span) = self.seen.get(name) {
            return Ok(span);
        }
        let offset = u32::try_from(self.bytes.len())?;
        if offset >= 1 << 24 {
            return Err("string pool larger than 16 MiB".into());
        }
        let len = u32::try_from(name.len())?;
        let span = (offset << 8) | len;
        self.bytes.extend_from_slice(name.as_bytes());
        self.seen.insert(name.to_owned(), span);
        Ok(span)
    }
}

/// Longest prefix of `s` that is at most `max` bytes and ends on a char boundary.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn hex4(s: &str) -> Option<u16> {
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit()) { u16::from_str_radix(s, 16).ok() } else { None }
}

/// `xxxx  name` (four hex digits, two spaces, name).
fn id_and_name(line: &str) -> Option<(u16, &str)> {
    let id = hex4(line.get(..4)?)?;
    let name = line.get(4..)?.strip_prefix("  ")?;
    Some((id, name))
}

/// Decodes one line as UTF-8, falling back to Latin-1.
fn decode(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(_) => raw.iter().map(|&b| char::from(b)).collect(),
    }
}

struct PciDevice {
    key: u32,
    span: u32,
    subs: Vec<(u32, u32)>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("data");
    let pci_path = dir.join("pci.ids");
    let usb_path = dir.join("usb.ids");
    println!("cargo::rerun-if-changed={}", pci_path.display());
    println!("cargo::rerun-if-changed={}", usb_path.display());
    println!("cargo::rerun-if-changed=build.rs");

    let mut pool = Pool::default();

    // ---- pci.ids ------------------------------------------------------------------------
    let mut pci_vendors: Vec<(u16, u32)> = Vec::new();
    let mut pci_devices: Vec<PciDevice> = Vec::new();
    let mut vendor: Option<u16> = None;
    for raw in std::fs::read(&pci_path)?.split(|&b| b == b'\n') {
        let line = decode(raw);
        let line = line.trim_end_matches('\r');
        if line.starts_with("C ") {
            break; // class section
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("\t\t") {
            // subsystem: `ssss dddd  name`
            let (Some(sv), Some(sd), Some(name)) = (
                rest.get(..4).and_then(hex4),
                rest.get(5..9).and_then(hex4),
                rest.get(9..).and_then(|n| n.strip_prefix("  ")),
            ) else {
                continue;
            };
            if let Some(dev) = pci_devices.last_mut() {
                let span = pool.add(name)?;
                dev.subs.push((u32::from(sv) << 16 | u32::from(sd), span));
            }
        } else if let Some(rest) = line.strip_prefix('\t') {
            let (Some(v), Some((id, name))) = (vendor, id_and_name(rest)) else { continue };
            let span = pool.add(name)?;
            pci_devices.push(PciDevice { key: u32::from(v) << 16 | u32::from(id), span, subs: Vec::new() });
        } else if let Some((id, name)) = id_and_name(line) {
            vendor = Some(id);
            pci_vendors.push((id, pool.add(name)?));
        }
    }

    // ---- usb.ids ------------------------------------------------------------------------
    let mut usb_vendors: Vec<(u16, u32)> = Vec::new();
    let mut usb_devices: Vec<(u32, u32)> = Vec::new();
    let mut vendor: Option<u16> = None;
    for raw in std::fs::read(&usb_path)?.split(|&b| b == b'\n') {
        let line = decode(raw);
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') || line.starts_with("\t\t") {
            continue;
        }
        if let Some(rest) = line.strip_prefix('\t') {
            let (Some(v), Some((id, name))) = (vendor, id_and_name(rest)) else { continue };
            usb_devices.push((u32::from(v) << 16 | u32::from(id), pool.add(name)?));
        } else if let Some((id, name)) = id_and_name(line) {
            vendor = Some(id);
            usb_vendors.push((id, pool.add(name)?));
        } else {
            break; // class / HID / language sections
        }
    }

    // ---- sort, dedupe, serialise --------------------------------------------------------
    pci_vendors.sort_by_key(|e| e.0);
    pci_vendors.dedup_by_key(|e| e.0);
    pci_devices.sort_by_key(|d| d.key);
    pci_devices.dedup_by_key(|d| d.key);
    usb_vendors.sort_by_key(|e| e.0);
    usb_vendors.dedup_by_key(|e| e.0);
    usb_devices.sort_by_key(|e| e.0);
    usb_devices.dedup_by_key(|e| e.0);

    let mut blob: Vec<u8> = Vec::new();
    blob.extend_from_slice(b"WMID");
    put32(&mut blob, VERSION);
    put_len(&mut blob, pci_vendors.len())?;
    for (id, span) in &pci_vendors {
        blob.extend_from_slice(&id.to_le_bytes());
        put32(&mut blob, *span);
    }
    let mut subs: Vec<(u32, u32)> = Vec::new();
    put_len(&mut blob, pci_devices.len())?;
    for dev in &mut pci_devices {
        dev.subs.sort_by_key(|s| s.0);
        dev.subs.dedup_by_key(|s| s.0);
        put32(&mut blob, dev.key);
        put32(&mut blob, dev.span);
        put_len(&mut blob, subs.len())?;
        subs.extend_from_slice(&dev.subs);
    }
    put_len(&mut blob, subs.len())?;
    for (key, span) in &subs {
        put32(&mut blob, *key);
        put32(&mut blob, *span);
    }
    put_len(&mut blob, usb_vendors.len())?;
    for (id, span) in &usb_vendors {
        blob.extend_from_slice(&id.to_le_bytes());
        put32(&mut blob, *span);
    }
    put_len(&mut blob, usb_devices.len())?;
    for (key, span) in &usb_devices {
        put32(&mut blob, *key);
        put32(&mut blob, *span);
    }
    // JEDEC manufacturer names, taken from the `jep106` crate at build time so the
    // application does not carry its uncompressed table.
    let mut jedec: Vec<(u16, u32)> = Vec::new();
    for bank in 0u8..32 {
        for code in 1u8..0x7F {
            if let Some(name) = jep106::JEP106Code::new(bank, code).get() {
                jedec.push((u16::from(bank) << 8 | u16::from(code), pool.add(name)?));
            }
        }
    }
    put_len(&mut blob, jedec.len())?;
    for (key, span) in &jedec {
        blob.extend_from_slice(&key.to_le_bytes());
        put32(&mut blob, *span);
    }
    put_len(&mut blob, pool.bytes.len())?;
    blob.extend_from_slice(&pool.bytes);

    let packed = miniz_oxide::deflate::compress_to_vec(&blob, 10);
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(out.join("ids.bin.deflate"), &packed)?;
    let mut meta = String::new();
    writeln!(meta, "/// Size of the inflated id table blob in bytes.")?;
    writeln!(meta, "pub(crate) const IDS_INFLATED_LEN: usize = {};", blob.len())?;
    writeln!(meta, "/// Size of the compressed id table blob embedded in the binary.")?;
    writeln!(meta, "pub(crate) const IDS_DEFLATED_LEN: usize = {};", packed.len())?;
    writeln!(meta, "/// Format version of the blob.")?;
    writeln!(meta, "pub(crate) const IDS_VERSION: u32 = {VERSION};")?;
    std::fs::write(out.join("ids_meta.rs"), meta)?;
    Ok(())
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_len(out: &mut Vec<u8>, n: usize) -> Result<(), Box<dyn Error>> {
    put32(out, u32::try_from(n)?);
    Ok(())
}

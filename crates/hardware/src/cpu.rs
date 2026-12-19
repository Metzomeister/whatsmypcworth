//! CPU identity from the CPUID instruction, and core/thread counts from the Windows
//! logical-processor table (used when SMBIOS has no counts).

/// What CPUID says about the processor running this code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuId {
    pub vendor: String,
    pub brand: Option<String>,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
}

/// Reads CPUID; `None` on processors without it (ARM).
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub fn read() -> Option<CpuId> {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::{__cpuid, CpuidResult};
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::{__cpuid, CpuidResult};

    #[allow(unused_unsafe)]
    fn leaf(n: u32) -> CpuidResult {
        // SAFETY: CPUID exists on every x86-64 CPU and on every x86 CPU Windows 10+ runs on;
        // the instruction only reads processor information.
        unsafe { __cpuid(n) }
    }

    let l0 = leaf(0);
    let mut vendor = Vec::with_capacity(12);
    for reg in [l0.ebx, l0.edx, l0.ecx] {
        vendor.extend_from_slice(&reg.to_le_bytes());
    }
    let vendor = String::from_utf8_lossy(&vendor).trim_matches(char::from(0)).trim().to_owned();

    let (family, model, stepping) = if l0.eax >= 1 { decode_signature(leaf(1).eax) } else { (0, 0, 0) };

    let brand = if leaf(0x8000_0000).eax >= 0x8000_0004 {
        let mut bytes = Vec::with_capacity(48);
        for n in 0x8000_0002..=0x8000_0004u32 {
            let r = leaf(n);
            for reg in [r.eax, r.ebx, r.ecx, r.edx] {
                bytes.extend_from_slice(&reg.to_le_bytes());
            }
        }
        brand_from_bytes(&bytes)
    } else {
        None
    };
    Some(CpuId { vendor, brand, family, model, stepping })
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
pub fn read() -> Option<CpuId> {
    None
}

/// Display family / model / stepping from the CPUID leaf 1 EAX signature.
pub fn decode_signature(eax: u32) -> (u32, u32, u32) {
    let stepping = eax & 0xF;
    let base_model = (eax >> 4) & 0xF;
    let base_family = (eax >> 8) & 0xF;
    let ext_model = (eax >> 16) & 0xF;
    let ext_family = (eax >> 20) & 0xFF;
    let family = if base_family == 0xF { base_family + ext_family } else { base_family };
    let model = if base_family == 0x6 || base_family == 0xF { (ext_model << 4) | base_model } else { base_model };
    (family, model, stepping)
}

/// The 48-byte brand string, NUL-cut and trimmed (older Intel CPUs pad it with spaces).
pub fn brand_from_bytes(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = String::from_utf8_lossy(bytes.get(..end)?).split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

/// Physical cores and logical processors from a `GetLogicalProcessorInformationEx
/// (RelationProcessorCore)` buffer.
pub fn count_cores(buf: &[u8]) -> Option<(u32, u32)> {
    let mut off = 0usize;
    let (mut cores, mut threads) = (0u32, 0u32);
    while off < buf.len() {
        let size = buf.get(off + 4..off + 8).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes)?;
        let size = usize::try_from(size).ok().filter(|&s| s >= 8)?;
        let record = buf.get(off..off.checked_add(size)?)?;
        let relationship = record.get(..4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes)?;
        if relationship == 0 {
            // RelationProcessorCore: PROCESSOR_RELATIONSHIP at 8; GroupCount at 8+22,
            // GROUP_AFFINITY array (16 bytes each, mask first) at 8+24.
            cores += 1;
            let groups =
                record.get(30..32).and_then(|b| <[u8; 2]>::try_from(b).ok()).map(u16::from_le_bytes).unwrap_or(0);
            for g in 0..usize::from(groups) {
                let start = 32 + g * 16;
                if let Some(mask) = record.get(start..start + 8).and_then(|b| <[u8; 8]>::try_from(b).ok()) {
                    threads += u64::from_le_bytes(mask).count_ones();
                }
            }
        }
        off += size;
    }
    (cores > 0).then_some((cores, threads.max(cores)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_of_this_pc() {
        // i5-14600K: family 6, model 183 (0xB7), stepping 1 -> EAX 0x000B0671.
        assert_eq!(decode_signature(0x000B_0671), (6, 183, 1));
        // Ryzen 7 7800X3D: family 0x19 (0xF + 0xA), model 0x61, stepping 2.
        assert_eq!(decode_signature(0x00A6_0F12), (0x19, 0x61, 2));
    }

    #[test]
    fn brand_strings() {
        let mut b = b"       Intel(R) Core(TM) i5-14600K".to_vec();
        b.resize(48, 0);
        assert_eq!(brand_from_bytes(&b).as_deref(), Some("Intel(R) Core(TM) i5-14600K"));
        assert_eq!(brand_from_bytes(&[0; 48]), None);
    }

    #[test]
    fn this_cpu_reads() {
        if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
            let id = read().expect("cpuid");
            assert!(!id.vendor.is_empty());
        }
    }

    fn core_record(mask: u64) -> Vec<u8> {
        let mut r = vec![0u8; 48];
        r[0..4].copy_from_slice(&0u32.to_le_bytes());
        r[4..8].copy_from_slice(&48u32.to_le_bytes());
        r[30..32].copy_from_slice(&1u16.to_le_bytes());
        r[32..40].copy_from_slice(&mask.to_le_bytes());
        r
    }

    #[test]
    fn core_counts() {
        // 6 P-cores with SMT and 8 E-cores without: 14 cores, 20 threads.
        let mut buf = Vec::new();
        for i in 0..6 {
            buf.extend(core_record(0b11 << (2 * i)));
        }
        for i in 0..8 {
            buf.extend(core_record(1 << (12 + i)));
        }
        assert_eq!(count_cores(&buf), Some((14, 20)));
        assert_eq!(count_cores(&[]), None);
        assert_eq!(count_cores(&buf[..20]), None);
    }
}

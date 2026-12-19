//! Hand-curated USB ids of parts that sit inside the case: smart power supplies, AIO
//! coolers and pumps, fan / RGB hubs and the mainboards' own RGB controllers.
//!
//! Sources (facts only, see research/hardware-detect/NOTES.md §2.7 and its verification):
//! Linux `drivers/hwmon/*.c`, liquidctl 1.16.0 `_MATCHES`, LibreHardwareMonitor, usb.ids.

use wmpcw_model::ComponentKind;
use wmpcw_model::hardware::KnownDevice;

/// One row of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownUsb {
    pub vid: u16,
    pub pid: u16,
    pub kind: ComponentKind,
    pub vendor: &'static str,
    pub model: &'static str,
    /// `true` when the id names exactly one product.
    pub exact: bool,
}

impl KnownUsb {
    pub fn to_known_device(self) -> KnownDevice {
        KnownDevice { kind: self.kind, vendor: self.vendor.to_owned(), model: self.model.to_owned(), exact: self.exact }
    }
}

const PSU: ComponentKind = ComponentKind::PowerSupply;
const COOLER: ComponentKind = ComponentKind::Cooler;
const FAN: ComponentKind = ComponentKind::Fan;
const BOARD: ComponentKind = ComponentKind::Motherboard;
const OTHER: ComponentKind = ComponentKind::Other;

const fn k(
    vid: u16,
    pid: u16,
    kind: ComponentKind,
    vendor: &'static str,
    model: &'static str,
    exact: bool,
) -> KnownUsb {
    KnownUsb { vid, pid, kind, vendor, model, exact }
}

/// The table, sorted by (vid, pid) (checked by a unit test).
pub static KNOWN_USB: &[KnownUsb] = &[
    // ---- Gigabyte RGB Fusion (048d, ITE controller) -------------------------------------
    k(0x048d, 0x5702, BOARD, "Gigabyte", "RGB Fusion 2.0 controller (part of the mainboard)", false),
    k(0x048d, 0x8297, BOARD, "Gigabyte", "RGB Fusion 2.0 controller (part of the mainboard)", false),
    // ---- ASUS (0b05) ----------------------------------------------------------------------
    k(0x0b05, 0x1887, COOLER, "ASUS", "ROG Ryuo I 240", true),
    k(0x0b05, 0x18f3, BOARD, "ASUS", "Aura LED controller (part of the mainboard)", false),
    k(0x0b05, 0x1939, BOARD, "ASUS", "Aura LED controller (part of the mainboard)", false),
    k(0x0b05, 0x1988, COOLER, "ASUS", "ROG Ryujin II 360", true),
    k(0x0b05, 0x19af, BOARD, "ASUS", "Aura LED controller (part of the mainboard)", false),
    k(0x0b05, 0x1aa2, COOLER, "ASUS", "ROG Ryujin III 360", true),
    k(0x0b05, 0x1ada, COOLER, "ASUS", "ROG Ryujin III 360 White Edition", true),
    k(0x0b05, 0x1ade, COOLER, "ASUS", "ROG Ryujin III 360 EVA Edition", true),
    k(0x0b05, 0x1bcb, COOLER, "ASUS", "ROG Ryujin III Extreme", true),
    // ---- Aquacomputer (0c70) --------------------------------------------------------------
    k(0x0c70, 0xf001, FAN, "Aquacomputer", "aquaero", true),
    k(0x0c70, 0xf003, OTHER, "Aquacomputer", "high flow", true),
    k(0x0c70, 0xf00a, FAN, "Aquacomputer", "Farbwerk", true),
    k(0x0c70, 0xf00b, COOLER, "Aquacomputer", "Aquastream Ultimate", true),
    k(0x0c70, 0xf00d, FAN, "Aquacomputer", "Quadro", true),
    k(0x0c70, 0xf00e, COOLER, "Aquacomputer", "D5 Next", true),
    k(0x0c70, 0xf010, FAN, "Aquacomputer", "Farbwerk 360", true),
    k(0x0c70, 0xf011, FAN, "Aquacomputer", "Octo", true),
    k(0x0c70, 0xf012, OTHER, "Aquacomputer", "high flow NEXT", true),
    k(0x0c70, 0xf014, OTHER, "Aquacomputer", "leakshield", true),
    k(0x0c70, 0xf0b6, COOLER, "Aquacomputer", "Aquastream XT", true),
    k(0x0c70, 0xf0bd, FAN, "Aquacomputer", "poweradjust 3", true),
    // ---- Lian Li (0cf2 ENE) ---------------------------------------------------------------
    k(0x0cf2, 0x7750, FAN, "Lian Li", "UNI FAN SL controller", false),
    k(0x0cf2, 0xa100, FAN, "Lian Li", "UNI FAN SL controller", false),
    k(0x0cf2, 0xa101, FAN, "Lian Li", "UNI FAN AL controller", false),
    k(0x0cf2, 0xa102, FAN, "Lian Li", "UNI FAN SL-Infinity controller", false),
    k(0x0cf2, 0xa103, FAN, "Lian Li", "UNI FAN SL V2 controller", false),
    k(0x0cf2, 0xa104, FAN, "Lian Li", "UNI FAN AL V2 controller", false),
    k(0x0cf2, 0xa105, FAN, "Lian Li", "UNI FAN SL V2 controller", false),
    // ---- MSI (0db0, 1462) -----------------------------------------------------------------
    k(0x0db0, 0x5259, COOLER, "MSI", "CoreLiquid X360", true),
    k(0x0db0, 0x56d4, PSU, "MSI", "MEG Ai1300P", true),
    k(0x0db0, 0x75b6, COOLER, "MSI", "CoreLiquid S280", true),
    k(0x0db0, 0x8dbf, COOLER, "MSI", "CoreLiquid D360", true),
    k(0x0db0, 0x9ba6, COOLER, "MSI", "CoreLiquid S360", true),
    k(0x0db0, 0xb130, COOLER, "MSI", "MPG CoreLiquid K360", true),
    k(0x0db0, 0xc7b2, COOLER, "MSI", "CoreLiquid X240", true),
    k(0x0db0, 0xca00, COOLER, "MSI", "MPG CoreLiquid (model unknown)", false),
    k(0x0db0, 0xca02, COOLER, "MSI", "MPG CoreLiquid (model unknown)", false),
    k(0x0db0, 0xd085, COOLER, "MSI", "CoreLiquid D240", true),
    // ---- Gigabyte AORUS Waterforce (1044) -------------------------------------------------
    k(0x1044, 0x7a4d, COOLER, "Gigabyte", "AORUS WATERFORCE X (240, 280 or 360)", false),
    k(0x1462, 0x9ba6, COOLER, "MSI", "MEG CoreLiquid S360", true),
    // ---- Corsair (1b1c) -------------------------------------------------------------------
    k(0x1b1c, 0x0c02, COOLER, "Corsair", "Hydro H80i GT", true),
    k(0x1b1c, 0x0c03, COOLER, "Corsair", "Hydro H100i GTX", true),
    k(0x1b1c, 0x0c04, COOLER, "Corsair", "Hydro H110i GT", true),
    k(0x1b1c, 0x0c07, COOLER, "Corsair", "Hydro H110i GTX", true),
    k(0x1b1c, 0x0c08, COOLER, "Corsair", "Hydro H80i v2", true),
    k(0x1b1c, 0x0c09, COOLER, "Corsair", "Hydro H100i v2", true),
    k(0x1b1c, 0x0c0a, COOLER, "Corsair", "Hydro H115i", true),
    k(0x1b1c, 0x0c0b, FAN, "Corsair", "Lighting Node Pro", true),
    k(0x1b1c, 0x0c10, FAN, "Corsair", "Commander Pro", true),
    k(0x1b1c, 0x0c12, COOLER, "Corsair", "Hydro H150i Pro", true),
    k(0x1b1c, 0x0c13, COOLER, "Corsair", "Hydro H115i Pro", true),
    k(0x1b1c, 0x0c15, COOLER, "Corsair", "Hydro H100i Pro", true),
    k(0x1b1c, 0x0c17, COOLER, "Corsair", "H115i Platinum", true),
    k(0x1b1c, 0x0c18, COOLER, "Corsair", "H100i Platinum", true),
    k(0x1b1c, 0x0c19, COOLER, "Corsair", "H100i Platinum SE", true),
    // liquidctl lists the Lighting Node Core as 0c1a, usb.ids as 1c1a: both are kept.
    k(0x1b1c, 0x0c1a, FAN, "Corsair", "Lighting Node Core", true),
    k(0x1b1c, 0x0c1c, COOLER, "Corsair", "iCUE Elite Capellix (H100i, H115i or H150i)", false),
    k(0x1b1c, 0x0c20, COOLER, "Corsair", "H100i Pro XT", true),
    k(0x1b1c, 0x0c21, COOLER, "Corsair", "H115i Pro XT", true),
    k(0x1b1c, 0x0c22, COOLER, "Corsair", "H150i Pro XT", true),
    k(0x1b1c, 0x0c29, COOLER, "Corsair", "H60i Pro XT", true),
    k(0x1b1c, 0x0c2a, FAN, "Corsair", "Commander Core XT", true),
    k(0x1b1c, 0x0c32, COOLER, "Corsair", "iCUE Elite LCD (Commander ST)", false),
    k(0x1b1c, 0x0c35, COOLER, "Corsair", "iCUE H100i Elite RGB", true),
    k(0x1b1c, 0x0c36, COOLER, "Corsair", "iCUE H115i Elite RGB", true),
    k(0x1b1c, 0x0c37, COOLER, "Corsair", "iCUE H150i Elite RGB", true),
    k(0x1b1c, 0x0c40, COOLER, "Corsair", "iCUE H100i Elite RGB White", true),
    k(0x1b1c, 0x0c41, COOLER, "Corsair", "iCUE H150i Elite RGB White", true),
    // The AXi link dongle: the exact model is only known to the device itself.
    k(0x1b1c, 0x1c00, PSU, "Corsair", "AXi series (AX760i, AX860i, AX1200i or AX1600i)", false),
    k(0x1b1c, 0x1c02, PSU, "Corsair", "AX1500i", true),
    k(0x1b1c, 0x1c03, PSU, "Corsair", "HX550i", true),
    k(0x1b1c, 0x1c04, PSU, "Corsair", "HX650i", true),
    k(0x1b1c, 0x1c05, PSU, "Corsair", "HX750i", true),
    k(0x1b1c, 0x1c06, PSU, "Corsair", "HX850i", true),
    k(0x1b1c, 0x1c07, PSU, "Corsair", "HX1000i", true),
    k(0x1b1c, 0x1c08, PSU, "Corsair", "HX1200i", true),
    k(0x1b1c, 0x1c09, PSU, "Corsair", "RM550i", true),
    k(0x1b1c, 0x1c0a, PSU, "Corsair", "RM650i", true),
    k(0x1b1c, 0x1c0b, PSU, "Corsair", "RM750i", true),
    k(0x1b1c, 0x1c0c, PSU, "Corsair", "RM850i", true),
    k(0x1b1c, 0x1c0d, PSU, "Corsair", "RM1000i", true),
    // Commented out in LibreHardwareMonitor, therefore unconfirmed.
    k(0x1b1c, 0x1c11, PSU, "Corsair", "AX1600i", true),
    k(0x1b1c, 0x1c1a, FAN, "Corsair", "Lighting Node Core", true),
    k(0x1b1c, 0x1c1e, PSU, "Corsair", "HX1000i (2022/2023)", true),
    k(0x1b1c, 0x1c1f, PSU, "Corsair", "HX1500i", true),
    k(0x1b1c, 0x1c23, PSU, "Corsair", "HX1200i (2023, ATX 3.1)", true),
    k(0x1b1c, 0x1c27, PSU, "Corsair", "HX1200i (2025, ATX 3.1)", true),
    k(0x1b1c, 0x1d00, OTHER, "Corsair", "Obsidian 1000D case controller", true),
    // ---- NZXT (1e71) ----------------------------------------------------------------------
    k(0x1e71, 0x170e, COOLER, "NZXT", "Kraken X (X42, X52, X62 or X72)", false),
    k(0x1e71, 0x1711, FAN, "NZXT", "Grid+ V3", true),
    k(0x1e71, 0x1714, FAN, "NZXT", "Smart Device", true),
    k(0x1e71, 0x1715, COOLER, "NZXT", "Kraken M22", true),
    k(0x1e71, 0x2001, FAN, "NZXT", "HUE 2", true),
    k(0x1e71, 0x2002, OTHER, "NZXT", "HUE 2 Ambient", true),
    k(0x1e71, 0x2006, FAN, "NZXT", "Smart Device V2", true),
    k(0x1e71, 0x2007, COOLER, "NZXT", "Kraken X (X53, X63 or X73)", false),
    k(0x1e71, 0x2009, FAN, "NZXT", "RGB & Fan Controller", true),
    k(0x1e71, 0x200d, FAN, "NZXT", "Smart Device V2", true),
    k(0x1e71, 0x200e, FAN, "NZXT", "RGB & Fan Controller", true),
    k(0x1e71, 0x200f, FAN, "NZXT", "Smart Device V2", true),
    k(0x1e71, 0x2010, FAN, "NZXT", "RGB & Fan Controller", true),
    k(0x1e71, 0x2011, FAN, "NZXT", "RGB & Fan Controller", true),
    k(0x1e71, 0x2012, FAN, "NZXT", "RGB Controller (2023)", true),
    k(0x1e71, 0x2014, COOLER, "NZXT", "Kraken X (X53, X63 or X73)", false),
    k(0x1e71, 0x2015, OTHER, "NZXT", "H1 V2 case controller", true),
    k(0x1e71, 0x2019, FAN, "NZXT", "RGB & Fan Controller", true),
    k(0x1e71, 0x201f, FAN, "NZXT", "RGB & Fan Controller", true),
    k(0x1e71, 0x2020, FAN, "NZXT", "RGB & Fan Controller", true),
    k(0x1e71, 0x2021, FAN, "NZXT", "RGB Controller (2023)", true),
    k(0x1e71, 0x2022, FAN, "NZXT", "Control Hub", true),
    k(0x1e71, 0x3008, COOLER, "NZXT", "Kraken Z (Z53, Z63 or Z73)", false),
    k(0x1e71, 0x300c, COOLER, "NZXT", "Kraken Elite (2023)", false),
    k(0x1e71, 0x300e, COOLER, "NZXT", "Kraken (2023)", false),
    k(0x1e71, 0x3012, COOLER, "NZXT", "Kraken Elite RGB (2024)", false),
    k(0x1e71, 0x3014, COOLER, "NZXT", "Kraken Plus (2024)", false),
    // ---- Asetek (2433): OEM pump of several brands ----------------------------------------
    k(0x2433, 0xb200, COOLER, "Asetek", "690LC (EVGA CLC, NZXT Kraken X31/X41/X61 and others)", false),
    // ---- NZXT power supplies (7793) -------------------------------------------------------
    k(0x7793, 0x2500, PSU, "NZXT", "E850", true),
    k(0x7793, 0x5911, PSU, "NZXT", "E500", true),
    k(0x7793, 0x5912, PSU, "NZXT", "E650", true),
];

/// The table entry for a USB id, if it is a known in-case part.
pub fn lookup(vid: u16, pid: u16) -> Option<KnownUsb> {
    KNOWN_USB.binary_search_by_key(&(vid, pid), |e| (e.vid, e.pid)).ok().and_then(|i| KNOWN_USB.get(i)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_and_unique() {
        for w in KNOWN_USB.windows(2) {
            assert!((w[0].vid, w[0].pid) < (w[1].vid, w[1].pid), "{:04x}:{:04x}", w[1].vid, w[1].pid);
        }
    }

    #[test]
    fn every_id_of_the_notes_is_present() {
        let ids: &[(u16, &[u16])] = &[
            (
                0x1b1c,
                &[
                    0x1c03, 0x1c04, 0x1c05, 0x1c06, 0x1c07, 0x1c08, 0x1c09, 0x1c0a, 0x1c0b, 0x1c0c, 0x1c0d, 0x1c1e,
                    0x1c1f, 0x1c23, 0x1c27, 0x1c02, 0x1c00, 0x1c11, 0x0c02, 0x0c03, 0x0c07, 0x0c08, 0x0c09, 0x0c0a,
                    0x0c04, 0x0c12, 0x0c13, 0x0c15, 0x0c17, 0x0c18, 0x0c19, 0x0c20, 0x0c21, 0x0c22, 0x0c29, 0x0c35,
                    0x0c36, 0x0c37, 0x0c40, 0x0c41, 0x0c1c, 0x0c2a, 0x0c32, 0x0c10, 0x1d00, 0x0c0b, 0x0c1a, 0x1c1a,
                ],
            ),
            (0x7793, &[0x5911, 0x5912, 0x2500]),
            (0x0db0, &[0x56d4, 0xb130, 0xca00, 0xca02, 0x75b6, 0x9ba6, 0x5259, 0xc7b2, 0x8dbf, 0xd085]),
            (0x1462, &[0x9ba6]),
            (
                0x1e71,
                &[
                    0x170e, 0x1715, 0x2007, 0x2014, 0x3008, 0x300e, 0x300c, 0x3012, 0x3014, 0x2006, 0x200d, 0x200f,
                    0x2009, 0x200e, 0x2010, 0x2011, 0x2019, 0x201f, 0x2020, 0x1714, 0x1711, 0x2001, 0x2002, 0x2015,
                    0x2012, 0x2021, 0x2022,
                ],
            ),
            (0x2433, &[0xb200]),
            (0x0b05, &[0x1988, 0x1aa2, 0x1ada, 0x1ade, 0x1bcb, 0x1887, 0x19af, 0x1939, 0x18f3]),
            (0x1044, &[0x7a4d]),
            (0x0c70, &[0xf00e, 0xf0b6, 0xf00b, 0xf001, 0xf003, 0xf012, 0xf014, 0xf0bd, 0xf00a, 0xf010, 0xf011, 0xf00d]),
            (0x0cf2, &[0x7750, 0xa100, 0xa101, 0xa102, 0xa103, 0xa104, 0xa105]),
            (0x048d, &[0x5702, 0x8297]),
        ];
        let mut n = 0;
        for (vid, pids) in ids {
            for pid in *pids {
                assert!(lookup(*vid, *pid).is_some(), "{vid:04x}:{pid:04x} missing");
                n += 1;
            }
        }
        assert_eq!(n, KNOWN_USB.len(), "table has rows that are not in the notes");
    }

    #[test]
    fn examples() {
        let hx = lookup(0x1b1c, 0x1c07).expect("HX1000i");
        assert_eq!((hx.kind, hx.model, hx.exact), (ComponentKind::PowerSupply, "HX1000i", true));
        let kraken = lookup(0x1e71, 0x2007).expect("Kraken X53");
        assert_eq!((kraken.kind, kraken.exact), (ComponentKind::Cooler, false));
        let fusion = lookup(0x048d, 0x5702).expect("RGB Fusion");
        assert_eq!(fusion.kind, ComponentKind::Motherboard);
        assert_eq!(lookup(0x046d, 0xc52b), None);
    }
}

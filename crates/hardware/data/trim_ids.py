#!/usr/bin/env python3
"""Trims full copies of pci.ids / usb.ids to the vendors and devices the scanner needs.

Usage (from the repository root):
    py -I crates/hardware/data/trim_ids.py research/hardware-detect/samples/pci.ids \
        research/hardware-detect/samples/usb.ids crates/hardware/data

Writes `pci.ids` and `usb.ids` into the output directory, in the original format (the
build script of wmpcw-hardware parses them), keeping the original header comments with
version and licence. Both databases are distributed under GPL-2.0+ or BSD-3-Clause; this
project uses them under the BSD-3-Clause option.

PCI kept:
  * every vendor line (names are used for subsystem vendors / board partners);
  * all devices and ALL subsystem lines of the GPU vendors (AMD/ATI, NVIDIA and the small
    ones), because subsystem lines name the exact graphics card;
  * all devices + subsystems of network, sound, capture, storage- and USB-controller vendors;
  * for the big general vendors Intel, AMD (1022), VIA and TI only devices whose name says
    graphics or network (with their subsystem lines) or audio, storage or USB (device line
    only); the rest is CPU/chipset plumbing.
USB kept:
  * every vendor line;
  * all devices of vendors whose devices sit inside a PC case (cooler, PSU, fan/RGB hub,
    mainboard controller, Bluetooth module and internal hub makers).
"""

import re
import sys
from pathlib import Path

# GPU vendors: every device and every subsystem line is kept.
PCI_GPU_VENDORS = {
    "1002",  # AMD/ATI
    "10de",  # NVIDIA
    "1a03",  # ASPEED (server BMC graphics)
    "102b",  # Matrox
    "1ed5",  # Moore Threads
    "5333",  # S3 Graphics
    "1414",  # Microsoft (Hyper-V / basic render)
    "15ad",  # VMware
    "80ee",  # VirtualBox
    "1b36",  # Red Hat QEMU
    "1234",  # QEMU std VGA
}

# Network, sound, capture, storage-controller and USB-controller vendors: all devices and
# all subsystem lines are kept.
PCI_CARD_VENDORS = {
    # network
    "10ec", "14e4", "168c", "17cb", "1969", "1d6a", "15b3", "14c3", "11ab", "1b4b", "1814",
    "1fc9", "1a56",
    # sound
    "1102", "13f6", "1412", "1274", "125d",
    # capture
    "12ab", "1cd7", "1461", "14f1", "1131", "4444", "bdbd", "f1d0", "0070", "13eb", "1805",
    # storage controllers
    "1000", "9005", "1b21", "197b", "1095", "1103", "105a",
    # USB / FireWire controllers
    "1912", "1b73", "1b6f", "1d69", "1033",
}

# Big general vendors (mostly CPU/chipset plumbing): only devices whose name matches
# DEVICE_AND_SUBSYS keep their subsystem lines; devices matching DEVICE_ONLY keep the
# device line only.
PCI_FILTERED_VENDORS = {"8086", "1022", "1106", "104c"}
DEVICE_AND_SUBSYS = re.compile(
    r"graphics|\bgpu\b|\barc\b|iris|\buhd\b|\bxe\b|dg[12]\b|battlemage|alchemist|"
    r"ethernet|network|wi-?fi|wireless|centrino|gigabit|killer|\b10g",
    re.IGNORECASE,
)
DEVICE_ONLY = re.compile(
    r"audio|sound|raid|sata|ahci|nvme|optane|\bvmd\b|usb|xhci|thunderbolt|firewire|1394",
    re.IGNORECASE,
)

# USB vendors whose devices can sit inside the case.
USB_VENDORS = {
    "1b1c",  # Corsair
    "1e71",  # NZXT
    "0b05",  # ASUS
    "048d",  # ITE (Gigabyte RGB Fusion)
    "8087",  # Intel (Bluetooth of CNVi / M.2 Wi-Fi modules)
    "8086",  # Intel
    "0db0",  # Micro Star International
    "1462",  # MSI
    "0cf2",  # ENE (Lian Li hubs)
    "0c70",  # Aquacomputer
    "2433",  # Asetek
    "1044",  # Chu Yuen (Gigabyte AORUS Waterforce)
    "05e3",  # Genesys Logic (internal hubs)
    "264a",  # Thermaltake
    "2516",  # Cooler Master
    "1a86",  # QinHeng (controller chips in hubs / AIOs)
    "0416",  # Winbond (Lian Li controllers)
    "0e8d",  # MediaTek (Bluetooth)
    "13d3",  # IMC Networks (Bluetooth modules)
    "0489",  # Foxconn / Hon Hai (Bluetooth modules)
    "04ca",  # Lite-On (Bluetooth modules)
    "0bda",  # Realtek (Bluetooth, onboard audio, card readers)
    "0cf3",  # Qualcomm Atheros (Bluetooth)
    "2109",  # VIA Labs (hubs)
    "1022",  # AMD
    "0d8c",  # C-Media (USB audio on boards)
    "3633",  # DeepCool
    "1d50",  # OpenMoko (open hardware fan controllers)
    "0483",  # STMicroelectronics (controller chips)
}

VENDOR = re.compile(r"^([0-9a-f]{4})  (.+)$")
DEVICE = re.compile(r"^\t([0-9a-f]{4})  (.+)$")
SUBSYS = re.compile(r"^\t\t([0-9a-f]{4}) ([0-9a-f]{4})  (.+)$")


def header(lines):
    out = []
    for line in lines:
        if not line.startswith("#"):
            break
        out.append(line)
    return out


def trim_pci(text):
    lines = text.split("\n")
    out = header(lines) + ["", "# Trimmed for wmpcw-hardware by data/trim_ids.py", ""]
    vendor = None
    keep_dev = False
    keep_sub = False
    for line in lines:
        if line.startswith("C "):
            break
        if not line or line.startswith("#"):
            continue
        m = VENDOR.match(line)
        if m:
            vendor = m.group(1)
            out.append(line)
            keep_dev = keep_sub = False
            continue
        m = DEVICE.match(line)
        if m:
            name = m.group(2)
            if vendor in PCI_GPU_VENDORS or vendor in PCI_CARD_VENDORS:
                keep_dev = keep_sub = True
            elif vendor in PCI_FILTERED_VENDORS:
                keep_sub = bool(DEVICE_AND_SUBSYS.search(name))
                keep_dev = keep_sub or bool(DEVICE_ONLY.search(name))
            else:
                keep_dev = keep_sub = False
            if keep_dev:
                out.append(line)
            continue
        if SUBSYS.match(line):
            if keep_sub:
                out.append(line)
            continue
    return "\n".join(out) + "\n"


def trim_usb(text):
    lines = text.split("\n")
    out = header(lines) + ["", "# Trimmed for wmpcw-hardware by data/trim_ids.py", ""]
    keep = False
    for line in lines:
        if not line or line.startswith("#"):
            continue
        m = VENDOR.match(line)
        if m:
            keep = m.group(1) in USB_VENDORS
            out.append(line)
            continue
        if not line.startswith("\t"):
            # Start of the class / language / HID sections: vendors are done.
            if re.match(r"^[A-Z]+ ", line):
                break
            continue
        m = DEVICE.match(line)
        if m and keep:
            out.append(line)
    return "\n".join(out) + "\n"


def decode_lines(data):
    """usb.ids is UTF-8 in the vendor part but has Latin-1 bytes in later sections."""
    out = []
    for raw in data.split(b"\n"):
        try:
            out.append(raw.decode("utf-8"))
        except UnicodeDecodeError:
            out.append(raw.decode("latin-1"))
    return "\n".join(out)


def main():
    if len(sys.argv) != 4:
        print(__doc__)
        return 2
    pci, usb, outdir = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    pci_out = trim_pci(pci.read_text(encoding="utf-8"))
    usb_out = trim_usb(decode_lines(usb.read_bytes()))
    (outdir / "pci.ids").write_text(pci_out, encoding="utf-8", newline="\n")
    (outdir / "usb.ids").write_text(usb_out, encoding="utf-8", newline="\n")
    print(f"pci.ids: {len(pci_out.encode())} bytes, usb.ids: {len(usb_out.encode())} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())

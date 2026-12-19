//! Windows sources: raw SMBIOS, SetupAPI (PCI, USB), the display driver key, DXGI and the
//! storage IOCTLs. No WMI, no administrator rights.
//!
//! Every function returns plain data; the decisions are made in [`crate::classify`].
//! Device instance ids, serial numbers and container GUIDs are never returned: the container
//! id is only compared with the machine container inside this module.

use crate::classify::{self, PciPath, UsbId};
use crate::storage::{self, DeviceDescriptor};
use std::ffi::c_void;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DICS_FLAG_GLOBAL, DIGCF_ALLCLASSES, DIGCF_PRESENT, DIREG_DRV, HDEVINFO, SP_DEVINFO_DATA,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDevicePropertyW,
    SetupDiOpenDevRegKey,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_BusNumber, DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_Class, DEVPKEY_Device_CompatibleIds,
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_HardwareIds,
    DEVPKEY_Device_InLocalMachineContainer, DEVPKEY_Device_LocationPaths, DEVPKEY_Device_Manufacturer,
    DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING, DEVPROP_TYPE_STRING_LIST, DEVPROP_TYPE_UINT32,
    DEVPROPTYPE,
};
use windows::Win32::Foundation::{CloseHandle, DEVPROPKEY, ERROR_SUCCESS, HANDLE};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_ID,
    STORAGE_PROPERTY_QUERY, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
};
use windows::Win32::System::Registry::{
    HKEY, KEY_READ, RRF_RT_REG_BINARY, RRF_RT_REG_QWORD, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW,
};
use windows::Win32::System::SystemInformation::{
    FIRMWARE_TABLE_PROVIDER, GetLogicalProcessorInformationEx, GetSystemFirmwareTable, RelationProcessorCore,
};
use windows::core::{HSTRING, PCWSTR, w};
use wmpcw_model::hardware::{PciIds, RawDisk, RawOptical};

/// Upper bound for devices per enumeration (a real PC has well under 200).
const MAX_DEVICES: u32 = 4096;
/// Upper bound for one property value.
const MAX_PROPERTY: usize = 64 * 1024;

// ---- SMBIOS ---------------------------------------------------------------------------------

/// The raw SMBIOS table (`RawSMBIOSData`).
pub fn read_smbios() -> Result<Vec<u8>, String> {
    let provider = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    // SAFETY: a size query without buffer.
    let needed = unsafe { GetSystemFirmwareTable(provider, 0, None) };
    if needed == 0 {
        return Err(format!("SMBIOS table could not be read ({})", windows::core::Error::from_thread().message()));
    }
    let mut buf = vec![0u8; usize::try_from(needed).map_err(|e| e.to_string())?];
    // SAFETY: the buffer is valid for its whole length, which the wrapper passes along.
    let written = unsafe { GetSystemFirmwareTable(provider, 0, Some(&mut buf)) };
    let written = usize::try_from(written).map_err(|e| e.to_string())?;
    if written == 0 || written > buf.len() {
        return Err("SMBIOS table changed size while it was read".to_owned());
    }
    buf.truncate(written);
    Ok(buf)
}

/// Physical cores and logical processors as Windows counts them.
pub fn core_counts() -> Option<(u32, u32)> {
    let mut len = 0u32;
    // SAFETY: a size query without buffer; the call fails with ERROR_INSUFFICIENT_BUFFER.
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len) };
    let words = usize::try_from(len).ok().filter(|&n| n > 0 && n <= 1 << 20)?.div_ceil(8);
    let mut buf = vec![0u64; words];
    // SAFETY: `buf` is 8-byte aligned and at least `len` bytes long.
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(buf.as_mut_ptr().cast()), &mut len) }.ok()?;
    let bytes: Vec<u8> = buf.iter().flat_map(|w| w.to_le_bytes()).collect();
    crate::cpu::count_cores(bytes.get(..usize::try_from(len).ok()?)?)
}

// ---- SetupAPI helpers -----------------------------------------------------------------------

/// An open SetupAPI device list, destroyed on drop.
struct DeviceList(HDEVINFO);

impl DeviceList {
    fn open(enumerator: PCWSTR) -> Result<DeviceList, String> {
        // SAFETY: `enumerator` is a static NUL-terminated wide string.
        unsafe { SetupDiGetClassDevsW(None, enumerator, None, DIGCF_PRESENT | DIGCF_ALLCLASSES) }
            .map(DeviceList)
            .map_err(|e| e.message())
    }

    /// The device at `index`, or `None` after the last one.
    fn device(&self, index: u32) -> Option<SP_DEVINFO_DATA> {
        let mut data = SP_DEVINFO_DATA {
            cbSize: u32::try_from(std::mem::size_of::<SP_DEVINFO_DATA>()).ok()?,
            ..Default::default()
        };
        // SAFETY: `data` is a valid SP_DEVINFO_DATA with cbSize set.
        unsafe { SetupDiEnumDeviceInfo(self.0, index, &mut data) }.ok()?;
        Some(data)
    }
}

impl Drop for DeviceList {
    fn drop(&mut self) {
        // SAFETY: the handle came from SetupDiGetClassDevsW and is destroyed once.
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

/// Reads device properties into one reusable buffer.
struct Properties<'a> {
    list: &'a DeviceList,
    device: SP_DEVINFO_DATA,
    buf: Vec<u8>,
}

impl Properties<'_> {
    /// Raw property bytes and type.
    fn raw(&mut self, key: &DEVPROPKEY) -> Option<(DEVPROPTYPE, &[u8])> {
        for _ in 0..2 {
            let mut ty = DEVPROPTYPE(0);
            let mut needed = 0u32;
            // SAFETY: list, device and key are valid; the buffer slice is passed with its length.
            let result = unsafe {
                SetupDiGetDevicePropertyW(
                    self.list.0,
                    &self.device,
                    key,
                    &mut ty,
                    Some(self.buf.as_mut_slice()),
                    Some(&mut needed),
                    0,
                )
            };
            let needed = usize::try_from(needed).ok()?;
            if result.is_ok() {
                return Some((ty, self.buf.get(..needed.min(self.buf.len()))?));
            }
            if needed <= self.buf.len() || needed > MAX_PROPERTY {
                return None; // property missing, or an error other than a short buffer
            }
            self.buf.resize(needed, 0);
        }
        None
    }

    fn string(&mut self, key: &DEVPROPKEY) -> Option<String> {
        let (ty, bytes) = self.raw(key)?;
        if ty != DEVPROP_TYPE_STRING {
            return None;
        }
        let s = utf16(bytes);
        let s = s.split('\0').next().unwrap_or_default().trim();
        (!s.is_empty()).then(|| s.to_owned())
    }

    fn strings(&mut self, key: &DEVPROPKEY) -> Vec<String> {
        match self.raw(key) {
            Some((ty, bytes)) if ty == DEVPROP_TYPE_STRING_LIST => {
                utf16(bytes).split('\0').filter(|s| !s.is_empty()).map(str::to_owned).collect()
            }
            _ => Vec::new(),
        }
    }

    fn u32(&mut self, key: &DEVPROPKEY) -> Option<u32> {
        let (ty, bytes) = self.raw(key)?;
        if ty != DEVPROP_TYPE_UINT32 {
            return None;
        }
        Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
    }

    fn bool(&mut self, key: &DEVPROPKEY) -> Option<bool> {
        let (ty, bytes) = self.raw(key)?;
        (ty == DEVPROP_TYPE_BOOLEAN).then(|| bytes.first().is_some_and(|&b| b != 0))
    }

    fn guid_bytes(&mut self, key: &DEVPROPKEY) -> Option<[u8; 16]> {
        let (ty, bytes) = self.raw(key)?;
        if ty != DEVPROP_TYPE_GUID {
            return None;
        }
        bytes.get(..16)?.try_into().ok()
    }

    /// Driver name of the device: friendly name, else device description.
    fn name(&mut self) -> Option<String> {
        self.string(&DEVPKEY_Device_FriendlyName).or_else(|| self.string(&DEVPKEY_Device_DeviceDesc))
    }
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&pair| u16::from_le_bytes(pair)).collect();
    String::from_utf16_lossy(&units)
}

// ---- PCI ------------------------------------------------------------------------------------

/// One present PCI function.
#[derive(Clone, Debug, Default)]
pub struct PciFunction {
    pub ids: PciIds,
    pub class_code: Option<(u8, u8, Option<u8>)>,
    pub setup_class: Option<String>,
    pub path: Option<PciPath>,
    /// Bus the function sits on.
    pub bus: Option<u8>,
    /// Read only for functions that may be parts (display, network, sound, storage ...).
    pub details: Option<PciDetails>,
}

#[derive(Clone, Debug, Default)]
pub struct PciDetails {
    pub name: Option<String>,
    pub manufacturer: Option<String>,
    /// Display adapters only.
    pub driver: Option<DisplayDriver>,
}

/// Facts from a display adapter's driver key.
#[derive(Clone, Debug, Default)]
pub struct DisplayDriver {
    /// `HardwareInformation.qwMemorySize` (64-bit dedicated memory).
    pub vram_bytes: Option<u64>,
    /// `HardwareInformation.AdapterString`.
    pub adapter_string: Option<String>,
}

/// All present PCI functions. Names and driver data are read only for functions that may be
/// parts: those three properties cost ~0.5 ms each per device.
pub fn pci_functions() -> Result<Vec<PciFunction>, String> {
    let list = DeviceList::open(w!("PCI")).map_err(|e| format!("PCI devices could not be listed ({e})"))?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1024];
    for index in 0..MAX_DEVICES {
        let Some(device) = list.device(index) else { break };
        let mut p = Properties { list: &list, device, buf: std::mem::take(&mut buf) };
        let hardware_ids = p.strings(&DEVPKEY_Device_HardwareIds);
        let Some(ids) = classify::best_pci_ids(hardware_ids.iter().map(String::as_str)) else {
            buf = p.buf;
            continue;
        };
        let compatible = p.strings(&DEVPKEY_Device_CompatibleIds);
        let class_code = classify::class_code(compatible.iter().map(String::as_str))
            .or_else(|| classify::class_code(hardware_ids.iter().map(String::as_str)));
        let setup_class = p.string(&DEVPKEY_Device_Class);
        let paths = p.strings(&DEVPKEY_Device_LocationPaths);
        let path = PciPath::from_list(paths.iter().map(String::as_str));
        let bus = p.u32(&DEVPKEY_Device_BusNumber).and_then(|b| u8::try_from(b).ok());
        let display = classify::is_display(class_code, setup_class.as_deref());
        let wanted = display || classify::pci_kind(class_code, setup_class.as_deref(), ids.vendor).is_some();
        let details = wanted.then(|| PciDetails {
            name: p.name(),
            manufacturer: p.string(&DEVPKEY_Device_Manufacturer),
            driver: display.then(|| display_driver(&list, &p.device)),
        });
        buf = p.buf;
        out.push(PciFunction { ids, class_code, setup_class, path, bus, details });
    }
    Ok(out)
}

/// A registry key, closed on drop.
struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: the key was opened by SetupDiOpenDevRegKey and is closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn display_driver(list: &DeviceList, device: &SP_DEVINFO_DATA) -> DisplayDriver {
    // SAFETY: list and device are valid; read-only access to the driver key needs no admin.
    let key = unsafe { SetupDiOpenDevRegKey(list.0, device, DICS_FLAG_GLOBAL.0, 0, DIREG_DRV, KEY_READ.0) };
    let Ok(key) = key.map(RegKey) else { return DisplayDriver::default() };
    let mut qword = 0u64;
    let mut size = 8u32;
    // Most drivers store a REG_QWORD; some store the same 8 bytes as REG_BINARY. A binary
    // value of another length fails with ERROR_MORE_DATA or is rejected by the size check.
    // SAFETY: `qword` is 8 writable bytes and `size` says so.
    let status = unsafe {
        RegGetValueW(
            key.0,
            PCWSTR::null(),
            w!("HardwareInformation.qwMemorySize"),
            RRF_RT_REG_QWORD | RRF_RT_REG_BINARY,
            None,
            Some((&mut qword as *mut u64).cast::<c_void>()),
            Some(&mut size),
        )
    };
    let vram_bytes = (status == ERROR_SUCCESS && size == 8 && qword > 0).then_some(qword);
    DisplayDriver { vram_bytes, adapter_string: registry_text(&key, w!("HardwareInformation.AdapterString")) }
}

/// A REG_BINARY or REG_SZ value holding UTF-16 text without a guaranteed terminator.
fn registry_text(key: &RegKey, name: PCWSTR) -> Option<String> {
    let flags = RRF_RT_REG_BINARY | RRF_RT_REG_SZ;
    let mut size = 0u32;
    // SAFETY: size query without a buffer.
    let status = unsafe { RegGetValueW(key.0, PCWSTR::null(), name, flags, None, None, Some(&mut size)) };
    if status != ERROR_SUCCESS || size == 0 || size > 4096 {
        return None;
    }
    let mut bytes = vec![0u8; usize::try_from(size).ok()?];
    // SAFETY: `bytes` is `size` writable bytes.
    let status = unsafe {
        RegGetValueW(key.0, PCWSTR::null(), name, flags, None, Some(bytes.as_mut_ptr().cast()), Some(&mut size))
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let text = utf16(bytes.get(..usize::try_from(size).ok()?)?);
    let text = text.split('\0').next().unwrap_or_default().trim();
    (!text.is_empty()).then(|| text.to_owned())
}

// ---- USB ------------------------------------------------------------------------------------

/// A present USB device (interfaces of composite devices are skipped).
#[derive(Clone, Debug)]
pub struct UsbDevice {
    pub id: UsbId,
    /// Inside the case (machine container or known in-case part).
    pub internal: bool,
    /// The device's own product string (USB iProduct).
    pub product: Option<String>,
    /// Driver name (often a generic, localised text).
    pub driver_name: Option<String>,
    pub manufacturer: Option<String>,
}

/// All present USB devices with their internal/external verdict. Names are read only for
/// internal devices.
pub fn usb_devices() -> Result<Vec<UsbDevice>, String> {
    let list = DeviceList::open(w!("USB")).map_err(|e| format!("USB devices could not be listed ({e})"))?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1024];
    for index in 0..MAX_DEVICES {
        let Some(device) = list.device(index) else { break };
        let mut p = Properties { list: &list, device, buf: std::mem::take(&mut buf) };
        let hardware_ids = p.strings(&DEVPKEY_Device_HardwareIds);
        let id = hardware_ids.iter().find_map(|h| classify::usb_id_from_hardware_id(h));
        let Some(id) = id.filter(|i| !i.interface) else {
            buf = p.buf;
            continue;
        };
        let known = crate::known::lookup(id.vid, id.pid).is_some();
        let in_machine = p.bool(&DEVPKEY_Device_InLocalMachineContainer);
        let container = if in_machine.is_none() { p.guid_bytes(&DEVPKEY_Device_ContainerId) } else { None };
        let internal = classify::usb_is_internal(in_machine, container, known);
        let (product, driver_name, manufacturer) = if internal {
            (
                p.string(&DEVPKEY_Device_BusReportedDeviceDesc),
                p.name(),
                p.string(&DEVPKEY_Device_Manufacturer).filter(|m| !classify::is_generic_text(m)),
            )
        } else {
            (None, None, None)
        };
        buf = p.buf;
        out.push(UsbDevice { id, internal, product, driver_name, manufacturer });
    }
    Ok(out)
}

// ---- DXGI -----------------------------------------------------------------------------------

/// One DXGI adapter.
#[derive(Clone, Debug, Default)]
pub struct DxgiAdapter {
    pub description: String,
    pub vendor: u16,
    pub device: u16,
    pub subsys_vendor: u16,
    pub subsys_device: u16,
    pub dedicated_bytes: u64,
    pub software: bool,
}

/// All DXGI adapters (no COM initialisation needed).
pub fn dxgi_adapters() -> Result<Vec<DxgiAdapter>, String> {
    // SAFETY: plain factory creation.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("DXGI is not available ({})", e.message()))?;
    let mut out = Vec::new();
    for index in 0..64 {
        // SAFETY: the factory is valid; enumeration ends with DXGI_ERROR_NOT_FOUND.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else { break };
        // SAFETY: the adapter is valid.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let description = String::from_utf16_lossy(desc.Description.get(..end).unwrap_or_default()).trim().to_owned();
        let software_flag = u32::try_from(DXGI_ADAPTER_FLAG_SOFTWARE.0).unwrap_or(2);
        out.push(DxgiAdapter {
            description,
            vendor: u16::try_from(desc.VendorId).unwrap_or(0),
            device: u16::try_from(desc.DeviceId).unwrap_or(0),
            subsys_vendor: u16::try_from(desc.SubSysId & 0xFFFF).unwrap_or(0),
            subsys_device: u16::try_from(desc.SubSysId >> 16).unwrap_or(0),
            dedicated_bytes: u64::try_from(desc.DedicatedVideoMemory).unwrap_or(0),
            software: desc.Flags & software_flag != 0,
        });
    }
    Ok(out)
}

// ---- Storage --------------------------------------------------------------------------------

/// A file handle, closed on drop.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW and is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Opens a device for property queries only (no read/write access, so no admin needed).
fn open_device(path: &str) -> Option<Handle> {
    let path = HSTRING::from(path);
    // SAFETY: valid path; access 0 only allows IOCTLs that need no access rights.
    unsafe {
        CreateFileW(
            &path,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()
    .map(Handle)
}

fn ioctl(handle: &Handle, code: u32, input: Option<&STORAGE_PROPERTY_QUERY>, out: &mut [u8]) -> Option<usize> {
    let mut returned = 0u32;
    let in_size = if input.is_some() { u32::try_from(std::mem::size_of::<STORAGE_PROPERTY_QUERY>()).ok()? } else { 0 };
    let out_size = u32::try_from(out.len()).ok()?;
    // SAFETY: input and output pointers are valid for the sizes passed; synchronous call.
    unsafe {
        DeviceIoControl(
            handle.0,
            code,
            input.map(|q| (q as *const STORAGE_PROPERTY_QUERY).cast::<c_void>()),
            in_size,
            Some(out.as_mut_ptr().cast()),
            out_size,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    Some(usize::try_from(returned).ok()?.min(out.len()))
}

fn query_property(handle: &Handle, id: STORAGE_PROPERTY_ID, out: &mut [u8]) -> Option<usize> {
    let query = STORAGE_PROPERTY_QUERY { PropertyId: id, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
    ioctl(handle, IOCTL_STORAGE_QUERY_PROPERTY, Some(&query), out)
}

fn device_descriptor(handle: &Handle) -> Option<DeviceDescriptor> {
    let mut buf = vec![0u8; 4096];
    let n = query_property(handle, StorageDeviceProperty, &mut buf)?;
    storage::parse_device_descriptor(buf.get(..n)?)
}

/// Fixed internal drives (`\\.\PhysicalDriveN`) and the warnings found on the way.
pub fn disks() -> (Vec<RawDisk>, Vec<String>) {
    let mut disks = Vec::new();
    let mut warnings = Vec::new();
    for n in 0..64 {
        let Some(handle) = open_device(&format!(r"\\.\PhysicalDrive{n}")) else { continue };
        let Some(desc) = device_descriptor(&handle) else {
            warnings.push(format!("drive {n} did not describe itself and was left out"));
            continue;
        };
        let mut small = [0u8; 64];
        let seek_penalty = query_property(&handle, StorageDeviceSeekPenaltyProperty, &mut small)
            .and_then(|len| storage::parse_seek_penalty(small.get(..len)?));
        let mut geometry = [0u8; 256];
        let size = ioctl(&handle, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None, &mut geometry)
            .and_then(|len| storage::parse_disk_size(geometry.get(..len)?));
        let (disk, warning) = storage::disk_from(&desc, seek_penalty, size);
        if let Some(w) = warning {
            warnings.push(w);
        }
        if let Some(disk) = disk {
            if disk.size_bytes == 0 {
                warnings.push(format!("the size of drive `{}` could not be read", disk.model));
            }
            disks.push(disk);
        }
    }
    (disks, warnings)
}

/// Internal optical drives (`\\.\CdRomN`).
pub fn optical_drives() -> Vec<RawOptical> {
    (0..16)
        .filter_map(|n| open_device(&format!(r"\\.\CdRom{n}")))
        .filter_map(|h| device_descriptor(&h))
        .filter_map(|d| storage::optical_model(&d))
        .map(|model| RawOptical { model })
        .collect()
}

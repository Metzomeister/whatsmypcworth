//! Operating-system integration that egui/eframe do not cover: one running instance only.
//!
//! Per-monitor DPI awareness comes from the manifest embedded by `build.rs`
//! (`PerMonitorV2`), which winit would otherwise set at run time.

/// Name of the mutex that marks a running instance (per user session).
#[cfg(windows)]
const MUTEX_NAME: &str = "Local\\WhatsMyPCWorth.SingleInstance";

/// Result of [`claim_single_instance`].
#[derive(Debug, PartialEq, Eq)]
pub enum Instance {
    /// This is the only running instance; it keeps the claim until the process exits.
    First,
    /// Another instance is already running (it has been brought to the front).
    AlreadyRunning,
}

/// Claims the single-instance mutex. When another instance holds it, that instance's window
/// (found by one of `titles`) is restored and brought to the front, and `AlreadyRunning` is
/// returned so this process can exit without opening a second window.
#[cfg(windows)]
pub fn claim_single_instance(titles: &[&str]) -> Instance {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name = wide(MUTEX_NAME);
    // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call; null security
    // attributes mean the default descriptor. GetLastError is read right after, on the same
    // thread, as CreateMutexW documents for ERROR_ALREADY_EXISTS.
    let (handle, last_error) = unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        (handle, GetLastError())
    };
    if handle.is_null() {
        // No mutex (should not happen): better two windows than none.
        log::warn!("single-instance mutex unavailable (error {last_error})");
        return Instance::First;
    }
    if last_error == ERROR_ALREADY_EXISTS {
        bring_to_front(titles);
        return Instance::AlreadyRunning;
    }
    // The handle is deliberately never closed: the mutex lives as long as this process.
    Instance::First
}

/// Non-Windows builds have no single-instance check.
#[cfg(not(windows))]
pub fn claim_single_instance(_titles: &[&str]) -> Instance {
    Instance::First
}

/// Restores and activates the first top-level window with one of `titles`.
#[cfg(windows)]
fn bring_to_front(titles: &[&str]) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    for title in titles {
        let wide_title = wide(title);
        // SAFETY: a null class name is allowed; `wide_title` is NUL-terminated and outlives the call.
        let hwnd = unsafe { FindWindowW(std::ptr::null(), wide_title.as_ptr()) };
        if hwnd.is_null() {
            continue;
        }
        // SAFETY: `hwnd` is a window handle just returned by FindWindowW; these calls only
        // change its show state / activation and fail harmlessly if it closed meanwhile.
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
        return;
    }
}

/// UTF-16 with a terminating NUL, for Win32 `W` functions.
#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn wide_strings_are_nul_terminated() {
        assert_eq!(wide("Ab"), vec![0x41, 0x62, 0]);
        assert_eq!(wide("’"), vec![0x2019, 0]);
    }
}

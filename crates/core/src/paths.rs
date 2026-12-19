//! Where the application keeps its files.

use std::path::PathBuf;

/// Folder name used below the per-user application-data directories.
pub const APP_DIR_NAME: &str = "WhatsMyPCWorth";

/// Directory for things that can be deleted at any time (HTTP cache, pictures):
/// `%LOCALAPPDATA%\WhatsMyPCWorth\cache` on Windows, `$XDG_CACHE_HOME` or `~/.cache` elsewhere.
/// `None` when no home directory can be determined.
pub fn cache_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    }?;
    Some(base.join(APP_DIR_NAME).join("cache"))
}

/// Directory for things worth keeping (settings, manually added parts, chosen products):
/// `%APPDATA%\WhatsMyPCWorth` on Windows, `$XDG_CONFIG_HOME` or `~/.config` elsewhere.
pub fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }?;
    Some(base.join(APP_DIR_NAME))
}

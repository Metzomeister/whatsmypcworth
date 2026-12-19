//! Native hardware scanner.
//!
//! CONTRACT: signature is fixed (docs/ARCHITECTURE.md, "wmpcw-hardware"); the body is to be
//! implemented.

use wmpcw_model::HardwareSnapshot;

/// Reads the installed hardware. Blocking, takes well under 100 ms, needs no administrator
/// rights, never panics: whatever cannot be read is left out and noted in
/// `HardwareSnapshot::warnings`. On operating systems other than Windows the snapshot is
/// empty apart from a warning.
pub fn scan() -> HardwareSnapshot {
    todo!("implemented by the wmpcw-hardware implementer")
}

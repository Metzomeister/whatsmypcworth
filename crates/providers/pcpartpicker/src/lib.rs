//! Price platform `pcpartpicker`. Skeleton - see docs/ARCHITECTURE.md ("Provider crates").

use std::sync::Arc;
use wmpcw_archive::Wayback;
use wmpcw_core::{Http, PriceProvider};

/// All providers of this crate, ready to use.
pub fn providers(http: &Http, wayback: &Wayback) -> Vec<Arc<dyn PriceProvider>> {
    let _ = (http, wayback);
    Vec::new()
}

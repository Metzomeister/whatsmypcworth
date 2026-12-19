//! Price platform `canadacomputers`. Skeleton - see docs/ARCHITECTURE.md ("Provider crates").

use std::sync::Arc;
use wmpcw_core::{Http, PriceProvider};

/// All providers of this crate, ready to use.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    let _ = http;
    Vec::new()
}

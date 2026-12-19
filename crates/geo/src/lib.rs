//! Where is the user (country), and what are currencies worth (today and in the past).
//!
//! * [`detect_region`] / [`country_from_ip`] / [`system_country`]: the country prices are looked up for.
//! * [`Fx`]: exchange rates between any two currencies, today or on a past day.
//!
//! Privacy: the public IP address is never stored or logged. The IP services are asked without the
//! disk cache (their answers contain the address); only the resulting country is kept, in memory.

mod ecb;
mod fx;
mod ip;
mod os;
#[cfg(test)]
mod test_server;

use wmpcw_core::Http;
use wmpcw_model::{Country, Region, RegionSource};

pub use fx::{Fx, FxError, FxRate};

/// Determines the region: public IP address first, then the Windows region setting,
/// then a default (`US`). Never fails.
pub async fn detect_region(http: &Http) -> Region {
    if let Some(country) = country_from_ip(http).await {
        return Region { country, source: RegionSource::IpGeolocation };
    }
    if let Some(country) = system_country() {
        return Region { country, source: RegionSource::SystemLocale };
    }
    Region { country: Country::US, source: RegionSource::Default }
}

/// Country of the public IP address, asked from key-less HTTPS services (first answer wins,
/// short time-outs). `None` when offline or all services fail. The IP address itself is
/// never stored or logged.
///
/// A successful answer is remembered in memory for one hour (not on disk, see the crate docs).
pub async fn country_from_ip(http: &Http) -> Option<Country> {
    ip::country_from_ip(http).await
}

/// Country from the operating system's region settings (Windows: `GetUserDefaultGeoName`,
/// then the language tag of the user locale; elsewhere `LC_ALL` / `LC_MESSAGES` / `LANG`).
pub fn system_country() -> Option<Country> {
    os::system_country()
}

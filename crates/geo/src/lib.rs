//! Where is the user (country), and what are currencies worth (today and in the past).
//!
//! CONTRACT: signatures are fixed (docs/ARCHITECTURE.md, "wmpcw-geo"); bodies marked
//! `todo!()` are to be implemented.

use wmpcw_core::{Http, HttpError};
use wmpcw_model::{Country, Currency, Date, Region};

/// Determines the region: public IP address first, then the Windows region setting,
/// then a default (`US`). Never fails.
pub async fn detect_region(_http: &Http) -> Region {
    todo!("implemented by the wmpcw-geo implementer")
}

/// Country of the public IP address, asked from key-less HTTPS services (first answer wins,
/// short time-outs). `None` when offline or all services fail. The IP address itself is
/// never stored or logged.
pub async fn country_from_ip(_http: &Http) -> Option<Country> {
    todo!("implemented by the wmpcw-geo implementer")
}

/// Country from the operating system's region settings (Windows: `GetUserDefaultGeoName`).
pub fn system_country() -> Option<Country> {
    todo!("implemented by the wmpcw-geo implementer")
}

#[derive(Debug, thiserror::Error)]
pub enum FxError {
    #[error("no exchange rate for {from}->{to} on {date:?}")]
    NoRate { from: Currency, to: Currency, date: Option<Date> },
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("unexpected exchange-rate data: {0}")]
    Parse(String),
}

/// An exchange rate and the day it is from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxRate {
    /// Units of the target currency per one unit of the source currency.
    pub rate: f64,
    /// Day the rate was fixed (the last business day on or before the requested day).
    pub date: Date,
}

/// Exchange rates, current and historical. Cheap to clone; keeps downloaded tables in memory.
#[derive(Clone)]
pub struct Fx {
    #[allow(dead_code)]
    http: Http,
}

impl Fx {
    pub fn new(http: Http) -> Self {
        Fx { http }
    }

    /// Rate `from` -> `to` on `date` (`None` = latest). Same currency -> rate 1.0 without I/O.
    pub async fn rate(&self, _from: Currency, _to: Currency, _date: Option<Date>) -> Result<FxRate, FxError> {
        todo!("implemented by the wmpcw-geo implementer")
    }
}

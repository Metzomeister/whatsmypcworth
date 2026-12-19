//! The engine: scans hardware, identifies components, matches them to products on the
//! region's price platforms, fetches prices (today or for a past day) and reports everything
//! to the UI through `wmpcw_model::protocol`.
//!
//! CONTRACT: public signatures are fixed (docs/ARCHITECTURE.md, "wmpcw-engine"); bodies marked
//! `todo!()` are to be implemented.

pub mod registry;

use std::path::PathBuf;
use wmpcw_core::Http;
use wmpcw_model::{
    Backend, Command, Component, ComponentPricing, Country, Currency, Date, Event, HardwareSnapshot, MatchedProduct,
    PricingContext, ProductCandidate, Waker,
};

/// Start-up options of the engine.
#[derive(Clone, Debug, Default)]
pub struct EngineConfig {
    /// Folder for saved state (`state.json`). `None`: nothing is saved (tests, demo).
    pub data_dir: Option<PathBuf>,
    /// Folder for the HTTP cache. `None`: no cache.
    pub cache_dir: Option<PathBuf>,
    /// Use this snapshot instead of scanning the machine (tests, `--snapshot file.json`).
    pub snapshot: Option<HardwareSnapshot>,
    /// Use this country instead of detecting it.
    pub country: Option<Country>,
}

impl EngineConfig {
    /// The standard per-user folders (see `wmpcw_core::paths`).
    pub fn for_user() -> Self {
        EngineConfig {
            data_dir: wmpcw_core::paths::data_dir(),
            cache_dir: wmpcw_core::paths::cache_dir(),
            snapshot: None,
            country: None,
        }
    }
}

/// The running engine as the UI sees it. Dropping the handle stops the engine.
pub struct EngineHandle {
    _private: (),
}

impl Backend for EngineHandle {
    fn send(&self, _command: Command) {
        todo!("implemented by the wmpcw-engine implementer")
    }

    fn try_recv(&self) -> Option<Event> {
        todo!("implemented by the wmpcw-engine implementer")
    }
}

/// Starts the engine on its own thread (tokio runtime inside). `waker` is called after every
/// queued event. Nothing happens until the UI sends [`Command::Start`].
pub fn spawn(_config: EngineConfig, _waker: Waker) -> EngineHandle {
    todo!("implemented by the wmpcw-engine implementer")
}

/// What to price a component for.
#[derive(Clone, Debug)]
pub struct PriceRequest {
    pub country: Country,
    /// Currency the result is reported in (normally `country.currency()`).
    pub currency: Currency,
    /// `None` = today.
    pub date: Option<Date>,
    /// The product the user chose by hand, if any.
    pub pinned: Option<MatchedProduct>,
    /// Bypass cached answers.
    pub refresh: bool,
}

/// The pricing logic without the UI plumbing. Used by the engine loop and by the CLI.
/// Cheap to clone.
#[derive(Clone)]
pub struct Pricer {
    #[allow(dead_code)]
    http: Http,
}

impl Pricer {
    /// Builds the HTTP client, the web-archive handle, the exchange rates and all providers.
    pub fn new(_config: &EngineConfig) -> Result<Pricer, String> {
        todo!("implemented by the wmpcw-engine implementer")
    }

    /// Region, currency, date and platforms for a pricing run (generation 0).
    pub fn context(&self, _country: Country, _date: Option<Date>) -> PricingContext {
        todo!("implemented by the wmpcw-engine implementer")
    }

    /// Prices one component. `on_progress` receives the intermediate states
    /// (`Searching`, `Fetching`, a matched product) before the final result is returned.
    pub async fn price(
        &self,
        _component: &Component,
        _request: &PriceRequest,
        _on_progress: &(dyn Fn(ComponentPricing) + Send + Sync),
    ) -> ComponentPricing {
        todo!("implemented by the wmpcw-engine implementer")
    }

    /// Free-text product search on the platforms of `country`, scored against `component`,
    /// best first.
    pub async fn search(
        &self,
        _component: &Component,
        _country: Country,
        _query: &str,
    ) -> Result<Vec<ProductCandidate>, String> {
        todo!("implemented by the wmpcw-engine implementer")
    }

    pub fn http(&self) -> &Http {
        &self.http
    }
}

//! The engine: scans hardware, identifies components, matches them to products on the
//! region's price platforms, fetches prices (today or for a past day) and reports everything
//! to the UI through `wmpcw_model::protocol`.
//!
//! CONTRACT: public signatures are fixed (docs/ARCHITECTURE.md, "wmpcw-engine").
//!
//! * [`spawn`] starts the engine thread (one OS thread, a two-worker tokio runtime); the UI
//!   talks to it through [`EngineHandle`] (`protocol::Backend`).
//! * [`Pricer`] is the pricing logic on its own (used by the engine loop and the CLI).
//! * [`registry`] knows the price platforms and which ones serve which country.

mod engine;
mod images;
mod matches;
mod pricing;
mod rates;
pub mod registry;
mod state;
#[cfg(test)]
mod tests;
mod util;

use matches::MatchStore;
use rates::Rates;
use registry::{REFERENCE_MARKETS, Registry};
use std::path::PathBuf;
use std::sync::Arc;
use wmpcw_archive::Wayback;
use wmpcw_core::{Http, HttpConfig};
use wmpcw_geo::Fx;
use wmpcw_model::{
    Backend, Command, Component, ComponentPricing, Country, Currency, Date, Event, HardwareSnapshot, MatchedProduct,
    PricingContext, ProductCandidate, ProviderSummary, Region, RegionSource, Waker,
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
    commands: tokio::sync::mpsc::UnboundedSender<engine::Msg>,
    events: std::sync::mpsc::Receiver<Event>,
}

impl Backend for EngineHandle {
    fn send(&self, command: Command) {
        if self.commands.send(engine::Msg::Cmd(command)).is_err() {
            log::warn!("the engine has stopped; command dropped");
        }
    }

    fn try_recv(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

/// Starts the engine on its own thread (tokio runtime inside). `waker` is called after every
/// queued event. Nothing happens until the UI sends [`Command::Start`].
pub fn spawn(config: EngineConfig, waker: Waker) -> EngineHandle {
    engine::spawn(config, waker, None)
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
    http: Http,
    registry: Arc<Registry>,
    rates: Arc<dyn Rates>,
    /// Automatic matches (component + platform + market -> product), shared by all clones.
    matches: MatchStore,
}

impl Pricer {
    /// Builds the HTTP client, the web-archive handle, the exchange rates and all providers.
    pub fn new(config: &EngineConfig) -> Result<Pricer, String> {
        let http = Http::new(HttpConfig { cache_dir: config.cache_dir.clone(), ..HttpConfig::default() })
            .map_err(|e| format!("cannot start the HTTP client: {e}"))?;
        let wayback = Wayback::new(http.clone());
        let registry = Registry::new(&http, &wayback);
        Ok(Pricer::with_registry(http, registry))
    }

    /// A pricer over the given platforms (e.g. a subset, or test doubles) with live exchange rates.
    pub fn with_registry(http: Http, registry: Registry) -> Pricer {
        let fx = Fx::new(http.clone());
        Pricer::with_rates(http, registry, Arc::new(fx))
    }

    pub(crate) fn with_rates(http: Http, registry: Registry, rates: Arc<dyn Rates>) -> Pricer {
        Pricer { http, registry: Arc::new(registry), rates, matches: MatchStore::default() }
    }

    /// Region, currency, date and platforms for a pricing run (generation 0).
    ///
    /// The region source is reported as [`RegionSource::Manual`]; the engine loop replaces the
    /// region with the one it detected. The platforms are the country's own, most preferred first,
    /// followed by the reference markets used as a fallback (`fallback: true`).
    pub fn context(&self, country: Country, date: Option<Date>) -> PricingContext {
        let date = date.filter(|d| *d < util::today());
        let mut providers: Vec<ProviderSummary> =
            self.registry.for_country(country).iter().map(|p| summary(p.info(), false)).collect();
        for (code, id) in REFERENCE_MARKETS {
            let Some(market) = Country::parse(code) else { continue };
            if market == country || providers.iter().any(|s| s.id == *id) {
                continue;
            }
            if let Some(p) = self.registry.by_id(id).filter(|p| p.currency(market).is_some()) {
                providers.push(summary(p.info(), true));
            }
        }
        PricingContext {
            generation: 0,
            region: Region { country, source: RegionSource::Manual },
            currency: country.currency(),
            date,
            providers,
        }
    }

    /// Prices one component. `on_progress` receives the intermediate states
    /// (`Searching`, `Fetching`, a matched product) before the final result is returned.
    pub async fn price(
        &self,
        component: &Component,
        request: &PriceRequest,
        on_progress: &(dyn Fn(ComponentPricing) + Send + Sync),
    ) -> ComponentPricing {
        self.price_in(component, request, None, &pricing::Run::silent(), on_progress).await
    }

    /// Free-text product search on the platforms of `country`, scored against `component`,
    /// best first.
    pub async fn search(
        &self,
        component: &Component,
        country: Country,
        query: &str,
    ) -> Result<Vec<ProductCandidate>, String> {
        self.search_in(component, country, query).await
    }

    /// The HTTP client all platforms share.
    pub fn http(&self) -> &Http {
        &self.http
    }

    /// The price platforms this pricer uses.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }
}

fn summary(info: &wmpcw_core::ProviderInfo, fallback: bool) -> ProviderSummary {
    ProviderSummary {
        id: info.id.to_string(),
        name: info.name.to_string(),
        homepage: info.homepage.to_string(),
        history: info.history,
        fallback,
    }
}

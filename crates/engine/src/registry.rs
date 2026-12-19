//! Which price platforms exist and which ones are used for which country.

use std::sync::Arc;
use wmpcw_archive::Wayback;
use wmpcw_core::{Http, PriceProvider};
use wmpcw_model::Country;

/// All price platforms the application knows.
pub struct Registry {
    providers: Vec<Arc<dyn PriceProvider>>,
}

/// Preferred platform order per country (provider ids). Countries not listed use every
/// platform that declares the country as a market, in registration order.
const PREFERENCES: &[(&str, &[&str])] = &[
    ("DE", &["geizhals", "alternate", "pangoly", "pcpartpicker"]),
    ("AT", &["geizhals", "alternate", "pangoly", "pcpartpicker"]),
    ("GB", &["pricespy", "pangoly", "pcpartpicker"]),
    ("SE", &["pricespy", "pangoly", "pcpartpicker"]),
    ("NO", &["pricespy", "pangoly", "pcpartpicker"]),
    ("DK", &["pricespy", "pangoly", "pcpartpicker"]),
    ("FI", &["pricespy", "pangoly", "pcpartpicker"]),
    ("FR", &["pricespy", "pangoly", "pcpartpicker"]),
    ("NZ", &["pricespy", "pcpartpicker"]),
    ("US", &["pangoly", "pcpartpicker"]),
    ("CA", &["pangoly", "canadacomputers", "pcpartpicker"]),
    ("AU", &["staticice", "pangoly", "pcpartpicker"]),
    ("JP", &["kakaku", "pangoly"]),
    ("CN", &["zol"]),
    ("TW", &["biggo", "pchome"]),
    ("KR", &["enuri"]),
    ("CZ", &["zbozi", "pcpartpicker"]),
    ("TR", &["akakce"]),
];

/// Market whose prices are converted when a country has no platform of its own, or when
/// the local platforms have no answer: `(country, provider id)`, tried in this order.
pub const REFERENCE_MARKETS: &[(&str, &str)] = &[("DE", "geizhals"), ("US", "pangoly")];

impl Registry {
    /// Builds every provider. Cheap: providers only store the handles.
    pub fn new(http: &Http, wayback: &Wayback) -> Self {
        let mut providers: Vec<Arc<dyn PriceProvider>> = Vec::new();
        providers.extend(wmpcw_provider_geizhals::providers(http));
        providers.extend(wmpcw_provider_pricespy::providers(http));
        providers.extend(wmpcw_provider_pangoly::providers(http));
        providers.extend(wmpcw_provider_kakaku::providers(http, wayback));
        providers.extend(wmpcw_provider_zol::providers(http, wayback));
        providers.extend(wmpcw_provider_pcpartpicker::providers(http, wayback));
        providers.extend(wmpcw_provider_zbozi::providers(http));
        providers.extend(wmpcw_provider_akakce::providers(http));
        providers.extend(wmpcw_provider_staticice::providers(http, wayback));
        providers.extend(wmpcw_provider_taiwan::providers(http));
        providers.extend(wmpcw_provider_enuri::providers(http));
        providers.extend(wmpcw_provider_canadacomputers::providers(http));
        providers.extend(wmpcw_provider_alternate::providers(http));
        Registry { providers }
    }

    /// A registry with exactly these providers (tests).
    pub fn with_providers(providers: Vec<Arc<dyn PriceProvider>>) -> Self {
        Registry { providers }
    }

    pub fn all(&self) -> &[Arc<dyn PriceProvider>] {
        &self.providers
    }

    pub fn by_id(&self, id: &str) -> Option<Arc<dyn PriceProvider>> {
        self.providers.iter().find(|p| p.info().id == id).cloned()
    }

    /// Platforms serving `country`, most preferred first.
    pub fn for_country(&self, country: Country) -> Vec<Arc<dyn PriceProvider>> {
        let serving: Vec<&Arc<dyn PriceProvider>> =
            self.providers.iter().filter(|p| p.currency(country).is_some()).collect();
        let order = PREFERENCES.iter().find(|(c, _)| *c == country.code()).map(|(_, ids)| *ids).unwrap_or(&[]);
        let mut out: Vec<Arc<dyn PriceProvider>> = Vec::with_capacity(serving.len());
        for id in order {
            if let Some(p) = serving.iter().find(|p| p.info().id == *id) {
                out.push(Arc::clone(p));
            }
        }
        for p in serving {
            if !out.iter().any(|o| o.info().id == p.info().id) {
                out.push(Arc::clone(p));
            }
        }
        out
    }

    /// Finds the platform (and country) a product page address belongs to.
    pub fn parse_url(&self, url: &str) -> Option<(Arc<dyn PriceProvider>, Country, wmpcw_model::ProductRef)> {
        self.providers.iter().find_map(|p| p.parse_url(url).map(|(c, r)| (Arc::clone(p), c, r)))
    }
}

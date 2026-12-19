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
/// platform that declares the country as a market, in registration order; a platform listed
/// here that does not serve the country is ignored.
///
/// The ids and markets are those the provider crates declare in their `ProviderInfo`:
/// geizhals (DE, AT, 16 euro countries via the EU-wide listing), alternate (DE, AT),
/// pricespy (GB, SE, NO, DK, FI, FR, NZ), pangoly (US, CA, GB, DE), kakaku (JP), zol (CN),
/// zbozi (CZ), akakce (TR), staticice (AU), biggo and pchome (TW), enuri (KR),
/// canadacomputers (CA) and pcpartpicker (24 countries, no search: pinned products only,
/// therefore always last).
const PREFERENCES: &[(&str, &[&str])] = &[
    ("DE", &["geizhals", "alternate", "pangoly", "pcpartpicker"]),
    ("AT", &["geizhals", "alternate", "pcpartpicker"]),
    ("GB", &["pricespy", "pangoly", "pcpartpicker"]),
    ("SE", &["pricespy", "pcpartpicker"]),
    ("NO", &["pricespy", "pcpartpicker"]),
    ("DK", &["pricespy", "pcpartpicker"]),
    ("FI", &["pricespy", "geizhals", "pcpartpicker"]),
    ("FR", &["pricespy", "geizhals", "pcpartpicker"]),
    ("NZ", &["pricespy", "pcpartpicker"]),
    ("US", &["pangoly", "pcpartpicker"]),
    ("CA", &["pangoly", "canadacomputers", "pcpartpicker"]),
    ("AU", &["staticice", "pcpartpicker"]),
    ("JP", &["kakaku"]),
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

    /// Every registered platform, in registration order.
    pub fn all(&self) -> &[Arc<dyn PriceProvider>] {
        &self.providers
    }

    /// The platform with this provider id (`ProviderInfo::id`).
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
        // The rest in registration order, but platforms without a product search (they can only
        // price pinned products) after every platform that can find a product by itself.
        let mut rest: Vec<&Arc<dyn PriceProvider>> =
            serving.into_iter().filter(|p| !out.iter().any(|o| o.info().id == p.info().id)).collect();
        rest.sort_by_key(|p| !p.info().searchable);
        out.extend(rest.into_iter().map(Arc::clone));
        out
    }

    /// The market in which `provider` is asked on behalf of a user in `country`: `country` itself
    /// when the platform serves it, else the platform's reference market (see
    /// [`REFERENCE_MARKETS`]), else the first market the platform declares.
    pub fn market_for(&self, provider: &dyn PriceProvider, country: Country) -> Country {
        if provider.currency(country).is_some() {
            return country;
        }
        let id = provider.info().id;
        REFERENCE_MARKETS
            .iter()
            .filter(|(_, p)| *p == id)
            .find_map(|(c, _)| Country::parse(c).filter(|c| provider.currency(*c).is_some()))
            .or_else(|| provider.info().markets.first().map(|m| m.country))
            .unwrap_or(country)
    }

    /// Finds the platform (and country) a product page address belongs to.
    pub fn parse_url(&self, url: &str) -> Option<(Arc<dyn PriceProvider>, Country, wmpcw_model::ProductRef)> {
        self.providers.iter().find_map(|p| p.parse_url(url).map(|(c, r)| (Arc::clone(p), c, r)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_core::HttpConfig;

    #[test]
    fn preference_table_names_real_platforms_of_their_country() {
        let http = Http::new(HttpConfig::default()).unwrap();
        let wayback = Wayback::new(http.clone());
        let registry = Registry::new(&http, &wayback);
        for (code, ids) in PREFERENCES {
            let country = Country::parse(code).unwrap();
            for id in *ids {
                let provider = registry.by_id(id).unwrap_or_else(|| panic!("unknown provider id {id}"));
                assert!(provider.currency(country).is_some(), "{id} does not serve {code}");
            }
            let first = registry.for_country(country);
            assert_eq!(first.first().map(|p| p.info().id), ids.first().copied(), "{code}");
        }
    }
}

//! Platform order per country.

use super::mock::{Mock, share};
use crate::registry::Registry;
use wmpcw_core::{Http, HttpConfig};
use wmpcw_model::{Country, HistoryDepth};

#[test]
fn preferences_order_and_unknown_countries() {
    let (_, pcpp) = share(Mock::new("pcpartpicker", &[("DE", "EUR"), ("US", "USD")], HistoryDepth::Days(730)));
    let (_, alt) = share(Mock::new("alternate", &[("DE", "EUR"), ("AT", "EUR")], HistoryDepth::None));
    let (_, gh) = share(Mock::new("geizhals", &[("DE", "EUR"), ("AT", "EUR"), ("BE", "EUR")], HistoryDepth::Full));
    let (_, extra) = share(Mock::new("zzz", &[("BE", "EUR")], HistoryDepth::None));
    let registry = Registry::with_providers(vec![pcpp, alt, gh, extra]);
    let ids = |c: &str| -> Vec<&'static str> {
        registry.for_country(Country::parse(c).unwrap()).iter().map(|p| p.info().id).collect()
    };
    assert_eq!(ids("DE"), vec!["geizhals", "alternate", "pcpartpicker"]);
    assert_eq!(ids("AT"), vec!["geizhals", "alternate"]);
    // Not in the table: every serving platform in registration order.
    assert_eq!(ids("BE"), vec!["geizhals", "zzz"]);
    assert!(ids("JP").is_empty());
    let gh = registry.by_id("geizhals").unwrap();
    assert_eq!(registry.market_for(gh.as_ref(), Country::AT), Country::AT);
    assert_eq!(registry.market_for(gh.as_ref(), Country::US), Country::DE);
    let alt = registry.by_id("alternate").unwrap();
    assert_eq!(registry.market_for(alt.as_ref(), Country::US), Country::DE);
}

#[test]
fn real_providers_cover_the_preference_table() {
    let http = Http::new(HttpConfig::default()).unwrap();
    let wayback = wmpcw_archive::Wayback::new(http.clone());
    let registry = Registry::new(&http, &wayback);
    let first = |c: &str| registry.for_country(Country::parse(c).unwrap()).first().map(|p| p.info().id);
    assert_eq!(first("DE"), Some("geizhals"));
    assert_eq!(first("AT"), Some("geizhals"));
    assert_eq!(first("GB"), Some("pricespy"));
    assert_eq!(first("FR"), Some("pricespy"));
    assert_eq!(first("US"), Some("pangoly"));
    assert_eq!(first("CA"), Some("pangoly"));
    assert_eq!(first("AU"), Some("staticice"));
    assert_eq!(first("JP"), Some("kakaku"));
    assert_eq!(first("CN"), Some("zol"));
    assert_eq!(first("TW"), Some("biggo"));
    assert_eq!(first("KR"), Some("enuri"));
    assert_eq!(first("CZ"), Some("zbozi"));
    assert_eq!(first("TR"), Some("akakce"));
    assert_eq!(first("IT"), Some("geizhals"));
    // pcpartpicker (no search) is always last.
    for c in ["DE", "US", "GB", "CA", "AU", "CZ", "SE"] {
        let list = registry.for_country(Country::parse(c).unwrap());
        assert_eq!(list.last().map(|p| p.info().id), Some("pcpartpicker"), "{c}");
    }
    // ... and that holds for every served country, also those without a preference row
    // (IT, ES, NL, BE, ...), so that it never takes one of the two "today" places.
    for provider in registry.all() {
        for market in provider.info().markets {
            let list = registry.for_country(market.country);
            let first_unsearchable = list.iter().position(|p| !p.info().searchable).unwrap_or(list.len());
            assert!(
                list.iter().skip(first_unsearchable).all(|p| !p.info().searchable),
                "{}: {:?}",
                market.country,
                list.iter().map(|p| p.info().id).collect::<Vec<_>>()
            );
        }
    }
    let ca: Vec<&str> = registry.for_country(Country::parse("CA").unwrap()).iter().map(|p| p.info().id).collect();
    assert_eq!(ca, vec!["pangoly", "canadacomputers", "pcpartpicker"]);
    let tw: Vec<&str> = registry.for_country(Country::parse("TW").unwrap()).iter().map(|p| p.info().id).collect();
    assert_eq!(tw, vec!["biggo", "pchome"]);
    // Every preference id names a real platform; every reference market is served.
    for (code, id) in crate::registry::REFERENCE_MARKETS {
        let p = registry.by_id(id).expect(id);
        assert!(p.currency(Country::parse(code).unwrap()).is_some(), "{id} must serve {code}");
    }
}

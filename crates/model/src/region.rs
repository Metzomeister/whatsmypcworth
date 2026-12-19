//! Countries (the "region" a PC is priced in).

use crate::money::{Currency, NumberStyle};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// ISO 3166-1 alpha-2 country code (always two upper-case ASCII letters), e.g. `DE`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Country([u8; 2]);

/// `(code, English name, currency, uses continental number style)`
const COUNTRIES: &[(&str, &str, &str, bool)] = &[
    ("AE", "United Arab Emirates", "AED", false),
    ("AR", "Argentina", "USD", true),
    ("AT", "Austria", "EUR", true),
    ("AU", "Australia", "AUD", false),
    ("BE", "Belgium", "EUR", true),
    ("BG", "Bulgaria", "BGN", true),
    ("BR", "Brazil", "BRL", true),
    ("CA", "Canada", "CAD", false),
    ("CH", "Switzerland", "CHF", false),
    ("CL", "Chile", "USD", true),
    ("CN", "China", "CNY", false),
    ("CZ", "Czechia", "CZK", true),
    ("DE", "Germany", "EUR", true),
    ("DK", "Denmark", "DKK", true),
    ("EE", "Estonia", "EUR", true),
    ("ES", "Spain", "EUR", true),
    ("FI", "Finland", "EUR", true),
    ("FR", "France", "EUR", true),
    ("GB", "United Kingdom", "GBP", false),
    ("GR", "Greece", "EUR", true),
    ("HK", "Hong Kong", "HKD", false),
    ("HR", "Croatia", "EUR", true),
    ("HU", "Hungary", "HUF", true),
    ("ID", "Indonesia", "IDR", true),
    ("IE", "Ireland", "EUR", false),
    ("IL", "Israel", "ILS", false),
    ("IN", "India", "INR", false),
    ("IT", "Italy", "EUR", true),
    ("JP", "Japan", "JPY", false),
    ("KR", "South Korea", "KRW", false),
    ("LT", "Lithuania", "EUR", true),
    ("LU", "Luxembourg", "EUR", true),
    ("LV", "Latvia", "EUR", true),
    ("MX", "Mexico", "MXN", false),
    ("MY", "Malaysia", "MYR", false),
    ("NL", "Netherlands", "EUR", true),
    ("NO", "Norway", "NOK", true),
    ("NZ", "New Zealand", "NZD", false),
    ("PH", "Philippines", "PHP", false),
    ("PL", "Poland", "PLN", true),
    ("PT", "Portugal", "EUR", true),
    ("RO", "Romania", "RON", true),
    ("RU", "Russia", "RUB", true),
    ("SA", "Saudi Arabia", "SAR", false),
    ("SE", "Sweden", "SEK", true),
    ("SG", "Singapore", "SGD", false),
    ("SI", "Slovenia", "EUR", true),
    ("SK", "Slovakia", "EUR", true),
    ("TH", "Thailand", "THB", false),
    ("TR", "Türkiye", "TRY", true),
    ("TW", "Taiwan", "TWD", false),
    ("UA", "Ukraine", "UAH", true),
    ("US", "United States", "USD", false),
    ("VN", "Vietnam", "VND", true),
    ("ZA", "South Africa", "ZAR", false),
];

impl Country {
    pub const DE: Country = Country(*b"DE");
    pub const AT: Country = Country(*b"AT");
    pub const US: Country = Country(*b"US");
    pub const GB: Country = Country(*b"GB");
    pub const CN: Country = Country(*b"CN");
    pub const JP: Country = Country(*b"JP");

    /// Builds a country from its code in a `const` context, e.g. `Country::from_code(*b"SE")`.
    /// Panics (at compile time when used in a `const`) unless the code is two upper-case ASCII letters.
    pub const fn from_code(code: [u8; 2]) -> Self {
        assert!(
            code[0].is_ascii_uppercase() && code[1].is_ascii_uppercase(),
            "country code must be two upper-case ASCII letters"
        );
        Country(code)
    }

    /// Parses a two-letter code, case-insensitively (`"uk"` is accepted as an alias of `GB`).
    pub fn parse(code: &str) -> Option<Self> {
        let bytes = code.trim().as_bytes();
        if bytes.len() != 2 || !bytes.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        let c = Country([bytes[0].to_ascii_uppercase(), bytes[1].to_ascii_uppercase()]);
        Some(if c.0 == *b"UK" { Country::GB } else { c })
    }

    pub fn code(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("??")
    }

    fn entry(&self) -> Option<&'static (&'static str, &'static str, &'static str, bool)> {
        let code = self.code();
        COUNTRIES.binary_search_by(|e| e.0.cmp(code)).ok().map(|i| &COUNTRIES[i])
    }

    /// English country name; the ISO code when the country is not in the built-in table.
    pub fn name(&self) -> &str {
        match self.entry() {
            Some(e) => e.1,
            None => self.code(),
        }
    }

    /// The currency prices are normally quoted in. USD for unknown countries.
    pub fn currency(&self) -> Currency {
        self.entry().and_then(|e| Currency::parse(e.2)).unwrap_or(Currency::USD)
    }

    pub fn number_style(&self) -> NumberStyle {
        match self.entry() {
            Some(e) if e.3 => NumberStyle::Continental,
            _ => NumberStyle::English,
        }
    }

    /// All countries of the built-in table, sorted by code.
    pub fn all() -> impl Iterator<Item = Country> {
        COUNTRIES.iter().filter_map(|e| Country::parse(e.0))
    }
}

impl fmt::Debug for Country {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for Country {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl Serialize for Country {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.code())
    }
}

impl<'de> Deserialize<'de> for Country {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Country::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid country code: {s:?}")))
    }
}

/// How the region was determined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionSource {
    /// Looked up from the public IP address.
    IpGeolocation,
    /// Taken from the Windows region settings because the IP lookup failed.
    SystemLocale,
    /// Chosen by the user.
    Manual,
    /// Nothing worked; a default was assumed.
    Default,
}

/// The region prices are looked up for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub country: Country,
    pub source: RegionSource,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_valid() {
        for pair in COUNTRIES.windows(2) {
            assert!(pair[0].0 < pair[1].0, "{} must sort before {}", pair[0].0, pair[1].0);
        }
        for e in COUNTRIES {
            assert!(Country::parse(e.0).is_some());
            assert!(Currency::parse(e.2).is_some());
        }
    }

    #[test]
    fn lookups() {
        assert_eq!(Country::parse("de"), Some(Country::DE));
        assert_eq!(Country::parse("UK"), Some(Country::GB));
        assert_eq!(Country::DE.name(), "Germany");
        assert_eq!(Country::DE.currency(), Currency::EUR);
        assert_eq!(Country::DE.number_style(), NumberStyle::Continental);
        assert_eq!(Country::US.number_style(), NumberStyle::English);
        let unknown = Country::parse("ZZ").unwrap();
        assert_eq!(unknown.name(), "ZZ");
        assert_eq!(unknown.currency(), Currency::USD);
        assert!(Country::all().count() > 50);
    }
}

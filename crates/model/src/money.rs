//! Currency codes and exact money amounts.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// ISO 4217 currency code (always three upper-case ASCII letters), e.g. `EUR`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Currency([u8; 3]);

macro_rules! currencies {
    ($($name:ident),* $(,)?) => {
        impl Currency {
            $(pub const $name: Currency = Currency(*stringify!($name).as_bytes().first_chunk::<3>().unwrap());)*
        }
    };
}

currencies!(
    EUR, USD, GBP, CHF, CAD, AUD, NZD, CNY, JPY, KRW, TWD, HKD, SGD, INR, BRL, MXN, PLN, CZK, HUF, RON, BGN, SEK, NOK,
    DKK, TRY, UAH, RUB, ZAR, AED, SAR, ILS, THB, MYR, IDR, PHP, VND,
);

impl Currency {
    /// Builds a currency from its code in a `const` context, e.g. `Currency::from_code(*b"EUR")`.
    /// Panics (at compile time when used in a `const`) unless the code is three upper-case ASCII letters.
    pub const fn from_code(code: [u8; 3]) -> Self {
        let mut i = 0;
        while i < 3 {
            assert!(code[i].is_ascii_uppercase(), "currency code must be three upper-case ASCII letters");
            i += 1;
        }
        Currency(code)
    }

    /// Parses a three-letter code, case-insensitively. Returns `None` for anything else.
    pub fn parse(code: &str) -> Option<Self> {
        let bytes = code.trim().as_bytes();
        if bytes.len() != 3 || !bytes.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        Some(Currency([bytes[0].to_ascii_uppercase(), bytes[1].to_ascii_uppercase(), bytes[2].to_ascii_uppercase()]))
    }

    /// The three-letter code, e.g. `"EUR"`.
    pub fn code(&self) -> &str {
        // Invariant: always ASCII letters.
        std::str::from_utf8(&self.0).unwrap_or("???")
    }

    /// Display symbol. Falls back to the ISO code for currencies without a common symbol.
    pub fn symbol(&self) -> &str {
        match self.code() {
            "EUR" => "€",
            "USD" => "$",
            "GBP" => "£",
            "CAD" => "CA$",
            "AUD" => "A$",
            "NZD" => "NZ$",
            "CNY" => "¥",
            "JPY" => "¥",
            "KRW" => "₩",
            "TWD" => "NT$",
            "HKD" => "HK$",
            "SGD" => "S$",
            "INR" => "₹",
            "BRL" => "R$",
            "MXN" => "MX$",
            "PLN" => "zł",
            "CZK" => "Kč",
            "HUF" => "Ft",
            "RON" => "lei",
            "BGN" => "лв",
            "SEK" | "NOK" | "DKK" => "kr",
            "TRY" => "₺",
            "UAH" => "₴",
            "RUB" => "₽",
            "ZAR" => "R",
            "ILS" => "₪",
            "THB" => "฿",
            "PHP" => "₱",
            "VND" => "₫",
            _ => self.code(),
        }
    }

    /// Number of decimals people normally show for this currency.
    pub fn display_decimals(&self) -> u8 {
        match self.code() {
            "JPY" | "KRW" | "HUF" | "VND" | "IDR" | "TWD" => 0,
            _ => 2,
        }
    }

    /// `true` when the symbol is conventionally written before the number (`$12.50`).
    pub fn symbol_first(&self) -> bool {
        matches!(
            self.code(),
            "USD"
                | "GBP"
                | "CAD"
                | "AUD"
                | "NZD"
                | "CNY"
                | "JPY"
                | "KRW"
                | "TWD"
                | "HKD"
                | "SGD"
                | "INR"
                | "BRL"
                | "MXN"
                | "ZAR"
                | "ILS"
                | "THB"
                | "PHP"
                | "TRY"
        )
    }
}

impl fmt::Debug for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl Serialize for Currency {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.code())
    }
}

impl<'de> Deserialize<'de> for Currency {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Currency::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid currency code: {s:?}")))
    }
}

/// How numbers are grouped and where the currency symbol goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NumberStyle {
    /// `1,234.56` – English-speaking countries, China, Japan, Korea.
    #[default]
    English,
    /// `1.234,56` – Germany and most of continental Europe.
    Continental,
}

/// An exact amount of money, stored in hundredths of the currency unit
/// (also for zero-decimal currencies such as JPY, to keep arithmetic uniform).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Money {
    pub cents: i64,
    pub currency: Currency,
}

impl Money {
    pub const fn new(cents: i64, currency: Currency) -> Self {
        Money { cents, currency }
    }

    pub const fn zero(currency: Currency) -> Self {
        Money { cents: 0, currency }
    }

    /// Builds an amount from a decimal number of currency units (`12.5` -> 12.50).
    /// Non-finite input yields zero.
    pub fn from_major(amount: f64, currency: Currency) -> Self {
        let cents = if amount.is_finite() { (amount * 100.0).round() as i64 } else { 0 };
        Money { cents, currency }
    }

    /// The amount as a decimal number of currency units.
    pub fn major(&self) -> f64 {
        self.cents as f64 / 100.0
    }

    /// Adds two amounts of the same currency. `None` on currency mismatch or overflow.
    pub fn checked_add(self, other: Money) -> Option<Money> {
        if self.currency != other.currency {
            return None;
        }
        Some(Money { cents: self.cents.checked_add(other.cents)?, currency: self.currency })
    }

    /// Multiplies by a quantity. Saturates on overflow.
    pub fn times(self, quantity: u32) -> Money {
        Money { cents: self.cents.saturating_mul(i64::from(quantity)), currency: self.currency }
    }

    /// Converts into `to` using `rate` (= units of `to` per one unit of `self.currency`).
    pub fn convert(self, rate: f64, to: Currency) -> Money {
        Money::from_major(self.major() * rate, to)
    }

    /// Arithmetic mean of amounts in one currency. `None` when empty or currencies differ.
    pub fn mean<I: IntoIterator<Item = Money>>(amounts: I) -> Option<Money> {
        let mut iter = amounts.into_iter();
        let first = iter.next()?;
        let mut sum = i128::from(first.cents);
        let mut n = 1i128;
        for m in iter {
            if m.currency != first.currency {
                return None;
            }
            sum += i128::from(m.cents);
            n += 1;
        }
        // Round half away from zero.
        let mean = if sum >= 0 { (sum + n / 2) / n } else { (sum - n / 2) / n };
        Some(Money { cents: mean as i64, currency: first.currency })
    }

    /// Formats the amount for display, e.g. `1.234,56 €` or `$1,234.56`.
    pub fn format(&self, style: NumberStyle) -> String {
        let decimals = self.currency.display_decimals();
        let negative = self.cents < 0;
        let abs = self.cents.unsigned_abs();
        let (whole, frac) = if decimals == 0 { ((abs + 50) / 100, 0) } else { (abs / 100, abs % 100) };
        let (group, decimal) = match style {
            NumberStyle::English => (',', '.'),
            NumberStyle::Continental => ('.', ','),
        };
        let digits = whole.to_string();
        let mut number = String::with_capacity(digits.len() + digits.len() / 3 + 4);
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                number.push(group);
            }
            number.push(ch);
        }
        if decimals > 0 {
            number.push(decimal);
            number.push_str(&format!("{frac:02}"));
        }
        let sign = if negative { "-" } else { "" };
        let symbol = self.currency.symbol();
        if self.currency.symbol_first() {
            format!("{sign}{symbol}{number}")
        } else {
            format!("{sign}{number} {symbol}")
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format(NumberStyle::English))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn currency_parse_and_code() {
        assert_eq!(Currency::parse("eur"), Some(Currency::EUR));
        assert_eq!(Currency::parse(" usd "), Some(Currency::USD));
        assert_eq!(Currency::parse("EU"), None);
        assert_eq!(Currency::parse("€€€"), None);
        assert_eq!(Currency::EUR.code(), "EUR");
    }

    #[test]
    fn currency_serde_roundtrip() {
        let json = serde_json::to_string(&Currency::CNY).unwrap();
        assert_eq!(json, "\"CNY\"");
        assert_eq!(serde_json::from_str::<Currency>(&json).unwrap(), Currency::CNY);
        assert!(serde_json::from_str::<Currency>("\"12\"").is_err());
    }

    #[test]
    fn formatting() {
        assert_eq!(Money::new(123_456, Currency::EUR).format(NumberStyle::Continental), "1.234,56 €");
        assert_eq!(Money::new(123_456, Currency::USD).format(NumberStyle::English), "$1,234.56");
        assert_eq!(Money::new(5, Currency::EUR).format(NumberStyle::Continental), "0,05 €");
        assert_eq!(Money::new(4_598_000, Currency::JPY).format(NumberStyle::English), "¥45,980");
        assert_eq!(Money::new(-99_900, Currency::GBP).format(NumberStyle::English), "-£999.00");
        assert_eq!(Money::new(100_000_000, Currency::PLN).format(NumberStyle::Continental), "1.000.000,00 zł");
    }

    #[test]
    fn arithmetic() {
        let a = Money::from_major(19.99, Currency::EUR);
        assert_eq!(a.cents, 1999);
        assert_eq!(a.times(3).cents, 5997);
        assert_eq!(a.checked_add(Money::new(1, Currency::EUR)).unwrap().cents, 2000);
        assert!(a.checked_add(Money::new(1, Currency::USD)).is_none());
        assert_eq!(a.convert(1.1, Currency::USD), Money::new(2199, Currency::USD));
        let mean = Money::mean([Money::new(100, Currency::EUR), Money::new(201, Currency::EUR)]).unwrap();
        assert_eq!(mean.cents, 151);
        assert!(Money::mean(std::iter::empty()).is_none());
    }
}

//! Exchange rates as the pricing logic sees them: a small trait so tests can inject fixed rates.

use async_trait::async_trait;
use wmpcw_geo::{Fx, FxRate};
use wmpcw_model::{Currency, Date};

/// Source of exchange rates (`wmpcw_geo::Fx` in the application, fixed tables in tests).
#[async_trait]
pub(crate) trait Rates: Send + Sync {
    /// Units of `to` per one unit of `from` on `date` (`None` = latest). English error text.
    async fn rate(&self, from: Currency, to: Currency, date: Option<Date>) -> Result<FxRate, String>;
}

#[async_trait]
impl Rates for Fx {
    async fn rate(&self, from: Currency, to: Currency, date: Option<Date>) -> Result<FxRate, String> {
        Fx::rate(self, from, to, date).await.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
pub(crate) mod fixed {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Fixed rates; the inverse direction is derived. Records every lookup.
    #[derive(Default)]
    pub(crate) struct FixedRates {
        pub rates: HashMap<(Currency, Currency), f64>,
        pub calls: Mutex<Vec<(Currency, Currency, Option<Date>)>>,
    }

    impl FixedRates {
        pub fn with(pairs: &[(Currency, Currency, f64)]) -> Self {
            FixedRates { rates: pairs.iter().map(|(a, b, r)| ((*a, *b), *r)).collect(), calls: Mutex::new(Vec::new()) }
        }

        pub fn calls(&self) -> Vec<(Currency, Currency, Option<Date>)> {
            self.calls.lock().map(|c| c.clone()).unwrap_or_default()
        }
    }

    #[async_trait]
    impl Rates for FixedRates {
        async fn rate(&self, from: Currency, to: Currency, date: Option<Date>) -> Result<FxRate, String> {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push((from, to, date));
            }
            let day = date.unwrap_or_else(crate::util::today);
            if from == to {
                return Ok(FxRate { rate: 1.0, date: day });
            }
            if let Some(r) = self.rates.get(&(from, to)) {
                return Ok(FxRate { rate: *r, date: day });
            }
            if let Some(r) = self.rates.get(&(to, from)) {
                return Ok(FxRate { rate: 1.0 / r, date: day });
            }
            Err(format!("no exchange rate for {from}->{to}"))
        }
    }
}

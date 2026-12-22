//! A scriptable price platform for tests (no network).

use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wmpcw_core::{Market, PriceProvider, ProviderError, ProviderInfo};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, Money, Offer, PriceHistory, PriceQuote,
    ProductCandidate, ProductRef, QuoteBasis, SearchQuery,
};

/// How a scripted call fails.
#[derive(Clone, Copy, Debug)]
pub enum Fail {
    Blocked,
    NotFound,
    Parse,
}

impl Fail {
    fn error(self, host: &str) -> ProviderError {
        match self {
            Fail::Blocked => ProviderError::Blocked { host: host.to_string() },
            Fail::NotFound => ProviderError::NotFound,
            Fail::Parse => ProviderError::Parse("price table missing".into()),
        }
    }
}

pub struct Mock {
    info: ProviderInfo,
    search: HashMap<String, Result<Vec<ProductCandidate>, Fail>>,
    current: HashMap<String, Result<PriceQuote, Fail>>,
    dated: HashMap<String, Result<DatedPrice, Fail>>,
    history: HashMap<String, PriceHistory>,
    url_prefix: Option<(String, Country)>,
    delay: Duration,
    calls: Mutex<Vec<String>>,
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

impl Mock {
    /// A platform `id` serving `markets` (`(country, currency)` codes).
    pub fn new(id: &str, markets: &[(&str, &str)], history: HistoryDepth) -> Mock {
        let markets: Vec<Market> = markets
            .iter()
            .map(|(c, cur)| Market {
                country: Country::parse(c).expect("country"),
                currency: Currency::parse(cur).expect("currency"),
            })
            .collect();
        Mock {
            info: ProviderInfo {
                id: leak(id),
                name: leak(&format!("Mock {id}")),
                homepage: leak(&format!("https://{id}.example/")),
                markets: Box::leak(markets.into_boxed_slice()),
                history,
                searchable: true,
            },
            search: HashMap::new(),
            current: HashMap::new(),
            dated: HashMap::new(),
            history: HashMap::new(),
            url_prefix: None,
            delay: Duration::ZERO,
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn unsearchable(mut self) -> Self {
        self.info.searchable = false;
        self
    }

    pub fn on_search(mut self, text: &str, hits: Vec<ProductCandidate>) -> Self {
        self.search.insert(text.to_string(), Ok(hits));
        self
    }

    pub fn search_fails(mut self, text: &str, fail: Fail) -> Self {
        self.search.insert(text.to_string(), Err(fail));
        self
    }

    pub fn on_current(mut self, quote: PriceQuote) -> Self {
        self.current.insert(quote.product.id.clone(), Ok(quote));
        self
    }

    pub fn current_fails(mut self, id: &str, fail: Fail) -> Self {
        self.current.insert(id.to_string(), Err(fail));
        self
    }

    pub fn on_date(mut self, id: &str, answer: DatedPrice) -> Self {
        self.dated.insert(id.to_string(), Ok(answer));
        self
    }

    pub fn on_history(mut self, history: PriceHistory) -> Self {
        self.history.insert(history.product.id.clone(), history);
        self
    }

    /// Recognises `https://<prefix>/<id>` as a product page in `country`.
    pub fn with_urls(mut self, prefix: &str, country: Country) -> Self {
        self.url_prefix = Some((prefix.to_string(), country));
        self
    }

    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    fn log(&self, call: String) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(call);
        }
    }

    fn host(&self) -> String {
        crate::util::host_of(self.info.homepage).unwrap_or_default()
    }

    async fn pause(&self) {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
    }
}

#[async_trait]
impl PriceProvider for Mock {
    fn info(&self) -> &ProviderInfo {
        &self.info
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        self.log(format!("search:{country}:{}", query.text));
        self.pause().await;
        if !self.info.searchable {
            return Err(ProviderError::Unsupported("search"));
        }
        match self.search.get(&query.text) {
            Some(Ok(hits)) => Ok(hits.clone()),
            Some(Err(f)) => Err(f.error(&self.host())),
            None => Ok(Vec::new()),
        }
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        self.log(format!("current:{country}:{}", product.id));
        self.pause().await;
        match self.current.get(&product.id) {
            Some(Ok(q)) => Ok(q.clone()),
            Some(Err(f)) => Err(f.error(&self.host())),
            None => Err(ProviderError::NotFound),
        }
    }

    async fn history(&self, country: Country, product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        self.log(format!("history:{country}:{}", product.id));
        self.pause().await;
        self.history.get(&product.id).cloned().ok_or(ProviderError::Unsupported("price history"))
    }

    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        self.log(format!("price_on:{country}:{}:{date}", product.id));
        self.pause().await;
        match self.dated.get(&product.id) {
            Some(Ok(d)) => Ok(d.clone()),
            Some(Err(f)) => Err(f.error(&self.host())),
            None => Ok(DatedPrice::NoData { reason: "nothing recorded".into() }),
        }
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (prefix, country) = self.url_prefix.as_ref()?;
        let id = url.strip_prefix(&format!("https://{prefix}/"))?;
        Some((*country, product(self.info.id, id)))
    }
}

/// Shares a mock with the registry while the test keeps a handle to read its calls.
pub fn share(mock: Mock) -> (Arc<Mock>, Arc<dyn PriceProvider>) {
    let mock = Arc::new(mock);
    let dynamic: Arc<dyn PriceProvider> = mock.clone();
    (mock, dynamic)
}

pub fn product(provider: &str, id: &str) -> ProductRef {
    ProductRef { provider: provider.into(), id: id.into(), url: format!("https://{provider}.example/{id}") }
}

pub fn hit(provider: &str, id: &str, title: &str) -> ProductCandidate {
    ProductCandidate {
        product: product(provider, id),
        title: title.into(),
        image_url: Some(format!("https://img.example/{provider}/{id}.jpg")),
        price_hint: None,
        mpn: None,
        gtin: None,
        score: 0,
    }
}

pub fn money(cents: i64, currency: Currency) -> Money {
    Money::new(cents, currency)
}

/// A live-offers quote; `offers` are `(merchant, cents)`.
pub fn quote(
    provider: &str,
    id: &str,
    currency: Currency,
    lowest: i64,
    average: Option<i64>,
    offers: &[(&str, i64)],
) -> PriceQuote {
    PriceQuote {
        product: product(provider, id),
        title: Some(format!("{provider} title {id}")),
        image_url: None,
        date: crate::util::today(),
        lowest: money(lowest, currency),
        average: average.map(|a| money(a, currency)),
        offer_count: Some(offers.len() as u32),
        offers: offers
            .iter()
            .map(|(m, c)| Offer { merchant: (*m).into(), price: money(*c, currency), url: None, in_stock: Some(true) })
            .collect(),
        basis: QuoteBasis::LiveOffers,
        conversion: None,
        platforms: Vec::new(),
    }
}

/// A history-based quote valid on `date`.
pub fn dated_quote(provider: &str, id: &str, currency: Currency, lowest: i64, date: Date) -> PriceQuote {
    PriceQuote {
        date,
        offers: Vec::new(),
        offer_count: None,
        average: None,
        basis: QuoteBasis::PriceHistory,
        ..quote(provider, id, currency, lowest, None, &[])
    }
}

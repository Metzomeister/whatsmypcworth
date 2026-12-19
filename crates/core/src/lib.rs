//! Foundation shared by all crates that talk to the network.
//!
//! * [`http`] - the one HTTP client (cache, politeness, block handling, charset decoding)
//! * [`provider`] - the [`PriceProvider`] interface every price platform implements
//! * [`stats`] - turning a list of offers into "cheapest" and "typical" prices
//! * [`extract`] - helpers for pulling prices out of HTML (JSON-LD, microdata, meta tags, price text)
//! * [`paths`] - where the application keeps its files

pub mod extract;
pub mod http;
pub mod paths;
pub mod provider;
pub mod stats;

pub use http::{HostPolicy, Http, HttpConfig, HttpError, HttpStats, Politeness, Request, Response};
pub use provider::{Market, PriceProvider, ProviderError, ProviderInfo};

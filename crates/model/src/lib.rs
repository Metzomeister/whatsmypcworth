//! Shared data model of *What's My PC Worth?*.
//!
//! This crate contains plain data types only: no I/O, no async, no platform code.
//! Every other crate of the workspace depends on it, so it changes rarely.
//!
//! * [`hardware`] – raw facts read from the machine
//! * [`component`] – identified parts that can be priced
//! * [`money`], [`region`] – currencies, amounts, countries
//! * [`pricing`] – products, offers, quotes, history, totals
//! * [`protocol`] – commands and events between UI and engine

pub mod component;
pub mod hardware;
pub mod money;
pub mod pricing;
pub mod protocol;
pub mod region;

pub use component::{
    Component, ComponentId, ComponentKind, IdentityQuality, Origin, QueryKind, SearchQuery, SkipReason,
};
pub use hardware::HardwareSnapshot;
pub use money::{Currency, Money, NumberStyle};
pub use pricing::{
    ComponentPricing, Conversion, DatedPrice, HistoryPoint, MatchedProduct, Offer, PlatformPrice, PriceHistory,
    PriceQuote, PriceState, PriceStatus, ProductCandidate, ProductRef, QuoteBasis, Totals,
};
pub use protocol::{
    Backend, Command, DecodedImage, Event, HistoryDepth, NoticeLevel, PricingContext, ProviderSummary, Waker,
};
pub use region::{Country, Region, RegionSource};

/// Calendar date without time zone (re-exported so all crates use the same type).
pub use jiff::civil::Date;

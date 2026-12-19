# Change request from wmpcw-provider-alternate

## 1. `PriceQuote` cannot carry the manufacturer part number

ALTERNATE's listing rows rarely contain the manufacturer part number (MPN): `WD Blue 1 TB, Festplatte`
and `Crucial MX500 1 TB, SSD` have none, and the research (matching NOTES section 8, verification) showed
that two rows with the identical title are different drives. The MPN is only on the product page, in the
`Product` JSON-LD (`"mpn": "WD10EARZ"`), which `current()` already fetches. `PriceQuote` has no field for
it, so the engine cannot use it to confirm or reject a match.

Proposal (model crate, additive):

```rust
pub struct PriceQuote {
    ...
    /// Manufacturer part number, when the fetched page states it.
    pub mpn: Option<String>,
    /// EAN / GTIN digits, when the fetched page states it.
    pub gtin: Option<String>,
}
```

Until then the data is reachable through the concrete type: `wmpcw_provider_alternate::Alternate::details`
returns the page's `mpn` and `gtin` (same cached page, no extra request after `current`).

## 2. No web-archive handle

Per the contract `providers(http)` has no `Wayback`, and `HistoryDepth::None`. `price_on` therefore answers
only today's date; every other day is `NoData` (never `NotYetListed`, there is no positive evidence). If the
owner wants past days for ALTERNATE, the constructor would need a `&Wayback` and ARCHITECTURE 3.6 a row change.

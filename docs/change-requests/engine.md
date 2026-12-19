# Change requests from wmpcw-engine

## 1. "Force refresh" cannot reach the providers' HTTP cache

`Command::PriceAll { force_refresh: true }` and `PriceRequest::refresh` promise to bypass cached
answers. The engine can only ignore its own saved matches (it searches again); every provider builds
its own `Request`s with `cache_for(...)`, and neither `PriceProvider` nor `Http` offers a way to say
"refresh this one call". So a forced refresh still gets cached search results (30 days) and cached
offers (6 hours).

Possible fix (core, additive): a task-local or per-`Http`-clone "refresh" flag that `Http::send`
honours for `cache_for` requests, e.g. `Http::refreshing(&self) -> Http` returning a clone that shares
politeness, block list and cache but treats every request as `.refresh(true)`. The engine would then
hand the refreshing clone to providers through `Registry::new` for a forced run.

## 2. `PriceRequest` has no market for a pinned product

A product pinned from another country's page (`PinUrl` with a `geizhals.at` address while the user is
in the US) carries its market only in the engine's saved state; `PriceRequest::pinned` is a bare
`MatchedProduct`. The engine therefore asks the platform in `Registry::market_for(provider, country)`
(the user's country if served, else the reference market, else the platform's first market), which can
differ from the market the user pinned in. Proposal: `PriceRequest::pinned_market: Option<Country>`.

Interim (review fix): the engine loop now passes the market saved with the pin (`Pin::country`) to
its crate-internal pricing call, so pins made through the engine are priced in their own market. Only
callers of the public `Pricer::price` (the CLI) still get `market_for`.

## 3. Manufacturer part number of a fetched product (supports `docs/change-requests/alternate.md` §1)

The engine would use `PriceQuote::mpn` (proposed by the ALTERNATE provider) to reject a match whose
page states a different part number than the component's `part_number`. Through
`Arc<dyn PriceProvider>` the interim `Alternate::details` is unreachable (no downcast), so nothing is
implemented until the model field exists.

## 4. ARCHITECTURE 3.7 step 2 ("minus those whose host is in a cool-down") - wording

`ProviderInfo` names one `homepage`, but several platforms use one host per market (geizhals.de /
.at / .eu, pricespy.co.uk / prisjakt.nu / ...). Checking the homepage host dropped, for example, the
geizhals.eu listing of a French user while only geizhals.de was cooling down, and it threw away answers
that `Http` still serves from its disk cache during a cool-down (a cached price history makes a second
date free). The engine therefore no longer looks up cool-downs itself: `Http` refuses requests to a
cooling host at once (no network, no queue wait) with `Blocked`; the engine reports that once per run
(`Notice(Warning, "provider-blocked")`) and does not ask that platform market again in the run. Proposal:
reword step 2 accordingly, or add per-market hosts to `ProviderInfo` if an up-front check is wanted.

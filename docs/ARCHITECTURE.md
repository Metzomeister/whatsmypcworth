# What's My PC Worth? – Architecture and contracts

A native Windows desktop application, written in Rust, shipped as **one self-contained `.exe`**.

1. It reads every hardware component installed in the PC (everything except the case).
2. It finds out which country the user is in (IP address) and asks the price platforms of
   **that** country what each part costs – cheapest offer and typical price.
3. It adds the parts up: what would this PC cost today.
4. It can answer the same question for a past day ("what did exactly these parts cost on
   2021-06-18?") from the platforms' price histories and from web archives.
5. It shows a picture of every part and must feel instant: start-up ≈ 0.1 s, hardware scan
   < 0.1 s, zero CPU when idle, results streaming in as they arrive, everything cached.

The research behind every decision is in `research/<topic>/NOTES.md` (not committed; each file
ends with an independent verification section – where the two disagree, the verification wins).

---------------------------------------------------------------------------------------------

## 1. Workspace

```
crates/model        wmpcw-model      plain data types, no I/O            (FROZEN – see rule R3)
crates/core         wmpcw-core       Http client, PriceProvider trait, offer statistics, HTML helpers
crates/archive      wmpcw-archive    Wayback Machine: find + read archived product pages
crates/geo          wmpcw-geo        country from IP / Windows settings, exchange rates (now + past)
crates/hardware     wmpcw-hardware   native scanner -> HardwareSnapshot
crates/identify     wmpcw-identify   HardwareSnapshot -> Components, search queries, match scores
crates/providers/*  wmpcw-provider-* one crate per price platform
crates/engine       wmpcw-engine     orchestration, persistence, pictures; implements protocol::Backend
crates/app          whats-my-pc-worth   the GUI (eframe/egui), bin `WhatsMyPCWorth.exe`
crates/cli          wmpcw-cli        bin `wmpcw` – the engine from the command line (testing)
```

Dependency direction (never the other way round):

```
model <- core <- archive <- providers/* <- engine <- app, cli
model <- identify <- engine        model <- hardware <- engine        core <- geo <- engine
```

The UI and the engine talk only through `wmpcw_model::protocol` (`Command`, `Event`, `Backend`).

---------------------------------------------------------------------------------------------

## 2. Rules for everyone who writes code here

**R1 – Own crate only.** Change files only inside the crate you were given. Never edit the
root `Cargo.toml`, `Cargo.lock` by hand, `docs/ARCHITECTURE.md`, or another crate.

**R2 – Dependencies.** Prefer the shared ones (`foo.workspace = true`): serde, serde_json,
jiff, thiserror, async-trait, bytes, log, regex, encoding_rs, tokio, reqwest, image, tempfile.
Anything else goes into your own crate's `Cargo.toml` with an explicit version; check that it
is maintained, MIT/Apache/BSD/Zlib/ISC-style licensed (no GPL/AGPL/LGPL), pure Rust where
possible, and small. Do not add an HTML DOM parser, a second HTTP client, or a second date
library (dates are `jiff::civil::Date`, re-exported as `wmpcw_model::Date`).

**R3 – Frozen contracts.** `wmpcw-model` and the public signatures in the skeleton files of
`core`, `archive`, `geo`, `hardware`, `identify` and `engine` are contracts other people build
against at the same time. Implement them exactly. You may add private items, extra public
helpers and extra modules. If a contract is wrong or missing something you truly need, do
not change it: write what you need and why into `docs/change-requests/<your-crate>.md` and
work around it.

**R4 – The network.** Every request goes through `wmpcw_core::Http`. No own `reqwest::Client`,
no sleeping, no retry loops, no cookies, no browser impersonation, no pretending to be a
browser in any header. If a platform answers with a challenge, CAPTCHA, 403 or 429, that
platform is unavailable – `Http` reports `Blocked`, you pass it on. Never try another way in.
Use only the endpoints that the research notes verified to work with the honest user agent.
Skip endpoints that a platform's robots.txt or terms close to automated clients when an
allowed alternative exists; where the notes flag a legal caveat, add a `// NOTE(terms):`
comment at the call site so it can be reviewed.

**R5 – Be cheap.** Cache every request with `Request::cache_for` (table in §3.1). Ask for as
little as possible: one request to resolve a product, one to price it. Never page through
result lists. Never fetch more than the first result page of a search.

**R6 – Robust parsing.** Platform pages change. Never panic, never index without checking,
no `unwrap`/`expect`/`[]` on data from outside (tests excepted). A page that does not look
as expected is `ProviderError::Parse("what was missing")`. Prices are parsed into integer
hundredths (`Money::cents`), never kept as floats. Compile each `Regex` once
(`std::sync::LazyLock`).

**R7 – Privacy.** Serial numbers, UUIDs, MAC addresses, the IP address, device instance ids
never leave the hardware crate, are never logged and never written to disk. The only data
sent to a platform is a product search text / product id.

**R8 – Tests.** Every parser is unit-tested against real fixtures: copy what you need from
`research/<topic>/samples/` (and `verify/`) into `crates/<you>/tests/fixtures/`, trimmed to
the relevant fragment where a file is larger than ~60 kB (keep the bytes of the fragment
unchanged, keep the original charset). `cargo test` must never touch the network. Live checks
go into `examples/live.rs` (run by hand: `cargo run -p <crate> --example live -- <args>`),
making at most a handful of requests.

**R9 – Quality bar.** `cargo clippy -p <crate> --all-targets -- -D warnings` is clean,
`cargo fmt -p <crate>` applied (rustfmt: `max_width = 120`, see `rustfmt.toml`). Public items
have doc comments that say what they mean, not how they are implemented. Code and comments
are English. No `unsafe` outside `wmpcw-hardware` and the Windows calls in `wmpcw-geo`/`app`;
every `unsafe` block has a `// SAFETY:` comment.

**R10 – Building while others build.** Many people compile this workspace at once. Always
pass your own target directory so builds neither block nor break each other:
`--target-dir E:/Projekte/WMPCW/target-agents/<your-crate>` on every cargo command, and
build only your package (`-p <crate>`). cargo is not on PATH: PowerShell
`$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"`, Bash `export PATH="$HOME/.cargo/bin:$PATH"`.
Toolchain: stable-x86_64-pc-windows-gnu, Rust 1.100, edition 2024. The first build of a
fresh target directory takes a few minutes (TLS stack) – start it early, in the background.
If a crate you depend on is temporarily broken by its author, wait a minute and retry.

---------------------------------------------------------------------------------------------

## 3. Crate contracts

### 3.1 wmpcw-core

`http.rs` – see the doc comments in the skeleton; they are the specification. Additional rules:

* **Block detection** (in `Http::send`, before the caller sees the response): status 429;
  status 403 or 503 with a `cf-mitigated` header; a body (first 8 kB, any status) containing
  one of the challenge markers `Just a moment...`, `Attention Required! | Cloudflare`,
  `cf-challenge`, `/cdn-cgi/challenge-platform/`, `captcha-delivery.com`, `Access Denied` +
  `akamai`/`edgesuite` reference, `g-recaptcha`, `hcaptcha`; any other 403. A status listed
  with `Request::allow_status` is exempt from the status rules (not from the body markers).
  A block starts the host's cool-down: `HttpConfig::block_cooldown`, or the `Retry-After`
  header when that is longer (cap 6 h). During the cool-down `send` fails immediately with
  `Blocked` (no network). The block list is kept in memory and, when `cache_dir` is set,
  in `<cache_dir>/blocked.json` so that a restart does not hit the host again.
  Hosts are compared exactly (`www.example.com` and `example.com` are different hosts).
* **Politeness**: per host and per `Politeness` class, at most `max_concurrent` requests in
  flight and at least `min_interval` between request starts; `set_host_policy` overrides both
  classes for one host. Waiting happens inside `send` (async), in arrival order. Cache hits
  do not wait and do not count.
* **Cache**: only 2xx responses, only when `cache_for` was called. Key = method + URL + body
  (stable hash, e.g. FNV-1a 64 or SHA-256 – not `DefaultHasher`). One file per entry under
  `<cache_dir>/http/` holding status, final URL, headers, fetch time, expiry and body;
  written atomically (temp file + rename); a corrupt or expired entry is a miss. Concurrent
  identical requests are coalesced (the second waits for the first and reads the cache).
* **Retries**: network error, time-out, 5xx (except a detected block): wait 1 s, 3 s, ...
  between attempts; default 1 retry for GET, 0 for POST.
* **Decoding**: transparent gzip/brotli; if a body still starts with `1f 8b` (the web archive
  sometimes sends gzip without saying so) it is gunzipped. `Response::text` per its doc
  comment, using `encoding_rs` (`Encoding::for_label`).
* reqwest client: rustls, HTTP/2, no cookie store, redirect limit 8 (0 for `no_redirects`),
  `Accept-Language` and `Accept` are NOT set by default (callers add headers when needed).

**Cache lifetimes** (callers choose; use these):

| what | `cache_for` |
|---|---|
| search / autocomplete result used to resolve a product id | 30 days |
| current offers / product page | 6 hours |
| a platform's own price history | 12 hours |
| web-archive index query (CDX) for a past window | 30 days |
| web-archive snapshot body | 365 days |
| exchange rates: latest / historical table | 12 hours / 30 days |
| country from IP | 1 hour |
| pictures | 30 days |

`stats.rs`, `extract.rs` – doc comments are the specification. `parse_price` must be correct
for German (`1.234,56`), English (`1,234.56`), Swiss (`1'234.50`), French (`1 234,56`,
also with U+00A0 / U+202F), integer yen/won (`45,980`), and `279,-`. A single `,` or `.`
followed by exactly three digits is a grouping separator (`1,299` = 1299.00, `45.980` = 45980.00).

`provider.rs` – written already; do not change.

### 3.2 wmpcw-archive

Notes: `research/archives/NOTES.md`. Implement `Wayback` per the doc comments.
* CDX: `https://web.archive.org/cdx/search/cdx?url=...&from=YYYYMMDD&to=YYYYMMDD&output=json&fl=timestamp,original,statuscode,mimetype&filter=statuscode:200&collapse=timestamp:8`.
  45 s time-out, retried once by `Http` (`retries(1)`), an HTML "Temporarily Offline" 503 page
  or repeated failure -> `ArchiveError::Unavailable`.
* Host policy for `web.archive.org`: at most 2 in flight, 500 ms spacing.
* `fetch`: `Capture::raw_url()`, redirects followed, cached 365 days; a body that is itself a
  block/challenge page or tiny (< 2 kB) is `Parse`.
* `nearest` queries the window `[date - before, date + after]` once and picks locally.

### 3.3 wmpcw-geo

Notes: `research/geo-fx/NOTES.md`.
* `country_from_ip`: `https://1.1.1.1/cdn-cgi/trace` (`loc=XX`), then `https://api.country.is/`,
  then `https://ipinfo.io/json`; 3 s time-out each, `Politeness::Asset`, cache 1 hour. Reject
  `XX`/`T1` pseudo codes.
* `system_country`: Windows `GetUserDefaultGeoName` (windows-sys); other OS: `LANG`/`LC_ALL`.
* `Fx`: historical and current rates from the ECB reference-rate history (EUR-based; cross
  rates via EUR; weekend/holiday -> last earlier business day, at most 7 days back). Currencies
  the ECB does not publish (TWD, VND, UAH, AED, SAR, ...): latest rates from
  `https://open.er-api.com/v6/latest/USD`; past rates for those -> `FxError::NoRate` unless
  another verified key-less source from the notes covers the day. Tables are parsed once
  and kept in memory behind the handle.

### 3.4 wmpcw-hardware

Notes: `research/hardware-detect/NOTES.md`, prototype `research/hardware-detect/proto/`.
`scan()` fills `HardwareSnapshot` (see `wmpcw_model::hardware` docs) using only native,
fast sources, in parallel threads: raw SMBIOS (`GetSystemFirmwareTable('RSMB')`), CPUID,
SetupAPI (PCI + USB), DXGI, the display-class driver key (`HardwareInformation.qwMemorySize`),
`IOCTL_STORAGE_QUERY_PROPERTY`. **No WMI.** Target < 100 ms, no admin rights.
* PCI/USB id -> name tables are generated at build time into Rust source from trimmed copies of
  `pci.ids` / `usb.ids` checked into the crate (`data/`), plus a hand-curated table of smart
  PSUs, AIO coolers, fan/RGB hubs (ids in the notes §2.7 and the verification section).
  Only the vendors/devices relevant to GPUs, network, sound, storage controllers and capture
  cards are kept, so the tables stay small (target: < 400 kB added to the exe).
* `pci`: only functions that could be a bought part; `onboard` per the notes (§2.6).
  `usb`: only devices inside the case (notes §2.7 container rule); peripherals are dropped.
* JEDEC manufacturer ids -> names with the parity bit stripped.
* Everything non-Windows is behind `cfg(windows)`; other targets return an empty snapshot
  with a warning. The crate must still compile on Linux.

### 3.5 wmpcw-identify

Notes: `research/matching/NOTES.md`, prototype `research/matching/proto/wmpcw_match.py`
(apply every correction of the verification section), corpus `research/matching/samples/corpus.json`
(adapt it to the `HardwareSnapshot` structs and use it as unit tests).
* `identify`: one `Component` per CPU, discrete GPU, mainboard, RAM kit, drive, optical drive,
  add-in card, recognised USB device (cooler / PSU / fan hub), firmware-described PSU.
  Integrated graphics and onboard devices: integrated GPUs are listed with
  `skip = Some(IntegratedGraphics)`; onboard network/sound/controllers are NOT listed at all.
  Laptops and OEM pre-builts (see `RawSystem`): parts that are not sold at retail get
  `skip = Some(OemOnly)`.
* RAM: identical modules are grouped; when the part number denotes a kit of N modules, the
  quantity is modules / N; otherwise one entry with `quantity` = number of modules... priced as
  single modules, or - when the part number is not identifying - a `Generic` entry such as
  `Patriot 32 GB (2 x 16 GB) DDR5-7600` with quantity 1.
* GPU: when `card_name`/`board_vendor` are known -> `Model` identity (`ASUS Prime Radeon RX 9070 XT OC`);
  else `Generic` (chip only) and the query is the chip name.
* Ids are stable and readable: `cpu-0`, `gpu-0`, `board`, `ram-0`, `disk-0`, ... in a
  deterministic order (sorted by model then size), so saved user choices survive a re-scan.
* `manual_component`: no cleaning beyond trimming; kind as given; identity `Model`; queries =
  the text as typed (`QueryKind::Model`).
* `score` and the tokenizer: as specified in the notes §6/§7 with the verified fixes
  (exact must-tokens, fused GPU tokens split, MPN containment check).

### 3.6 Provider crates

Each crate exposes `pub fn providers(http: &Http[, wayback: &Wayback]) -> Vec<Arc<dyn PriceProvider>>`
and implements `wmpcw_core::PriceProvider` (read its doc comments). In the constructor, set
the host policy the notes recommend when it differs from the default (1 request at a time,
1.5 s apart).

| crate | provider id(s) | markets | history | notes |
|---|---|---|---|---|
| geizhals | `geizhals` | DE, AT (+ every other euro country via the EU-wide listing) | Full | `research/geizhals` |
| pricespy | `pricespy` | GB, SE, NO, DK, FI, FR, NZ | Full | `research/pricespy` (+ `europe-other` §Prisjakt) |
| pangoly | `pangoly` | US, CA and its other regions | Days(730) | `research/north-america` |
| kakaku | `kakaku` | JP | Days(730) + archive | `research/east-asia` |
| zol | `zol` | CN | ArchiveOnly | `research/china` |
| pcpartpicker | `pcpartpicker` | US + regional sub-domains | Days(730) + archive (US) | `research/pcpartpicker`; no search (`searchable: false`), products come from `parse_url` |
| zbozi | `zbozi` | CZ | Days (from 2024-03) | `research/europe-other` |
| akakce | `akakce` | TR | Days(180) | `research/europe-other`, `research/rest-of-world` |
| staticice | `staticice` | AU | ArchiveOnly | `research/rest-of-world` |
| taiwan | `biggo`, `pchome` | TW | None | `research/east-asia` |
| enuri | `enuri` | KR | None | `research/east-asia` |
| canadacomputers | `canadacomputers` | CA | None | `research/north-america` |
| alternate | `alternate` | DE, AT (+ its other country shops if they share the parser) | None | `research/matching` §8 |

Rules for all providers:
* `search`: one request. Return at most 20 candidates with title, product reference,
  `price_hint`, `image_url`, `mpn`/`gtin` when the list shows them. Do not score or filter by
  relevance (the engine does); do filter out things that are not products.
* `current`: `summarize_offers` from `wmpcw_core::stats` on the platform's offer list (new,
  in-stock items only where the platform tells). Fill `title`, `image_url` (largest sensible
  picture), `offer_count`, up to 5 `offers`, `date` = today, `basis = LiveOffers`.
* `price_on`: best available source in this order – (1) the platform's own history when it
  covers the day (per-shop history gives an `average`; minimum-only history leaves it `None`);
  (2) web-archive snapshots per the notes (basis `ArchiveSnapshot`, capture within the
  tolerance the notes recommend, otherwise `NoData`). Say `NotYetListed` only on positive
  evidence (a full history that starts later; never merely because nothing was archived).
* `parse_url`: accept the platform's product page addresses (all its country domains).
* `ProductRef::url` must open the product page for the right country in a browser.
* Products are identified per platform id; where ids are shared across countries
  (Geizhals, PriceSpy) the same `ProductRef::id` works for every country.

### 3.7 wmpcw-engine

`spawn` starts one OS thread running a multi-thread tokio runtime (2 workers). It owns the
component list, the saved state and the pricing generation; the UI is a pure view.

**Pricing one component** (`Pricer::price`):
1. `component.skip` set -> `Done(Skipped(reason))`.
2. Platforms = `Registry::for_country(country)` minus those whose host is in a cool-down.
3. **Match** on a platform: pinned product for that platform -> else saved match (state) ->
   else for each query of `identify::search_plan(component)`: `search`, `rank_candidates`,
   take the best; stop at the first query with an acceptable candidate. Matches are saved.
   Report `Searching`, then `Fetching` with the `MatchedProduct`.
4. **Today**: ask the first two platforms that produce a match, concurrently (`current`).
   Combine: `lowest` = minimum, `average` = mean of the platforms' averages (a platform
   without average counts with its lowest), `offers` merged cheapest-first (max 5),
   `product`/`title`/`image_url` from the platform with the lowest price, `platforms` = breakdown.
   If neither answers, continue down the list.
5. **Past day D**: ask platforms in order (`price_on`) until one returns `Price`; platforms
   whose `HistoryDepth` cannot reach D are tried last. Remember `NotYetListed` answers.
6. **Fallback market**: if steps 4/5 gave no price and nobody said `NotYetListed`, repeat
   them for `registry::REFERENCE_MARKETS` (skipping the user's own country) and convert with
   `Fx::rate(from, to, D)`; set `PriceQuote::conversion`. The same conversion applies when a
   platform quotes a currency other than `request.currency`.
7. Result: `Priced` | `NotYetAvailable` (someone said `NotYetListed`; use the earliest
   `first_listed`) | `NoData` | `NoMatch` | `Failed` (all platforms errored; message of the
   first error).

All components are priced concurrently; `Http` does the per-host queueing. A new generation
(country or date changed, `PriceAll`) aborts the tasks of the old one. `Event::Busy(true)` is
sent when work starts and `Busy(false)` when the last task ends.

**Commands**: see `protocol.rs`. `Start` = scan (blocking thread) and region detection in
parallel -> `Components`, `Context` -> price all. `SetCountry` / `SetDate` -> new `Context`
(generation + 1) -> price all. Editing commands change the list, save state, emit
`Components`, and (re)price the affected component. `PinUrl`: `Registry::parse_url`; an
address of no known platform -> `Notice(Warning, "pin-url-unknown")`.

**Saved state** (`<data_dir>/state.json`, written atomically, tolerant of unknown/missing
fields): manual components, per-component quantity overrides and exclusions, pinned products,
saved automatic matches (keyed by component id + name + provider + country), manual country.
Never the hardware snapshot.

**Pictures** (`LoadImage`): `Request::get(url).asset().cache_for(30 days)`, then on a blocking
thread: sniff the format from the bytes, decode with `image` (JPEG, PNG, WebP, GIF), scale the
longer side down to `max_px` (Triangle filter), -> `Event::Image`. AVIF or SVG bytes -> error
text; the UI shows its placeholder.

**History** (`LoadHistory`): the matched product's `history()` converted to the run's currency.

### 3.8 app (GUI)

Notes: `research/gui-stack/NOTES.md` (stack, measured numbers, pitfalls – read §5–§10 and the
verification section). eframe 0.38 + glow, egui_extras date picker (jiff), egui_plot.
Requirements:
* **Fast**: first frame as early as possible (window first, engine start after), nothing
  blocking on the UI thread, no continuous repaint – repaint only on input or when the engine
  wakes the UI. No animated spinner that keeps the UI repainting forever (use a spinner only
  while `Busy`, static placeholders otherwise).
* **One window, three areas**: a header (region with flag/name and a country chooser;
  "today" vs. a date picker with quick choices; refresh), a **summary** (big total "cheapest",
  total "typical", how many parts are priced, for a past day the difference to today when
  both are known, hints such as "prices converted from EUR" or "3 parts did not exist yet"),
  and the **component list**: one card per component with picture, kind, name, spec line,
  matched product title (link opens the browser), platform name, cheapest / typical price
  (× quantity), status texts for every `PriceStatus`, and actions: choose another product
  (search dialog with candidate pictures and prices, or paste a product page address),
  change quantity, leave out of the total, remove (manual ones), details (offers table,
  per-platform breakdown, price-history chart, raw detected strings).
* **Parts the scan cannot see**: a clearly visible "add a part" row offering power supply,
  CPU cooler, case fans, and so on; a hint card explains that power supplies cannot be read
  by software. Manual parts are saved by the engine.
* **Languages**: German and English, chosen from the Windows UI language, switchable; all
  texts through one translation table; numbers and currency formatted with
  `Money::format(Country::number_style())`. Dates per language.
* **Look**: a calm, modern, dense-but-readable layout, dark and light theme following the
  system, crisp at 100–200 % scaling, CJK product names render (system font fallback).
* **Backends**: `--demo` uses a built-in `DemoBackend` (realistic fake data incl. every
  status, delayed events, generated placeholder pictures) so the whole UI can be exercised
  offline; default is the real engine. Further flags: `--country XX`, `--date YYYY-MM-DD`,
  `--snapshot <file.json>`, `--lang de|en`, `--screenshot <file.png>` (render, wait until the
  engine is idle or 60 s passed, save the window content as PNG, exit) for automated checks.
* Windows integration: GUI subsystem (no console window), icon + version info embedded,
  single instance, state kept by the engine. The exe must import only system DLLs.

### 3.9 cli

`wmpcw scan [--json]`, `wmpcw identify [--snapshot f.json]`, `wmpcw region`,
`wmpcw providers [--country XX]`, `wmpcw search <provider> <country> <text...>`,
`wmpcw price [--country XX] [--date YYYY-MM-DD] [--snapshot f.json] [--json] [--refresh]`
(prints a table: part, product, platform, cheapest, typical, basis, plus totals) and
`wmpcw price-url <url> [--date ...]`. Plain text output, logging with `-v`.

---------------------------------------------------------------------------------------------

## 4. Honest limits (shown to the user where they matter)

* A normal power supply, an air cooler and case fans do not report themselves to the PC.
  They are added by hand.
* Price platforms offer no public interfaces. The application reads the same pages a visitor
  sees, identifies itself truthfully, asks rarely, caches, and backs off when a platform
  says no. A platform can become unavailable at any time; the application then says so.
* Past prices are as good as the source: a platform's own daily history is exact; a web
  archive copy can be days away from the requested day (the capture day is shown); a
  converted price from another country is an estimate and is labelled as such.

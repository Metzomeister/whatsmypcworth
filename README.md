<p align="center">
  <img src="docs/assets/banner.svg" alt="What's My PC Worth? - what your PC costs today, or on any day in the past" width="100%">
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-b7410e?logo=rust&logoColor=white">
  <img alt="Platform" src="https://img.shields.io/badge/Windows-10%20%7C%2011-2f66e8?logo=windows&logoColor=white">
  <img alt="GUI" src="https://img.shields.io/badge/GUI-egui-4a82f7">
  <img alt="Licence" src="https://img.shields.io/badge/licence-MIT-3fb950">
</p>

A native Windows app, written in Rust, that reads the hardware of your PC and tells you what the
same parts cost today, or what they cost on any day in the past.

| Today | The same PC on 18 June 2025 |
|---|---|
| ![All parts with today's prices](docs/assets/shot-today.png) | ![The same PC priced for 18 June 2025](docs/assets/shot-2025-06-18.png) |

Go back further and parts that were not on sale yet say so, with the day they were first listed.
On 18 June 2021 only the three drives of this PC existed:

![The same PC priced for 18 June 2021: four parts were not on sale yet](docs/assets/shot-2021-06-18.png)

The details of a part show the cheapest shops, the platforms asked and the price history:

![Details of one part: offers, platforms and price history](docs/assets/shot-details.png)

## Contents

- [Features](#features)
- [Download and use](#download-and-use)
- [Command line](#command-line)
- [Price platforms by country](#price-platforms-by-country)
- [Build from source](#build-from-source)
- [Project layout](#project-layout)
- [Limits](#limits)
- [Licence](#licence)

## Features

| | |
|---|---|
| **Reads your hardware** | CPU, graphics card, mainboard, memory and drives, in a few milliseconds and without WMI. |
| **Prices per country** | The country comes from your IP address (or your choice); the price-comparison platforms of that country are asked. |
| **Cheapest and typical** | For every part the cheapest offer and a typical price, plus the totals for the whole PC. |
| **Time travel** | Pick a date and see what the PC cost then. Parts that did not exist yet show their first listing date. |
| **Product pictures** | Loaded from the platforms and cached on disk. |
| **Fast and small** | One `.exe`, no installer, no runtime. Starts in a fraction of a second, uses no CPU while idle. |

## Download and use

1. Download `WhatsMyPCWorth.exe` from the [releases page](../../releases).
2. Start it. The executable is signed with the author's own (self-signed) certificate, which Windows
   does not know, so SmartScreen or an antivirus may still ask first.
3. Add the parts software cannot read (power supply, cooler, case fans) with the product search.

## Command line

The same engine is available as `wmpcw.exe`:

```
wmpcw identify                               # the parts that will be priced
wmpcw price --country DE                     # today's prices
wmpcw price --country DE --date 2021-06-18   # prices on a past day
wmpcw providers                              # the platforms and their countries
```

## Price platforms by country

| Region | Platform | Price history |
|---|---|---|
| Germany, Austria, EU | Geizhals, ALTERNATE | daily, back to about 2017 |
| UK, Nordics, France, New Zealand | PriceSpy / Prisjakt | several years |
| USA, Canada and others | Pangoly, PCPartPicker (pinned link) | up to 2 years, older via the Internet Archive |
| Japan | kakaku.com | 2 years, older via the Internet Archive |
| China | ZOL | via the Internet Archive |
| Czechia, Turkey, Australia, Taiwan, Korea | Zbozi, Akakce, StaticICE, BigGo / PChome, Enuri | varies |

Countries without a platform of their own get an estimate from a reference market, converted with
the exchange rate of that day.

**How the app treats the platforms:** it identifies itself honestly as a program, never works
around bot protection or CAPTCHAs, caches every answer and backs off when a platform says no.
Platforms that block automated clients are not used. Some platforms that do answer still restrict
automated access in their `robots.txt` or terms; check them before heavy or commercial use.

## Build from source

Rust 1.88 or newer:

```
cargo build --release -p whats-my-pc-worth -p wmpcw-cli
cargo test --workspace
```

The executables are written to `target/release/`.

## Project layout

| Crate | Purpose |
|---|---|
| `crates/model` | Shared data types |
| `crates/core` | HTTP client with cache, per-host politeness and block cool-down; provider trait |
| `crates/hardware` | Hardware scan (SMBIOS, CPUID, SetupAPI, DXGI, storage) |
| `crates/identify` | Turns the scan into priceable parts, scores search results |
| `crates/archive`, `crates/geo` | Internet Archive access; country detection and exchange rates |
| `crates/providers/*` | One crate per price platform |
| `crates/engine` | Matching, live and historical pricing, saved state |
| `crates/app`, `crates/cli` | The GUI (`WhatsMyPCWorth.exe`) and the command line (`wmpcw.exe`) |

Details: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Limits

- Tested live for Germany; other countries are covered by tests with recorded pages.
- Prices are listing prices of new parts, not used-market values.
- A part that no shop has in stock any more gets no price for today (or an estimate converted from
  a reference market); its past prices stay available.
- Power supplies, air coolers and case fans cannot be detected and are added by hand.

## Licence

[MIT](LICENSE)

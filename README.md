# What's My PC Worth?

A native Windows app, written in Rust, that reads the hardware of your PC and tells you what the
same parts cost today, or what they cost on any day in the past.

- **Reads your hardware** in a few milliseconds: CPU, graphics card, mainboard, memory, drives.
  Power supply, cooler and case fans cannot be read by software and are added by hand.
- **Prices per country.** The country is taken from your IP address (or chosen by hand) and the
  price-comparison platforms of that country are asked: Geizhals (DE/AT/EU), PriceSpy/Prisjakt
  (UK, Nordics, France), Pangoly (US, Canada and more), kakaku.com (Japan), ZOL (China) and others.
- **Time travel.** Pick a date and see what the PC cost then, from the platforms' price history
  and the Internet Archive. Parts that did not exist yet are shown with their first listing date.
- **Fast and small.** One `.exe`, no installer, no runtime; starts in a fraction of a second and
  uses no CPU while idle. Product pictures are loaded and cached.

## Use

Download `WhatsMyPCWorth.exe` from the releases page and start it. The executable is not signed, so
Windows SmartScreen or an antivirus may ask before the first start.

A command-line version is included as `wmpcw.exe`:

```
wmpcw identify
wmpcw price --country DE
wmpcw price --country DE --date 2021-06-18
```

## Build

Rust 1.88 or newer:

```
cargo build --release -p whats-my-pc-worth -p wmpcw-cli
```

## How it treats the price platforms

The app identifies itself honestly as a program, never works around bot protection or CAPTCHAs,
caches every answer and backs off when a platform says no. Platforms that block automated clients
are not used. Some platforms that do answer still restrict automated access in their `robots.txt`
or terms; check them before heavy or commercial use.

## Limits

- Tested live for Germany; other countries are covered by tests with recorded pages.
- Prices are listing prices of new parts, not used-market values.
- Countries without a platform of their own get a converted estimate from a reference market.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the structure of the code. Licence: MIT.

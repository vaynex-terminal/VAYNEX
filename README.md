<p align="center"><img src="assets/logo.png" width="96" alt="VAYNEX"></p>

<h1 align="center">VAYNEX</h1>

<p align="center">A gold- and crypto-focused charting and order-flow terminal for Windows.<br>
Footprint, order flow, Pine Script, Bar Replay and backtesting, in one fast native program.</p>

<p align="center"><a href="https://github.com/vaynex-terminal/VAYNEX/releases/latest"><b>Download the latest installer</b></a></p>

---

## Features

- **Live data from the exchanges themselves.** Binance USD-M futures first (gold `XAUUSDT`, BTC, stock
  and index perpetuals), plus Bybit, OKX, MEXC and Hyperliquid for the markets Binance does not list.
  Every chart says where its data comes from.
- **XAUUSD CFD** built from Binance's gold trades, priced at the brokers' CFD quote (the live gap is
  measured continuously).
- **Footprint** with Clean / Pro / Institutional / Custom modes: Bid x Ask, Bid x Ask + Delta,
  Imbalance, Volume, Delta, Cluster table, Heatmap; per-bar value area, POC migration, delta flips,
  absorption, exhaustion, unfinished auctions, stop runs, big clusters; presets.
- **Pine Script v5 / v6** indicators run locally (Pine Editor: write, open, save, add to chart),
  including drawings, `request.security`, arrays, maps, UDTs and strategies.
- **Bar Replay and backtesting**: timeline you can drag, long / short position boxes placed with one
  click and sent as market, limit or stop orders, practice accounts, statistics with an equity
  curve, journal, saved sessions.
- **VAYNEX indicators**: OI zones (options walls), daily / weekly zones, order blocks, liquidity pools
  and breaker blocks, multi-timeframe divergence, volume profiles, low volume nodes and more.
- **Alerts** on the desktop, Telegram, e-mail or ntfy.
- **Updates itself** from this repository's releases (each installer is checked against its SHA-256).

Indicators describe what the market did; they are not trade signals.

## Install

Download `VAYNEX-Setup-<version>.exe` from [Releases](https://github.com/vaynex-terminal/VAYNEX/releases)
and run it. On a new PC VAYNEX downloads the older chart history once (gold since 2003, stocks,
indices, forex, coins) and keeps it; after that every chart opens at once. Newer versions are offered
inside the program (Settings > Updates).

Windows may show a SmartScreen notice for a new, unsigned program: *More info > Run anyway*.

## Build from source

Requires the Rust toolchain pinned in `rust-toolchain.toml`.

```
cargo build --release
```

The executable is `target/release/vaynex.exe`. The Windows installer is built with
[Inno Setup 6](https://jrsoftware.org/isinfo.php): `ISCC /DPUBLIC scripts\installer\vaynex.iss`
(see `scripts/release.ps1`).

## Data sources

Live prices, trades and order books come from the exchanges' public APIs. Older daily history comes
from Yahoo Finance and Dukascopy, downloaded on your own PC for your own use; it is not redistributed
here. Their terms apply to that data.

## Privacy

VAYNEX has no account and no server. Settings, layouts, drawings, alerts and replay accounts stay in
your data folder. See [PRIVACY.md](PRIVACY.md).

## License and credits

VAYNEX is free software under the **GNU General Public License v3.0** ([LICENSE](LICENSE)).

It is built on [**Flowsurface**](https://github.com/flowsurface-rs/flowsurface) by Berke and its
contributors (GPL-3.0); their copyright notices are kept. Fonts: Inter and JetBrains Mono (SIL Open
Font License, see `assets/fonts`).

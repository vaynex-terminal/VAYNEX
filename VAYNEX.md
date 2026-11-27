# VAYNEX

VAYNEX is a fork of [Flowsurface](https://github.com/flowsurface-rs/flowsurface) (GPL-3.0),
extended into a gold- and crypto-focused charting and order-flow terminal for Windows.

- License: GPL-3.0, inherited from Flowsurface. Original copyright notices stay in place.
- Upstream: the `upstream` git remote. VAYNEX work lives on `vaynex/main`; `main` tracks upstream untouched.
- UI language: English only.

## Data integrity rules

Every chart, panel and line states its data source. Never mix sources silently.

| Source | What it is | Order flow |
|---|---|---|
| Binance `XAUUSDT` (TradFi perpetual), Hyperliquid HIP-3 `GOLD`, Bybit/Bitget `XAUTUSDT`/`PAXGUSDT` | Exchange trades + order book | Real delta, footprint, heatmap for that venue |
| MT5 / cTrader (IUX, Pepperstone, IC Markets) `XAUUSD` | Broker CFD quote ticks | Estimated delta only (tick rule); no market-wide book |
| Deribit BTC options | Options OI by strike, live | OI zones, real-time |
| CME gold options (OG) / GLD options | Options OI by strike | OI zones, OI is published once per day |

## Roadmap

1. **Foundation** — fork, VAYNEX branding (name, logo, icon, fonts, theme), Windows build into `D:\Vaynex`.
2. **Gold markets** — Binance `XAUUSDT` (done: TradFi perpetuals accepted), verify Hyperliquid `GOLD`;
   aggregated gold flow across venues.
3. **Broker feeds** — MT5 bridge (EA pushes ticks over a local socket), cTrader Open API adapter.
4. **OI Zones** — "Show OI Zones" toggle; background fetchers (Deribit for BTC, CME/GLD for gold);
   walls, gamma flip, 1SD expected move, VRP, ADR confluence; age badge; anchored to the chart's own live price.
5. **VAYNEX lines** — port the indicator/zone/measurement parts of GoldFlow Lines and BTCFlow Lines
   (bands, VWAP ±σ, PD/PW/swing zones, ADR ladder, S/R, order blocks, trendlines, Fib, divergence lines,
   VP/MP/SP/TPO, trend-bias table). No entry/exit signals.
6. **UX beyond upstream** — TradingView-style navigation polish, Windows multi-window/multi-monitor.
   Done so far: top bar (symbol, 1m–D, Candles/Footprint/Heatmap, Indicators, Layouts, Settings),
   watchlist docked right, one full-size XAUUSDT chart on first run.
   Next: watchlist rows grouped Gold / Crypto with source tags, status bar with feed health,
   indicator legend with hide / settings / remove on hover.
7. **News & calendar** (after the core terminal is solid) — economic calendar panel and chart
   markers from the free ForexFactory weekly JSON (high-impact events, countdown, ±15 min shading),
   with measured gold volatility/spread around each event type from the user's own tick data.
   Headline feed (RSS / World Monitor API) later, as context only — not a bias signal until measured.

## Plugins and licensing note

Code compiled into VAYNEX is GPL-3.0. Separately running services (data feeds, cloud features)
that talk to VAYNEX over a network/IPC protocol can have their own license.

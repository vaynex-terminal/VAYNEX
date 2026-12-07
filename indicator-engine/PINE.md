# TradingView Pine Script in VAYNEX

Paste a Pine Script **v5 or v6** indicator into *Indicators → Import Pine Script…*.
VAYNEX checks it, saves it as `indicators/pine/<title>.ind` in the data folder,
adds it to the catalog without a restart (under **My Pine scripts**), and puts
it on the chart. Everything runs locally.

If a script uses something not supported yet, nothing is added and the message
names the line, the column and the feature, e.g.
`line 4, column 9: request.security(): request.* (other symbols / time frames) is not supported yet`.
A script never runs with a feature silently skipped.

## Architecture

Pine runs in its own interpreter (`src/pine/`) instead of being lowered onto
the engine's HIR. Pine's model is different from the native language:

- every variable is a series with history (`x[1]`, also for `var` and reassigned locals);
- every call of a user function or a `ta.*` builtin keeps its own state, even
  inside functions, branches and loops;
- Pine's `na` rules (arithmetic with `na` is `na`, comparisons with `na` are
  `na`/false, `nz`, `na()`), int/float rules (v5: `const int / const int`
  truncates; v6 always divides), `var` / `varip`, v6 lazy `and` / `or`.

Relaxing the engine's restrictions would have changed the rules for all bundled
indicators; a separate interpreter keeps both exact. The Pine program emits the
engine's normal `FrameOutput`. A generated native declaration *shell*
(`shell.rs`) declares the same inputs, plots, styles (with the script's exact
colours) and fills, so the settings panel, legend, data window and source
bindings work unchanged. `indicator_engine::compile` detects Pine by its
`//@version=` line.

Composite builtins are written in Pine from TradingView's documented formulas
(`prelude.pine`), so they get per-call-site state automatically.

Speed: about 17 µs per bar for a script with MACD, Bollinger Bands, RSI,
Supertrend, ATR, Stochastic and HMA; the open bar costs the same per tick.

## Supported

- Declarations: `indicator()` and `strategy()` (overlay, format, precision,
  max_bars_back, `max_lines/labels/boxes/polylines_count`).
- Syntax: variables, `var`, `varip`, type annotations (`int float bool color string`,
  `array<T>`, `matrix<T>`, `map<K, V>`, `line label box table polyline linefill`,
  `chart.point`, user types, `T[]`), `:=`, `+=` …, `if / else if / else`, `switch`,
  `for … to … by`, `for x in`, `for [i, x] in`, `while`, `break`, `continue`, ternaries,
  user functions (defaults, tuple returns), tuple declarations, history `x[n]` on any
  variable, builtin, input or expression.
- User-defined types: `type` with field defaults, `T.new()`, `T.copy()`, `obj.field`,
  `obj.field := …`; `enum`; `method` (dispatched on the first parameter's type) and
  method syntax on built-in objects (`a.push(x)`, `gL.pop().delete()`).
- Arrays (all common `array.*`: new / from / push / pop / shift / unshift / insert /
  remove / get / set / size / clear / fill / includes / indexof / slice / concat / copy /
  reverse / sort / sort_indices / max / min / sum / avg / median / mode / range / stdev /
  variance / first / last / join / every / some / abs / binary_search /
  percentile_nearest_rank / percentrank / standardize / covariance; negative indices),
  matrices (new / get / set / rows / columns / fill / copy / row / col / add_row /
  add_col / remove_row / remove_col / sum / max / min / avg) and maps (new / put / get /
  contains / remove / size / keys / values / clear / copy / put_all).
- Drawings: `line`, `label`, `box`, `polyline`, `linefill`, `table` with their
  constructors (also the `chart.point` overloads), getters, setters, `copy`, `delete` and
  the max-count limits (the oldest is deleted first). x by `xloc.bar_index` or
  `xloc.bar_time`, also past the newest bar; every `label.style_*`; box text; arrows;
  extends; tables at their `position.*`.
- `request.security` (this chart's symbol, any time frame VAYNEX stores: 1, 5, 15, 60,
  240, D, W, M) with `lookahead`, `gaps` and functions / `var` / arrays inside, and
  `request.security_lower_tf` (arrays of intrabar values, tuples of arrays).
- Strategies: `strategy.entry / order / exit (profit, loss, limit, stop) / close /
  close_all / cancel / cancel_all`, `strategy.position_size`, `position_avg_price`,
  `equity`, `netprofit`, `openprofit`, `closedtrades`, `opentrades`, `wintrades`,
  `losstrades`, `grossprofit`, `grossloss`, `max_drawdown`; pyramiding, commission
  (percent / per contract / per order), qty types, slippage, `process_orders_on_close`.
  Fills are marked on the chart and a results table sits in the bottom-right corner.
- Series and chart facts: `open high low close volume time time_close bar_index hl2
  hlc3 ohlc4 hlcc4`, `barstate.*`, `last_bar_index`, `last_bar_time`, `timenow`,
  `timeframe.period / multiplier / is* / in_seconds() / from_seconds()`,
  `syminfo.ticker / tickerid / root / prefix / mintick / currency`, time functions with
  UTC or fixed-offset time zones.
- Inputs: `input`, `input.int / float / bool / string / color / source / price /
  text_area`; options, bounds, groups, tooltips, inline.
- All `ta.*`, `math.*`, `color.*`, `str.*` listed in phase 1, plus `str.split`, `str.trim`,
  `str.pos`, `str.replace`, `str.repeat`.
- Output: `plot` (all styles, `linestyle`), `hline`, `fill`, `bgcolor`, `plotshape`,
  `plotchar`. `log.*` is accepted and ignored.
- Alerts: `alertcondition(cond, title, message)` fires once when a bar closes with the
  condition true; `alert(message, freq)` fires once per bar and call site
  (`alert.freq_once_per_bar_close` waits for the close; `freq_all` counts as once per bar).
  They pop up (and go to Telegram / webhook) when the indicator's alert checkbox is on.
  `{{close}}` in a message is replaced; other placeholders are left as they are.

## Notes on fidelity

- Calculations follow TradingView's documented formulas and Pine's execution rules
  (tests in `src/pine/tests.rs`). Differences come from data, not arithmetic:
  - the chart's own feed (e.g. VAYNEX's XAUUSD CFD is Binance XAUUSDT shifted to
    Swissquote's gold price; TradingView's XAUUSD comes from another broker);
  - other time frames come from the exchange's bars (gold D1 bars start at 00:00 UTC
    here, TradingView's gold daily session at the futures/broker roll);
  - EMA/RMA-based values depend on how much history is loaded.
- `request.security` reads bars VAYNEX fetched for the symbol (600 per time frame,
  1500 daily). A script that needs more asks for them back to the chart's first bar
  (up to 20,000 bars, e.g. two weeks of M1); the chart recalculates when they arrive.
  On the open bar the developing higher-time-frame bar is the stored one brought up
  to the current price.
- The open bar of a script that needs > 15 ms per tick (big `barstate.islast` drawing
  blocks) updates at most every few hundred ms instead of on every trade.
- `chart.left_visible_bar_time` / `right_visible_bar_time`: the newest 150 bars
  (VAYNEX does not re-run scripts when the chart scrolls).
- Label and table text uses VAYNEX's fonts at TradingView's size steps; overlapping
  labels are drawn as TradingView does (no automatic spacing).
- Translucent colours blend in linear light (look a little stronger than on TradingView).

## Not supported yet (reported with the line)

`request.security` on another symbol, `request.dividends / earnings / financial /
quandl / seed / economic`, IANA time-zone names ("America/New_York"), libraries
(`import` / `export`), `str.match` (regular expressions), trailing stops and OCA groups
in strategies, gradient `fill(top_value, …)`, dynamic `fill` colours, `barcolor`,
`plotcandle` / `plotbar` / `plotarrow`, `force_overlay`, `input.timeframe / session /
symbol / time / enum`, `math.random`.

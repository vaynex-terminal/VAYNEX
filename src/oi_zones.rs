//! OI Zones: options open-interest zones drawn on the chart, kept up to date by VAYNEX itself
//! from several free public sources and merged into clustered zones. Nothing to install.
//!
//! Sources
//! - BTC: Deribit, Bybit, OKX and Binance option open interest (all count OI in BTC), Deribit,
//!   Bybit and OKX fetched every 60 s, Binance (one request per expiry) every 2 min. OKX is unreachable from some countries (DNS-blocked in Thailand); it is
//!   then skipped and retried every 10 min.
//!
//! - Gold: GLD and IAU ETF options from CBOE's delayed quotes (Yahoo's cookie + crumb flow as
//!   GLD's fallback), every 5 min, strikes mapped to gold with the live
//!   gold / GLD ratio and OI converted to ounces of gold. GLD is a proxy for COMEX positioning and
//!   is labelled so. CME's own site forbids scripted access, so it is not
//!   used. Binance XAU options are available separately, in their native price scale.
//!
//! Open interest is counted once a day by the clearing houses (OCC for GLD) and moves through the
//! day only on the crypto venues, so gold zones change at the US open, BTC zones minute by minute.
//! All fetching runs on its own thread; the chart only reads the finished zones.
//!
//! Merge: every source's per-strike OI goes into one list (one unit per asset), the heaviest
//! strikes seed zones that take in the strikes near them (within 0.08 x ADR or a % band,
//! whichever is wider), each zone is centred on its OI-weighted price, and per side the heaviest
//! zones near the price plus the heaviest far from it are kept (`select`). Each zone remembers which sources contributed; the chart lists every source
//! with its age or error.
//!
//! Walls file format (GoldFlow / BTCFlow pipeline), one `tag,price,oi` row per line:
//! `src,<1 COMEX | 2 GLD proxy | 3 Deribit>`, `updated,<epoch s>`, `gold_ref|btc_ref,<price>`,
//! `em_day,<1 sd daily move>`, `vrp,<iv - rv>`, `gamma_flip,<price>`, `call,<strike>,<oi>`,
//! `put,<strike>,<oi>` (other tags are ignored).

mod binance;
mod bybit;
pub mod cme;
pub mod cme_nq;
mod deribit;
pub mod insight;
mod okx;
mod smile;
mod yahoo;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

/// Strikes further than this fraction from the reference price are ignored.
const BAND: f64 = 0.35;
/// Expiries between `MIN_DAYS` and `HORIZON_DAYS` out are summed into the zones.
const MIN_DAYS: f64 = 1.0;
const HORIZON_DAYS: f64 = 35.0;
/// Zones kept per side within `NEAR_SD` daily standard deviations of the price (the ones an
/// intraday chart shows), and the heaviest ones kept beyond that (the majors).
const NEAR_PER_SIDE: usize = 6;
const FAR_PER_SIDE: usize = 3;
const NEAR_SD: f64 = 3.0;
/// A zone lighter than this share of its side's strongest zone is noise and is dropped.
const MIN_ZONE_SHARE: f64 = 0.10;
/// Average daily range estimated from the 1 sd daily move (expected high-low range of a random
/// walk is about 1.6 sd).
const ADR_PER_SD: f64 = 1.6;
const CLUSTER_ADR: f64 = 0.08;
/// One COMEX gold option (OG) is on one 100 oz future.
const COMEX_OZ: f64 = 100.0;
const DAY_MS: f64 = 86_400_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Asset {
    Gold,
    Bitcoin,
    /// Nasdaq 100 (US100 CFD, XYZ100): QQQ options.
    Nasdaq,
}

impl Asset {
    /// Which zones belong to a chart symbol. Gold covers spot CFDs, perps and tokenized gold.
    pub fn for_symbol(symbol: &str) -> Option<Self> {
        let s = symbol.to_ascii_uppercase();
        if s.contains("XAU") || s.contains("GOLD") || s.contains("PAXG") {
            Some(Self::Gold)
        } else if s.contains("BTC") || s.contains("XBT") {
            Some(Self::Bitcoin)
        } else if s.contains("US100")
            || s.contains("NAS100")
            || s.contains("XYZ100")
            || s.contains("NDX")
        {
            Some(Self::Nasdaq)
        } else {
            None
        }
    }

    /// The one unit every source's OI is converted to.
    pub fn unit(self) -> &'static str {
        match self {
            Self::Gold => "oz",
            Self::Bitcoin => "BTC",
            Self::Nasdaq => "NDX",
        }
    }

    /// Smallest join distance around a zone's seed strike, as a fraction of price. Gold: under
    /// one GLD strike step ($1 = ~$11 gold), so neighbouring strikes stay separate levels as on
    /// the MT5 indicator while COMEX $5 strikes still join; BTC: one 500 step near the money.
    fn cluster_pct(self) -> f64 {
        match self {
            Self::Gold => 0.002,
            Self::Bitcoin => 0.008,
            // one QQQ strike ($1 = ~41 index points) is about 0.15 %
            Self::Nasdaq => 0.0012,
        }
    }

    /// Expiries closer than this many days are left out of the week and 35-day views (BTC's
    /// expiring dailies would swamp them); the nearest view keeps them.
    fn min_days(self) -> f64 {
        match self {
            Self::Gold | Self::Nasdaq => 0.0,
            Self::Bitcoin => MIN_DAYS,
        }
    }

    /// A source older than this is left out of the merge (gold OI only settles once a day).
    fn max_source_age_h(self) -> f64 {
        match self {
            Self::Gold => 72.0,
            // CME's Friday file is still the newest on Monday evening
            Self::Nasdaq => 100.0,
            Self::Bitcoin => 2.0,
        }
    }
}

/// One strike's open interest from one source, in the asset's unit.
#[derive(Debug, Clone, PartialEq)]
pub struct StrikeOi {
    pub price: f64,
    pub oi: f64,
    pub is_put: bool,
    /// When this strike's expiry settles (epoch s); 0 = not known (walls files), counted under
    /// every expiry choice.
    pub expiry_s: f64,
    /// Signed gamma exposure (calls +, puts -), so the gamma flip follows the expiry choice;
    /// 0 where the source has no IV.
    pub gex: f64,
    /// Implied volatility (annual, 0.45 = 45 %), OI-weighted over the rows summed here; 0 where
    /// the source has none. Lets the dealer-flow flip re-price gamma at other spot prices.
    pub iv: f64,
}

#[cfg(test)]
impl StrikeOi {
    pub fn new(price: f64, oi: f64, is_put: bool) -> Self {
        Self {
            price,
            oi,
            is_put,
            expiry_s: 0.0,
            gex: 0.0,
            iv: 0.0,
        }
    }
}

/// Sums OI into `list` per (strike, side, expiry); the IV is averaged weighted by OI (rows
/// without an IV leave it alone).
#[allow(clippy::too_many_arguments)]
fn add_strike(
    list: &mut Vec<StrikeOi>,
    price: f64,
    oi: f64,
    is_put: bool,
    expiry_s: f64,
    gex: f64,
    iv: f64,
) {
    match list
        .iter_mut()
        .find(|s| s.price == price && s.is_put == is_put && s.expiry_s == expiry_s)
    {
        Some(s) => {
            if iv > 0.0 {
                s.iv = if s.iv > 0.0 {
                    (s.iv * s.oi + iv * oi) / (s.oi + oi).max(f64::MIN_POSITIVE)
                } else {
                    iv
                };
            }
            s.oi += oi;
            s.gex += gex;
        }
        None => list.push(StrikeOi {
            price,
            oi,
            is_put,
            expiry_s,
            gex,
            iv,
        }),
    }
}

/// The heaviest strike's OI with every expiry at that strike and side summed.
fn heaviest_strike(list: &[StrikeOi]) -> f64 {
    let mut sums: Vec<(f64, bool, f64)> = Vec::new();
    for s in list {
        match sums.iter_mut().find(|t| t.0 == s.price && t.1 == s.is_put) {
            Some(t) => t.2 += s.oi,
            None => sums.push((s.price, s.is_put, s.oi)),
        }
    }
    sums.iter().map(|t| t.2).fold(0.0, f64::max)
}

/// Which option expiries the zones, strike lines and OI numbers count (OI Zones settings).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum ExpiryPick {
    /// Only the front live expiry, like the GoldFlow MT5 indicator: what pins the price today.
    Nearest,
    /// Every expiry up to 7 days out.
    Week,
    /// Every expiry up to 35 days out: the big structural walls.
    #[default]
    All,
}

impl ExpiryPick {
    pub const ALL: [Self; 3] = [Self::Nearest, Self::Week, Self::All];

    /// The strikes of one source this choice counts. `min_days` drops expiries that are too
    /// close for the longer views (BTC's expiring dailies), as before the choice existed.
    fn keep(self, strikes: &[StrikeOi], now_s: f64, min_days: f64) -> Vec<&StrikeOi> {
        let days = |s: &StrikeOi| (s.expiry_s - now_s) / 86_400.0;
        let nearest = strikes
            .iter()
            .filter(|s| s.expiry_s > now_s)
            .map(|s| s.expiry_s)
            .fold(f64::INFINITY, f64::min);
        let in_range =
            |s: &StrikeOi, max: f64| s.expiry_s == 0.0 || (min_days..=max).contains(&days(s));
        let kept: Vec<&StrikeOi> = match self {
            Self::Nearest => strikes
                .iter()
                .filter(|s| s.expiry_s == 0.0 || s.expiry_s == nearest)
                .collect(),
            Self::Week => strikes.iter().filter(|s| in_range(s, 7.0)).collect(),
            Self::All => strikes
                .iter()
                .filter(|s| in_range(s, HORIZON_DAYS))
                .collect(),
        };
        // nothing a week out yet (only sub-day expiries): fall back to the front one
        if kept.is_empty() && self == Self::Week {
            return Self::Nearest.keep(strikes, now_s, min_days);
        }
        kept
    }
}

/// One source's latest good data.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub name: &'static str,
    pub proxy: bool,
    pub updated_epoch_s: Option<f64>,
    pub reference: Option<f64>,
    pub em_day: Option<f64>,
    pub vrp: Option<f64>,
    pub gamma_flip: Option<f64>,
    pub strikes: Vec<StrikeOi>,
}

/// What the chart shows about one source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceStatus {
    pub name: &'static str,
    pub proxy: bool,
    pub updated_epoch_s: Option<f64>,
    /// Fresh and part of the merge.
    pub used: bool,
    /// Why the latest fetch failed (older good data may still be in use).
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    /// OI-weighted centre.
    pub price: f64,
    pub lo: f64,
    pub hi: f64,
    pub oi: f64,
    pub is_put: bool,
    pub strikes: usize,
    /// Bit `i` set = `Walls::sources[i]` contributed OI.
    pub sources: u32,
}

/// What the price has done at a zone over the last 24 hours of candles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoneState {
    /// Not reached yet.
    Fresh,
    /// Reached and held (the candle closed back on its side) this many times.
    Tested(u32),
    /// A candle closed through it at this time (ms).
    Broken(u64),
    /// Broken at the first time, then came back and held from the other side at the second.
    Retested(u64, u64),
}

/// Walks the candles (time ms, high, low, close; oldest first) through a zone of +-`tol`
/// around `price`.
pub fn zone_state(price: f64, tol: f64, bars: &[(u64, f64, f64, f64)]) -> ZoneState {
    let Some(&(_, _, _, first_close)) = bars.first() else {
        return ZoneState::Fresh;
    };
    // the side the price is on: +1 above the zone, -1 below
    let mut side = if first_close >= price { 1.0 } else { -1.0 };
    let mut state = ZoneState::Fresh;
    let mut tests = 0;
    for &(time, high, low, close) in bars {
        let touched = low <= price + tol && high >= price - tol;
        if !touched {
            continue;
        }
        let through = (close - price) * side < -tol;
        if through {
            side = -side;
            state = ZoneState::Broken(time);
        } else if (close - price) * side > 0.0 {
            state = match state {
                ZoneState::Broken(at) | ZoneState::Retested(at, _) => ZoneState::Retested(at, time),
                _ => {
                    tests += 1;
                    ZoneState::Tested(tests)
                }
            };
        }
    }
    state
}

/// Which zones the chart draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ZoneFilter {
    #[default]
    All,
    /// Heavy walls and confluence only.
    Heavy,
    /// Only where the sources agree.
    Confluence,
    Off,
}

/// Where the chart shows the OI levels, the GEX bars or the DEX bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Place {
    Off,
    Left,
    Center,
    /// Beside the price axis.
    #[default]
    Right,
}

/// What the OI Zones draw (the OI Zones settings panel), the same on every chart, kept in
/// oi-settings.json in the VAYNEX data folder.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OiView {
    pub zones: ZoneFilter,
    /// Where gold charts take their option OI from (CME by default; earlier settings files
    /// with Binance or GLD are not carried over, CME is the market gold traders watch).
    pub gold_source: GoldSource,
    pub cme_browser_ny: bool,
    pub btc_same_venue: bool,
    pub strikes: bool,
    pub strike_labels: bool,
    /// Strikes under this share (%) of the heaviest one are hidden; 0 = every strike.
    pub strike_min_pct: f64,
    /// The same for gold on CME: its $5 strikes are many, so 20 % by default.
    pub cme_strike_min_pct: f64,
    /// The same for the Nasdaq 100, from CME or QQQ.
    pub us100_strike_min_pct: f64,
    pub expected_move: bool,
    pub gamma_flip: bool,
    /// The expected-move cone projected into the future: day and week +-1 sd curves. Off by
    /// default (the Expected Move indicator draws it in full); saved under a new name so the
    /// earlier "on" default of saved settings does not carry over.
    #[serde(rename = "em_cone_v2")]
    pub em_cone: bool,
    /// Max pain: the price where option holders collect the least at expiry.
    pub max_pain: bool,
    /// Call wall / put wall: the strikes with the most call / put OI.
    pub call_put_walls: bool,
    /// Net dealer gamma exposure in the status line.
    pub net_gex: bool,
    /// Where the OI levels' labels, the GEX bars and the DEX bars are.
    pub oi: Place,
    /// The option OI as bars, beside its lines.
    pub oi_bars: Place,
    pub gex: Place,
    pub dex: Place,
    /// GEX and DEX folded into one thin line, their numbers on mouse-over.
    pub folded: bool,
    /// The calm / fast bar at the price axis.
    pub gamma_strip: bool,
    /// The faint calm / fast ground on either side of the gamma flip.
    pub gamma_zones: bool,
    pub offscreen: bool,
    pub axis_tags: bool,
    pub status: bool,
    /// The Options Insight panel, and whether only its heading line shows.
    pub insight: bool,
    pub insight_folded: bool,
    /// The day's biggest changes near the price as short bars at the chart's left edge.
    pub insight_marks: bool,
    /// Zones the price closed through are hidden instead of drawn faded.
    pub hide_broken: bool,
    /// Which expiries are counted.
    pub expiry: ExpiryPick,
    /// The zones, strikes and lines at this opacity, 0..=100 %.
    pub opacity: u8,
}

impl Default for OiView {
    fn default() -> Self {
        Self {
            zones: ZoneFilter::All,
            gold_source: GoldSource::Cme,
            cme_browser_ny: false,
            btc_same_venue: true,
            strikes: true,
            strike_labels: true,
            strike_min_pct: 0.0,
            cme_strike_min_pct: 20.0,
            us100_strike_min_pct: 20.0,
            expected_move: true,
            gamma_flip: true,
            em_cone: false,
            max_pain: true,
            call_put_walls: true,
            net_gex: true,
            oi: Place::Right,
            oi_bars: Place::Off,
            gex: Place::Right,
            dex: Place::Right,
            folded: true,
            gamma_strip: true,
            gamma_zones: false,
            offscreen: true,
            axis_tags: true,
            status: true,
            insight: true,
            insight_folded: true,
            insight_marks: true,
            hide_broken: false,
            expiry: ExpiryPick::All,
            opacity: 100,
        }
    }
}

/// The gold option OI behind the zones of a gold chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum GoldSource {
    /// COMEX gold options (OG) from CME's daily bulletin, saved by the trader's browser.
    #[default]
    Cme,
    /// GLD and IAU ETF options, strikes scaled to gold (an estimate, not CME's positions).
    Etf,
    /// Binance XAU options, at their own strikes (a very small market).
    Binance,
}

const VIEW_FILE: &str = "oi-settings.json";

fn saved_view(bytes: &[u8]) -> Option<OiView> {
    serde_json::from_slice(bytes).ok()
}

fn view_store() -> &'static std::sync::RwLock<OiView> {
    static VIEW: OnceLock<std::sync::RwLock<OiView>> = OnceLock::new();
    VIEW.get_or_init(|| {
        let saved = std::fs::read(data::data_path(Some(VIEW_FILE)))
            .ok()
            .and_then(|bytes| saved_view(&bytes))
            .unwrap_or_default();
        std::sync::RwLock::new(saved)
    })
}

pub fn view() -> OiView {
    view_store().read().map(|v| *v).unwrap_or_default()
}

pub fn set_view(next: OiView) {
    if let Ok(mut v) = view_store().write() {
        *v = next;
    }
    // every chart draws again
    VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Ok(json) = serde_json::to_vec_pretty(&next) {
        let _ = std::fs::write(data::data_path(Some(VIEW_FILE)), json);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum OiVenue {
    Binance,
    Bybit,
    Okx,
    /// CME's gold options: one source, zones clustered like the merged sources.
    Cme,
}

impl OiVenue {
    fn for_feed(name: &str) -> Option<Self> {
        match name {
            "Binance" | binance::GOLD_SOURCE => Some(Self::Binance),
            "Bybit" => Some(Self::Bybit),
            "OKX" => Some(Self::Okx),
            cme::SOURCE => Some(Self::Cme),
            _ => None,
        }
    }

    fn for_btc_chart(ticker: &exchange::Ticker) -> Option<Self> {
        use exchange::adapter::Venue;
        match ticker.exchange.venue() {
            Venue::Binance => Some(Self::Binance),
            Venue::Bybit => Some(Self::Bybit),
            Venue::Okex => Some(Self::Okx),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Walls {
    pub asset: Asset,
    venue: Option<OiVenue>,
    binance_gold_offset: Option<f64>,
    /// The OI Zones settings at the time the chart took the walls.
    pub view: OiView,
    /// The expiries these walls count, and for the nearest one its date ("20 Nov").
    pub expiry: ExpiryPick,
    pub expiry_date: Option<String>,
    pub reference: Option<f64>,
    pub em_day: Option<f64>,
    pub vrp: Option<f64>,
    /// The dealer-flow flip (zero gamma): where net dealer gamma changes sign.
    pub gamma_flip: Option<f64>,
    /// Max pain of the counted expiries.
    pub max_pain: Option<f64>,
    /// (strike, OI) with the most call OI near the price.
    pub call_wall: Option<(f64, f64)>,
    /// (strike, OI) with the most put OI near the price.
    pub put_wall: Option<(f64, f64)>,
    /// Net dealer gamma exposure at the reference, in quote currency per 1 % move (+ = dealers
    /// long gamma: they sell rallies and buy dips; - = short gamma: they chase the move).
    pub net_gex: Option<f64>,
    pub zones: Vec<Zone>,
    /// Every strike with OI (all sources summed): (price, OI, is put), for the strike lines.
    pub strikes: Vec<(f64, f64, bool)>,
    /// Dealer gamma exposure per strike at the reference (calls +, puts -), in quote currency
    /// per 1 % move: (strike, net GEX), for the GEX profile.
    pub gex_strikes: Vec<(f64, f64)>,
    /// Delta exposure per strike (calls +, puts -): the size of the futures position the open
    /// options are worth now, in quote currency. Strikes without an IV are left out.
    pub dex_strikes: Vec<(f64, f64)>,
    /// The same with the calls and the puts apart: (strike, calls, puts), sizes without sign.
    pub gex_sides: Vec<(f64, f64, f64)>,
    pub dex_sides: Vec<(f64, f64, f64)>,
    /// `dex_strikes` summed.
    pub net_dex: Option<f64>,
    /// The OI Zones button is on (the walls also reach the chart for the Expected Move and GEX
    /// Profile indicators while it is off; the zones are drawn only when it is on).
    pub zones_on: bool,
    pub sources: Vec<SourceStatus>,
    /// Shown when there is nothing to draw, so the chart says why.
    pub note: Option<String>,
}

impl Walls {
    /// Zones are the venue's own strikes (one exchange's options), not clustered.
    pub fn has_native_strikes(&self) -> bool {
        self.venue.is_some_and(|v| v != OiVenue::Cme)
    }

    pub fn is_cme(&self) -> bool {
        self.venue == Some(OiVenue::Cme) || self.sources.iter().any(|s| s.name == cme_nq::SOURCE)
    }

    pub fn binance_gold(&self) -> bool {
        self.asset == Asset::Gold && self.venue == Some(OiVenue::Binance)
    }

    /// Undo the chart projection to report the contract's published strike.
    pub fn source_strike(&self, chart_price: f64) -> Option<f64> {
        self.binance_gold_offset.map(|offset| chart_price - offset)
    }

    pub fn shift_price_levels(&mut self, offset: f64) {
        for zone in &mut self.zones {
            zone.price += offset;
            zone.lo += offset;
            zone.hi += offset;
        }
        for (price, _, _) in &mut self.strikes {
            *price += offset;
        }
        for (price, _) in self.gex_strikes.iter_mut().chain(&mut self.dex_strikes) {
            *price += offset;
        }
        for (price, _, _) in self.gex_sides.iter_mut().chain(&mut self.dex_sides) {
            *price += offset;
        }
        self.reference = self.reference.map(|p| p + offset);
        self.gamma_flip = self.gamma_flip.map(|p| p + offset);
        self.max_pain = self.max_pain.map(|p| p + offset);
        self.call_wall = self.call_wall.map(|(p, oi)| (p + offset, oi));
        self.put_wall = self.put_wall.map(|(p, oi)| (p + offset, oi));
    }

    /// Whether the OI Zones settings let this zone be drawn.
    pub fn zone_shown(&self, zone: &Zone) -> bool {
        match self.view.zones {
            ZoneFilter::All => true,
            ZoneFilter::Heavy => self.is_heavy(zone) || self.is_confluence(zone),
            ZoneFilter::Confluence => self.is_confluence(zone),
            ZoneFilter::Off => false,
        }
    }

    pub(crate) fn empty(asset: Asset) -> Self {
        Self {
            asset,
            venue: None,
            binance_gold_offset: None,
            reference: None,
            em_day: None,
            vrp: None,
            gamma_flip: None,
            max_pain: None,
            call_wall: None,
            put_wall: None,
            net_gex: None,
            view: OiView::default(),
            expiry: ExpiryPick::All,
            expiry_date: None,
            zones: Vec::new(),
            strikes: Vec::new(),
            gex_strikes: Vec::new(),
            dex_strikes: Vec::new(),
            gex_sides: Vec::new(),
            dex_sides: Vec::new(),
            net_dex: None,
            zones_on: true,
            sources: Vec::new(),
            note: None,
        }
    }

    /// Age of the oldest source in the merge, so a stale part is never hidden behind a fresh one.
    pub fn age_hours(&self, now_epoch_s: f64) -> Option<f64> {
        self.sources
            .iter()
            .filter(|s| s.used)
            .filter_map(|s| s.updated_epoch_s)
            .map(|t| (now_epoch_s - t) / 3600.0)
            .reduce(f64::max)
    }

    /// A replay may only use timestamped sources that were already available at that bar.
    pub fn available_at(&self, replay_epoch_s: f64) -> bool {
        let mut used = self.sources.iter().filter(|source| source.used).peekable();
        used.peek().is_some()
            && used.all(|source| {
                source.updated_epoch_s.is_some_and(|updated| {
                    updated <= replay_epoch_s
                        && source_current(self.asset, source.name, updated, replay_epoch_s)
                })
            })
    }

    pub fn project_binance_gold(mut self, projection: Option<(f64, f64)>) -> Self {
        if let Some((offset, index)) = projection {
            self.reference = Some(index);
            self.binance_gold_offset = Some(offset);
            self.shift_price_levels(offset);
            return self;
        }
        Self {
            venue: self.venue,
            expiry: self.expiry,
            expiry_date: self.expiry_date,
            sources: self.sources,
            view: self.view,
            zones_on: self.zones_on,
            note: Some("Waiting for synchronized Binance option index and chart prices".into()),
            ..Self::empty(self.asset)
        }
    }

    pub fn replay_unavailable(asset: Asset) -> Self {
        let mut walls = Self::empty(asset);
        walls.note = Some("No timestamped OI snapshot available for this replay date".into());
        walls
    }

    /// A zone reaching within 10 % of a 1 sd move of the expected-move edge is a confluence (◆◆).
    pub fn is_confluence(&self, zone: &Zone) -> bool {
        match (self.reference, self.em_day) {
            (Some(r), Some(em)) if em > 0.0 => {
                let tol = 0.1 * em;
                [r + em, r - em]
                    .iter()
                    .any(|edge| *edge >= zone.lo - tol && *edge <= zone.hi + tol)
            }
            _ => false,
        }
    }

    /// A zone with at least half the OI of the strongest zone draws thicker.
    pub fn is_heavy(&self, zone: &Zone) -> bool {
        let strongest = self.zones.iter().map(|z| z.oi).fold(0.0, f64::max);
        zone.oi >= 0.5 * strongest
    }

    /// "Deribit+Bybit" for a zone's source mask.
    pub fn source_names(&self, mask: u32) -> String {
        self.sources
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, s)| s.name)
            .collect::<Vec<_>>()
            .join("+")
    }

    /// True when every source in the merge is a proxy (gold from GLD only).
    pub fn proxy_only(&self) -> bool {
        let mut used = self.sources.iter().filter(|s| s.used).peekable();
        used.peek().is_some() && used.all(|s| s.proxy)
    }
}

/// Greedy density clustering per side: the heaviest strike not yet taken seeds a zone that takes
/// in every free strike within `radius(seed price)`; the densest zones are kept. Strikes at the
/// same price from different sources are summed first.
pub fn cluster(strikes: &[(StrikeOi, u32)], radius: impl Fn(f64) -> f64) -> Vec<Zone> {
    let mut zones = Vec::new();
    for is_put in [false, true] {
        let mut merged: Vec<(f64, f64, u32)> = Vec::new();
        for (s, mask) in strikes.iter().filter(|(s, _)| {
            s.is_put == is_put && s.oi > 0.0 && s.price.is_finite() && s.price > 0.0
        }) {
            match merged
                .iter_mut()
                .find(|m| (m.0 - s.price).abs() <= 1e-9 * s.price)
            {
                Some(m) => {
                    m.1 += s.oi;
                    m.2 |= mask;
                }
                None => merged.push((s.price, s.oi, *mask)),
            }
        }
        merged.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut taken = vec![false; merged.len()];
        let mut side = Vec::new();
        for seed in 0..merged.len() {
            if taken[seed] {
                continue;
            }
            let (seed_price, r) = (merged[seed].0, radius(merged[seed].0));
            let mut zone = Zone {
                price: 0.0,
                lo: f64::INFINITY,
                hi: f64::NEG_INFINITY,
                oi: 0.0,
                is_put,
                strikes: 0,
                sources: 0,
            };
            let mut weighted = 0.0;
            // every heavier strike is already taken, so the scan starts at the seed
            for i in seed..merged.len() {
                let (price, oi, mask) = merged[i];
                if taken[i] || (price - seed_price).abs() > r {
                    continue;
                }
                taken[i] = true;
                zone.lo = zone.lo.min(price);
                zone.hi = zone.hi.max(price);
                zone.oi += oi;
                zone.strikes += 1;
                zone.sources |= mask;
                weighted += price * oi;
            }
            zone.price = weighted / zone.oi;
            side.push(zone);
        }
        side.sort_by(|a, b| b.oi.total_cmp(&a.oi));
        zones.extend(side);
    }
    zones
}

/// Which clustered zones are drawn. Per side: the `NEAR_PER_SIDE` heaviest within `NEAR_SD`
/// daily standard deviations of the price, plus the `FAR_PER_SIDE` heaviest beyond. Picking by
/// OI alone leaves an intraday chart empty, because the biggest positions sit far out of the
/// money. In each group a zone under `MIN_ZONE_SHARE` of the group's heaviest is noise.
pub fn select(zones: Vec<Zone>, reference: Option<f64>, em_day: Option<f64>) -> Vec<Zone> {
    let near_range = match (reference, em_day) {
        (Some(r), Some(em)) if em > 0.0 => Some((r, NEAR_SD * em)),
        _ => None,
    };
    let mut out = Vec::new();
    for is_put in [false, true] {
        let (mut near, mut far): (Vec<Zone>, Vec<Zone>) = zones
            .iter()
            .filter(|z| z.is_put == is_put)
            .cloned()
            .partition(|z| near_range.is_none_or(|(r, d)| (z.price - r).abs() <= d));
        for (group, keep) in [(&mut near, NEAR_PER_SIDE), (&mut far, FAR_PER_SIDE)] {
            group.sort_by(|a, b| b.oi.total_cmp(&a.oi));
            let top = group.first().map_or(0.0, |z| z.oi);
            group.retain(|z| z.oi >= MIN_ZONE_SHARE * top);
            group.truncate(keep);
        }
        out.extend(near);
        out.extend(far);
    }
    out
}

/// One source as the refresher sees it: its last good snapshot and its last error.
struct Feed {
    name: &'static str,
    proxy: bool,
    last: Option<Snapshot>,
    error: Option<String>,
}

impl Feed {
    const fn new(name: &'static str, proxy: bool) -> Self {
        Self {
            name,
            proxy,
            last: None,
            error: None,
        }
    }

    fn update(&mut self, result: Result<Snapshot, String>) {
        match result {
            Ok(snap) => {
                self.last = Some(snap);
                self.error = None;
            }
            Err(err) => {
                if self.error.is_none() {
                    log::warn!("OI zones: {} failed: {err}", self.name);
                }
                self.error = Some(err);
            }
        }
    }

    fn fresh(&self, asset: Asset, now_s: f64) -> Option<&Snapshot> {
        self.last.as_ref().filter(|s| {
            !s.strikes.is_empty()
                && s.updated_epoch_s.is_some_and(|t| {
                    now_s - t >= -60.0 && source_current(asset, s.name, t, now_s)
                })
        })
    }
}

/// Whether data stamped `updated` still counts at `now_s`.
fn source_current(asset: Asset, name: &str, updated: f64, now_s: f64) -> bool {
    if name == cme::SOURCE || name == cme_nq::SOURCE {
        return cme::still_counts(updated, now_s);
    }
    let hours = if name == binance::GOLD_SOURCE {
        2.0
    } else {
        asset.max_source_age_h()
    };
    now_s - updated <= hours * 3600.0
}

/// Merges the feeds (in priority order: reference, expected move, VRP and gamma flip come from
/// the first fresh source that has them) into zones.
fn merge(asset: Asset, feeds: &[&Feed], now_s: f64, pick: ExpiryPick) -> Walls {
    merge_at(asset, feeds, now_s, pick, None)
}

/// `merge` with the gamma and delta taken at the price now: CME's own reference is the price
/// at its last settlement, up to a weekend old.
fn merge_at(
    asset: Asset,
    feeds: &[&Feed],
    now_s: f64,
    pick: ExpiryPick,
    live: Option<f64>,
) -> Walls {
    let mut out = Walls::empty(asset);
    out.view = OiView::default();
    out.expiry = pick;
    if let [feed] = feeds {
        out.venue = OiVenue::for_feed(feed.name);
    }
    let mut strikes = Vec::new();
    let mut nearest = f64::INFINITY;
    let mut source_flip = None;
    for feed in feeds {
        let fresh = feed.fresh(asset, now_s);
        let bit = 1u32 << out.sources.len();
        out.sources.push(SourceStatus {
            name: feed.last.as_ref().map_or(feed.name, |s| s.name),
            proxy: feed.last.as_ref().map_or(feed.proxy, |s| s.proxy),
            updated_epoch_s: feed.last.as_ref().and_then(|s| s.updated_epoch_s),
            used: fresh.is_some(),
            error: feed.error.clone(),
        });
        let Some(s) = fresh else {
            continue;
        };
        out.reference = out.reference.or(s.reference);
        out.em_day = out.em_day.or(s.em_day);
        out.vrp = out.vrp.or(s.vrp);
        let min_days = if out.has_native_strikes() {
            0.0
        } else {
            asset.min_days()
        };
        let kept = pick.keep(&s.strikes, now_s, min_days);
        // a source with per-strike gamma gets its flip from the counted expiries only
        let flip = if kept.iter().any(|k| k.gex != 0.0) {
            gamma_flip(kept.iter().map(|k| (k.price, k.gex)).collect())
        } else {
            s.gamma_flip
        };
        source_flip = source_flip.or(flip);
        nearest = kept
            .iter()
            .filter(|k| k.expiry_s > 0.0)
            .map(|k| k.expiry_s)
            .fold(nearest, f64::min);
        strikes.extend(kept.into_iter().map(|k| (k.clone(), bit)));
    }
    if pick == ExpiryPick::Nearest && nearest.is_finite() {
        out.expiry_date = Some(day_label(nearest));
    }
    // max pain over every counted strike (deep in-the-money ones weigh on it too)
    out.max_pain = max_pain(
        &strikes
            .iter()
            .map(|(k, _)| (k.price, k.oi, k.is_put))
            .collect::<Vec<_>>(),
    );
    // dealer gamma re-priced across spot prices where the strikes carry an IV, else the
    // sources' cumulative-by-strike flip
    let counted: Vec<&StrikeOi> = strikes.iter().map(|(k, _)| k).collect();
    let spot = live.or(out.reference);
    match spot.filter(|_| counted.iter().any(|k| k.iv > 0.0)) {
        Some(reference) => {
            out.net_gex = Some(gex_at(&counted, reference, now_s));
            out.gamma_flip = zero_gamma(&counted, reference, now_s).or(source_flip);
        }
        None => {
            out.gamma_flip = source_flip;
            let sum: f64 = counted.iter().map(|k| k.gex).sum();
            out.net_gex = (sum != 0.0).then_some(sum);
        }
    }
    if let Some(r) = out.reference {
        strikes.retain(|(k, _)| (k.price - r).abs() <= BAND * r);
    }
    // every strike, the sources' OI at the same price and side summed
    let native = out.has_native_strikes();
    let mut all: Vec<(f64, f64, bool)> = Vec::new();
    for (k, _) in &strikes {
        match all.iter_mut().find(|s| {
            let same_strike = if native {
                s.0 == k.price
            } else {
                (s.0 - k.price).abs() < 0.05
            };
            s.2 == k.is_put && same_strike
        }) {
            Some(s) => s.1 += k.oi,
            None => all.push((k.price, k.oi, k.is_put)),
        }
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let wall = |put: bool| {
        all.iter()
            .filter(|s| s.2 == put && s.1 > 0.0)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|s| (s.0, s.1))
    };
    out.call_wall = wall(false);
    out.put_wall = wall(true);
    out.strikes = all;
    // GEX per strike: re-priced at the price now where the strike has an IV, else the source's
    let mut gex: Vec<(f64, f64)> = Vec::new();
    for (k, _) in &strikes {
        let g = match spot {
            Some(r) if k.iv > 0.0 => gex_at(&[k], r, now_s),
            _ => k.gex,
        };
        if g == 0.0 {
            continue;
        }
        add_side(&mut out.gex_sides, k, g);
        match gex.iter_mut().find(|s| (s.0 - k.price).abs() < 0.05) {
            Some(s) => s.1 += g,
            None => gex.push((k.price, g)),
        }
    }
    gex.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.gex_strikes = gex;
    if let Some(spot) = spot {
        let mut dex: Vec<(f64, f64)> = Vec::new();
        for (k, _) in &strikes {
            let d = dex_at(k, spot, now_s);
            if d == 0.0 {
                continue;
            }
            add_side(&mut out.dex_sides, k, d);
            match dex.iter_mut().find(|s| (s.0 - k.price).abs() < 0.05) {
                Some(s) => s.1 += d,
                None => dex.push((k.price, d)),
            }
        }
        dex.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.net_dex = (!dex.is_empty()).then(|| dex.iter().map(|d| d.1).sum());
        out.dex_strikes = dex;
    }
    out.gex_sides.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.dex_sides.sort_by(|a, b| a.0.total_cmp(&b.0));
    let adr_join = out.em_day.map_or(0.0, |em| CLUSTER_ADR * ADR_PER_SD * em);
    let pct = asset.cluster_pct();
    let zones = if out.has_native_strikes() {
        out.strikes
            .iter()
            .map(|&(price, oi, is_put)| Zone {
                price,
                lo: price,
                hi: price,
                oi,
                is_put,
                strikes: 1,
                sources: 1,
            })
            .collect()
    } else {
        cluster(&strikes, |p| (pct * p).max(adr_join))
    };
    out.zones = select(zones, out.reference, out.em_day);
    if out.zones.is_empty() {
        out.note = Some(if out.venue == Some(OiVenue::Cme) {
            if let Some(last) = &feeds[0].last {
                if last
                    .updated_epoch_s
                    .is_some_and(|t| !source_current(asset, last.name, t, now_s))
                {
                    "CME: the loaded file is too old. Download a new one in the OI settings".into()
                } else {
                    "CME: no option OI for this expiry selection".into()
                }
            } else {
                cme::note()
            }
        } else if out.has_native_strikes() {
            format!("{}: no option OI for this expiry selection", feeds[0].name)
        } else {
            waiting_note(asset)
        });
    }
    out
}

/// Adds the size of one option row to its strike, on the calls' or the puts' side.
fn add_side(sides: &mut Vec<(f64, f64, f64)>, k: &StrikeOi, value: f64) {
    let at = match sides.iter().position(|s| (s.0 - k.price).abs() < 0.05) {
        Some(at) => at,
        None => {
            sides.push((k.price, 0.0, 0.0));
            sides.len() - 1
        }
    };
    if k.is_put {
        sides[at].2 += value.abs();
    } else {
        sides[at].1 += value.abs();
    }
}

fn waiting_note(asset: Asset) -> String {
    match asset {
        Asset::Bitcoin => "waiting for Deribit / Bybit / OKX / Binance (first load ~5 s)".into(),
        Asset::Gold => "waiting for GLD options from CBOE / Yahoo (first load ~10 s)".into(),
        Asset::Nasdaq => "waiting for QQQ options from CBOE (first load ~10 s)".into(),
    }
}

/// Reads a GoldFlow / BTCFlow walls file into a snapshot with OI in the asset's unit.
/// `oz_per_gld_share` converts GLD contracts (100 shares) to ounces.
pub fn parse_file(asset: Asset, text: &str, oz_per_gld_share: f64) -> Snapshot {
    parse_walls_file(asset, text, Some(oz_per_gld_share))
}

fn parse_walls_file(asset: Asset, text: &str, oz_per_gld_share: Option<f64>) -> Snapshot {
    let mut out = Snapshot {
        name: match asset {
            Asset::Gold => "GoldFlow file",
            Asset::Bitcoin => "BTCFlow file",
            Asset::Nasdaq => "QQQ options",
        },
        proxy: false,
        updated_epoch_s: None,
        reference: None,
        em_day: None,
        vrp: None,
        gamma_flip: None,
        strikes: Vec::new(),
    };
    let mut scale = 1.0;
    for line in text.lines() {
        let mut fields = line.trim().split(',');
        let (Some(tag), Some(price)) = (fields.next(), fields.next()) else {
            continue;
        };
        let Ok(price) = price.trim().parse::<f64>() else {
            continue;
        };
        let oi = fields
            .next()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        match tag.trim() {
            "src" => match price as i64 {
                1 => {
                    out.name = "COMEX (GoldFlow)";
                    scale = oz_per_gld_share.map_or(1.0, |_| COMEX_OZ);
                }
                2 => {
                    out.name = "GLD file";
                    out.proxy = true;
                    scale = oz_per_gld_share.map_or(1.0, |ounces| 100.0 * ounces);
                }
                3 => out.name = "Deribit (BTCFlow)",
                // VAYNEX's own cache of its last good GLD fetch, already in ounces
                4 => {
                    out.name = "GLD";
                    out.proxy = true;
                }
                _ => {}
            },
            "updated" => out.updated_epoch_s = Some(price),
            "gold_ref" | "btc_ref" => out.reference = Some(price),
            "em_day" => out.em_day = Some(price),
            "vrp" => out.vrp = Some(price),
            "gamma_flip" => out.gamma_flip = Some(price),
            "call" | "put" if price.is_finite() && price > 0.0 => {
                // VAYNEX's own cache adds the expiry (epoch s) and gamma exposure; older files
                // and the GoldFlow pipeline's have neither
                let mut extra = || {
                    fields
                        .next()
                        .and_then(|v| v.trim().parse::<f64>().ok())
                        .unwrap_or(0.0)
                };
                let (expiry_s, gex, iv) = (extra(), extra(), extra());
                out.strikes.push(StrikeOi {
                    price,
                    oi,
                    is_put: tag.trim() == "put",
                    expiry_s,
                    gex,
                    iv,
                });
            }
            _ => {}
        }
    }
    for s in &mut out.strikes {
        s.oi *= scale;
    }
    out
}

/// The last good GLD snapshot in the walls-file format (`src,4`, OI already in ounces), so a
/// restart while Yahoo shows wiped OI (it does before each US session) still has zones, shown
/// with their real age.
fn cache_text(s: &Snapshot) -> String {
    let mut out = format!(
        "src,4,0\nupdated,{:.0},0\n",
        s.updated_epoch_s.unwrap_or(0.0)
    );
    let fields = [
        ("gold_ref", s.reference),
        ("em_day", s.em_day),
        ("vrp", s.vrp),
        ("gamma_flip", s.gamma_flip),
    ];
    for (tag, value) in fields {
        if let Some(v) = value {
            out.push_str(&format!("{tag},{v:.4},0\n"));
        }
    }
    for k in &s.strikes {
        out.push_str(&format!(
            "{},{:.4},{:.4},{:.0},{},{:.4}\n",
            if k.is_put { "put" } else { "call" },
            k.price,
            k.oi,
            k.expiry_s,
            k.gex,
            k.iv
        ));
    }
    out
}

fn gld_cache_path() -> PathBuf {
    data::data_path(Some("oi_zones_gld.csv"))
}

/// Gold prices of the charts at one moment, from Binance: the XAUUSD CFD (XAUUSDT + VAYNEX
/// Convert's live gap to the broker spot) and the other gold markets' premium over it.
fn premiums() -> &'static std::sync::RwLock<HashMap<String, f64>> {
    static PREMIUMS: OnceLock<std::sync::RwLock<HashMap<String, f64>>> = OnceLock::new();
    PREMIUMS.get_or_init(Default::default)
}

/// How far a gold market trades above (+) or below the XAUUSD CFD price the gold zones are on.
pub fn premium(symbol: &str) -> f64 {
    if exchange::adapter::convert::is_convert_symbol(symbol) {
        return 0.0;
    }
    premiums()
        .read()
        .ok()
        .and_then(|p| p.get(symbol).copied())
        .unwrap_or(0.0)
}

/// The last gold price `spot_gold` read, and when (epoch s).
static LIVE_GOLD: RwLock<Option<(f64, f64)>> = RwLock::new(None);

fn live_gold(now_s: f64) -> Option<f64> {
    let (at, spot) = (*LIVE_GOLD.read().ok()?)?;
    (now_s - at < 1800.0).then_some(spot)
}

/// The CFD (spot) gold price now, and every Binance gold perpetual's premium over it.
async fn spot_gold(client: &reqwest::Client) -> Option<f64> {
    let rows: Vec<serde_json::Value> = client
        .get("https://fapi.binance.com/fapi/v1/ticker/price")
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let price = |symbol: &str| {
        rows.iter()
            .find(|r| r.get("symbol").and_then(|s| s.as_str()) == Some(symbol))
            .and_then(|r| r.get("price")?.as_str()?.parse::<f64>().ok())
    };
    let spot = price("XAUUSDT")? + exchange::adapter::convert::offset();
    if let Ok(mut live) = LIVE_GOLD.write() {
        *live = Some((now_ms() / 1000.0, spot));
    }
    if let Ok(mut p) = premiums().write() {
        for symbol in ["PAXGUSDT", "XAUTUSDT"] {
            if let Some(v) = price(symbol) {
                p.insert(symbol.to_owned(), v - spot);
            }
        }
    }
    Some(spot)
}

fn norm_pdf(x: f64) -> f64 {
    (-0.5 * x * x).exp() / (2.0 * std::f64::consts::PI).sqrt()
}

/// Standard normal distribution function (Abramowitz & Stegun 26.2.17, error under 1e-7).
fn norm_cdf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.231_641_9 * x.abs());
    let poly = t
        * (0.319_381_530
            + t * (-0.356_563_782
                + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    let upper = norm_pdf(x) * poly;
    if x >= 0.0 { 1.0 - upper } else { upper }
}

fn bs_gamma(s: f64, k: f64, iv: f64, t: f64) -> f64 {
    if iv <= 0.0 || t <= 0.0 || s <= 0.0 || k <= 0.0 {
        return 0.0;
    }
    let d1 = ((s / k).ln() + iv * iv / 2.0 * t) / (iv * t.sqrt());
    norm_pdf(d1) / (s * iv * t.sqrt())
}

/// Max pain: the expiry price at which option holders are paid the least, so writers keep the
/// most. For a settlement price P the holders collect
///     payout(P) = sum over calls of OI * max(P - K, 0) + sum over puts of OI * max(K - P, 0)
/// and max pain is the P minimising it. payout is piecewise linear in P with its kinks at the
/// strikes, so the minimum lies on a strike and only the strikes are tried. `strikes` is
/// (strike, OI, is put); with several expiries counted it is the OI-summed (aggregate) max pain.
pub fn max_pain(strikes: &[(f64, f64, bool)]) -> Option<f64> {
    let payout = |p: f64| -> f64 {
        strikes
            .iter()
            .map(|&(k, oi, put)| {
                oi * if put {
                    (k - p).max(0.0)
                } else {
                    (p - k).max(0.0)
                }
            })
            .sum()
    };
    let mut best: Option<(f64, f64)> = None;
    for &(k, oi, _) in strikes {
        if oi <= 0.0 {
            continue;
        }
        let value = payout(k);
        if best.is_none_or(|(_, v)| value < v) {
            best = Some((k, value));
        }
    }
    best.map(|(k, _)| k)
}

/// Time to a strike's expiry (a week where it is not known), with the 6 h floor of `gex_at`.
fn years_left(k: &StrikeOi, now_s: f64) -> f64 {
    let days = if k.expiry_s > 0.0 {
        (k.expiry_s - now_s) / 86_400.0
    } else {
        7.0
    };
    days.max(0.25) / 365.0
}

/// Delta exposure of one strike with the underlying at `spot`: Delta_BS * OI * S, calls + and
/// puts - (the options' own delta; who holds them is not published). 0 without an IV.
fn dex_at(k: &StrikeOi, spot: f64, now_s: f64) -> f64 {
    if k.iv <= 0.0 || spot <= 0.0 || k.price <= 0.0 {
        return 0.0;
    }
    let sd = k.iv * years_left(k, now_s).sqrt();
    let delta = norm_cdf((spot / k.price).ln() / sd + sd / 2.0);
    (if k.is_put { delta - 1.0 } else { delta }) * k.oi * spot
}

/// Net dealer gamma exposure if the underlying stood at `spot`, in quote currency per 1 % move:
///     GEX(S) = sum of sign * Gamma_BS(S, K, iv, t) * OI * S^2 * 0.01
/// with sign +1 for calls and -1 for puts (the usual SqueezeMetrics / SpotGamma assumption:
/// customers sell calls and buy puts, so dealers are long the calls' gamma and short the puts').
/// Gamma * S is the change of delta per 1 unit move; * S * 0.01 turns it into the dollar delta
/// the dealers must trade for a 1 % move. Strikes without an IV are skipped; t has a 6 h floor so
/// an expiring option does not blow up.
pub fn gex_at(strikes: &[&StrikeOi], spot: f64, now_s: f64) -> f64 {
    strikes
        .iter()
        .filter(|k| k.iv > 0.0)
        .map(|k| {
            let t = years_left(k, now_s);
            let g = bs_gamma(spot, k.price, k.iv, t) * k.oi * spot * spot * 0.01;
            if k.is_put { -g } else { g }
        })
        .sum()
}

/// The dealer-flow flip ("zero gamma"): the spot price where GEX(S) above changes sign, found
/// by re-pricing every strike's gamma on a grid of 241 spot prices across +-BAND around the
/// reference and interpolating the crossing nearest the reference. Above it dealers are long
/// gamma (they damp moves, price tends to pin); below it they are short gamma (they chase moves).
pub fn zero_gamma(strikes: &[&StrikeOi], reference: f64, now_s: f64) -> Option<f64> {
    const STEPS: usize = 240;
    let lo = reference * (1.0 - BAND);
    let step = reference * 2.0 * BAND / STEPS as f64;
    let mut best: Option<f64> = None;
    let mut previous = (lo, gex_at(strikes, lo, now_s));
    for i in 1..=STEPS {
        let spot = lo + step * i as f64;
        let value = gex_at(strikes, spot, now_s);
        if previous.1 != 0.0 && (previous.1 < 0.0) != (value < 0.0) {
            let crossing = previous.0 + step * previous.1 / (previous.1 - value);
            if best.is_none_or(|b| (crossing - reference).abs() < (b - reference).abs()) {
                best = Some(crossing);
            }
        }
        previous = (spot, value);
    }
    best
}

/// The expected move after `days` calendar days: the 1 sd daily move scaled by the square
/// root of time (sigma * sqrt(t), a random walk). Gold's daily move is per trading day, so its
/// calendar days count 5 of every 7.
pub fn expected_move(asset: Asset, em_day: f64, days: f64) -> f64 {
    let trading_days = match asset {
        Asset::Gold | Asset::Nasdaq => days * 5.0 / 7.0,
        Asset::Bitcoin => days,
    };
    em_day * trading_days.max(0.0).sqrt()
}

/// First strike where cumulative call-minus-put gamma exposure, summed from the lowest strike
/// up, changes sign. `gex` is (strike, signed exposure), any order, strikes may repeat.
fn gamma_flip(mut gex: Vec<(f64, f64)>) -> Option<f64> {
    gex.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cumulative = 0.0;
    let mut previous: Option<f64> = None;
    let mut i = 0;
    while i < gex.len() {
        let strike = gex[i].0;
        while i < gex.len() && gex[i].0 == strike {
            cumulative += gex[i].1;
            i += 1;
        }
        if let Some(p) = previous
            && (p < 0.0) != (cumulative < 0.0)
        {
            return Some(strike);
        }
        previous = Some(cumulative);
    }
    None
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Day of month for days since 1970-01-01.
fn day_of_month(days: i64) -> i64 {
    let z = days + 719_468;
    let doe = z - z.div_euclid(146_097) * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    doy - (153 * mp + 2) / 5 + 1
}

/// "20 Nov" for an epoch-seconds time (UTC).
fn day_label(epoch_s: f64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = (epoch_s / 86_400.0).floor() as i64;
    // the month as in `day_of_month` (days-from-civil inverted)
    let z = days + 719_468;
    let doe = z - z.div_euclid(146_097) * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    format!(
        "{} {}",
        day_of_month(days),
        MONTHS[(month - 1).clamp(0, 11) as usize]
    )
}

/// A JSON field that exchanges send either as a number or as a numeric string.
fn num(v: &serde_json::Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

type Store = RwLock<HashMap<(Asset, ExpiryPick, Option<OiVenue>), Arc<Walls>>>;

fn store() -> &'static Store {
    static STORE: OnceLock<Store> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// A Nasdaq chart shows options data (OI Zones, or an options indicator alone): load QQQ's chain.
static NASDAQ_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// CME's NQ file was asked for since OI Zones went on.
static NASDAQ_CME_ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The latest zones in their source price coordinates. The chart projects gold when needed.
pub fn for_ticker(ticker: &exchange::Ticker) -> Option<Arc<Walls>> {
    use exchange::adapter::convert;
    let asset = Asset::for_symbol(&ticker.to_string())?;
    if asset == Asset::Nasdaq {
        NASDAQ_WANTED.store(true, std::sync::atomic::Ordering::Relaxed);
        if enabled() && !NASDAQ_CME_ASKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            cme_nq::request_if_needed();
        }
    }
    let view = view();
    let native = match asset {
        Asset::Gold if view.gold_source == GoldSource::Cme => Some(OiVenue::Cme),
        Asset::Gold if view.gold_source == GoldSource::Binance => (convert::is_gold(ticker)
            || convert::is_gold_source(ticker))
        .then_some(OiVenue::Binance),
        Asset::Bitcoin if view.btc_same_venue => OiVenue::for_btc_chart(ticker),
        _ => {
            return store()
                .read()
                .ok()?
                .get(&(asset, view.expiry, None))
                .cloned();
        }
    };
    let cached = native.and_then(|venue| {
        store()
            .read()
            .ok()?
            .get(&(asset, view.expiry, Some(venue)))
            .cloned()
    });
    Some(cached.unwrap_or_else(|| {
        let mut walls = Walls::empty(asset);
        walls.venue = native;
        walls.note = Some(if native == Some(OiVenue::Cme) {
            cme::note()
        } else if native.is_some() {
            "Loading option OI from this market".to_string()
        } else {
            "No direct option OI feed for this chart".to_string()
        });
        Arc::new(walls)
    }))
}

static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// OI Zones is one switch for every chart (like a TradingView favourite overlay): it stays on
/// when the symbol or time frame changes.
pub fn enabled() -> bool {
    ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn toggle() {
    if ENABLED.fetch_xor(true, std::sync::atomic::Ordering::Relaxed) {
        cme::disarm();
        cme_nq::disarm();
        NASDAQ_WANTED.store(false, std::sync::atomic::Ordering::Relaxed);
        NASDAQ_CME_ASKED.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Placeholder shown when OI Zones is on but nothing has loaded yet, so the chart says why.
pub fn unavailable(symbol: &str) -> Arc<Walls> {
    let (asset, note) = match Asset::for_symbol(symbol) {
        Some(asset) => (asset, waiting_note(asset)),
        None => (
            Asset::Bitcoin,
            "not available for this symbol (BTC, gold and Nasdaq 100 only)".to_string(),
        ),
    };
    let mut walls = Walls::empty(asset);
    walls.note = Some(note);
    Arc::new(walls)
}

/// The CME zones of every expiry choice, from the latest loaded bulletin.
fn publish_cme() {
    let feed = Feed {
        name: cme::SOURCE,
        proxy: false,
        last: cme::snapshot(),
        error: cme::status().error,
    };
    let now_s = now_ms() / 1000.0;
    for pick in ExpiryPick::ALL {
        publish(merge_at(Asset::Gold, &[&feed], now_s, pick, live_gold(now_s)));
    }
}

/// The Nasdaq zones: CME's NQ options when a Section 40 file is loaded, QQQ options otherwise.
fn publish_nasdaq(qqq: &Feed) {
    let now_s = now_ms() / 1000.0;
    let cme = cme_nq::snapshot()
        .filter(|snap| {
            snap.updated_epoch_s
                .is_some_and(|t| cme::still_counts(t, now_s))
        })
        .map(|snap| Feed {
            name: cme_nq::SOURCE,
            proxy: false,
            last: Some(snap),
            error: None,
        });
    for pick in ExpiryPick::ALL {
        let mut walls = match &cme {
            Some(feed) => {
                // QQQ's chain carries the index level of its last quotes
                let live = qqq
                    .last
                    .as_ref()
                    .filter(|s| s.updated_epoch_s.is_some_and(|t| now_s - t < 3600.0))
                    .and_then(|s| s.reference);
                merge_at(Asset::Nasdaq, &[feed], now_s, pick, live)
            }
            None => merge(Asset::Nasdaq, &[qqq], now_s, pick),
        };
        if let Some(note) = cme_nq::note() {
            walls.note = Some(match walls.note.take() {
                Some(n) => format!("{n} · {note}"),
                None => note,
            });
        }
        publish(walls);
    }
}

fn qqq_feed() -> &'static std::sync::Mutex<Feed> {
    static F: OnceLock<std::sync::Mutex<Feed>> = OnceLock::new();
    F.get_or_init(|| std::sync::Mutex::new(Feed::new("QQQ", true)))
}

/// A Section 40 file was loaded (or its status changed): redraw the Nasdaq zones now.
fn publish_cme_nq() {
    if let Ok(qqq) = qqq_feed().lock() {
        publish_nasdaq(&qqq);
    }
}

/// OI Zones was just turned on with this chart: a gold chart on CME asks for today's file.
pub fn turned_on(ticker: &exchange::Ticker) {
    if enabled() && Asset::for_symbol(&ticker.to_string()) == Some(Asset::Nasdaq) {
        NASDAQ_WANTED.store(true, std::sync::atomic::Ordering::Relaxed);
        NASDAQ_CME_ASKED.store(true, std::sync::atomic::Ordering::Relaxed);
        cme_nq::request_if_needed();
    }
    if enabled()
        && Asset::for_symbol(&ticker.to_string()) == Some(Asset::Gold)
        && view().gold_source == GoldSource::Cme
    {
        cme::request_if_needed();
    }
}

static VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Goes up whenever walls change, so charts redraw without new trades.
pub fn version() -> u64 {
    VERSION.load(std::sync::atomic::Ordering::Relaxed)
}

fn publish(walls: Walls) {
    if let Ok(mut map) = store().write() {
        let key = (walls.asset, walls.expiry, walls.venue);
        if map.get(&key).is_some_and(|old| **old == walls) {
            return;
        }
        map.insert(key, Arc::new(walls));
        VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

fn now_ms() -> f64 {
    // exchange-synced: expiries, quote ages and the walls follow real time, not the PC clock
    exchange::clock::now_ms() as f64
}

struct Refresher {
    deribit: Feed,
    bybit: Feed,
    okx: Feed,
    binance: Feed,
    gld: Feed,
    iau: Feed,
    qqq: Feed,
    binance_gold: Feed,
    yahoo: yahoo::Yahoo,
}

impl Refresher {
    fn new() -> Self {
        Self {
            deribit: Feed::new("Deribit", false),
            bybit: Feed::new("Bybit", false),
            okx: Feed::new("OKX", false),
            binance: Feed::new("Binance", false),
            gld: Feed::new("GLD", true),
            iau: Feed::new("IAU", true),
            qqq: Feed::new("QQQ", true),
            binance_gold: Feed::new(binance::GOLD_SOURCE, false),
            yahoo: yahoo::Yahoo::default(),
        }
    }

    fn publish(&self) {
        let now_s = now_ms() / 1000.0;
        let binance_now_s = exchange::clock::now_ms() as f64 / 1000.0;
        let btc = [&self.deribit, &self.bybit, &self.okx, &self.binance];
        // every expiry choice is merged, so switching it in the settings redraws at once
        for pick in ExpiryPick::ALL {
            publish(merge(Asset::Bitcoin, &btc, now_s, pick));
            for feed in [&self.binance, &self.bybit, &self.okx] {
                publish(merge(Asset::Bitcoin, &[feed], now_s, pick));
            }
        }
        publish_cme();
        if let Ok(mut shared) = qqq_feed().lock() {
            shared.last.clone_from(&self.qqq.last);
            shared.error.clone_from(&self.qqq.error);
            publish_nasdaq(&shared);
        }
        for pick in ExpiryPick::ALL {
            publish(merge(Asset::Gold, &[&self.gld, &self.iau], now_s, pick));
            publish(merge(
                Asset::Gold,
                &[&self.binance_gold],
                binance_now_s,
                pick,
            ));
        }
    }
}

/// Start the background refresher once per process.
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-oi-zones".into())
            .spawn(|| {
                cme::load_cached();
                let mut r = Refresher::new();
                if let Ok(text) = std::fs::read_to_string(gld_cache_path()) {
                    let cached = parse_file(Asset::Gold, &text, 1.0);
                    if cached.name.starts_with("GLD") && !cached.strikes.is_empty() {
                        r.gld.last = Some(cached);
                    }
                }
                r.publish();
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    log::error!("OI zones: could not start the network runtime");
                    return;
                };
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(20))
                    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
                    .build()
                    .unwrap_or_default();
                let mut tick: u64 = 0;
                loop {
                    let now = now_ms();
                    r.deribit
                        .update(runtime.block_on(deribit::fetch(&client, now)));
                    r.bybit.update(runtime.block_on(bybit::fetch(&client, now)));
                    // OKX is often blocked: after a failure try again every 10 min only
                    if r.okx.error.is_none() || tick % 10 == 0 {
                        r.okx.update(runtime.block_on(okx::fetch(&client, now)));
                    }
                    if tick % 2 == 0 {
                        r.binance
                            .update(runtime.block_on(binance::fetch(&client, now)));
                        r.binance_gold.update(runtime.block_on(binance::fetch_gold(
                            &client,
                            exchange::clock::now_ms() as f64,
                        )));
                    }
                    // GLD OI settles once a day, CBOE's quotes refresh through the session:
                    // every 5 min, every 2 min while failing
                    let gld_every = if r.gld.error.is_some() || r.gld.last.is_none() {
                        2
                    } else {
                        5
                    };
                    if tick % gld_every == 0 {
                        // the zones sit on the XAUUSD CFD (spot) price, not on the futures
                        let broker = runtime
                            .block_on(spot_gold(&client))
                            .or_else(|| exchange::adapter::convert::reference_before(now as u64));
                        let result = runtime.block_on(r.yahoo.fetch(&client, now, broker));
                        if let Ok(snap) = &result {
                            let _ = std::fs::write(gld_cache_path(), cache_text(snap));
                        }
                        r.gld.update(result);
                    }
                    // IAU, the second gold ETF chain, a minute after GLD
                    let iau_every = if r.iau.error.is_some() || r.iau.last.is_none() {
                        2
                    } else {
                        5
                    };
                    if tick % iau_every == 1 % iau_every {
                        let spot = runtime
                            .block_on(spot_gold(&client))
                            .or_else(|| exchange::adapter::convert::reference_before(now as u64));
                        r.iau
                            .update(runtime.block_on(r.yahoo.fetch_iau(&client, now, spot)));
                    }
                    // QQQ, the Nasdaq 100 chain: every 5 min (2 while failing), only once a
                    // Nasdaq chart has asked for zones
                    let qqq_every = if r.qqq.error.is_some() || r.qqq.last.is_none() {
                        2
                    } else {
                        5
                    };
                    if NASDAQ_WANTED.load(std::sync::atomic::Ordering::Relaxed)
                        && tick % qqq_every == 0
                    {
                        r.qqq
                            .update(runtime.block_on(r.yahoo.fetch_qqq(&client, now)));
                    }
                    r.publish();
                    tick += 1;
                    std::thread::sleep(Duration::from_secs(60));
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "src,2,0\nupdated,1794755882,0\ngold_ref,3882.70,0\niv,0.2535,0\nem_day,62.00,0\nvrp,0.05,0\ngamma_flip,3167.77,0\ncall,4260.10,1726\nput,3823.17,1128\ngex,3823.17,-59289\n";

    fn snap(name: &'static str, updated: f64, strikes: &[(f64, f64, bool)]) -> Snapshot {
        Snapshot {
            name,
            proxy: false,
            updated_epoch_s: Some(updated),
            reference: Some(100.0),
            em_day: Some(2.0),
            vrp: None,
            gamma_flip: None,
            strikes: strikes
                .iter()
                .map(|&(price, oi, is_put)| StrikeOi::new(price, oi, is_put))
                .collect(),
        }
    }

    fn feed(s: Snapshot) -> Feed {
        Feed {
            name: s.name,
            proxy: s.proxy,
            last: Some(s),
            error: None,
        }
    }

    #[test]
    fn parses_the_pipeline_file() {
        let s = parse_file(Asset::Gold, SAMPLE, 0.1);
        assert_eq!(s.name, "GLD file");
        assert!(s.proxy);
        assert_eq!(s.reference, Some(3882.70));
        assert_eq!(s.em_day, Some(62.0));
        assert_eq!(s.strikes.len(), 2, "gex rows are not walls");
        // 1128 GLD contracts x 100 shares x 0.1 oz
        assert!(
            s.strikes
                .iter()
                .any(|x| x.is_put && x.price == 3823.17 && (x.oi - 11_280.0).abs() < 1e-6)
        );
        let comex = parse_file(Asset::Gold, &SAMPLE.replace("src,2", "src,1"), 0.1);
        assert!(!comex.proxy);
        assert!(
            comex
                .strikes
                .iter()
                .any(|x| (x.oi - 112_800.0).abs() < 1e-6)
        );
    }

    #[test]
    fn expiry_choice_picks_the_strikes() {
        let now = 1_000_000.0;
        let day = 86_400.0;
        let at = |price, expiry_s, gex| StrikeOi {
            price,
            oi: 10.0,
            is_put: false,
            expiry_s,
            gex,
            iv: 0.0,
        };
        let strikes = vec![
            at(100.0, now - 600.0, 0.0),     // settled already
            at(101.0, now + 0.3 * day, 1.0), // expiring daily
            at(102.0, now + 2.0 * day, 1.0),
            at(103.0, now + 6.0 * day, -1.0),
            at(104.0, now + 20.0 * day, 5.0),
            at(105.0, now + 40.0 * day, 1.0), // past 35 days
            at(106.0, 0.0, 0.0),              // a file without expiries: always counted
        ];
        let prices = |pick: ExpiryPick, min_days| {
            pick.keep(&strikes, now, min_days)
                .iter()
                .map(|s| s.price)
                .collect::<Vec<_>>()
        };
        assert_eq!(prices(ExpiryPick::Nearest, 1.0), [101.0, 106.0]);
        assert_eq!(prices(ExpiryPick::Week, 1.0), [102.0, 103.0, 106.0]);
        assert_eq!(prices(ExpiryPick::Week, 0.0), [101.0, 102.0, 103.0, 106.0]);
        assert_eq!(prices(ExpiryPick::All, 1.0), [102.0, 103.0, 104.0, 106.0]);
        // only sub-day expiries left: the week view falls back to the front one
        let late = vec![at(101.0, now + 0.3 * day, 1.0)];
        assert_eq!(ExpiryPick::Week.keep(&late, now, 1.0).len(), 1);

        // the merge follows the choice: zones, strike lines and gamma flip
        let mut s = snap("Deribit", now, &[]);
        s.reference = Some(103.0);
        s.strikes = strikes.clone();
        let f = feed(s);
        let near = merge(Asset::Bitcoin, &[&f], now, ExpiryPick::Nearest);
        assert_eq!(
            near.strikes.iter().map(|s| s.0).collect::<Vec<_>>(),
            [101.0, 106.0]
        );
        assert!(near.expiry_date.is_some());
        let all = merge(Asset::Bitcoin, &[&f], now, ExpiryPick::All);
        assert_eq!(all.strikes.len(), 4);
        assert_eq!(all.expiry_date, None);
        assert_eq!(
            day_label(days_from_civil(2026, 11, 20) as f64 * 86_400.0 + 75_600.0),
            "20 Nov"
        );
        assert_eq!(
            day_label(days_from_civil(2027, 1, 1) as f64 * 86_400.0),
            "1 Jan"
        );
    }

    #[test]
    fn old_settings_file_keeps_the_35_day_default() {
        let v: OiView = serde_json::from_str(r#"{"zones":"Heavy","strikes":false}"#).unwrap();
        assert_eq!(v.expiry, ExpiryPick::All);
        assert_eq!(v.zones, ZoneFilter::Heavy);
        assert_eq!(v.gold_source, GoldSource::Cme);
        assert!(v.btc_same_venue);
        // earlier files chose Binance or GLD for gold: CME now
        let legacy =
            saved_view(br#"{"expiry":"Nearest","goldflow_prices":true,"binance_gold":true}"#)
                .unwrap();
        assert_eq!(legacy.expiry, ExpiryPick::Nearest);
        assert_eq!(legacy.gold_source, GoldSource::Cme);
        let etf = saved_view(br#"{"gold_source":"Etf"}"#).unwrap();
        assert_eq!(etf.gold_source, GoldSource::Etf);
    }

    #[test]
    fn native_oi_combines_expiries_at_the_same_strike_only() {
        let now = 1_796_279_709.0;
        let mut feed = Feed::new(binance::GOLD_SOURCE, false);
        feed.update(Ok(Snapshot {
            name: binance::GOLD_SOURCE,
            proxy: false,
            updated_epoch_s: Some(now),
            reference: Some(3720.0),
            em_day: None,
            vrp: None,
            gamma_flip: None,
            strikes: vec![
                StrikeOi::new(3725.0, 20.0, false),
                StrikeOi::new(3725.0, 30.0, false),
                StrikeOi::new(3725.02, 60.0, false),
            ],
        }));

        let walls = merge(Asset::Gold, &[&feed], now, ExpiryPick::All);
        assert_eq!(
            walls.strikes,
            [(3725.0, 50.0, false), (3725.02, 60.0, false)]
        );
        assert_eq!(walls.call_wall, Some((3725.02, 60.0)));
    }

    #[test]
    fn gold_cfd_lines_recover_after_the_index_projection_is_lost() {
        let now = 1_796_279_709.0;
        let mut feed = Feed::new(binance::GOLD_SOURCE, false);
        feed.update(Ok(Snapshot {
            name: binance::GOLD_SOURCE,
            proxy: false,
            updated_epoch_s: Some(now),
            reference: Some(3691.30),
            em_day: None,
            vrp: None,
            gamma_flip: None,
            strikes: vec![StrikeOi::new(3725.0, 55.07, false)],
        }));
        let raw = merge(Asset::Gold, &[&feed], now, ExpiryPick::All);
        let before = raw.clone().project_binance_gold(Some((-5.93, 3691.30)));
        let during = raw.clone().project_binance_gold(None);
        let after = raw.clone().project_binance_gold(Some((-5.75, 3673.76)));

        assert_eq!(before.call_wall, Some((3719.07, 55.07)));
        assert!(during.zones.is_empty() && during.strikes.is_empty());
        assert_eq!(during.call_wall, None);
        assert!(during.note.as_deref().unwrap().contains("synchronized"));
        assert_eq!(after.call_wall, Some((3719.25, 55.07)));
        assert_eq!(after.zones[0].price, 3719.25);
        assert_eq!(after.source_strike(3719.25), Some(3725.0));
        assert_eq!(during.source_strike(3725.0), None);
        assert_eq!(raw.source_strike(3725.0), None);
        assert_eq!(raw.call_wall, Some((3725.0, 55.07)));
    }

    #[test]
    fn gld_cache_keeps_expiries() {
        let mut s = snap("GLD", 1_794_800_000.0, &[]);
        s.proxy = true;
        s.strikes = vec![
            StrikeOi {
                price: 3900.5,
                oi: 1200.0,
                is_put: false,
                expiry_s: 1_794_862_800.0,
                gex: 12.5,
                iv: 0.25,
            },
            StrikeOi {
                price: 3900.5,
                oi: 800.0,
                is_put: false,
                expiry_s: 1_795_467_600.0,
                gex: -0.25,
                iv: 0.0,
            },
        ];
        let back = parse_file(Asset::Gold, &cache_text(&s), 0.1);
        assert_eq!(back, s);
    }

    #[test]
    fn gld_cache_round_trips() {
        let mut s = snap(
            "GLD",
            1_794_800_000.0,
            &[(3900.5, 12_345.25, false), (3800.0, 999.0, true)],
        );
        s.proxy = true;
        s.vrp = Some(-1.5);
        let back = parse_file(Asset::Gold, &cache_text(&s), 0.1);
        assert_eq!(back, s);
    }

    #[test]
    fn symbol_mapping() {
        assert_eq!(Asset::for_symbol("XAUUSDT"), Some(Asset::Gold));
        assert_eq!(Asset::for_symbol("XAUUSD.iux"), Some(Asset::Gold));
        assert_eq!(Asset::for_symbol("PAXGUSDT"), Some(Asset::Gold));
        assert_eq!(Asset::for_symbol("BTCUSDT"), Some(Asset::Bitcoin));
        assert_eq!(Asset::for_symbol("ETHUSDT"), None);
    }

    #[test]
    fn clusters_nearby_strikes_weighted_by_oi() {
        let s = |price, oi, is_put| (StrikeOi::new(price, oi, is_put), 1);
        let strikes = [
            s(100.0, 50.0, false),
            s(101.0, 150.0, false),
            s(102.0, 10.0, false),
            s(110.0, 80.0, false),
            s(130.0, 1.0, false), // under 10 % of the strongest zone: dropped
            s(90.0, 40.0, true),
        ];
        let zones = select(cluster(&strikes, |_| 1.5), None, None);
        let calls: Vec<&Zone> = zones.iter().filter(|z| !z.is_put).collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            (calls[0].lo, calls[0].hi, calls[0].strikes),
            (100.0, 102.0, 3)
        );
        assert_eq!(calls[0].oi, 210.0);
        assert!(
            (calls[0].price - (100.0 * 50.0 + 101.0 * 150.0 + 102.0 * 10.0) / 210.0).abs() < 1e-9
        );
        assert_eq!(calls[1].price, 110.0);
        assert_eq!(zones.iter().filter(|z| z.is_put).count(), 1);
    }

    #[test]
    fn densest_cluster_beats_single_heavier_strike() {
        let s = |price, oi| (StrikeOi::new(price, oi, true), 1);
        let zones = cluster(&[s(50.0, 100.0), s(80.0, 70.0), s(81.0, 70.0)], |_| 1.0);
        assert_eq!(zones[0].lo, 80.0);
        assert_eq!(zones[0].oi, 140.0);
        assert_eq!(zones[1].price, 50.0);
    }

    #[test]
    fn keeps_near_and_far_zones_per_side() {
        let strikes: Vec<_> = (0..20)
            .map(|i| {
                (
                    StrikeOi::new(100.0 + 10.0 * i as f64, 100.0 - i as f64, false),
                    1,
                )
            })
            .collect();
        let all = cluster(&strikes, |_| 1.0);
        // no reference: everything counts as near
        assert_eq!(select(all.clone(), None, None).len(), NEAR_PER_SIDE);
        // with one: the heaviest near the price and the heaviest far from it
        let picked = select(all.clone(), Some(all[0].price), Some(1.0));
        let near = picked
            .iter()
            .filter(|z| (z.price - all[0].price).abs() <= NEAR_SD)
            .count();
        assert!(near >= 1 && picked.len() - near <= FAR_PER_SIDE && picked.len() > near);
    }

    #[test]
    fn merges_sources_and_tracks_contributors() {
        let now = 1_000_000.0;
        let a = feed(snap(
            "A",
            now - 60.0,
            &[(100.0, 10.0, false), (95.0, 5.0, true)],
        ));
        let b = feed(snap(
            "B",
            now - 60.0,
            &[(100.0, 30.0, false), (300.0, 999.0, false)],
        ));
        let w = merge(Asset::Bitcoin, &[&a, &b], now, ExpiryPick::All);
        // 300 is outside the ±35 % band of the reference 100
        let call = w.zones.iter().find(|z| !z.is_put).unwrap();
        assert_eq!(call.oi, 40.0);
        assert_eq!(w.source_names(call.sources), "A+B");
        let put = w.zones.iter().find(|z| z.is_put).unwrap();
        assert_eq!(w.source_names(put.sources), "A");
        assert!(w.sources.iter().all(|s| s.used));
        assert!((w.age_hours(now).unwrap() - 60.0 / 3600.0).abs() < 1e-9);
    }

    #[test]
    fn stale_sources_are_listed_but_not_merged() {
        let now = 1_000_000.0;
        let fresh = feed(snap("A", now, &[(100.0, 10.0, false)]));
        let stale = feed(snap("B", now - 3.0 * 3600.0, &[(110.0, 50.0, false)]));
        let mut failed = Feed::new("C", false);
        failed.update(Err("dns".into()));
        let w = merge(
            Asset::Bitcoin,
            &[&fresh, &stale, &failed],
            now,
            ExpiryPick::All,
        );
        assert_eq!(w.zones.len(), 1);
        assert_eq!(w.sources.iter().filter(|s| s.used).count(), 1);
        assert_eq!(w.sources[2].error.as_deref(), Some("dns"));
        let none = merge(Asset::Bitcoin, &[&failed], now, ExpiryPick::All);
        assert!(none.zones.is_empty() && none.note.is_some());
    }

    #[test]
    fn confluence_near_one_sd_edge() {
        let mut w = Walls::empty(Asset::Gold);
        w.reference = Some(3882.70);
        w.em_day = Some(62.0);
        let zone = |lo: f64, hi: f64| Zone {
            price: lo,
            lo,
            hi,
            oi: 1.0,
            is_put: false,
            strikes: 1,
            sources: 1,
        };
        assert!(w.is_confluence(&zone(3882.70 + 62.0 + 3.0, 3882.70 + 62.0 + 3.0)));
        assert!(w.is_confluence(&zone(3930.0, 3960.0)));
        assert!(!w.is_confluence(&zone(3882.70 + 30.0, 3882.70 + 35.0)));
    }

    #[test]
    fn max_pain_minimises_holder_payout() {
        // calls 100 (OI 10), 110 (OI 30); puts 90 (OI 20), 100 (OI 10)
        let strikes = [
            (100.0, 10.0, false),
            (110.0, 30.0, false),
            (90.0, 20.0, true),
            (100.0, 10.0, true),
        ];
        // payout at 90: puts 100 -> 10*10 = 100 ; at 100: calls 0, puts 0 = 0 ; at 110: calls 100 -> 10*10 = 100, puts 0 = 100
        assert_eq!(max_pain(&strikes), Some(100.0));
        // brute force over a fine grid agrees with the strike-only search
        let payout = |p: f64| -> f64 {
            strikes
                .iter()
                .map(|&(k, oi, put)| {
                    oi * if put {
                        (k - p).max(0.0)
                    } else {
                        (p - k).max(0.0)
                    }
                })
                .sum()
        };
        let grid_best = (800..=1200)
            .map(|i| i as f64 / 10.0)
            .min_by(|a, b| payout(*a).total_cmp(&payout(*b)))
            .unwrap();
        assert!((payout(grid_best) - payout(100.0)).abs() < 1e-9);
        assert_eq!(max_pain(&[]), None);
    }

    #[test]
    fn zero_gamma_sits_between_put_and_call_gamma() {
        let now = 0.0;
        let expiry = 10.0 * 86_400.0;
        let k = |price: f64, is_put: bool| StrikeOi {
            price,
            oi: 100.0,
            is_put,
            expiry_s: expiry,
            gex: 0.0,
            iv: 0.5,
        };
        // puts below, calls above, equal OI: dealers short gamma low, long gamma high
        let strikes = [k(90.0, true), k(110.0, false)];
        let refs: Vec<&StrikeOi> = strikes.iter().collect();
        assert!(gex_at(&refs, 85.0, now) < 0.0);
        assert!(gex_at(&refs, 115.0, now) > 0.0);
        let flip = zero_gamma(&refs, 100.0, now).unwrap();
        assert!((flip - 100.0).abs() < 2.0, "flip {flip}");
        assert!(gex_at(&refs, flip - 1.0, now) < 0.0 && gex_at(&refs, flip + 1.0, now) > 0.0);
    }

    #[test]
    fn expected_move_grows_with_root_time() {
        assert!((expected_move(Asset::Bitcoin, 1000.0, 4.0) - 2000.0).abs() < 1e-9);
        assert!((expected_move(Asset::Gold, 30.0, 7.0) - 30.0 * 5f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn delta_exposure_signs_and_size() {
        let mut k = StrikeOi::new(100.0, 10.0, false);
        k.iv = 0.5;
        // at the money about half the position, deep in the money all of it
        let atm = dex_at(&k, 100.0, 0.0);
        assert!((atm - 510.0).abs() < 25.0, "{atm}");
        assert!((dex_at(&k, 200.0, 0.0) - 2000.0).abs() < 1.0);
        k.is_put = true;
        assert!(dex_at(&k, 100.0, 0.0) < 0.0);
        assert!(dex_at(&k, 200.0, 0.0).abs() < 1.0);
        k.iv = 0.0;
        assert_eq!(dex_at(&k, 100.0, 0.0), 0.0);
        assert!((norm_cdf(1.0) - 0.841_344_7).abs() < 1e-6);
        assert!((norm_cdf(-1.0) - 0.158_655_3).abs() < 1e-6);
    }

    #[test]
    fn gamma_flip_sums_repeated_strikes() {
        let flip = gamma_flip(vec![(110.0, 5.0), (90.0, -3.0), (100.0, 1.0), (100.0, 1.5)]);
        assert_eq!(flip, Some(110.0));
        assert_eq!(gamma_flip(vec![(90.0, 1.0), (100.0, 2.0)]), None);
    }

    #[test]
    fn gamma_peaks_at_the_money() {
        let atm = bs_gamma(100.0, 100.0, 0.5, 0.1);
        let otm = bs_gamma(100.0, 150.0, 0.5, 0.1);
        assert!(atm > otm && otm > 0.0);
    }

    #[test]
    fn calendar_helpers() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 11, 14), 20_771);
        assert_eq!(day_of_month(20_771), 14);
        assert_eq!(day_of_month(days_from_civil(2028, 2, 29)), 29);
    }
}

/// Hits the real APIs: `cargo test live_sources -- --ignored --nocapture`.
#[cfg(test)]
mod live {
    #[test]
    #[ignore]
    fn live_binance_gold_options() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let snapshot = rt
            .block_on(super::binance::fetch_gold(&client, super::now_ms()))
            .unwrap();
        let mut feed = super::Feed::new(super::binance::GOLD_SOURCE, false);
        feed.update(Ok(snapshot));
        let raw = super::merge(
            super::Asset::Gold,
            &[&feed],
            super::now_ms() / 1000.0,
            super::ExpiryPick::All,
        );
        assert!(raw.binance_gold() && !raw.zones.is_empty());
        let mut cfd = raw.clone();
        cfd.shift_price_levels(-6.65);
        for (source, displayed) in raw.zones.iter().zip(&cfd.zones) {
            assert_eq!(source.oi, displayed.oi);
            assert!((displayed.price - source.price + 6.65).abs() < 1e-8);
        }
        if let Some(flip) = raw.gamma_flip {
            assert!((cfd.gamma_flip.expect("projected flip") - flip + 6.65).abs() < 1e-8);
        }
        println!(
            "XAU reference {:?}, native gamma flip {:?}, example CFD gamma flip {:?}",
            raw.reference, raw.gamma_flip, cfd.gamma_flip
        );
        println!(
            "XAU real API: {} strikes, raw call {:?}, raw put {:?}, converted call {:?}, converted put {:?}",
            raw.strikes.len(),
            raw.call_wall,
            raw.put_wall,
            cfd.call_wall,
            cfd.put_wall
        );
    }

    #[test]
    #[ignore]
    fn live_btc_exchange_options() {
        use exchange::adapter::Exchange;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let sources = [
            (
                Exchange::BinanceLinear,
                "Binance",
                rt.block_on(super::binance::fetch(&client, super::now_ms())),
            ),
            (
                Exchange::BybitLinear,
                "Bybit",
                rt.block_on(super::bybit::fetch(&client, super::now_ms())),
            ),
        ];
        for (exchange, name, result) in sources {
            let snapshot = result.unwrap();
            let first = snapshot.strikes.first().unwrap();
            let strike = first.price;
            let mut feed = super::Feed::new(name, false);
            feed.update(Ok(snapshot));
            let now = super::now_ms() / 1000.0;
            let walls = super::merge(
                super::Asset::Bitcoin,
                &[&feed],
                now,
                super::ExpiryPick::Nearest,
            );
            let ticker = exchange::Ticker::new("BTCUSDT", exchange);
            assert_eq!(walls.venue, super::OiVenue::for_btc_chart(&ticker));
            assert!(walls.venue.is_some() && !walls.zones.is_empty());
            assert!(walls.zones.iter().all(|zone| {
                zone.price == zone.lo
                    && zone.price == zone.hi
                    && walls.strikes.contains(&(zone.price, zone.oi, zone.is_put))
            }));
            assert_eq!(walls.sources.len(), 1);
            println!(
                "{name} BTC real API: sample strike {strike}, {} nearest-expiry strikes, call {:?}, put {:?}",
                walls.strikes.len(),
                walls.call_wall,
                walls.put_wall
            );
        }
    }

    #[test]
    #[ignore]
    fn live_sources() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) VAYNEX")
            .build()
            .unwrap();
        let now = super::now_ms();
        let show = |name: &str, r: Result<super::Snapshot, String>| match r {
            Ok(s) => println!(
                "{name}: {} strikes ref {:?} em {:?} vrp {:?} flip {:?}",
                s.strikes.len(),
                s.reference,
                s.em_day,
                s.vrp,
                s.gamma_flip
            ),
            Err(e) => println!("{name}: ERROR {e}"),
        };
        let deribit = rt.block_on(super::deribit::fetch(&client, now));
        if let Ok(snap) = &deribit {
            let mut feed = super::Feed::new("Deribit", false);
            feed.update(Ok(snap.clone()));
            for pick in super::ExpiryPick::ALL {
                let w = super::merge(super::Asset::Bitcoin, &[&feed], now / 1000.0, pick);
                let heavy = w
                    .zones
                    .iter()
                    .map(|z| format!("{:.0}", z.price))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "btc {pick:?} {:?}: {} strikes, flip {:?}, zones {heavy}, max pain {:?}, call {:?}, put {:?}, gex {:?}",
                    w.expiry_date,
                    w.strikes.len(),
                    w.gamma_flip,
                    w.max_pain,
                    w.call_wall,
                    w.put_wall,
                    w.net_gex
                );
            }
        }
        show("deribit", deribit);
        show("bybit", rt.block_on(super::bybit::fetch(&client, now)));
        show("okx", rt.block_on(super::okx::fetch(&client, now)));
        show("binance", rt.block_on(super::binance::fetch(&client, now)));
        let mut y = super::yahoo::Yahoo::default();
        let gld = rt.block_on(y.fetch(&client, now, None));
        if let Ok(s) = &gld {
            println!("gld source {}", s.name);
        }
        if let Ok(snap) = &gld {
            let mut feed = super::Feed::new("GLD", true);
            feed.update(Ok(snap.clone()));
            for pick in super::ExpiryPick::ALL {
                let w = super::merge(super::Asset::Gold, &[&feed], now / 1000.0, pick);
                let heavy = w
                    .zones
                    .iter()
                    .map(|z| format!("{:.0}", z.price))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "gold {pick:?} {:?}: {} strikes, flip {:?}, zones {heavy}, max pain {:?}, call {:?}, put {:?}, gex {:?}",
                    w.expiry_date,
                    w.strikes.len(),
                    w.gamma_flip,
                    w.max_pain,
                    w.call_wall,
                    w.put_wall,
                    w.net_gex
                );
            }
            let walls = super::merge(
                super::Asset::Gold,
                &[&feed],
                now / 1000.0,
                super::ExpiryPick::All,
            );
            for z in &walls.zones {
                println!(
                    "zone {} {:.2} [{:.0}-{:.0}] oi {:.0} strikes {}",
                    if z.is_put { "put " } else { "call" },
                    z.price,
                    z.lo,
                    z.hi,
                    z.oi,
                    z.strikes
                );
            }
            let mut top: Vec<_> = snap
                .strikes
                .iter()
                .filter(|k| (k.price - snap.reference.unwrap_or(0.0)).abs() < 200.0)
                .collect();
            top.sort_by(|a, b| b.oi.total_cmp(&a.oi));
            for k in top.iter().take(16) {
                println!(
                    "strike {} {:.2} oi {:.0}",
                    if k.is_put { "put " } else { "call" },
                    k.price,
                    k.oi
                );
            }
        }
        show("gld", gld);
    }
}

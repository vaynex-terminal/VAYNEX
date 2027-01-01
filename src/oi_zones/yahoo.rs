//! Gold options positioning from GLD ETF options on Yahoo Finance (free, no key), the method of
//! the GoldFlow pipeline (`gld_options.py`):
//! - Yahoo's options endpoint needs a session: a cookie from `fc.yahoo.com`, then a crumb from
//!   `getcrumb` sent with that cookie; both are kept and renewed when Yahoo rejects them;
//! - expiries up to 35 days out are summed (the next six plus the monthlies), skipping a dead
//!   expiry whose OI has been wiped on expiry day; strikes within ±35 % of GLD; each strike keeps
//!   its expiry, so the OI Zones expiry choice (nearest / 1 week / 35 days) needs no refetch;
//! - a GLD strike maps to gold with the gold / GLD ratio (GC=F and GLD at the same time), moved
//!   onto the CFD reference used by VAYNEX when available;
//! - OI is converted to ounces: one contract is 100 shares of about (GLD / gold) oz each;
//! - 1 sd daily move from GVZ (CBOE gold vol index), ATM IV as fallback; VRP = GVZ - 20-day
//!   realised vol of GC=F; gamma flip from the chain's per-strike IV.
//!
//! The chain itself comes from CBOE's delayed quotes first (every GLD expiry in one reply, no
//! session, refreshed through the US session); Yahoo's options pages are the fallback.
//!
//! GLD is an ETF proxy for COMEX gold options, and the snapshot is labelled as one.

use super::{
    DAY_MS, HORIZON_DAYS, Snapshot, add_strike, bs_gamma, day_of_month, days_from_civil,
    gamma_flip, heaviest_strike, num,
};
use serde_json::Value;

const OPTIONS: &str = "https://query2.finance.yahoo.com/v7/finance/options/GLD";
const CHART: &str = "https://query1.finance.yahoo.com/v8/finance/chart/";
const CBOE: &str = "https://cdn.cboe.com/api/global/delayed_quotes/options/GLD.json";
/// iShares Gold Trust: the second gold ETF with a busy option chain, a second reference.
const CBOE_IAU: &str = "https://cdn.cboe.com/api/global/delayed_quotes/options/IAU.json";
/// Invesco QQQ: the Nasdaq 100 ETF, one of the busiest option chains in the world.
const CBOE_QQQ: &str = "https://cdn.cboe.com/api/global/delayed_quotes/options/QQQ.json";
const BAND: f64 = 0.35;
const MIN_LIVE_OI: f64 = 500.0;
const MIN_STRIKE_OI: f64 = 100.0;
const MAX_EXPIRIES: usize = 9;
const NEAREST_EXPIRIES: usize = 6;
/// US equity options stop trading at 16:00 New York, about 21:00 UTC.
const EXPIRY_HOUR_UTC: f64 = 21.0;

#[derive(Default)]
pub struct Yahoo {
    session: Option<(String, String)>,
}

/// "name=value" pairs from every Set-Cookie header, ready for a Cookie header.
fn cookie_header<'a>(set_cookies: impl Iterator<Item = &'a str>) -> Option<String> {
    let pairs: Vec<&str> = set_cookies
        .filter_map(|c| c.split(';').next())
        .map(str::trim)
        .filter(|p| p.contains('='))
        .collect();
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

fn valid_crumb(text: &str) -> Option<String> {
    let crumb = text.trim();
    (!crumb.is_empty() && crumb.len() < 64 && !crumb.contains(['<', '{', ' ']))
        .then(|| crumb.to_string())
}

/// A chart's live price and its daily closes keyed by New York trading day.
struct Chart {
    price: f64,
    time: i64,
    closes: Vec<(i64, f64)>,
}

fn parse_chart(v: &Value) -> Option<Chart> {
    let r = v.pointer("/chart/result/0")?;
    let meta = r.get("meta")?;
    let offset = meta.get("gmtoffset").and_then(Value::as_i64).unwrap_or(0);
    let stamps = r.get("timestamp").and_then(Value::as_array);
    let closes = r
        .pointer("/indicators/quote/0/close")
        .and_then(Value::as_array);
    let closes = match (stamps, closes) {
        (Some(t), Some(c)) => t
            .iter()
            .zip(c)
            .filter_map(|(t, c)| Some(((t.as_i64()? + offset).div_euclid(86_400), c.as_f64()?)))
            .filter(|(_, c)| *c > 0.0)
            .collect(),
        _ => Vec::new(),
    };
    Some(Chart {
        price: num(meta, "regularMarketPrice").filter(|p| *p > 0.0)?,
        time: meta
            .get("regularMarketTime")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        closes,
    })
}

/// Project ETF strikes using the same-minute spot reference when available. Otherwise
/// use the existing futures-ratio fallback. Never pair an old futures candle with today's
/// CFD offset: the difference between the two instruments changes through the session.
fn spot_per_share(etf: &Chart) -> Option<f64> {
    let quote_ms = u64::try_from(etf.time).ok()?.checked_mul(1000)?;
    let spot = exchange::adapter::convert::reference_before(quote_ms)?;
    (etf.price > 0.0).then(|| spot / etf.price)
}

/// Gold per ETF share from concurrent futures quotes or their latest shared daily close.
fn gold_per_gld(gc: &Chart, gld: &Chart) -> Option<f64> {
    if (gc.time - gld.time).abs() <= 1800 {
        return Some(gc.price / gld.price);
    }
    gld.closes.iter().rev().find_map(|(day, gld_close)| {
        gc.closes
            .iter()
            .find(|(d, _)| d == day)
            .map(|(_, gc_close)| gc_close / gld_close)
    })
}

/// One page of the options endpoint.
struct ChainPage {
    expirations: Vec<i64>,
    underlying: Option<f64>,
    /// (strike, is put, OI in contracts, IV fraction)
    rows: Vec<(f64, bool, f64, f64)>,
}

fn parse_chain(v: &Value) -> Option<ChainPage> {
    let r = v.pointer("/optionChain/result/0")?;
    let expirations = r
        .get("expirationDates")?
        .as_array()?
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    let underlying = r.get("quote").and_then(|q| num(q, "regularMarketPrice"));
    let mut rows = Vec::new();
    if let Some(chain) = r.pointer("/options/0") {
        for (key, is_put) in [("calls", false), ("puts", true)] {
            for c in chain
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(strike) = num(c, "strike") else {
                    continue;
                };
                rows.push((
                    strike,
                    is_put,
                    num(c, "openInterest").unwrap_or(0.0),
                    num(c, "impliedVolatility").unwrap_or(0.0),
                ));
            }
        }
    }
    Some(ChainPage {
        expirations,
        underlying,
        rows,
    })
}

/// "GLD261120P00330000" -> (expiry 00:00 UTC in epoch s, is put, strike)
#[cfg(test)]
fn parse_occ(symbol: &str) -> Option<(i64, bool, f64)> {
    parse_occ_of("GLD", symbol)
}

/// An OCC option symbol of `root` ("GLD261120C00352500"): (expiry epoch s, is put, strike).
fn parse_occ_of(root: &str, symbol: &str) -> Option<(i64, bool, f64)> {
    let rest = symbol.strip_prefix(root)?;
    if rest.len() != 15 || !rest.is_ascii() {
        return None;
    }
    let field = |range: std::ops::Range<usize>| rest.get(range)?.parse::<i64>().ok();
    let days = days_from_civil(2000 + field(0..2)?, field(2..4)?, field(4..6)?);
    let is_put = match &rest[6..7] {
        "P" => true,
        "C" => false,
        _ => return None,
    };
    Some((days * 86_400, is_put, field(7..15)? as f64 / 1000.0))
}

/// CBOE's reply as one page per expiry, oldest first, with the underlying's price.
fn parse_cboe(v: &Value) -> Option<(Option<f64>, Vec<(i64, ChainPage)>)> {
    parse_cboe_of("GLD", v)
}

fn parse_cboe_of(root: &str, v: &Value) -> Option<(Option<f64>, Vec<(i64, ChainPage)>)> {
    let data = v.get("data")?;
    let underlying = num(data, "current_price").filter(|p| *p > 0.0);
    let mut pages: Vec<(i64, ChainPage)> = Vec::new();
    for o in data.get("options")?.as_array()? {
        let Some((expiry, is_put, strike)) = o
            .get("option")
            .and_then(Value::as_str)
            .and_then(|symbol| parse_occ_of(root, symbol))
        else {
            continue;
        };
        let row = (
            strike,
            is_put,
            num(o, "open_interest").unwrap_or(0.0),
            num(o, "iv").unwrap_or(0.0),
        );
        match pages.iter_mut().find(|(e, _)| *e == expiry) {
            Some((_, page)) => page.rows.push(row),
            None => pages.push((
                expiry,
                ChainPage {
                    expirations: Vec::new(),
                    underlying,
                    rows: vec![row],
                },
            )),
        }
    }
    pages.sort_by_key(|(e, _)| *e);
    let expirations: Vec<i64> = pages.iter().map(|(e, _)| *e).collect();
    for (_, page) in &mut pages {
        page.expirations.clone_from(&expirations);
    }
    (!pages.is_empty()).then_some((underlying, pages))
}

/// The expiries to sum: up to 35 days out, the nearest six plus the monthlies (third Friday).
fn pick_expiries(expirations: &[i64], now_ms: f64) -> Vec<i64> {
    let mut out = Vec::new();
    for (i, &e) in expirations
        .iter()
        .filter(|&&e| {
            let days = (e as f64 * 1000.0 + EXPIRY_HOUR_UTC * 3_600_000.0 - now_ms) / DAY_MS;
            (0.0..=HORIZON_DAYS).contains(&days)
        })
        .enumerate()
    {
        let days = e.div_euclid(86_400);
        let third_friday = (days + 4).rem_euclid(7) == 5 && (15..=21).contains(&day_of_month(days));
        if (i < NEAREST_EXPIRIES || third_friday) && out.len() < MAX_EXPIRIES {
            out.push(e);
        }
    }
    out
}

pub(super) fn realised_vol(closes: &[(i64, f64)]) -> f64 {
    if closes.len() < 21 {
        return 0.0;
    }
    let returns: Vec<f64> = closes[closes.len() - 21..]
        .windows(2)
        .map(|w| (w[1].1 / w[0].1).ln())
        .collect();
    let mean = returns.iter().sum::<f64>() / returns.len() as f64;
    let var = returns.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (returns.len() - 1) as f64;
    var.sqrt() * 252.0_f64.sqrt() * 100.0
}

impl Yahoo {
    async fn new_session(client: &reqwest::Client) -> Result<(String, String), String> {
        let resp = client
            .get("https://fc.yahoo.com")
            .send()
            .await
            .map_err(|e| format!("cookie: {e}"))?;
        let cookie = cookie_header(
            resp.headers()
                .get_all(reqwest::header::SET_COOKIE)
                .iter()
                .filter_map(|h| h.to_str().ok()),
        )
        .ok_or("Yahoo gave no cookie")?;
        let text = client
            .get("https://query2.finance.yahoo.com/v1/test/getcrumb")
            .header(reqwest::header::COOKIE, &cookie)
            .send()
            .await
            .map_err(|e| format!("crumb: {e}"))?
            .text()
            .await
            .map_err(|e| format!("crumb: {e}"))?;
        let crumb = valid_crumb(&text).ok_or("Yahoo gave no crumb")?;
        Ok((cookie, crumb))
    }

    /// One options page; a rejected session is renewed once.
    async fn chain(
        &mut self,
        client: &reqwest::Client,
        date: Option<i64>,
    ) -> Result<ChainPage, String> {
        for attempt in 0..2 {
            if self.session.is_none() {
                self.session = Some(Self::new_session(client).await?);
            }
            let (cookie, crumb) = self.session.clone().unwrap_or_default();
            let mut url = format!("{OPTIONS}?crumb={crumb}");
            if let Some(d) = date {
                url.push_str(&format!("&date={d}"));
            }
            let resp = client
                .get(&url)
                .header(reqwest::header::COOKIE, cookie)
                .send()
                .await
                .map_err(|e| format!("options: {e}"))?;
            let status = resp.status();
            if (status == 401 || status == 403) && attempt == 0 {
                self.session = None;
                continue;
            }
            if !status.is_success() {
                return Err(format!("options: HTTP {status}"));
            }
            let v: Value = resp.json().await.map_err(|e| format!("options: {e}"))?;
            return parse_chain(&v).ok_or_else(|| "options: unexpected reply".to_string());
        }
        Err("options: Yahoo rejected the session".into())
    }

    async fn cboe(
        client: &reqwest::Client,
    ) -> Result<(Option<f64>, Vec<(i64, ChainPage)>), String> {
        let resp = client.get(CBOE).send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        parse_cboe(&v).ok_or_else(|| "unexpected reply".to_string())
    }

    async fn chart(client: &reqwest::Client, symbol: &str) -> Result<Chart, String> {
        let v: Value = client
            .get(format!("{CHART}{symbol}?range=2mo&interval=1d"))
            .send()
            .await
            .map_err(|e| format!("{symbol}: {e}"))?
            .json()
            .await
            .map_err(|e| format!("{symbol}: {e}"))?;
        parse_chart(&v).ok_or_else(|| format!("{symbol}: no price"))
    }

    /// IAU option OI as gold zones (CBOE delayed quotes), like GLD's.
    pub async fn fetch_iau(
        &self,
        client: &reqwest::Client,
        now_ms: f64,
        spot: Option<f64>,
    ) -> Result<Snapshot, String> {
        let gc = Self::chart(client, "GC=F").await?;
        let iau = Self::chart(client, "IAU").await?;
        let gvz = Self::chart(client, "%5EGVZ")
            .await
            .map(|c| c.price)
            .unwrap_or(0.0);
        let factor = gold_per_gld(&gc, &iau).ok_or("no matching GC=F / IAU prices")?;
        let resp = client
            .get(CBOE_IAU)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let (underlying, all) = parse_cboe_of("IAU", &v).ok_or("unexpected reply")?;
        let expirations: Vec<i64> = all.iter().map(|(e, _)| *e).collect();
        let picked = pick_expiries(&expirations, now_ms);
        let pages: Vec<(i64, ChainPage)> = all
            .into_iter()
            .filter(|(e, _)| picked.contains(e))
            .collect();
        let direct = spot_per_share(&iau);
        build(
            "IAU·CBOE",
            underlying.unwrap_or(iau.price),
            pages,
            now_ms,
            factor,
            direct,
            spot.unwrap_or(gc.price),
            &gc,
            gvz,
        )
    }

    /// QQQ option OI as Nasdaq 100 zones (CBOE delayed quotes): strikes onto the US100 CFD's
    /// level with its live QQQ ratio, OI in index units (a contract is 100 shares).
    pub async fn fetch_qqq(
        &self,
        client: &reqwest::Client,
        now_ms: f64,
    ) -> Result<Snapshot, String> {
        let ndx = Self::chart(client, "%5ENDX").await?;
        let vxn = Self::chart(client, "%5EVXN")
            .await
            .map(|c| c.price)
            .unwrap_or(0.0);
        let factor = exchange::adapter::convert_us100::ratio();
        let resp = client
            .get(CBOE_QQQ)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let (underlying, all) = parse_cboe_of("QQQ", &v).ok_or("unexpected reply")?;
        let qqq = underlying.ok_or("no QQQ price")?;
        let expirations: Vec<i64> = all.iter().map(|(e, _)| *e).collect();
        let picked = pick_expiries(&expirations, now_ms);
        let pages: Vec<(i64, ChainPage)> = all
            .into_iter()
            .filter(|(e, _)| picked.contains(e))
            .collect();
        build(
            "QQQ·CBOE",
            qqq,
            pages,
            now_ms,
            factor,
            Some(factor),
            qqq * factor,
            &ndx,
            vxn,
        )
    }

    /// GLD option OI as gold zones, anchored to `broker_price` when given, else to GC=F.
    pub async fn fetch(
        &mut self,
        client: &reqwest::Client,
        now_ms: f64,
        broker_price: Option<f64>,
    ) -> Result<Snapshot, String> {
        let gc = Self::chart(client, "GC=F").await?;
        let gld = Self::chart(client, "GLD").await?;
        let gvz = Self::chart(client, "%5EGVZ")
            .await
            .map(|c| c.price)
            .unwrap_or(0.0);
        let factor = gold_per_gld(&gc, &gld).ok_or("no matching GC=F / GLD prices")?;
        let anchor = broker_price.unwrap_or(gc.price);

        // CBOE first; Yahoo's session-based pages when CBOE is down
        let (name, gld_price, pages) = match Self::cboe(client).await {
            Ok((underlying, all)) => {
                let expirations: Vec<i64> = all.iter().map(|(e, _)| *e).collect();
                let picked = pick_expiries(&expirations, now_ms);
                let pages: Vec<(i64, ChainPage)> = all
                    .into_iter()
                    .filter(|(e, _)| picked.contains(e))
                    .collect();
                ("GLD·CBOE", underlying.unwrap_or(gld.price), pages)
            }
            Err(cboe_err) => {
                log::info!("OI zones: CBOE {cboe_err}, using Yahoo");
                let front = self.chain(client, None).await?;
                let gld_price = front.underlying.unwrap_or(gld.price);
                let picked = pick_expiries(&front.expirations, now_ms);
                let mut pages = Vec::new();
                let mut first = Some(front);
                for &expiry in &picked {
                    let page = match first
                        .take()
                        .filter(|p| p.expirations.first() == Some(&expiry))
                    {
                        Some(p) => p,
                        None => self.chain(client, Some(expiry)).await?,
                    };
                    pages.push((expiry, page));
                }
                ("GLD·Yahoo", gld_price, pages)
            }
        };
        let direct = spot_per_share(&gld);
        build(
            name, gld_price, pages, now_ms, factor, direct, anchor, &gc, gvz,
        )
    }
}

/// Gold per ETF share barely changes in a day, but one reading pairs a share price with a spot
/// price up to a minute apart: eased over the readings (every 5 min), so the strikes stay put.
fn steady_ratio(name: &str, reading: f64) -> f64 {
    static LAST: std::sync::Mutex<Vec<(String, f64)>> = std::sync::Mutex::new(Vec::new());
    let etf = name.split('·').next().unwrap_or(name);
    // the QQQ ratio is the US100 CFD's own live one
    if !matches!(etf, "GLD" | "IAU") {
        return reading;
    }
    let Ok(mut last) = LAST.lock() else {
        return reading;
    };
    match last.iter_mut().find(|(saved, _)| saved == etf) {
        Some((_, ratio)) => {
            *ratio = eased(*ratio, reading);
            *ratio
        }
        None => {
            last.push((etf.to_owned(), reading));
            reading
        }
    }
}

fn eased(ratio: f64, reading: f64) -> f64 {
    // this far apart is not noise (a new source of the ratio)
    if (reading / ratio - 1.0).abs() > 0.003 {
        return reading;
    }
    ratio + (reading - ratio) * 0.2
}

/// Gold zones from one ETF's option chain (GLD, IAU): strikes moved onto gold with `factor`
/// (gold per share) and `anchor`, OI in ounces, the 1 sd daily move, VRP and gamma flip.
#[allow(clippy::too_many_arguments)]
fn build(
    name: &'static str,
    gld_price: f64,
    pages: Vec<(i64, ChainPage)>,
    now_ms: f64,
    factor: f64,
    spot_per_share: Option<f64>,
    anchor: f64,
    gc: &Chart,
    gvz: f64,
) -> Result<Snapshot, String> {
    // strikes onto the spot (CFD) price: spot per share when Binance answered, else the
    // futures ratio moved to the spot by the futures' current gap to it
    let to_gold = steady_ratio(name, spot_per_share.unwrap_or(factor * anchor / gc.price));
    let oz_per_contract = 100.0 / factor;
    let (lo, hi) = (gld_price * (1.0 - BAND), gld_price * (1.0 + BAND));
    let mut strikes = Vec::new();
    let mut atm_iv = 0.0;
    for (expiry, page) in pages {
        let total: f64 = page.rows.iter().map(|r| r.2).sum();
        if total < MIN_LIVE_OI {
            continue; // expiry day: OI wiped
        }
        let t = ((expiry as f64 * 1000.0 + EXPIRY_HOUR_UTC * 3_600_000.0 - now_ms) / DAY_MS)
            .max(1.0)
            / 365.0;
        if atm_iv == 0.0 {
            let mut near: Vec<_> = page.rows.iter().filter(|r| r.3 > 0.0).collect();
            near.sort_by(|a, b| (a.0 - gld_price).abs().total_cmp(&(b.0 - gld_price).abs()));
            let take: Vec<f64> = near.iter().take(2).map(|r| r.3).collect();
            if !take.is_empty() {
                atm_iv = take.iter().sum::<f64>() / take.len() as f64;
            }
        }
        for &(strike, is_put, oi, iv) in &page.rows {
            if oi <= 0.0 || strike < lo || strike > hi {
                continue;
            }
            let g = bs_gamma(gld_price, strike, iv, t) * oi * gld_price * gld_price * 0.01;
            let settles = expiry as f64 + EXPIRY_HOUR_UTC * 3600.0;
            add_strike(
                &mut strikes,
                strike,
                oi,
                is_put,
                settles,
                if is_put { -g } else { g },
                iv,
            );
        }
    }
    let strongest = heaviest_strike(&strikes);
    if strongest < MIN_STRIKE_OI {
        return Err(format!("{name} shows no OI now (max {strongest:.0})"));
    }
    for s in &mut strikes {
        s.price = (s.price * to_gold * 100.0).round() / 100.0;
        s.oi *= oz_per_contract;
    }

    let iv = if gvz > 0.0 { gvz / 100.0 } else { atm_iv };
    let rv = realised_vol(&gc.closes);
    Ok(Snapshot {
        name,
        proxy: true,
        updated_epoch_s: Some(now_ms / 1000.0),
        reference: Some(anchor),
        em_day: (iv > 0.0).then(|| anchor * iv * (1.0_f64 / 252.0).sqrt()),
        vrp: (gvz > 0.0 && rv > 0.0).then_some(gvz - rv),
        // the strikes are on gold already, so is the flip
        gamma_flip: gamma_flip(strikes.iter().map(|s| (s.price, s.gex)).collect()),
        strikes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oi_zones::days_from_civil;

    #[test]
    fn the_gold_per_share_is_eased() {
        let next = eased(10.90, 10.91);
        assert!((next - 10.902).abs() < 1e-9);
        assert_eq!(eased(10.90, 11.20), 11.20);
        assert_eq!(steady_ratio("QQQ·CBOE", 41.0), 41.0);
        assert_eq!(steady_ratio("QQQ·CBOE", 41.1), 41.1);
    }

    #[test]
    fn parses_cboe_quotes() {
        let json = r#"{"timestamp":"2026-11-17 05:51:23","data":{"symbol":"GLD","current_price":352.93,"options":[
            {"option":"GLD261120P00330000","iv":0.35,"open_interest":25897.0,"volume":591.0},
            {"option":"GLD261120C00360000","iv":0.30,"open_interest":1200.0},
            {"option":"GLD261127C00360000","iv":0.31,"open_interest":900.0},
            {"option":"SPY261120C00360000","iv":0.31,"open_interest":900.0}]}}"#;
        let (underlying, pages) = parse_cboe(&serde_json::from_str(json).unwrap()).unwrap();
        assert_eq!(underlying, Some(352.93));
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, days_from_civil(2026, 11, 20) * 86_400);
        assert_eq!(pages[0].1.rows[0], (330.0, true, 25_897.0, 0.35));
        assert_eq!(pages[0].1.expirations.len(), 2);
        assert_eq!(
            parse_occ("GLD261120C00352500"),
            Some((pages[0].0, false, 352.5))
        );
    }

    #[test]
    fn cookie_and_crumb() {
        let c = cookie_header(
            [
                "A3=d=AQAB&S=xyz; Expires=Sun, 16 Nov 2027; Domain=.yahoo.com; Secure",
                "B=abc; Path=/",
            ]
            .into_iter(),
        );
        assert_eq!(c.as_deref(), Some("A3=d=AQAB&S=xyz; B=abc"));
        assert_eq!(cookie_header(std::iter::empty()), None);
        assert_eq!(valid_crumb("MIgM7WSI5N2\n").as_deref(), Some("MIgM7WSI5N2"));
        assert_eq!(valid_crumb("<html>Too Many Requests</html>"), None);
        assert_eq!(valid_crumb(r#"{"finance":{"error":"x"}}"#), None);
    }

    #[test]
    fn parses_an_options_page() {
        let json = r#"{"optionChain":{"result":[{"underlyingSymbol":"GLD","expirationDates":[1794787200,1794873600],
            "quote":{"regularMarketPrice":355.45},
            "options":[{"expirationDate":1794787200,
              "calls":[{"strike":376.0,"openInterest":625,"impliedVolatility":0.48},{"strike":360.0,"impliedVolatility":0.2}],
              "puts":[{"strike":340.0,"openInterest":1200,"impliedVolatility":0.3}]}]}],"error":null}}"#;
        let p = parse_chain(&serde_json::from_str(json).unwrap()).unwrap();
        assert_eq!(p.expirations, vec![1_794_787_200, 1_794_873_600]);
        assert_eq!(p.underlying, Some(355.45));
        assert_eq!(p.rows.len(), 3);
        assert!(
            p.rows.contains(&(360.0, false, 0.0, 0.2)),
            "missing OI reads as zero"
        );
        assert!(p.rows.contains(&(340.0, true, 1200.0, 0.3)));
    }

    #[test]
    fn ratio_from_matching_times_or_common_close() {
        let chart = |price, time, closes: &[(i64, f64)]| Chart {
            price,
            time,
            closes: closes.to_vec(),
        };
        let gc = chart(3871.7, 1_000_000, &[(10, 3800.0), (11, 3850.0)]);
        let live = chart(355.0, 1_000_600, &[]);
        assert!((gold_per_gld(&gc, &live).unwrap() - 3871.7 / 355.0).abs() < 1e-12);
        // GLD closed for the weekend: both day-11 closes
        let closed = chart(355.0, 900_000, &[(10, 348.0), (11, 352.0)]);
        assert!((gold_per_gld(&gc, &closed).unwrap() - 3850.0 / 352.0).abs() < 1e-12);
    }

    #[test]
    fn picks_near_expiries_and_monthlies() {
        let day = |y, m, d| days_from_civil(y, m, d) * 86_400;
        // Mon 16 Nov 2026 12:00 UTC; daily expiries out to January
        let now = (day(2026, 11, 16) + 12 * 3600) as f64 * 1000.0;
        let all: Vec<i64> = (16..=30)
            .map(|d| day(2026, 11, d))
            .chain((1..=31).map(|d| day(2026, 12, d)))
            .chain([day(2027, 1, 15)])
            .collect();
        let picked = pick_expiries(&all, now);
        assert_eq!(&picked[..6], &all[..6]);
        assert!(picked.contains(&day(2026, 11, 20)), "Nov monthly");
        assert!(
            picked.contains(&day(2026, 12, 18)),
            "Dec monthly (third Friday)"
        );
        assert!(!picked.contains(&day(2027, 1, 15)), "past 35 days");
        assert!(picked.len() <= MAX_EXPIRIES);
    }
}

//! What the options say beyond where the open interest stands, from the CME bulletin that is
//! already loaded: what was opened and closed on the day, which side costs more (25-delta skew),
//! the implied volatility by time to expiry, and how dear options are against the past year
//! (Cboe's GVZ) and against how much gold really moved.

use super::{ExpiryPick, StrikeOi};
use std::sync::{Arc, OnceLock, RwLock};

const YEAR_DAYS: f64 = 365.0;

/// The implied volatilities of one expiry. Volatilities are shares (0.25 = 25 % a year).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Expiry {
    pub days: f64,
    pub atm: f64,
    /// IV of the 25-delta call minus that of the 25-delta put; None with too few quotes there.
    pub skew: Option<f64>,
}

/// A strike where contracts were opened (+) or closed (-): price on the chart, ounces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Move {
    pub price: f64,
    pub change: f64,
    pub is_put: bool,
}

/// The day's changes of the expiries one choice counts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Moves {
    /// Largest first.
    pub strikes: Vec<Move>,
    pub calls: f64,
    pub puts: f64,
}

/// The same figures at one settlement.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Smiles {
    pub iv_week: Option<f64>,
    pub iv_month: Option<f64>,
    pub iv_quarter: Option<f64>,
    /// 30 days out.
    pub skew: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Insight {
    /// "Tue 29 Dec 2026", CME's trade date.
    pub day: String,
    pub trade_day: i64,
    pub now: Smiles,
    /// The bulletin before it, when it is on the disk.
    pub before: Option<Smiles>,
    pub(super) moves: [Moves; 3],
    /// GVZ on that day and the share of the past year's days it stood above.
    pub gvz: Option<(f64, f64)>,
    /// How much gold moved over the last 20 trading days, per year.
    pub realised: Option<f64>,
}

impl Insight {
    pub fn moves(&self, pick: ExpiryPick) -> &Moves {
        &self.moves[slot(pick)]
    }

    pub(super) fn set_moves(&mut self, changes: &[StrikeOi], now_s: f64, min_days: f64) {
        for pick in ExpiryPick::ALL {
            self.moves[slot(pick)] = Moves::new(pick.keep(changes, now_s, min_days));
        }
    }
}

fn slot(pick: ExpiryPick) -> usize {
    match pick {
        ExpiryPick::Nearest => 0,
        ExpiryPick::Week => 1,
        ExpiryPick::All => 2,
    }
}

impl Moves {
    /// `changes`: strikes whose `oi` is the day's change.
    fn new(changes: Vec<&StrikeOi>) -> Self {
        let mut out = Self::default();
        for k in changes {
            *(if k.is_put { &mut out.puts } else { &mut out.calls }) += k.oi;
            match out
                .strikes
                .iter_mut()
                .find(|m| m.is_put == k.is_put && (m.price - k.price).abs() < 0.05)
            {
                Some(same) => same.change += k.oi,
                None => out.strikes.push(Move {
                    price: k.price,
                    change: k.oi,
                    is_put: k.is_put,
                }),
            }
        }
        out.strikes.retain(|m| m.change != 0.0);
        out.strikes
            .sort_by(|a, b| b.change.abs().total_cmp(&a.change.abs()));
        out
    }
}

/// A figure at `days` between the expiries around it; None outside them. Volatility is weighed
/// as variance over time, which is how it adds up.
fn at_days(expiries: &[Expiry], days: f64, of: impl Fn(&Expiry) -> f64, variance: bool) -> Option<f64> {
    let next = expiries.iter().position(|e| e.days >= days)?;
    let b = &expiries[next];
    let Some(a) = next.checked_sub(1).map(|i| &expiries[i]) else {
        // nothing shorter: that expiry itself when it is about as long
        return (b.days <= days * 1.5).then(|| of(b));
    };
    let w = (days - a.days) / (b.days - a.days);
    Some(if variance {
        let (va, vb) = (of(a).powi(2) * a.days, of(b).powi(2) * b.days);
        ((va + (vb - va) * w) / days).sqrt()
    } else {
        of(a) + (of(b) - of(a)) * w
    })
}

impl Smiles {
    pub fn new(mut expiries: Vec<Expiry>) -> Self {
        // the last days of an option say more about its hours than about volatility
        expiries.retain(|e| e.days >= 2.5 && e.atm > 0.0);
        expiries.sort_by(|a, b| a.days.total_cmp(&b.days));
        expiries.dedup_by(|a, b| (a.days - b.days).abs() < 0.5);
        Self {
            iv_week: at_days(&expiries, 7.0, |e| e.atm, true),
            iv_month: at_days(&expiries, 30.0, |e| e.atm, true),
            iv_quarter: at_days(&expiries, 90.0, |e| e.atm, true),
            skew: {
                expiries.retain(|e| e.skew.is_some());
                at_days(&expiries, 30.0, |e| e.skew.unwrap_or(0.0), false)
            },
        }
    }
}

/// The figures of one expiry from its smile.
pub(super) fn expiry(smile: &super::smile::Smile, future: f64, years: f64) -> Option<Expiry> {
    let atm = smile.at(future);
    if atm <= 0.0 || years <= 0.0 {
        return None;
    }
    // a young weekly has a handful of strikes: between quotes far apart the IV is a guess
    let sd = future * atm * years.sqrt();
    let quoted = |strike: f64| smile.gap(strike).is_some_and(|gap| gap <= 0.35 * sd);
    if !quoted(future) {
        return None;
    }
    // the strike whose delta is a quarter, each at its own IV
    let wing = |is_put: bool| {
        let reach = (4.0 * atm * years.sqrt()).exp();
        let (mut near, mut far) = (future, if is_put { future / reach } else { future * reach });
        for _ in 0..40 {
            let mid = (near + far) / 2.0;
            if super::smile::delta_size(future, mid, smile.at(mid), years, is_put) > 0.25 {
                near = mid;
            } else {
                far = mid;
            }
        }
        let strike = (near + far) / 2.0;
        quoted(strike).then(|| smile.at(strike))
    };
    Some(Expiry {
        days: years * YEAR_DAYS,
        atm,
        skew: wing(false).zip(wing(true)).map(|(call, put)| call - put),
    })
}

fn store() -> &'static RwLock<Option<Arc<Insight>>> {
    static S: OnceLock<RwLock<Option<Arc<Insight>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The figures of the gold bulletin on the chart.
pub fn gold() -> Option<Arc<Insight>> {
    store().read().ok()?.clone()
}

pub(super) fn publish(next: Insight) {
    if let Ok(mut now) = store().write() {
        *now = Some(Arc::new(next));
        super::VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Adds the outside figures once they are there, unless another bulletin took over.
pub(super) fn complete(trade_day: i64, add: impl FnOnce(&mut Insight)) {
    if let Ok(mut now) = store().write()
        && let Some(insight) = now.as_mut().filter(|i| i.trade_day == trade_day)
    {
        add(Arc::make_mut(insight));
        super::VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Daily closes up to a day (days since 1970), oldest first.
type Closes = Vec<(i64, f64)>;

/// GVZ on the last of `closes` and the share of the year before it stood above, in percent.
fn rank(closes: &Closes) -> Option<(f64, f64)> {
    let (_, last) = *closes.last()?;
    let past = &closes[closes.len().saturating_sub(253)..closes.len() - 1];
    (past.len() >= 120).then(|| {
        let below = past.iter().filter(|c| c.1 < last).count();
        (last, below as f64 / past.len() as f64 * 100.0)
    })
}

/// GVZ and gold's own movement up to the bulletin's day, from Yahoo's free daily closes.
pub(super) fn outside(trade_day: i64) -> Result<((f64, f64), f64), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("Mozilla/5.0")
            .build()
            .map_err(|e| e.to_string())?;
        let gvz = closes(&client, "%5EGVZ", trade_day).await?;
        let gold = closes(&client, "GC%3DF", trade_day).await?;
        let rank = rank(&gvz).ok_or("GVZ: too few days")?;
        let moved = super::yahoo::realised_vol(&gold) / 100.0;
        if moved <= 0.0 {
            return Err("GC=F: too few days".into());
        }
        Ok((rank, moved))
    })
}

async fn closes(client: &reqwest::Client, symbol: &str, last_day: i64) -> Result<Closes, String> {
    let url =
        format!("https://query1.finance.yahoo.com/v8/finance/chart/{symbol}?range=2y&interval=1d");
    let reply: serde_json::Value = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("{symbol}: {}", e.without_url()))?
        .json()
        .await
        .map_err(|e| format!("{symbol}: {}", e.without_url()))?;
    Ok(daily(&reply, last_day))
}

fn daily(reply: &serde_json::Value, last_day: i64) -> Closes {
    let result = &reply["chart"]["result"][0];
    let (Some(times), Some(values)) = (
        result["timestamp"].as_array(),
        result["indicators"]["quote"][0]["close"].as_array(),
    ) else {
        return Vec::new();
    };
    // New York's date: both are stamped at the start of the trading day there
    times
        .iter()
        .zip(values)
        .filter_map(|(t, v)| Some(((t.as_i64()? - 5 * 3600).div_euclid(86_400), v.as_f64()?)))
        .filter(|(day, value)| *day <= last_day && *value > 0.0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skew_is_read_at_a_quarter_delta() {
        let (future, years) = (3600.0, 30.0 / 365.0);
        // puts dearer the further down, calls flat
        let points = (0..41)
            .map(|i| {
                let k = 3200.0 + 20.0 * f64::from(i);
                (k, 0.20 + ((future - k).max(0.0) / future) * 0.5)
            })
            .collect();
        let smile = super::super::smile::Smile::from_points(points);
        let e = expiry(&smile, future, years).unwrap();
        assert!((e.atm - 0.20).abs() < 1e-9 && (e.days - 30.0).abs() < 1e-9);
        // the 25-delta put lies about 0.67 sd down: 3600 * 0.67 * 0.06
        let skew = e.skew.unwrap();
        assert!((-0.024..-0.016).contains(&skew), "{skew}");
        // the same market with quotes at the money and far out only says nothing about the wings
        let few = [(3100.0, 0.27), (3590.0, 0.20), (3610.0, 0.20), (4100.0, 0.20)];
        let few = super::super::smile::Smile::from_points(few.to_vec());
        assert_eq!(expiry(&few, future, years).unwrap().skew, None);
    }

    #[test]
    fn volatility_between_two_expiries() {
        let e = |days: f64, atm: f64| Expiry { days, atm, skew: Some(atm / 10.0) };
        let s = Smiles::new(vec![e(60.0, 0.30), e(20.0, 0.20), e(1.0, 0.9)]);
        // variance: 0.8 at 20 days, 5.4 at 60: 1.95 at 30
        assert!((s.iv_month.unwrap() - (1.95_f64 / 30.0).sqrt()).abs() < 1e-9);
        assert!((s.skew.unwrap() - 0.0225).abs() < 1e-9);
        // nothing near a week, nothing beyond 60 days
        assert_eq!((s.iv_week, s.iv_quarter), (None, None));
    }

    #[test]
    fn the_days_changes_add_up_by_strike_and_side() {
        let change = |price: f64, oi: f64, is_put: bool| StrikeOi::new(price, oi, is_put);
        let rows = [
            change(3600.0, 100.0, false),
            change(3600.0, 50.0, false),
            change(3600.0, -400.0, true),
            change(3700.0, 30.0, false),
            change(3700.0, -30.0, false),
        ];
        let m = Moves::new(rows.iter().collect());
        assert_eq!((m.calls, m.puts), (150.0, -400.0));
        assert_eq!(m.strikes.len(), 2);
        assert!(m.strikes[0].is_put && m.strikes[1].change == 150.0);
    }

    #[test]
    fn rank_counts_only_the_year_before() {
        let closes: Closes = (0..300).map(|i| (i, f64::from(i as i32))).collect();
        assert_eq!(rank(&closes), Some((299.0, 100.0)));
        assert_eq!(rank(&closes[..50].to_vec()), None);
    }
}

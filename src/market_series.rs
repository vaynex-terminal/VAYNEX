//! Free outside series for the indicators (`feed.value` in a script, `data::feed`): the US dollar
//! index, yields and VIX (Yahoo), the 10-year real yield (US Treasury), CFTC futures positions
//! (COT), and Binance funding and long / short ratios.
//!
//! Nothing is fetched until an indicator on a chart asks for a series. What was fetched is kept
//! in the data folder, so the next start draws at once and only the news comes over the network.

use data::feed::{self, Points};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(180);
const DAY_MS: i64 = 86_400_000;
const FOLDER: &str = "market_series";

/// Tell the scripts what `{cot}` and `{perp}` mean on this chart.
pub fn name_market(info: &exchange::TickerInfo) {
    let symbol = info.ticker.display_symbol_and_type().0.to_ascii_uppercase();
    let symbol = symbol.rsplit(':').next().unwrap_or(&symbol);
    let mut aliases = Vec::new();
    let cot = cot_code(symbol);
    if let Some(code) = cot {
        aliases.push(("cot", code));
    }
    let perp = perp_symbol(symbol);
    if let Some(perp) = &perp {
        aliases.push(("perp", perp.as_str()));
    }
    feed::set_aliases(data::htf_key(info), &aliases);
}

/// The CFTC contract that speaks for a market.
fn cot_code(symbol: &str) -> Option<&'static str> {
    const CODES: [(&[&str], &str); 17] = [
        (&["XAU", "PAXG", "GOLD", "XAUT"], "088691"),
        (&["XAG", "SILVER"], "084691"),
        (&["XPT", "PLATINUM"], "076651"),
        (&["XPD", "PALLADIUM"], "075651"),
        (&["COPPER", "XCU"], "085692"),
        (&["CLUSD", "WTI", "USOIL", "CL_"], "067651"),
        (&["NATGAS"], "023651"),
        (&["US100", "QQQ", "NDX", "NAS100", "XYZ100"], "209742"),
        (&["US500", "SPY", "SPX", "SP500"], "13874+"),
        (&["US30", "DJI"], "12460+"),
        (&["BTC", "XBT"], "133741"),
        (&["ETHUSD", "ETHBTC", "ETHFDUSD"], "146021"),
        (&["EURUSD"], "099741"),
        (&["GBPUSD"], "096742"),
        (&["USDJPY"], "097741"),
        (&["AUDUSD"], "232741"),
        (&["DXY"], "098662"),
    ];
    CODES
        .iter()
        .find(|(names, _)| names.iter().any(|name| symbol.starts_with(name)))
        .map(|(_, code)| *code)
}

/// The Binance perpetual behind a chart, whose funding and ratios are read.
fn perp_symbol(symbol: &str) -> Option<String> {
    if symbol.starts_with("XAUUSD") {
        return Some("XAUUSDT".into());
    }
    if symbol.starts_with("US100") {
        return Some("QQQUSDT".into());
    }
    let plain = symbol.trim_end_matches(".P");
    (plain.ends_with("USDT") && plain.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| plain.to_owned())
}

/// The Binance perpetual of a Binance or converted market.
pub fn binance_perp(ticker: &exchange::Ticker) -> Option<String> {
    (ticker.exchange == exchange::adapter::Exchange::BinanceLinear)
        .then(|| perp_symbol(&ticker.to_string()))
        .flatten()
}

/// Series that come in one download.
fn group_of(name: &str) -> Option<String> {
    let mut parts = name.split(':');
    let (source, item) = (parts.next()?, parts.next()?);
    match source {
        "yahoo" | "cot" | "funding" | "ls" => Some(format!("{source}:{item}")),
        "treasury" => Some("treasury".into()),
        _ => None,
    }
}

fn refresh_after(group: &str) -> Duration {
    Duration::from_secs(match group.split(':').next() {
        Some("yahoo") => 120,
        Some("ls") => 300,
        Some("funding") => 900,
        // a weekly report and a daily figure: looked at often enough to be there soon after
        // they are published
        _ => 3 * 3600,
    })
}

/// Charts redraw with new points at most this often (the open bar reads them at once).
const REDRAW: Duration = Duration::from_secs(300);

pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-series".into())
            .spawn(run);
    });
}

#[derive(Default)]
struct Kept {
    /// Every series of the group, as fetched so far.
    series: HashMap<String, Points>,
    due: Option<Instant>,
    redrawn: Option<Instant>,
    fetched_once: bool,
}

fn run() {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        log::error!("market series: could not start the network runtime");
        return;
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .user_agent("Mozilla/5.0")
        .build()
    else {
        return;
    };
    let mut kept: HashMap<String, Kept> = HashMap::new();
    let mut shown: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        for name in feed::asked() {
            let Some(group) = group_of(&name) else {
                continue;
            };
            let entry = kept.entry(group.clone()).or_insert_with(|| Kept {
                series: load(&group),
                ..Kept::default()
            });
            // a series asked for after its group was downloaded
            if !shown.contains(&name)
                && let Some(points) = entry.series.get(&name)
            {
                feed::set_points(&name, points.clone(), true);
                shown.insert(name.clone());
            }
            if entry.due.is_some_and(|due| Instant::now() < due) {
                continue;
            }
            match runtime.block_on(fetch(&client, &group, entry.fetched_once)) {
                Ok(fetched) => {
                    let mut changed = false;
                    for (series, points) in fetched {
                        let old = entry.series.entry(series).or_default();
                        let merged = merge(old, points);
                        changed |= merged != *old;
                        *old = merged;
                    }
                    if !entry.fetched_once {
                        log::info!(
                            "market series {group}: {} points",
                            entry.series.values().map(Vec::len).sum::<usize>()
                        );
                    }
                    let redraw = changed && entry.redrawn.is_none_or(|at| at.elapsed() >= REDRAW);
                    if changed {
                        for asked in feed::asked() {
                            if let Some(points) = entry.series.get(&asked) {
                                feed::set_points(&asked, points.clone(), redraw);
                                shown.insert(asked);
                            }
                        }
                    }
                    if redraw {
                        entry.redrawn = Some(Instant::now());
                        save(&group, &entry.series);
                    }
                    entry.fetched_once = true;
                    entry.due = Some(Instant::now() + refresh_after(&group));
                }
                Err(error) => {
                    log::warn!("market series {group}: {error}");
                    entry.due = Some(Instant::now() + RETRY);
                }
            }
        }
        std::thread::sleep(POLL);
    }
}

/// New points over the old ones: from the first new point on, the new ones count.
fn merge(old: &Points, new: Points) -> Points {
    let Some(first) = new.first().map(|(time, _)| *time) else {
        return old.clone();
    };
    let mut out: Points = old
        .iter()
        .copied()
        .take_while(|(time, _)| *time < first)
        .collect();
    out.extend(new);
    out
}

fn file(group: &str) -> std::path::PathBuf {
    let name: String = group
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    data::data_path(Some(FOLDER)).join(format!("{name}.json"))
}

fn load(group: &str) -> HashMap<String, Points> {
    std::fs::read(file(group))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(group: &str, series: &HashMap<String, Points>) {
    let path = file(group);
    let _ = std::fs::create_dir_all(data::data_path(Some(FOLDER)));
    let Ok(bytes) = serde_json::to_vec(series) else {
        return;
    };
    let part = path.with_extension("part");
    if std::fs::write(&part, bytes).is_ok() {
        let _ = std::fs::rename(&part, &path);
    }
}

async fn text(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("network error: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    response
        .text()
        .await
        .map_err(|e| e.without_url().to_string())
}

async fn json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    serde_json::from_str(&text(client, url).await?).map_err(|_| "unexpected reply".to_owned())
}

/// `update`: only the recent part is needed (the rest is there already).
async fn fetch(
    client: &reqwest::Client,
    group: &str,
    update: bool,
) -> Result<Vec<(String, Points)>, String> {
    let (source, item) = group.split_once(':').unwrap_or((group, ""));
    match source {
        "yahoo" => yahoo(client, item, update)
            .await
            .map(|points| vec![(group.to_owned(), points)]),
        "treasury" => treasury(client, update).await,
        "cot" => cot(client, item).await,
        "funding" => funding(client, item)
            .await
            .map(|points| vec![(group.to_owned(), points)]),
        "ls" => long_short(client, item).await,
        _ => Err("unknown series".into()),
    }
}

async fn yahoo(client: &reqwest::Client, symbol: &str, update: bool) -> Result<Points, String> {
    const URL: &str = "https://query1.finance.yahoo.com/v8/finance/chart/";
    let symbol = symbol.replace('^', "%5E");
    let mut out = Points::new();
    // from coarse to fine: each step replaces the end of the one before
    let steps: &[(&str, &str, i64)] = if update {
        &[("5m", "1d", 300_000)]
    } else {
        &[
            ("1d", "10y", DAY_MS),
            ("1h", "730d", 3_600_000),
            ("5m", "60d", 300_000),
        ]
    };
    for (interval, range, step) in steps {
        let reply = json(
            client,
            &format!("{URL}{symbol}?interval={interval}&range={range}"),
        )
        .await?;
        out = merge(&out, parse_yahoo(&reply, *step, now_ms()));
    }
    if out.is_empty() {
        // a market that has not opened today yet
        return if update {
            Ok(out)
        } else {
            Err("no prices".into())
        };
    }
    Ok(out)
}

fn now_ms() -> i64 {
    exchange::clock::now_ms() as i64
}

/// Closes, each known when its bar was complete (the open bar: now).
fn parse_yahoo(reply: &Value, step: i64, now: i64) -> Points {
    let Some(result) = reply.pointer("/chart/result/0") else {
        return Points::new();
    };
    let (Some(times), Some(closes)) = (
        result.get("timestamp").and_then(Value::as_array),
        result
            .pointer("/indicators/quote/0/close")
            .and_then(Value::as_array),
    ) else {
        return Points::new();
    };
    let mut out = Points::new();
    for (time, close) in times.iter().zip(closes) {
        let (Some(time), Some(close)) = (time.as_i64(), close.as_f64()) else {
            continue;
        };
        let known = (time * 1000 + step).min(now);
        if close > 0.0 && out.last().is_none_or(|(last, _)| *last < known) {
            out.push((known, close));
        }
    }
    out
}

/// The Treasury's daily par yields: real (inflation-linked) and nominal 10 years.
async fn treasury(client: &reqwest::Client, update: bool) -> Result<Vec<(String, Points)>, String> {
    use chrono::Datelike;
    let year = chrono::DateTime::from_timestamp_millis(now_ms())
        .ok_or("no clock")?
        .year();
    let mut out = Vec::new();
    for (name, kind) in [
        ("treasury:real10", "daily_treasury_real_yield_curve"),
        ("treasury:nominal10", "daily_treasury_yield_curve"),
    ] {
        let mut points = Points::new();
        for year in (if update { year } else { year - 2 })..=year {
            let csv = text(
                client,
                &format!(
                    "https://home.treasury.gov/resource-center/data-chart-center/interest-rates/daily-treasury-rates.csv/{year}/all?type={kind}&field_tdr_date_value={year}&page&_format=csv"
                ),
            )
            .await;
            match csv {
                Ok(csv) => points.extend(parse_treasury(&csv)),
                // the first days of January have no file yet
                Err(_) if !points.is_empty() => {}
                Err(error) => return Err(error),
            }
        }
        out.push((name.to_owned(), points));
    }
    Ok(out)
}

fn parse_treasury(csv: &str) -> Points {
    let mut lines = csv.lines();
    let Some(column) = lines.next().and_then(|head| {
        head.split(',')
            .position(|c| matches!(c.trim_matches('"').to_ascii_lowercase().as_str(), "10 yr"))
    }) else {
        return Points::new();
    };
    let mut out: Points = lines
        .filter_map(|line| {
            let cells: Vec<&str> = line.split(',').collect();
            let date = chrono::NaiveDate::parse_from_str(cells.first()?.trim(), "%m/%d/%Y").ok()?;
            // published after the US close of the day
            let known = date.and_hms_opt(22, 0, 0)?.and_utc().timestamp_millis();
            Some((known, cells.get(column)?.trim().parse().ok()?))
        })
        .collect();
    out.sort_by_key(|(time, _)| *time);
    out
}

/// Futures positions of the big speculators, the commercials and the small traders (legacy
/// report), and of the managed money / leveraged funds (the detailed ones).
async fn cot(client: &reqwest::Client, code: &str) -> Result<Vec<(String, Points)>, String> {
    let code = code.replace('+', "%2B");
    let url = |set: &str| {
        format!(
            "https://publicreporting.cftc.gov/resource/{set}.json?cftc_contract_market_code={code}&$order=report_date_as_yyyy_mm_dd%20DESC&$limit=1000"
        )
    };
    let name = code.replace("%2B", "+");
    let legacy = json(client, &url("6dca-aqww")).await?;
    let mut out = parse_cot(
        &legacy,
        &name,
        &[
            ("spec_long", "noncomm_positions_long_all"),
            ("spec_short", "noncomm_positions_short_all"),
            ("comm_long", "comm_positions_long_all"),
            ("comm_short", "comm_positions_short_all"),
            ("small_long", "nonrept_positions_long_all"),
            ("small_short", "nonrept_positions_short_all"),
            ("oi", "open_interest_all"),
        ],
    );
    if out.iter().all(|(_, points)| points.is_empty()) {
        return Err("no reports for this market".into());
    }
    // commodities are in one detailed report, financial futures in the other
    for (set, long, short) in [
        (
            "72hh-3qpy",
            "m_money_positions_long_all",
            "m_money_positions_short_all",
        ),
        (
            "gpe5-46if",
            "lev_money_positions_long",
            "lev_money_positions_short",
        ),
    ] {
        let reply = json(client, &url(set)).await?;
        let funds = parse_cot(&reply, &name, &[("fund_long", long), ("fund_short", short)]);
        if funds.iter().any(|(_, points)| !points.is_empty()) {
            out.extend(funds);
            break;
        }
    }
    Ok(out)
}

fn parse_cot(reply: &Value, code: &str, fields: &[(&str, &str)]) -> Vec<(String, Points)> {
    let rows = reply.as_array().map(Vec::as_slice).unwrap_or_default();
    fields
        .iter()
        .map(|(name, field)| {
            let mut points: Points = rows
                .iter()
                .filter_map(|row| {
                    let date = row.get("report_date_as_yyyy_mm_dd")?.as_str()?.get(..10)?;
                    let value = row.get(*field)?.as_str()?.parse().ok()?;
                    Some((published(date)?, value))
                })
                .collect();
            points.sort_by_key(|(time, _)| *time);
            points.dedup_by_key(|(time, _)| *time);
            (format!("cot:{code}:{name}"), points)
        })
        .collect()
}

/// A report counts Tuesday's positions and is published on Friday at 15:30 New York; later in
/// weeks with a holiday, so the newest one counts from now at the latest.
fn published(date: &str) -> Option<i64> {
    use chrono::Datelike;
    let date = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let to_friday = (4 + 7 - date.weekday().num_days_from_monday()) % 7;
    let friday = date + chrono::Days::new(u64::from(to_friday));
    let known = friday.and_hms_opt(20, 30, 0)?.and_utc().timestamp_millis();
    Some(known.min(now_ms()))
}

async fn funding(client: &reqwest::Client, symbol: &str) -> Result<Points, String> {
    let reply = json(
        client,
        &format!("https://fapi.binance.com/fapi/v1/fundingRate?symbol={symbol}&limit=1000"),
    )
    .await?;
    let points = pairs(&reply, "fundingTime", "fundingRate", 0);
    if points.is_empty() {
        return Err("no funding for this market".into());
    }
    // in percent, as every exchange shows it
    Ok(points.into_iter().map(|(t, v)| (t, v * 100.0)).collect())
}

fn pairs(reply: &Value, time: &str, value: &str, delay: i64) -> Points {
    let mut out: Points = reply
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            Some((
                row.get(time)?.as_i64()? + delay,
                row.get(value)?.as_str()?.parse().ok()?,
            ))
        })
        .collect();
    out.sort_by_key(|(time, _)| *time);
    out
}

/// Binance keeps 30 days of these: 20 days hourly, the last 41 hours by 5 minutes; older points
/// stay from what was saved here.
async fn long_short(
    client: &reqwest::Client,
    symbol: &str,
) -> Result<Vec<(String, Points)>, String> {
    let mut out = Vec::new();
    for (name, path, field) in [
        ("accounts", "globalLongShortAccountRatio", "longShortRatio"),
        ("top_accounts", "topLongShortAccountRatio", "longShortRatio"),
        (
            "top_positions",
            "topLongShortPositionRatio",
            "longShortRatio",
        ),
        ("taker", "takerlongshortRatio", "buySellRatio"),
    ] {
        let mut points = Points::new();
        for (period, ms) in [("1h", 3_600_000), ("5m", 300_000)] {
            let reply = json(
                client,
                &format!("https://fapi.binance.com/futures/data/{path}?symbol={symbol}&period={period}&limit=500"),
            )
            .await?;
            // the taker ratio is stamped with the start of its period, the others are snapshots
            let delay = if name == "taker" { ms } else { 0 };
            points = merge(&points, pairs(&reply, "timestamp", field, delay));
        }
        if points.is_empty() {
            return Err("no ratios for this market".into());
        }
        out.push((format!("ls:{symbol}:{name}"), points));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markets_have_their_contract_and_perpetual() {
        assert_eq!(cot_code("XAUUSD_CFD"), Some("088691"));
        assert_eq!(cot_code("US100_CFD"), Some("209742"));
        assert_eq!(cot_code("BTCUSDT"), Some("133741"));
        assert_eq!(cot_code("SOLUSDT"), None);
        assert_eq!(perp_symbol("XAUUSD_CFD").as_deref(), Some("XAUUSDT"));
        assert_eq!(perp_symbol("BTCUSDT").as_deref(), Some("BTCUSDT"));
        assert_eq!(perp_symbol("BTC"), None);
    }

    #[test]
    fn new_points_replace_the_end() {
        let old = vec![(1, 1.0), (2, 2.0), (3, 3.0)];
        assert_eq!(merge(&old, vec![(2, 5.0)]), vec![(1, 1.0), (2, 5.0)]);
        assert_eq!(merge(&old, Points::new()), old);
    }

    #[test]
    fn a_report_is_known_from_its_friday() {
        let day = |d: &str| {
            chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .unwrap()
                .and_hms_opt(20, 30, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis()
        };
        assert_eq!(published("2025-12-02"), Some(day("2025-12-05")));
        let reply = serde_json::json!([{
            "report_date_as_yyyy_mm_dd": "2025-12-02T00:00:00.000",
            "noncomm_positions_long_all": "217323"
        }]);
        let out = parse_cot(
            &reply,
            "088691",
            &[("spec_long", "noncomm_positions_long_all")],
        );
        assert_eq!(out[0].0, "cot:088691:spec_long");
        assert_eq!(out[0].1, vec![(day("2025-12-05"), 217_323.0)]);
    }

    #[test]
    fn treasury_rows_come_oldest_first() {
        let points =
            parse_treasury("Date,\"5 YR\",\"10 YR\"\n12/02/2025,1.5,1.9\n12/01/2025,1.4,1.8\n");
        assert_eq!(points.iter().map(|p| p.1).collect::<Vec<_>>(), [1.8, 1.9]);
        assert!(points[0].0 < points[1].0);
    }

    #[test]
    fn yahoo_closes_count_when_the_bar_is_complete() {
        let reply = serde_json::json!({"chart":{"result":[{"timestamp":[100, 400, 700],
            "indicators":{"quote":[{"close":[99.0, null, 98.5]}]}}]}});
        assert_eq!(
            parse_yahoo(&reply, 300_000, 800_000),
            vec![(400_000, 99.0), (800_000, 98.5)]
        );
    }

    /// Reads every source over the network: cargo test -p vaynex every_source -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "network"]
    async fn every_source_answers() {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .user_agent("Mozilla/5.0")
            .build()
            .unwrap();
        for group in [
            "yahoo:^TNX",
            "yahoo:^VIX",
            "treasury",
            "cot:209742",
            "cot:13874+",
            "cot:133741",
            "cot:099741",
            "funding:QQQUSDT",
            "ls:BTCUSDT",
        ] {
            match fetch(&client, group, false).await {
                Ok(series) => {
                    for (name, points) in series {
                        println!("{name}: {} points, last {:?}", points.len(), points.last());
                    }
                }
                Err(error) => println!("{group}: FAILED {error}"),
            }
        }
    }
}

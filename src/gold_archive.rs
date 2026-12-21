//! Gold Plans history: fills `gold-plans/archive-XAUUSDT` with Binance's public daily
//! XAUUSDT aggTrades files (data.binance.vision), so the cache stats reach back to the
//! listing on any PC, not only to the day this PC started recording.
//!
//! Runs only from the Gold Plans history worker (a Gold Plans table on screen), newest day
//! first, one file at a time with a pause between files. Every file is checked against the
//! `.CHECKSUM` Binance publishes next to it before it is kept.
use crate::trade_recorder::agg;
use chrono::{Days, NaiveDate, Utc};
use exchange::adapter::aggtrades::AggTrade;
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::Duration,
};

const BASE: &str = "https://data.binance.vision/data/futures/um/daily/aggTrades/XAUUSDT";
/// XAUUSDT perpetual listing day (first daily file).
const FIRST_DAY: (i32, u32, u32) = (2025, 12, 11);
/// Days kept at most (about a year and a half), so the folder cannot grow without end.
const MAX_DAYS: u64 = 550;
const PAUSE: Duration = Duration::from_millis(1500);
const ZIP_LIMIT: usize = 64 * 1024 * 1024;

pub fn folder() -> PathBuf {
    data::market_cache_path("gold-plans").join("archive-XAUUSDT")
}

/// "loading Binance history 40 / 375 days" while a download runs.
pub fn progress() -> Option<String> {
    status().lock().ok()?.clone()
}
fn status() -> &'static Mutex<Option<String>> {
    static S: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}
/// Days Binance did not have this session (not published yet): not asked again until restart.
fn absent() -> &'static Mutex<HashSet<NaiveDate>> {
    static S: OnceLock<Mutex<HashSet<NaiveDate>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Days from the listing to yesterday (UTC) with no archive file yet, newest first.
fn missing() -> Vec<NaiveDate> {
    let have: HashSet<String> = fs::read_dir(folder())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".agg").map(str::to_owned)
        })
        .collect();
    let skip = absent().lock().map(|s| s.clone()).unwrap_or_default();
    let Some(first) = NaiveDate::from_ymd_opt(FIRST_DAY.0, FIRST_DAY.1, FIRST_DAY.2) else {
        return vec![];
    };
    let mut day = Utc::now().date_naive() - Days::new(1);
    let mut out = Vec::new();
    for _ in 0..MAX_DAYS {
        if day < first {
            break;
        }
        if !have.contains(&day.format("%Y-%m-%d").to_string()) && !skip.contains(&day) {
            out.push(day);
        }
        let Some(prev) = day.checked_sub_days(Days::new(1)) else {
            break;
        };
        day = prev;
    }
    out
}

/// Downloads up to `limit` missing days. Returns how many were added.
pub fn fill(limit: usize) -> usize {
    let todo: Vec<NaiveDate> = missing().into_iter().take(limit).collect();
    if todo.is_empty() {
        return 0;
    }
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return 0;
    };
    let Ok(client) = reqwest::Client::builder()
        .user_agent("VAYNEX/gold-history")
        .timeout(Duration::from_secs(90))
        .https_only(true)
        .build()
    else {
        return 0;
    };
    let _ = fs::create_dir_all(folder());
    let total = todo.len();
    let mut added = 0;
    let mut failures = 0;
    for (i, day) in todo.into_iter().enumerate() {
        set(Some(format!(
            "loading Binance history {} / {total} days",
            i + 1
        )));
        match runtime.block_on(fetch_day(&client, day)) {
            Ok(Some(trades)) => {
                if let Err(e) = keep(day, &trades) {
                    log::warn!("Gold history: {day}: {e}");
                } else {
                    added += 1;
                    failures = 0;
                }
            }
            Ok(None) => {
                if let Ok(mut s) = absent().lock() {
                    s.insert(day);
                }
            }
            Err(e) => {
                log::warn!("Gold history: {day}: {e}");
                failures += 1;
                // offline or blocked: stop and try again on the next worker run
                if failures >= 3 {
                    break;
                }
            }
        }
        std::thread::sleep(PAUSE);
    }
    set(None);
    if added > 0 {
        log::info!("Gold history: {added} Binance XAUUSDT days added");
    }
    added
}

fn set(text: Option<String>) {
    if let Ok(mut s) = status().lock() {
        *s = text;
    }
}

async fn get(client: &reqwest::Client, url: &str) -> Result<Option<Vec<u8>>, String> {
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    if resp
        .content_length()
        .is_some_and(|n| n as usize > ZIP_LIMIT)
    {
        return Err("file too large".into());
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > ZIP_LIMIT {
        return Err("file too large".into());
    }
    Ok(Some(bytes.to_vec()))
}

async fn fetch_day(
    client: &reqwest::Client,
    day: NaiveDate,
) -> Result<Option<Vec<AggTrade>>, String> {
    let name = format!("XAUUSDT-aggTrades-{}.zip", day.format("%Y-%m-%d"));
    let Some(sum) = get(client, &format!("{BASE}/{name}.CHECKSUM")).await? else {
        return Ok(None);
    };
    let expected = String::from_utf8_lossy(&sum)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let Some(zip) = get(client, &format!("{BASE}/{name}")).await? else {
        return Ok(None);
    };
    if expected.len() != 64 || crate::updater::sha256_hex(&zip) != expected {
        return Err("checksum does not match".into());
    }
    parse_zip(&zip).map(Some)
}

fn parse_zip(bytes: &[u8]) -> Result<Vec<AggTrade>, String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let file = archive.by_index(0).map_err(|e| e.to_string())?;
    let mut text = String::new();
    file.take(1024 * 1024 * 1024)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    parse_csv(&text)
}

/// agg_trade_id,price,quantity,first_trade_id,last_trade_id,transact_time,is_buyer_maker
fn parse_csv(text: &str) -> Result<Vec<AggTrade>, String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.trim().split(',').collect();
        if f.len() < 7 {
            continue;
        }
        let Ok(id) = f[0].parse::<u64>() else {
            continue; // header
        };
        let (Ok(price), Ok(qty), Ok(mut time)) = (
            f[1].parse::<f64>(),
            f[2].parse::<f64>(),
            f[5].parse::<u64>(),
        ) else {
            return Err(format!("bad row {line}"));
        };
        if time > 100_000_000_000_000 {
            time /= 1000; // microseconds
        }
        out.push(AggTrade {
            id,
            time,
            price,
            qty,
            // buyer is the maker: the seller hit the bid
            is_sell: f[6].eq_ignore_ascii_case("true"),
        });
    }
    if out.is_empty() {
        return Err("no trades in the file".into());
    }
    out.sort_unstable_by_key(|t| t.id);
    out.dedup_by_key(|t| t.id);
    Ok(out)
}

fn keep(day: NaiveDate, trades: &[AggTrade]) -> Result<(), String> {
    let path = folder().join(format!("{}.agg", day.format("%Y-%m-%d")));
    let part = path.with_extension("agg.part");
    fs::write(&part, agg::encode_day(trades)).map_err(|e| e.to_string())?;
    fs::rename(&part, &path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn csv_rows() {
        let t = parse_csv(
            "agg_trade_id,price,quantity,first_trade_id,last_trade_id,transact_time,is_buyer_maker\n\
             12,4300.12,0.005,20,21,1765411200123,true\n\
             11,4300.10,1.250,18,19,1765411200001,false\n",
        )
        .unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(
            (t[0].id, t[0].time, t[0].is_sell),
            (11, 1765411200001, false)
        );
        assert!(t[1].is_sell && (t[1].price - 4300.12).abs() < 1e-9);
    }
}

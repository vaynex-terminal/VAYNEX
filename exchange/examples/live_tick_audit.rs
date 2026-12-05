//! Read-only diagnostic for the configured public market-data streams.
use exchange::adapter::{AdapterHandles, Event, Exchange, StreamConfig, Venue, convert};
use exchange::{PushFrequency, Ticker, TickerInfo, clock};
use flowsurface_exchange as exchange;
use futures::StreamExt;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Sample {
    delays: Vec<i64>,
    newest_delays: Vec<i64>,
    pre_window_trades: usize,
    last_received: Option<u64>,
    longest_gap: u64,
    last_trade: u64,
    out_of_order: usize,
}

fn quantile(values: &mut [i64], percent: usize) -> String {
    if values.is_empty() {
        return String::new();
    }
    values.sort_unstable();
    values[(values.len() * percent).div_ceil(100) - 1].to_string()
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()?;
    let mut reference = None;
    for _ in 0..4 {
        let a = clock::system_ms();
        if let Ok(reply) = client
            .get("https://fapi.binance.com/fapi/v1/time")
            .send()
            .await
            && let Ok(body) = reply.json::<serde_json::Value>().await
            && let Some(server) = body["serverTime"].as_u64()
        {
            let b = clock::system_ms();
            let sample = (b - a, clock::offset_from_sample(a, b, server));
            if reference.is_none_or(|previous: (u64, i64)| sample.0 < previous.0) {
                reference = Some(sample);
            }
        }
    }
    let (rtt, offset) = reference.ok_or("Binance clock endpoint unavailable")?;
    clock::set_offset_ms(offset);
    eprintln!("Binance clock calibration: RTT {rtt} ms, offset {offset} ms");
    eprintln!(
        "Converted gold session closed: {}",
        convert::cfd_closed(clock::now_ms())
    );

    let path =
        std::path::PathBuf::from(std::env::var("APPDATA")?).join("vaynex/metadata-cache.json");
    let metadata: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let groups: [(Venue, Exchange, &[&str]); 4] = [
        (
            Venue::Binance,
            Exchange::BinanceLinear,
            &[
                "XAUUSD_CFD",
                "XAUUSDT",
                "PAXGUSDT",
                "XAUTUSDT",
                "XAGUSDT",
                "NVDAUSDT",
                "TSLAUSDT",
                "AAPLUSDT",
                "MSFTUSDT",
                "AMZNUSDT",
                "METAUSDT",
                "GOOGLUSDT",
                "CLUSDT",
                "NATGASUSDT",
                "BTCUSDT",
                "ETHUSDT",
                "SOLUSDT",
                "XRPUSDT",
            ],
        ),
        (
            Venue::Bybit,
            Exchange::BybitLinear,
            &["BZUSDT", "EURUSDUSDT", "GBPUSDUSDT", "USDJPYUSDT"],
        ),
        (
            Venue::Hyperliquid,
            Exchange::HyperliquidLinear,
            &["xyz:XYZ100", "xyz:SP500", "xyz:JP225"],
        ),
        (Venue::Mexc, Exchange::MexcLinear, &["US30_USDT"]),
    ];
    let adapters = AdapterHandles::spawn_venues(&client, groups.iter().map(|g| g.0), None);
    let mut subscriptions = Vec::new();
    let mut samples = BTreeMap::new();
    for (venue, exchange, names) in groups {
        let mut infos = Vec::new();
        for name in names {
            let key_prefix = match venue {
                Venue::Mexc => "MEXCLinear",
                Venue::Hyperliquid => "HyperliquidLinear",
                Venue::Binance => "BinanceLinear",
                _ => "BybitLinear",
            };
            let key = format!("{key_prefix}:{name}");
            let entry = metadata["venues"]
                .as_object()
                .unwrap()
                .values()
                .flat_map(|venue| venue["tickers"].as_object().into_iter().flatten())
                .find(|(stored, value)| {
                    !value.is_null() && stored.split('|').next() == Some(key.as_str())
                });
            let info = if let Some((id, value)) = entry {
                let ticker =
                    serde_json::from_value::<Ticker>(serde_json::Value::String(id.clone()))?;
                TickerInfo::new(
                    ticker,
                    value["min_ticksize"].as_f64().unwrap() as f32,
                    value["min_qty"].as_f64().unwrap() as f32,
                    value["contract_size"].as_f64().map(|v| v as f32),
                )
            } else {
                eprintln!("Missing metadata for {key}; using diagnostic tick and quantity units");
                TickerInfo::new(Ticker::new(name, exchange), 0.01, 0.001, None)
            };
            infos.push(info);
            samples.insert(info.ticker.to_string(), Sample::default());
        }
        subscriptions.push(adapters.trade_stream(&StreamConfig::new(
            infos,
            exchange,
            None,
            PushFrequency::ServerDefault,
        )));
    }
    let mut joined = futures::stream::select_all(subscriptions);
    let start = Instant::now();
    let window_start_ms = clock::now_ms();
    let seconds = std::env::args()
        .nth(1)
        .map_or(Ok(75), |value| value.parse::<u64>())?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    eprintln!("Live window starts at {window_start_ms} UTC epoch ms; duration {seconds} s");
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, joined.next()).await {
        let now = clock::now_ms();
        match event {
            Event::Connected(streams) => eprintln!(
                "+{:.2}s connected {} symbols, {:?}",
                start.elapsed().as_secs_f64(),
                streams.len(),
                streams.first().map(|s| s.ticker_info().exchange())
            ),
            Event::Disconnected(streams, reason) => eprintln!(
                "+{:.2}s disconnected {:?}: {reason}",
                start.elapsed().as_secs_f64(),
                streams.first().map(|s| s.ticker_info().exchange())
            ),
            Event::TradesReceived(stream, _, trades) => {
                let name = stream.ticker_info().ticker.to_string();
                let sample = samples.entry(name).or_default();
                let live = trades
                    .iter()
                    .filter(|trade| trade.time.as_u64() >= window_start_ms);
                let Some(latest) = live.clone().map(|trade| trade.time.as_u64()).max() else {
                    sample.pre_window_trades += trades.len();
                    continue;
                };
                if let Some(previous) = sample.last_received {
                    sample.longest_gap = sample.longest_gap.max(now.saturating_sub(previous));
                }
                sample.last_received = Some(now);
                sample.newest_delays.push(now as i64 - latest as i64);
                for trade in trades.iter() {
                    let trade_at = trade.time.as_u64();
                    if trade_at < window_start_ms {
                        sample.pre_window_trades += 1;
                        continue;
                    }
                    sample.out_of_order += usize::from(trade_at < sample.last_trade);
                    sample.last_trade = sample.last_trade.max(trade_at);
                    sample.delays.push(now as i64 - trade_at as i64);
                }
            }
            _ => {}
        }
    }
    let now = clock::now_ms();
    println!(
        "symbol,trades,batches,p50_trade_ms,p95_trade_ms,p95_latest_in_batch_ms,last_trade_age_ms,max_between_updates_ms,out_of_order,pre_window_trades"
    );
    for (symbol, mut sample) in samples {
        let age = (sample.last_trade > 0)
            .then(|| (now as i64 - sample.last_trade as i64).to_string())
            .unwrap_or_default();
        println!(
            "{symbol},{},{},{},{},{},{age},{},{},{}",
            sample.delays.len(),
            sample.newest_delays.len(),
            quantile(&mut sample.delays, 50),
            quantile(&mut sample.delays, 95),
            quantile(&mut sample.newest_delays, 95),
            sample.longest_gap,
            sample.out_of_order,
            sample.pre_window_trades
        );
    }
    Ok(())
}

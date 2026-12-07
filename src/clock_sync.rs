//! Keeps `exchange::clock` in step with exchange server time (Binance, Bybit as fallback):
//! at start, then every 10 minutes. The best of a few samples (shortest round trip) wins.

use std::sync::OnceLock;
use std::time::Duration;

const RESYNC: Duration = Duration::from_secs(600);
const SAMPLES: usize = 3;

/// Offsets smaller than this are left alone: not worth a visible jump.
const MIN_CHANGE_MS: i64 = 150;

/// PC clock off by more than this gets a warning in the log (and the settings note).
pub const WARN_OFFSET_MS: i64 = 2_000;

const SOURCES: [(&str, &str); 2] = [
    ("Binance", "https://fapi.binance.com/fapi/v1/time"),
    ("Bybit", "https://api.bybit.com/v5/market/time"),
];

fn server_ms(name: &str, body: &serde_json::Value) -> Option<u64> {
    match name {
        "Binance" => body.get("serverTime")?.as_u64(),
        // Bybit: {"result":{"timeNano":"..."}}
        _ => body
            .get("result")?
            .get("timeNano")?
            .as_str()?
            .parse::<u128>()
            .ok()
            .map(|ns| (ns / 1_000_000) as u64),
    }
}

async fn sample(client: &reqwest::Client) -> Option<(i64, u64, &'static str)> {
    for (name, url) in SOURCES {
        let mut best: Option<(i64, u64)> = None;
        for _ in 0..SAMPLES {
            let sent = exchange::clock::system_ms();
            let Ok(response) = client.get(url).send().await else {
                break;
            };
            let Ok(body) = response.json::<serde_json::Value>().await else {
                break;
            };
            let received = exchange::clock::system_ms();
            let Some(server) = server_ms(name, &body) else {
                break;
            };
            let rtt = received.saturating_sub(sent);
            let offset = exchange::clock::offset_from_sample(sent, received, server);
            if best.is_none_or(|(_, best_rtt)| rtt < best_rtt) {
                best = Some((offset, rtt));
            }
        }
        if let Some((offset, rtt)) = best {
            return Some((offset, rtt, name));
        }
    }
    None
}

pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("vaynex-clock-sync".into())
            .spawn(|| {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    log::error!("clock sync: could not start the network runtime");
                    return;
                };
                let Ok(client) = reqwest::Client::builder()
                    .timeout(Duration::from_secs(5))
                    .build()
                else {
                    return;
                };
                loop {
                    match runtime.block_on(sample(&client)) {
                        Some((offset, rtt, source)) => {
                            if (offset - exchange::clock::offset_ms()).abs() >= MIN_CHANGE_MS {
                                exchange::clock::set_offset_ms(offset);
                                indicator_engine::set_clock_offset_ms(offset);
                            }
                            if offset.abs() >= WARN_OFFSET_MS {
                                log::warn!(
                                    "PC clock is {:+.2} s off {source} server time (round trip {rtt} ms); charts use exchange time",
                                    -offset as f64 / 1000.0
                                );
                            } else {
                                log::info!("clock offset vs {source}: {offset} ms (round trip {rtt} ms)");
                            }
                        }
                        None => log::warn!("clock sync: no exchange server time, using the PC clock"),
                    }
                    std::thread::sleep(RESYNC);
                }
            });
    });
}

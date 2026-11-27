//! What a market trades, as its exchange reports it: Binance's TradFi perpetuals, Bybit's
//! symbolType (stock / ETF / commodity / forex) and full names, MEXC's market tags. Kept on disk
//! (the market list can come from the metadata cache) so the symbol search sorts stocks, funds,
//! indices, commodities and forex apart from crypto from the first frame.

use crate::Ticker;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetClass {
    Stock,
    /// ETFs and funds.
    Fund,
    Index,
    Commodity,
    Forex,
    Metal,
    /// A traditional-finance market without a finer class (Binance TradFi perpetuals).
    TradFi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    class: AssetClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Registry {
    #[serde(default)]
    markets: HashMap<String, Entry>,
    /// Venues whose market list has been classified (even with nothing traditional on it).
    #[serde(default)]
    venues: std::collections::BTreeSet<String>,
}

/// Venues that report what their markets are.
pub const CLASSIFYING_VENUES: [&str; 3] = ["Binance", "Bybit", "Mexc"];

/// Whether this venue's market list was classified; a market list from the cache of an
/// older version was not, and has to be fetched once.
pub fn has_venue(venue: &str) -> bool {
    store()
        .read()
        .is_ok_and(|s| s.registry.venues.contains(venue))
}

struct Store {
    registry: Registry,
    path: Option<PathBuf>,
    /// Names by base asset ("TSLA" -> "Tesla Inc"), so a venue without names borrows one.
    names: HashMap<String, String>,
    /// Finer classes by base ("TSLA" -> Stock), for venues that only say "TradFi".
    classes: HashMap<String, AssetClass>,
}

fn store() -> &'static RwLock<Store> {
    static STORE: OnceLock<RwLock<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        RwLock::new(Store {
            registry: Registry::default(),
            path: None,
            names: HashMap::new(),
            classes: HashMap::new(),
        })
    })
}

fn key(ticker: &Ticker) -> String {
    format!("{:?}:{}", ticker.exchange, ticker.as_str())
}

/// "TSLAUSDT" / "TSLA_USDT" / "CATSTOCKUSDT" -> "TSLA" / "CAT".
pub fn base_of(symbol: &str) -> String {
    let mut s = symbol.to_ascii_uppercase().replace(['_', '-', '/'], "");
    for quote in ["USDT", "USDC", "USD1", "USD"] {
        if let Some(stripped) = s.strip_suffix(quote)
            && !stripped.is_empty()
        {
            s = stripped.to_owned();
            break;
        }
    }
    if let Some(stripped) = s.strip_suffix("STOCK")
        && !stripped.is_empty()
    {
        s = stripped.to_owned();
    }
    s
}

fn rebuild(store: &mut Store) {
    store.names.clear();
    store.classes.clear();
    for (market, entry) in &store.registry.markets {
        let symbol = market.rsplit(':').next().unwrap_or(market);
        let base = base_of(symbol);
        if let Some(name) = &entry.name {
            store
                .names
                .entry(base.clone())
                .or_insert_with(|| name.clone());
        }
        if entry.class != AssetClass::TradFi {
            store.classes.entry(base).or_insert(entry.class);
        }
    }
}

/// Where the registry lives; loads it.
pub fn init(path: PathBuf) {
    let registry: Registry = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    if let Ok(mut s) = store().write() {
        s.registry = registry;
        s.path = Some(path);
        rebuild(&mut s);
    }
}

/// Record one venue's markets and save.
pub fn record_venue(venue: &str, entries: Vec<(Ticker, AssetClass, Option<String>)>) {
    let Ok(mut s) = store().write() else {
        return;
    };
    s.registry.venues.insert(venue.to_owned());
    for (ticker, class, name) in entries {
        let name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        s.registry
            .markets
            .insert(key(&ticker), Entry { class, name });
    }
    rebuild(&mut s);
    if let Some(path) = s.path.clone()
        && let Ok(text) = serde_json::to_string(&s.registry)
    {
        let _ = std::fs::write(path, text);
    }
}

/// The class the exchange gave this market; a bare "TradFi" is refined by what another venue
/// says about the same base asset.
pub fn class_of(ticker: &Ticker) -> Option<AssetClass> {
    let s = store().read().ok()?;
    let entry = s.registry.markets.get(&key(ticker))?;
    if entry.class == AssetClass::TradFi {
        return Some(
            s.classes
                .get(&base_of(ticker.as_str()))
                .copied()
                .unwrap_or(AssetClass::TradFi),
        );
    }
    Some(entry.class)
}

/// The full name a venue gave this market, or another market of the same base.
pub fn name_of(ticker: &Ticker) -> Option<String> {
    let s = store().read().ok()?;
    let own = s.registry.markets.get(&key(ticker));
    own.and_then(|e| e.name.clone()).or_else(|| {
        // only a traditional market borrows a name (crypto bases collide with stock tickers)
        own.and_then(|_| s.names.get(&base_of(ticker.as_str())).cloned())
    })
}

/// What the venues say about a base asset ("TSLA" -> Stock, "Tesla Inc"), for markets that
/// carry no class of their own (Hyperliquid builder markets, tokenized stocks on spot).
pub fn about_base(base: &str) -> (Option<AssetClass>, Option<String>) {
    let Ok(s) = store().read() else {
        return (None, None);
    };
    (s.classes.get(base).copied(), s.names.get(base).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bases() {
        assert_eq!(base_of("TSLAUSDT"), "TSLA");
        assert_eq!(base_of("QQQSTOCK_USDT"), "QQQ");
        assert_eq!(base_of("CATSTOCKUSDT"), "CAT");
        assert_eq!(base_of("NAS100_USDT"), "NAS100");
    }
}

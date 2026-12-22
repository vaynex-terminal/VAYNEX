//! Human-readable symbol descriptions: "Gold / TetherUS · Perpetual · Binance", grouped into
//! the categories a trader looks for (TradingView-style symbol search and watchlist sections).

use exchange::Ticker;
use exchange::adapter::{MarketKind, Venue};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Metals,
    Crypto,
    Stocks,
    Indices,
    Funds,
    Commodities,
    Forex,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::Metals,
        Category::Crypto,
        Category::Indices,
        Category::Stocks,
        Category::Funds,
        Category::Commodities,
        Category::Forex,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Metals => "Gold & Metals",
            Category::Crypto => "Crypto",
            Category::Stocks => "Stocks",
            Category::Indices => "Indices",
            Category::Funds => "ETFs & Funds",
            Category::Commodities => "Energy & Commodities",
            Category::Forex => "Forex",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Category::Metals => "Metals",
            Category::Crypto => "Crypto",
            Category::Stocks => "Stocks",
            Category::Indices => "Indices",
            Category::Funds => "ETFs",
            Category::Commodities => "Commodities",
            Category::Forex => "Forex",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SymbolInfo {
    /// e.g. "XAUUSDT"
    pub symbol: String,
    /// e.g. "Gold / TetherUS"
    pub description: String,
    pub category: Category,
    /// e.g. "Perpetual", "Spot", "Inverse perpetual"
    pub contract: &'static str,
    /// e.g. "Binance"
    pub venue: &'static str,
    /// Where the order-flow data comes from, for the info card.
    pub data_note: &'static str,
    /// Other names a trader may type ("US100 NASDAQ NDX"), upper case.
    pub keywords: &'static str,
}

const QUOTES: [(&str, &str); 9] = [
    ("USDT", "TetherUS"),
    ("USDC", "USD Coin"),
    ("FDUSD", "First Digital USD"),
    ("BUSD", "Binance USD"),
    ("USD", "U.S. Dollar"),
    ("EUR", "Euro"),
    ("BTC", "Bitcoin"),
    ("ETH", "Ethereum"),
    ("TRY", "Turkish Lira"),
];

fn asset_name(base: &str) -> Option<&'static str> {
    Some(match base {
        "XAU" | "GOLD" => "Gold",
        "XAG" | "SILVER" => "Silver",
        "PAXG" => "PAX Gold (tokenized gold)",
        "XAUT" => "Tether Gold (tokenized gold)",
        "XPT" | "PLATINUM" => "Platinum",
        "XPD" | "PALLADIUM" => "Palladium",
        "COPPER" => "Copper",
        "BTC" | "XBT" => "Bitcoin",
        "ETH" => "Ethereum",
        "SOL" => "Solana",
        "XRP" => "XRP",
        "BNB" => "BNB",
        "DOGE" => "Dogecoin",
        "ADA" => "Cardano",
        "AVAX" => "Avalanche",
        "LINK" => "Chainlink",
        "DOT" => "Polkadot",
        "LTC" => "Litecoin",
        "TRX" => "TRON",
        "TON" => "Toncoin",
        "SUI" => "Sui",
        "HYPE" => "Hyperliquid",
        "ZEC" => "Zcash",
        "BCH" => "Bitcoin Cash",
        "NEAR" => "NEAR Protocol",
        "APT" => "Aptos",
        "ARB" => "Arbitrum",
        "OP" => "Optimism",
        "PEPE" | "1000PEPE" => "Pepe",
        "SHIB" | "1000SHIB" => "Shiba Inu",
        "WIF" => "dogwifhat",
        "USDC" => "USD Coin",
        "USDT" => "TetherUS",
        "CL" | "OIL" | "WTI" | "USOIL" => "Crude Oil",
        "BRENT" | "UKOIL" => "Brent Crude",
        "NATGAS" | "NG" => "Natural Gas",
        _ => return None,
    })
}

/// Traditional markets by base asset: (name, category, search keywords, needs a TradFi venue).
/// "needs a TradFi venue" marks names that are also crypto coins (DIA, GLD ...): they count
/// only where the venue lists them as traditional (or on a Hyperliquid builder market).
fn tradfi(base: &str) -> Option<(&'static str, Category, &'static str, bool)> {
    use Category::*;
    Some(match base {
        // indices
        "NAS100" | "US100" | "USTEC" | "NDX" | "XYZ100" | "NASDAQ100" | "NASDAQ" | "TECH100" => (
            "Nasdaq 100 index",
            Indices,
            "NASDAQ US100 NAS100 NDX USTEC TECH100 NQ",
            false,
        ),
        "SP500" | "SPX500" | "US500" | "SPXUSD" | "USA500" => (
            "S&P 500 index",
            Indices,
            "S&P SP500 SPX US500 SPX500 ES",
            false,
        ),
        "US30" | "DJI" | "DJ30" | "DOW" | "WS30" => (
            "Dow Jones 30 index",
            Indices,
            "DOW JONES US30 DJI YM",
            false,
        ),
        "US2000" | "RUT" | "RUSSELL2000" => (
            "Russell 2000 index",
            Indices,
            "RUSSELL US2000 RTY SMALL CAP",
            false,
        ),
        "JP225" | "NIKKEI" | "NI225" | "JPN225" => (
            "Nikkei 225 index (Japan)",
            Indices,
            "NIKKEI JAPAN JP225 NI225",
            false,
        ),
        "HK50" | "HSI" | "HANGSENG" => (
            "Hang Seng index (Hong Kong)",
            Indices,
            "HANG SENG HONG KONG HK50 HSI",
            false,
        ),
        "GER40" | "DE40" | "DAX" | "GER30" => (
            "DAX 40 index (Germany)",
            Indices,
            "DAX GERMANY GER40 DE40",
            false,
        ),
        "UK100" | "FTSE" | "FTSE100" => {
            ("FTSE 100 index (UK)", Indices, "FTSE UK100 LONDON", false)
        }
        "FR40" | "CAC40" | "FRA40" => ("CAC 40 index (France)", Indices, "CAC FRANCE FR40", false),
        "EU50" | "STOXX50" | "EUSTX50" => {
            ("Euro Stoxx 50 index", Indices, "STOXX EUROPE EU50", false)
        }
        "AUS200" | "ASX200" => (
            "ASX 200 index (Australia)",
            Indices,
            "ASX AUSTRALIA AUS200",
            false,
        ),
        "CN50" | "CHINA50" | "CHINAA50" => {
            ("FTSE China A50 index", Indices, "CHINA A50 CN50", false)
        }
        "KR200" | "KOSPI" | "KOSPI200" => {
            ("KOSPI 200 index (Korea)", Indices, "KOSPI KOREA", false)
        }
        "KODEX200" => (
            "KODEX 200 ETF (KOSPI 200)",
            Funds,
            "KOSPI KOREA KODEX",
            false,
        ),
        "VIX" => (
            "CBOE Volatility index (VIX)",
            Indices,
            "VIX VOLATILITY FEAR",
            true,
        ),
        "DXY" | "USDX" => ("U.S. Dollar index", Indices, "DXY DOLLAR INDEX USDX", false),
        // index / sector / country ETFs
        "QQQ" => (
            "Invesco QQQ (Nasdaq 100 ETF)",
            Funds,
            "NASDAQ US100 NAS100 NDX QQQ",
            true,
        ),
        "TQQQ" => (
            "ProShares UltraPro QQQ (3x Nasdaq 100)",
            Funds,
            "NASDAQ US100 LEVERAGED",
            true,
        ),
        "SQQQ" => (
            "ProShares UltraPro Short QQQ (-3x Nasdaq 100)",
            Funds,
            "NASDAQ US100 INVERSE SHORT",
            true,
        ),
        "SPY" => ("SPDR S&P 500 ETF", Funds, "S&P SP500 US500 SPX", true),
        "IWM" => (
            "iShares Russell 2000 ETF",
            Funds,
            "RUSSELL US2000 SMALL CAP",
            true,
        ),
        "DIA" => (
            "SPDR Dow Jones Industrial ETF",
            Funds,
            "DOW JONES US30",
            true,
        ),
        "GLD" => ("SPDR Gold Shares ETF", Funds, "GOLD XAU", true),
        "SLV" => ("iShares Silver Trust", Funds, "SILVER XAG", true),
        "GDX" => ("VanEck Gold Miners ETF", Funds, "GOLD MINERS", true),
        "TLT" => (
            "iShares 20+ Year Treasury Bond ETF",
            Funds,
            "BONDS TREASURY",
            true,
        ),
        "IBIT" => ("iShares Bitcoin Trust ETF", Funds, "BITCOIN BTC ETF", true),
        "SMH" => (
            "VanEck Semiconductor ETF",
            Funds,
            "SEMICONDUCTOR CHIPS",
            true,
        ),
        "SOXX" => (
            "iShares Semiconductor ETF",
            Funds,
            "SEMICONDUCTOR CHIPS",
            true,
        ),
        "SOXL" => (
            "Direxion Semiconductor Bull 3x",
            Funds,
            "SEMICONDUCTOR LEVERAGED",
            true,
        ),
        "XLE" => ("Energy Select Sector SPDR", Funds, "ENERGY OIL", true),
        "EWJ" => ("iShares MSCI Japan ETF", Funds, "JAPAN", true),
        "EWY" => ("iShares MSCI South Korea ETF", Funds, "KOREA", true),
        "EWZ" => ("iShares MSCI Brazil ETF", Funds, "BRAZIL", true),
        "EWT" => ("iShares MSCI Taiwan ETF", Funds, "TAIWAN", true),
        "UVXY" => (
            "ProShares Ultra VIX Short-Term Futures",
            Funds,
            "VIX VOLATILITY",
            true,
        ),
        "ARKK" => ("ARK Innovation ETF", Funds, "ARK CATHIE", true),
        // energy and agriculture
        "CL" | "USOIL" | "WTI" | "OIL" | "WTIOIL" | "CRUDEOIL" => (
            "WTI Crude Oil",
            Commodities,
            "OIL CRUDE WTI USOIL CL",
            base == "CL" || base == "OIL",
        ),
        "BZ" | "BRENT" | "BRENTOIL" | "UKOIL" => (
            "Brent Crude Oil",
            Commodities,
            "OIL CRUDE BRENT UKOIL",
            base == "BZ",
        ),
        "NATGAS" | "NG" | "NGAS" | "GAS" => (
            "Natural Gas",
            Commodities,
            "NATURAL GAS NATGAS NG",
            matches!(base, "NG" | "GAS"),
        ),
        "CORN" => ("Corn", Commodities, "CORN GRAINS", true),
        "WHEAT" => ("Wheat", Commodities, "WHEAT GRAINS", true),
        "SOYBEAN" | "SOYBEANS" => ("Soybeans", Commodities, "SOY GRAINS", true),
        "COFFEE" => ("Coffee", Commodities, "COFFEE SOFTS", true),
        "SUGAR" => ("Sugar", Commodities, "SUGAR SOFTS", true),
        "COCOA" => ("Cocoa", Commodities, "COCOA SOFTS", true),
        "URANIUM" => ("Uranium", Commodities, "URANIUM", true),
        // metals
        "XAU" | "GOLD" => ("Gold", Metals, "GOLD XAU XAUUSD", false),
        "XAG" | "SILVER" => ("Silver", Metals, "SILVER XAG XAGUSD", false),
        "XPT" | "PLATINUM" => ("Platinum", Metals, "PLATINUM XPT", false),
        "XPD" | "PALLADIUM" => ("Palladium", Metals, "PALLADIUM XPD", false),
        "COPPER" | "HG" => ("Copper", Metals, "COPPER HG", base == "HG"),
        "ALUMINIUM" | "ALUMINUM" => ("Aluminium", Metals, "ALUMINIUM ALUMINUM", false),
        // forex
        "EURUSD" | "EUR" => ("Euro / U.S. Dollar", Forex, "EURUSD EURO FX", base == "EUR"),
        "GBPUSD" | "GBP" => (
            "British Pound / U.S. Dollar",
            Forex,
            "GBPUSD POUND CABLE FX",
            base == "GBP",
        ),
        "USDJPY" => ("U.S. Dollar / Japanese Yen", Forex, "USDJPY YEN FX", false),
        "JPY" => (
            "Japanese Yen / U.S. Dollar",
            Forex,
            "JPY YEN USDJPY FX",
            true,
        ),
        "AUDUSD" | "AUD" => (
            "Australian Dollar / U.S. Dollar",
            Forex,
            "AUDUSD AUSSIE FX",
            base == "AUD",
        ),
        "USDCAD" | "CAD" => (
            "U.S. Dollar / Canadian Dollar",
            Forex,
            "USDCAD LOONIE FX",
            base == "CAD",
        ),
        "USDCHF" | "CHF" => (
            "U.S. Dollar / Swiss Franc",
            Forex,
            "USDCHF SWISSY FX",
            base == "CHF",
        ),
        "NZDUSD" | "NZD" => (
            "New Zealand Dollar / U.S. Dollar",
            Forex,
            "NZDUSD KIWI FX",
            base == "NZD",
        ),
        "USDBRL" => (
            "U.S. Dollar / Brazilian Real",
            Forex,
            "USDBRL REAL FX",
            false,
        ),
        "USDCNH" | "CNH" => (
            "U.S. Dollar / Chinese Yuan",
            Forex,
            "USDCNH YUAN FX",
            base == "CNH",
        ),
        _ => return None,
    })
}

/// The short code traders use for a traditional market (TradingView / CFD style).
fn short_code(base: &str) -> Option<&'static str> {
    Some(match base {
        "NAS100" | "US100" | "USTEC" | "NDX" | "XYZ100" | "NASDAQ100" | "NASDAQ" | "TECH100" => {
            "US100"
        }
        "SP500" | "SPX500" | "US500" | "SPXUSD" | "USA500" => "US500",
        "US30" | "DJI" | "DJ30" | "DOW" | "WS30" => "US30",
        "US2000" | "RUT" | "RUSSELL2000" => "US2000",
        "JP225" | "NIKKEI" | "NI225" | "JPN225" => "JP225",
        "HK50" | "HSI" | "HANGSENG" => "HK50",
        "GER40" | "DE40" | "DAX" | "GER30" => "GER40",
        "UK100" | "FTSE" | "FTSE100" => "UK100",
        "CL" | "USOIL" | "WTI" | "OIL" | "WTIOIL" | "CRUDEOIL" => "USOIL",
        "BZ" | "BRENT" | "BRENTOIL" | "UKOIL" => "UKOIL",
        "NATGAS" | "NG" | "NGAS" => "NATGAS",
        "EURUSD" | "EUR" => "EURUSD",
        "GBPUSD" | "GBP" => "GBPUSD",
        "USDJPY" => "USDJPY",
        "JPY" => "JPYUSD",
        "AUDUSD" | "AUD" => "AUDUSD",
        "USDCAD" | "CAD" => "USDCAD",
        "USDCHF" | "CHF" => "USDCHF",
        "DXY" | "USDX" => "DXY",
        _ => return None,
    })
}

/// The name a watchlist row shows: the trader's short code for indices, energy and forex
/// ("US100", "USOIL", "EURUSD"), the ticker for stocks and funds ("TSLA"); None keeps the
/// exchange symbol (crypto, metals: "XAUUSDT.P").
pub fn watchlist_label(ticker: &Ticker) -> Option<String> {
    if exchange::adapter::convert::is_convert(ticker) {
        return None;
    }
    let info = describe(ticker);
    if matches!(info.category, Category::Crypto | Category::Metals) {
        return None;
    }
    let (symbol, _) = ticker.display_symbol_and_type();
    let upper = symbol.to_ascii_uppercase();
    let raw = upper
        .rsplit(':')
        .next()
        .unwrap_or(&upper)
        .trim_end_matches("_PERP")
        .replace(['_', '-', '/'], "");
    let base = QUOTES
        .iter()
        .find_map(|(q, _)| {
            raw.strip_suffix(q)
                .filter(|b| !b.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or(raw);
    let base = base
        .strip_suffix("STOCK")
        .filter(|b| !b.is_empty())
        .map(str::to_owned)
        .unwrap_or(base);
    Some(short_code(&base).map(str::to_owned).unwrap_or(base))
}

/// Watchlist group order: gold first (VAYNEX), then as TradingView lists them.
pub fn watchlist_rank(category: Category) -> u8 {
    match category {
        Category::Metals => 0,
        Category::Indices => 1,
        Category::Stocks => 2,
        Category::Funds => 3,
        Category::Commodities => 4,
        Category::Forex => 5,
        Category::Crypto => 6,
    }
}

fn category_of_class(class: exchange::asset_class::AssetClass) -> Category {
    use exchange::asset_class::AssetClass;
    match class {
        AssetClass::Stock | AssetClass::TradFi => Category::Stocks,
        AssetClass::Fund => Category::Funds,
        AssetClass::Index => Category::Indices,
        AssetClass::Commodity => Category::Commodities,
        AssetClass::Forex => Category::Forex,
        AssetClass::Metal => Category::Metals,
    }
}

/// The traditional market behind a ticker, if any: (name, category, keywords).
fn traditional(
    ticker: &Ticker,
    base: &str,
    dex: Option<&str>,
) -> Option<(String, Category, &'static str)> {
    // MEXC / Bybit "TSLASTOCK", "CATSTOCK"
    let base = base
        .strip_suffix("STOCK")
        .filter(|b| !b.is_empty())
        .unwrap_or(base);
    let venue_class = exchange::asset_class::class_of(ticker);
    let known = tradfi(base);
    if let Some(class) = venue_class {
        let name = known
            .map(|(name, ..)| name.to_owned())
            .or_else(|| exchange::asset_class::name_of(ticker))
            .unwrap_or_else(|| base.to_owned());
        // the dictionary knows indices, funds and metals more precisely than the venue tags
        let category = known.map_or_else(|| category_of_class(class), |k| k.1);
        return Some((name, category, known.map_or("", |k| k.2)));
    }
    if dex.is_some() {
        if let Some((name, category, keywords, _)) = known {
            return Some((name.to_owned(), category, keywords));
        }
        let (class, name) = exchange::asset_class::about_base(base);
        return Some((
            name.unwrap_or_else(|| base.to_owned()),
            class.map_or(Category::Stocks, category_of_class),
            "",
        ));
    }
    if let Some((name, category, keywords, needs_venue)) = known
        && !needs_venue
    {
        return Some((name.to_owned(), category, keywords));
    }
    // tokenized stocks on spot: Bybit "TSLAX", Binance "TSLAB"
    if matches!(ticker.market_type(), MarketKind::Spot)
        && let Some(stem) = base
            .strip_suffix('X')
            .or_else(|| base.strip_suffix('B'))
            .filter(|s| s.len() >= 2)
        && let (Some(class), name) = exchange::asset_class::about_base(stem)
        && matches!(
            class,
            exchange::asset_class::AssetClass::Stock | exchange::asset_class::AssetClass::Fund
        )
    {
        let name = tradfi(stem)
            .map(|k| k.0.to_owned())
            .or(name)
            .unwrap_or_else(|| stem.to_owned());
        return Some((format!("{name} (tokenized)"), category_of_class(class), ""));
    }
    None
}

pub fn venue_name(venue: Venue) -> &'static str {
    match venue {
        Venue::Binance => "Binance",
        Venue::Bybit => "Bybit",
        Venue::Hyperliquid => "Hyperliquid",
        Venue::Okex => "OKX",
        Venue::Mexc => "MEXC",
        Venue::Mt5 => "MT5",
        Venue::Dukascopy => exchange::adapter::dukascopy::VENUE_LABEL,
    }
}

/// "IUX (MT5)": the broker behind an MT5 ticker. Interned, since `SymbolInfo` holds `&'static str`
/// and there are only a handful of brokers.
fn mt5_venue_label(ticker: &Ticker) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static NAMES: OnceLock<Mutex<Vec<&'static str>>> = OnceLock::new();

    let broker = exchange::adapter::mt5_broker_label(ticker).unwrap_or_else(|| "Broker".into());
    let label = format!("{broker} (MT5)");
    let mut names = NAMES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if let Some(name) = names.iter().find(|n| **n == label) {
        return name;
    }
    let name: &'static str = Box::leak(label.into_boxed_str());
    names.push(name);
    name
}

/// Order-flow caveat shown wherever an MT5 market is described.
pub const MT5_DATA_NOTE: &str =
    "Broker CFD quote ticks (bid). Order flow is ESTIMATED by the tick rule, not real volume";

/// "XAUUSD CFD": Binance's gold perpetual moved onto the broker CFD's price level.
fn convert_info() -> SymbolInfo {
    let note = if exchange::adapter::convert::is_live() {
        "Binance XAUUSDT candles + book and the gold trades of Binance and other exchanges (Settings > Data), shifted to the CFD price (live gap to Swissquote's gold bid)"
    } else {
        "Binance XAUUSDT candles + book and the gold trades of Binance and other exchanges (Settings > Data), shifted to the CFD price (built-in gap until the live one)"
    };
    SymbolInfo {
        symbol: "XAUUSD CFD".to_owned(),
        description: "Gold / U.S. Dollar".to_owned(),
        category: Category::Metals,
        contract: "CFD",
        venue: "VAYNEX Convert",
        data_note: note,
        keywords: "GOLD XAU XAUUSD CFD",
    }
}

fn contract_label(market: MarketKind) -> &'static str {
    match market {
        MarketKind::Spot => "Spot",
        MarketKind::LinearPerps => "Perpetual",
        MarketKind::InversePerps => "Inverse perpetual",
    }
}

/// "XAUUSD (spot)": Dukascopy's history, Swissquote's live quote.
fn spot_gold_info() -> SymbolInfo {
    SymbolInfo {
        symbol: exchange::adapter::dukascopy::DISPLAY.to_owned(),
        description: "Gold / U.S. Dollar".to_owned(),
        category: Category::Metals,
        contract: "Spot",
        venue: exchange::adapter::dukascopy::VENUE_LABEL,
        data_note: "Bid prices: Dukascopy history since 2003, Swissquote live quote. No order flow (quotes only)",
        keywords: "GOLD XAU XAUUSD SPOT DUKASCOPY SWISSQUOTE",
    }
}

/// "US100 CFD": Binance's QQQ perpetual scaled onto the Nasdaq 100 cash level.
fn us100_info() -> SymbolInfo {
    SymbolInfo {
        symbol: "US100 CFD".to_owned(),
        description: "Nasdaq 100 index".to_owned(),
        category: Category::Indices,
        contract: "CFD",
        venue: "VAYNEX Convert",
        data_note: "Binance QQQUSDT trades + book (real), scaled to the Nasdaq 100 cash level (live ratio to Hyperliquid's XYZ100 index oracle)",
        keywords: "NASDAQ US100 NAS100 NDX USTEC USTECH TECH100 CFD",
    }
}

pub fn describe(ticker: &Ticker) -> SymbolInfo {
    if exchange::adapter::convert_us100::is_convert(ticker) {
        return us100_info();
    }
    if exchange::adapter::convert::is_convert(ticker) {
        return convert_info();
    }
    if ticker.exchange == exchange::adapter::Exchange::DukascopySpot {
        return spot_gold_info();
    }
    let (symbol, market) = ticker.display_symbol_and_type();
    let upper = symbol.to_ascii_uppercase();
    // Hyperliquid HIP-3 symbols look like "xyz:GOLD".
    let (dex, raw) = match upper.split_once(':') {
        Some((dex, name)) => (Some(dex.to_owned()), name.to_owned()),
        None => (None, upper.clone()),
    };
    let raw = raw.trim_end_matches("_PERP").replace(['_', '-', '/'], "");

    let (base, quote) = QUOTES
        .iter()
        .find_map(|(q, name)| {
            raw.strip_suffix(q)
                .filter(|b| !b.is_empty())
                .map(|b| (b.to_owned(), Some(*name)))
        })
        .unwrap_or((raw.clone(), None));

    let traditional = traditional(ticker, &base, dex.as_deref());
    let keywords = traditional.as_ref().map_or("", |t| t.2);
    let base_name = traditional
        .as_ref()
        .map(|t| t.0.clone())
        .or_else(|| asset_name(&base).map(str::to_owned))
        .unwrap_or_else(|| base.clone());
    let category = traditional.as_ref().map_or(
        if base == "PAXG" || base == "XAUT" {
            Category::Metals
        } else {
            Category::Crypto
        },
        |t| t.1,
    );
    let quote_name = quote.unwrap_or(
        if dex.is_some() || matches!(ticker.exchange.venue(), Venue::Hyperliquid) {
            "U.S. Dollar"
        } else {
            ""
        },
    );
    let description = if quote_name.is_empty() {
        base_name
    } else {
        format!("{base_name} / {quote_name}")
    };

    let venue = ticker.exchange.venue();
    if venue == Venue::Mt5 {
        return SymbolInfo {
            symbol,
            description,
            category: tradfi(&base).map_or(Category::Forex, |k| k.1),
            contract: "CFD",
            venue: mt5_venue_label(ticker),
            data_note: MT5_DATA_NOTE,
            keywords: tradfi(&base).map_or("", |k| k.2),
        };
    }
    let data_note = match market {
        MarketKind::Spot => "Exchange spot trades + order book (real)",
        _ => "Exchange futures trades + order book (real)",
    };

    SymbolInfo {
        symbol,
        description,
        category,
        contract: contract_label(market),
        venue: venue_name(venue),
        data_note,
        keywords,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exchange::adapter::Exchange;

    #[test]
    fn gold_perp_on_binance() {
        let info = describe(&Ticker::new("XAUUSDT", Exchange::BinanceLinear));
        assert_eq!(info.description, "Gold / TetherUS");
        assert_eq!(info.category, Category::Metals);
        assert_eq!(info.contract, "Perpetual");
        assert_eq!(info.venue, "Binance");
    }

    #[test]
    fn bitcoin_spot() {
        let info = describe(&Ticker::new("BTCUSDT", Exchange::BinanceSpot));
        assert_eq!(info.description, "Bitcoin / TetherUS");
        assert_eq!(info.category, Category::Crypto);
        assert_eq!(info.contract, "Spot");
    }

    #[test]
    fn mt5_gold_is_a_broker_cfd() {
        let ticker = Ticker::new_with_display("XAUUSD.iux@IUX", Exchange::Mt5Cfd, Some("XAUUSD"));
        let info = describe(&ticker);
        assert_eq!(info.symbol, "XAUUSD");
        assert_eq!(info.description, "Gold / U.S. Dollar");
        assert_eq!(info.category, Category::Metals);
        assert_eq!(info.contract, "CFD");
        assert_eq!(info.venue, "IUX (MT5)");
        assert!(info.data_note.contains("ESTIMATED"));
    }

    #[test]
    fn indices_and_lookalikes() {
        let nas = describe(&Ticker::new("NAS100_USDT", Exchange::MexcLinear));
        assert_eq!(nas.category, Category::Indices);
        assert!(nas.description.starts_with("Nasdaq 100"));
        assert!(nas.keywords.contains("US100"));
        let xyz = describe(&Ticker::new_with_display(
            "xyz:XYZ100",
            Exchange::HyperliquidLinear,
            Some("xyz:XYZ100"),
        ));
        assert_eq!(xyz.category, Category::Indices);
        // SPX on Binance is the SPX6900 coin, DIA a crypto token without a TradFi venue
        assert_eq!(
            describe(&Ticker::new("SPXUSDT", Exchange::BinanceLinear)).category,
            Category::Crypto
        );
        assert_eq!(
            describe(&Ticker::new("DIAUSDT", Exchange::BinanceSpot)).category,
            Category::Crypto
        );
        assert_eq!(
            describe(&Ticker::new("US30_USDT", Exchange::MexcLinear)).category,
            Category::Indices
        );
    }

    #[test]
    fn tokenized_gold_is_a_metal() {
        assert_eq!(
            describe(&Ticker::new("PAXGUSDT", Exchange::BinanceLinear)).category,
            Category::Metals
        );
        assert_eq!(
            describe(&Ticker::new("XAUTUSDT", Exchange::BybitLinear)).category,
            Category::Metals
        );
    }
}

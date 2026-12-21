use super::{IndicatorId, catalog, language};
use std::path::PathBuf;

#[derive(Clone, Copy)]
struct BundledSource {
    file_name: &'static str,
    source: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/indicator_bundled_sources.rs"));

pub(super) fn validate_bundled_catalog(expected_ids: &[IndicatorId]) -> Result<(), String> {
    let catalog = catalog();
    let missing = expected_ids
        .iter()
        .filter(|id| catalog.get(id).is_none())
        .map(|id| id.id().to_owned())
        .collect::<Vec<_>>();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "missing bundled indicator source(s): {}",
            missing.join(", ")
        ))
    }
}

pub(super) fn load_bundled_sources() -> language::IndicatorLoadReport {
    language::load_compiled_report(
        BUNDLED_SOURCES.iter().map(|source| {
            let path = PathBuf::from("indicators/sources").join(source.file_name);
            let compiled = indicator_engine::compile(source.source, &path);
            (path, compiled)
        }),
        language::PackageOrigin::Bundled,
    )
}

#[cfg(test)]
mod tests {
    /// VAYNEX Market Delta: compiles, registers, and declares every input the chart reads
    /// (src/market_flow.rs VENUES, src/widget/chart/kline/options_em/market_delta.rs).
    #[test]
    fn vaynex_market_delta_source_loads() {
        let report = super::load_bundled_sources();
        let problems: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.contains("vaynex-market-delta"))
            .collect();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(
            report
                .registrations
                .iter()
                .any(|r| r.id.id() == "core.vaynex-market-delta")
        );
        let source = super::BUNDLED_SOURCES
            .iter()
            .find(|s| s.file_name == "vaynex-market-delta.ind")
            .expect("bundled")
            .source;
        for input in [
            "show",
            "style_mode",
            "anchor",
            "height_pct",
            "spot_binance",
            "spot_bybit",
            "spot_okx",
            "spot_coinbase",
            "spot_kraken",
            "spot_bitfinex",
            "spot_bitstamp",
            "spot_gemini",
            "spot_bitget",
            "spot_gate",
            "spot_cryptocom",
            "perp_bitget",
            "perp_gate",
            "perp_bitfinex",
            "perp_deribit",
            "perp_dydx",
            "perp_lighter",
            "perp_aster",
            "spot_mexc",
            "perp_binance",
            "perp_bybit",
            "perp_okx",
            "perp_hyperliquid",
            "perp_mexc",
            "inv_binance",
            "inv_bybit",
            "inv_okx",
            "show_absorption",
            "abs_len",
            "abs_mult",
            "abs_move",
            "show_share",
            "spot_color",
            "perp_color",
            "buy_color",
            "sell_color",
        ] {
            assert!(source.contains(&format!("{input} = input.")), "{input}");
        }
    }

    /// VAYNEX DOM (order book): its source compiles and registers, and declares every input the
    /// chart reads (src/widget/chart/kline/dom_histogram.rs).
    #[test]
    fn vaynex_dom_book_source_loads() {
        let report = super::load_bundled_sources();
        let problems: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.contains("vaynex-dom-book"))
            .collect();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(
            report
                .registrations
                .iter()
                .any(|r| r.id.id() == "core.vaynex-dom-book")
        );
        let source = super::BUNDLED_SOURCES
            .iter()
            .find(|s| s.file_name == "vaynex-dom-book.ind")
            .expect("bundled")
            .source;
        for input in [
            "width_pct",
            "grouping",
            "max_rows",
            "row_value",
            "far_book",
            "src_okx",
            "src_bybit",
            "src_coinbase",
            "src_binance_spot",
            "src_bitstamp",
            "src_bitfinex",
            "src_hyperliquid",
            "show_sizes",
            "big_mult",
            "show_events",
            "show_hover",
            "color_mode",
            "bid_color",
            "ask_color",
            "opacity",
        ] {
            assert!(source.contains(&format!("{input} = input.")), "{input}");
        }
    }

    /// VAYNEX Monte Carlo forecast is written in Pine; its header gives it a built-in id.
    #[test]
    fn vaynex_monte_carlo_is_built_in() {
        let report = super::load_bundled_sources();
        let problems: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.contains("vaynex-monte-carlo"))
            .collect();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(
            report
                .registrations
                .iter()
                .any(|r| r.id.id() == "core.vaynex-monte-carlo")
        );
    }

    /// VAYNEX Gold Signals is written in Pine; its header gives it a built-in id and description.
    #[test]
    fn vaynex_gold_signals_is_built_in() {
        let report = super::load_bundled_sources();
        let problems: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.contains("vaynex-gold-signals"))
            .collect();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(
            report
                .registrations
                .iter()
                .any(|r| r.id.id() == "core.vaynex-gold-signals")
        );
    }
}

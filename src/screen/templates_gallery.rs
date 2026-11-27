//! Built-in chart templates for the Templates menu's Explore tab (OpenMarket-style gallery),
//! made only of VAYNEX's own indicators. Applying one replaces the chart's indicators with the
//! listed ones (default settings) and sets the footprint; candles, colours and drawings stay.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    OrderFlow,
    Scalping,
    DayTrading,
    Swing,
    Derivatives,
    MultiChart,
}

impl Category {
    pub const ALL: [Category; 6] = [
        Self::OrderFlow,
        Self::Scalping,
        Self::DayTrading,
        Self::Swing,
        Self::Derivatives,
        Self::MultiChart,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::OrderFlow => "Order flow",
            Self::Scalping => "Scalping",
            Self::DayTrading => "Day trading",
            Self::Swing => "Swing",
            Self::Derivatives => "Derivatives",
            Self::MultiChart => "Multi-chart",
        }
    }
}

pub struct Builtin {
    pub category: Category,
    pub name: &'static str,
    pub description: &'static str,
    /// Indicator ids, in the order they are added.
    pub indicators: &'static [&'static str],
    /// The footprint (needs trade data) on or off.
    pub footprint: bool,
    /// A whole saved template (.vaynex-template): applied as it is (indicator settings,
    /// footprint and candle settings), instead of `indicators` with default settings.
    pub preset: Option<&'static str>,
}

impl Builtin {
    /// "Volume Bubbles · CVD · …": the indicators' names for the card.
    pub fn indicator_names(&self) -> String {
        self.indicators
            .iter()
            .map(|id| {
                data::chart::kline::IndicatorId::parse(id)
                    .map(|kind| kind.definition().display_name.clone())
                    .unwrap_or_else(|_| (*id).to_owned())
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

pub const BUILTINS: &[Builtin] = &[
    Builtin {
        category: Category::OrderFlow,
        name: "Footprint + DOM",
        description: "The footprint (bid / ask numbers, imbalances, every order-flow read on) with the volume and the DOM order book beside the price axis, its rows grouped to the footprint's row size for easy reading.",
        indicators: &["core.volume", "core.vaynex-dom-book"],
        footprint: true,
        preset: Some(include_str!("templates/footprint-dom.vaynex-template")),
    },
    Builtin {
        category: Category::OrderFlow,
        name: "Footprint + DOM (every price)",
        description: "The same footprint, with the DOM book drawn as one thin line per real price level (not merged into rows): the finest detail of where the resting orders sit.",
        indicators: &["core.volume", "core.vaynex-dom-book"],
        footprint: true,
        preset: Some(include_str!("templates/footprint-dom-fine.vaynex-template")),
    },
    Builtin {
        category: Category::OrderFlow,
        name: "Order flow",
        description: "Footprint with its statistics table (delta, delta %, CVD, liquidations), big-volume bubbles with their $ value and the order-flow reads.",
        indicators: &[
            "core.volume",
            "core.vaynex-volume-bubbles",
            "core.vaynex-order-flow",
            "core.cumulative-volume-delta",
        ],
        footprint: true,
        preset: None,
    },
    Builtin {
        category: Category::OrderFlow,
        name: "Book and tape",
        description: "Where the resting size sits and where it traded: DOM book histogram, DOM levels history and volume bubbles.",
        indicators: &[
            "core.volume",
            "core.vaynex-dom-book",
            "core.vaynex-dom-levels",
            "core.vaynex-volume-bubbles",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Scalping,
        name: "Scalping 1m",
        description: "VWAP bands, session killzones, volume bubbles and CVD: fast reads for 1-5 minute charts.",
        indicators: &[
            "core.volume",
            "core.vaynex-vwap-bands",
            "core.vaynex-killzones",
            "core.vaynex-volume-bubbles",
            "core.cumulative-volume-delta",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Scalping,
        name: "Footprint scalper",
        description: "Footprint, order-flow reads and the DOM book beside the price: absorption, stacked imbalances and walls at a glance.",
        indicators: &["core.vaynex-order-flow", "core.vaynex-dom-book"],
        footprint: true,
        preset: None,
    },
    Builtin {
        category: Category::DayTrading,
        name: "Day trading levels",
        description: "Daily zones, ADR ladder, sessions and VWAP: the day's map of where price may react.",
        indicators: &[
            "core.volume",
            "core.vaynex-daily-zones",
            "core.vaynex-adr-ladder",
            "core.vaynex-sessions",
            "core.vwap",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::DayTrading,
        name: "Smart money",
        description: "Order blocks, fair value gaps and the smart-money structure, with the trend bias table.",
        indicators: &[
            "core.volume",
            "core.vaynex-order-blocks",
            "core.vaynex-fair-value-gaps",
            "core.smart-money-concepts",
            "core.vaynex-trend-bias",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Swing,
        name: "Swing profiles",
        description: "Market profile and swing profile with swing S/R and the auto Fibonacci: the bigger picture on H1-D1.",
        indicators: &[
            "core.volume",
            "core.vaynex-market-profile",
            "core.vaynex-swing-profile",
            "core.vaynex-swing-sr",
            "core.vaynex-auto-fib",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Swing,
        name: "Wyckoff and waves",
        description: "Wyckoff schematics, Weis waves and Elliott waves for reading the phase of a move.",
        indicators: &[
            "core.volume",
            "core.vaynex-wyckoff",
            "core.vaynex-weis-wave",
            "core.elliott-wave",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Derivatives,
        name: "Options: expected move + GEX",
        description: "What the options market expects (BTC and gold): the expected-move cone with the day / week 1-2 sd levels, call / put walls, max pain and the dealer-flow flip, the GEX profile per strike by the price axis, and Flow Marks (net big trades per bar). Best on 15m-1h.",
        indicators: &[
            "core.vaynex-expected-move",
            "core.vaynex-gex-profile",
            "core.vaynex-flow-marks",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Swing,
        name: "Month and Year Profiles",
        description: "A volume profile for every month with its POC and value area named on the chart, last month's levels carried to the right edge, the year's profile on the left edge and the visible range's on the right. Best on 4h or 1D.",
        indicators: &["core.volume", "core.vaynex-period-profiles"],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::OrderFlow,
        name: "Spot & Perp CVD",
        description: "Spot buying against perpetual (leveraged) buying: the two CVDs side by side, with Flow Marks for the big trades. Spot from Binance spot (BTC, ETH... ; PAXG for gold). Best on 15m-1h.",
        indicators: &[
            "core.volume",
            "core.vaynex-spot-perp-cvd",
            "core.vaynex-flow-marks",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Derivatives,
        name: "Derivatives dashboard",
        description: "Open interest, liquidation heatmap, CVD and the options' expected move (perpetual futures). Turn on OI Zones for the option zones too.",
        indicators: &[
            "core.volume",
            "core.open-interest",
            "core.vaynex-liquidation-heatmap",
            "core.cumulative-volume-delta",
            "core.vaynex-expected-move",
        ],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::Derivatives,
        name: "Liquidations and flow",
        description: "Liquidation heatmap with the footprint's LIQ row and volume bubbles: where leverage gets flushed.",
        indicators: &[
            "core.vaynex-liquidation-heatmap",
            "core.vaynex-volume-bubbles",
        ],
        footprint: true,
        preset: None,
    },
    Builtin {
        category: Category::MultiChart,
        name: "Compact (multi-chart)",
        description: "Light for small panes in a multi-chart layout: candles, VWAP and volume only.",
        indicators: &["core.volume", "core.vwap"],
        footprint: false,
        preset: None,
    },
    Builtin {
        category: Category::MultiChart,
        name: "Compact flow (multi-chart)",
        description: "For a grid of markets: CVD and volume bubbles only, so each small pane still shows who is in control.",
        indicators: &["core.vaynex-volume-bubbles", "core.cumulative-volume-delta"],
        footprint: false,
        preset: None,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_names_real_indicators() {
        for template in BUILTINS {
            for id in template.indicators {
                assert!(
                    data::chart::kline::IndicatorId::parse(id).is_ok(),
                    "{}: {id}",
                    template.name
                );
            }
        }
        for template in BUILTINS.iter().filter_map(|t| t.preset) {
            assert!(data::layout::presets::parse_template(template, "t").is_ok());
        }
        for category in Category::ALL {
            assert!(
                BUILTINS.iter().any(|t| t.category == category),
                "{}",
                category.label()
            );
        }
    }
}

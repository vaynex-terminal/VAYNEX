//! GoldFlow TREND BIAS table (MT5 DrawBiasPanel / GoldFlowLines.pine section 9): for M1, M5, M15,
//! H1, H4 and D1 the EMA50's slope over 3 bars measured in 14-bar ranges, with 1-5 arrows by
//! strength, and a FLOW line (net of the six, how many agree).

use super::goldflow_ob::{Bar, merged_bars};
use exchange::Kline;

const TIMEFRAMES: [(u64, &str); 6] = [
    (60_000, "M1 "),
    (300_000, "M5 "),
    (900_000, "M15"),
    (3_600_000, "H1 "),
    (14_400_000, "H4 "),
    (86_400_000, "D1 "),
];

pub struct BiasRow {
    pub name: &'static str,
    /// d / a: EMA50 slope over 3 bars in 14-bar ranges; None when not enough bars.
    pub flow: Option<f64>,
}

impl BiasRow {
    pub fn dir(&self) -> i8 {
        match self.flow {
            Some(f) if f > 0.0 => 1,
            Some(f) if f < 0.0 => -1,
            _ => 0,
        }
    }

    pub fn text(&self) -> String {
        let Some(flow) = self.flow else {
            return format!("{}  — n/a", self.name);
        };
        let strength = flow.abs();
        let arrows = if strength >= 1.20 {
            5
        } else if strength >= 0.75 {
            4
        } else if strength >= 0.45 {
            3
        } else if strength >= 0.18 {
            2
        } else {
            1
        };
        let (tag, arrow) = match self.dir() {
            1 => ("▲ BUY ", "▲"),
            -1 => ("▼ SELL", "▼"),
            _ => ("— flat", "—"),
        };
        let arrows = if self.dir() == 0 {
            "—".to_owned()
        } else {
            arrow.repeat(arrows)
        };
        format!("{}  {tag}  {arrows:<5} {flow:+.2}", self.name)
    }

    pub fn color(&self) -> iced::Color {
        match self.dir() {
            1 => iced::Color::from_rgb8(70, 225, 130),
            -1 => iced::Color::from_rgb8(245, 90, 90),
            _ => iced::Color::from_rgb8(120, 124, 134),
        }
    }
}

/// Pine f_bias: [ema50 - ema50[3], rng14[1]] on the time frame's bars (newest still forming).
fn flow(bars: &[Bar]) -> Option<f64> {
    if bars.len() < 60 {
        return None;
    }
    let alpha = 2.0 / 51.0;
    let mut ema = Vec::with_capacity(bars.len());
    let mut value = bars[0].close;
    for bar in bars {
        value += alpha * (bar.close - value);
        ema.push(value);
    }
    let n = bars.len();
    let d = ema[n - 1] - ema[n - 4];
    let a = bars[n - 15..n - 1]
        .iter()
        .map(|b| b.high - b.low)
        .sum::<f64>()
        / 14.0;
    (a > 0.0).then_some(d / a)
}

pub fn rows(klines: &[Kline], htf_key: u64) -> Vec<BiasRow> {
    TIMEFRAMES
        .iter()
        .map(|(tf_ms, name)| {
            let stored = data::htf::bars(htf_key, *tf_ms);
            let bars = merged_bars(klines, *tf_ms, stored.as_deref().map(Vec::as_slice));
            BiasRow {
                name,
                flow: flow(&bars),
            }
        })
        .collect()
}

/// "FLOW DOWN  net -1.19  6/6 agree" and its colour.
pub fn flow_line(rows: &[BiasRow]) -> (String, iced::Color) {
    let net: f64 = rows.iter().filter_map(|r| r.flow).sum();
    let agree: i32 = rows.iter().map(|r| i32::from(r.dir())).sum();
    let (tag, color) = if net > 0.6 {
        ("UP   ", iced::Color::from_rgb8(70, 225, 130))
    } else if net < -0.6 {
        ("DOWN ", iced::Color::from_rgb8(245, 90, 90))
    } else {
        ("MIXED", iced::Color::from_rgb8(150, 155, 165))
    };
    (
        format!("FLOW {tag} net {net:+.2}  {}/6 agree", agree.abs()),
        color,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rising_market_reads_buy_with_more_arrows_when_steeper() {
        let bars: Vec<Bar> = (0..120)
            .map(|i| {
                let c = 100.0 + i as f64 * 0.5;
                Bar {
                    time: i,
                    open: c,
                    high: c + 0.5,
                    low: c - 0.5,
                    close: c,
                }
            })
            .collect();
        let f = flow(&bars).unwrap();
        assert!(f > 1.2, "{f}");
        let row = BiasRow {
            name: "M5 ",
            flow: Some(f),
        };
        assert!(row.text().contains("▲ BUY"));
        assert!(row.text().contains("▲▲▲▲▲"));
        assert_eq!(flow(&bars[..30]), None);
    }
}

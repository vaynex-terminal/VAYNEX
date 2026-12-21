//! VAYNEX Market Delta (Spot vs Futures): the net value bought by market orders on the chosen
//! spot and futures exchanges (`crate::market_flow`), as a strip along the bottom of the chart,
//! with absorption marks on the candles.

use super::{KlineWidget, PaintInputs, Scene, dashed, signed_money, text};
use crate::market_flow::{self, BarFlow, Group, ID, VENUES};
use data::chart::Basis;
use iced::widget::canvas;
use iced::{Color, Point, Size};

const DAY_MS: u64 = 86_400_000;

/// One side (spot or futures) of one bar, summed over its chosen exchanges.
#[derive(Clone, Copy, Default)]
struct Side {
    buy: f64,
    sell: f64,
    /// Exchanges with any data in the bar / with all of it.
    with_data: usize,
    complete: usize,
    chosen: usize,
}

impl Side {
    fn delta(self) -> f64 {
        self.buy - self.sell
    }
    fn whole(self) -> bool {
        self.chosen > 0 && self.complete == self.chosen
    }
    fn any(self) -> bool {
        self.with_data > 0
    }
}

struct Row {
    label: String,
    color: Color,
    values: Vec<Option<f64>>,
    whole: Vec<bool>,
}

impl KlineWidget<'_> {
    /// Height of the Market Delta strip (px), 0 when it is off.
    pub(in crate::widget::chart::kline) fn market_delta_height(
        &self,
        plot: iced::Rectangle,
    ) -> f32 {
        if self.has_indicator(ID) {
            plot.height * (self.input_f64(ID, "height_pct", 22.0).clamp(8.0, 50.0) as f32 / 100.0)
        } else {
            0.0
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(in crate::widget::chart::kline) fn paint_market_delta(
        &self,
        frame: &mut PaintInputs,
        scene: &Scene,
        palette: &iced::theme::palette::Extended,
    ) {
        if !self.has_indicator(ID) {
            return;
        }
        let _alpha = self.indicator_alpha(ID);
        let plot = *scene.primary_plot();
        let band_h = self.market_delta_height(plot);
        let (flow_h, cvd_h) = self.bottom_bands_own(plot);
        let top = plot.y + plot.height - flow_h - cvd_h - band_h;
        let muted = palette.background.strong.text;
        let note = |frame: &mut PaintInputs, msg: &str| {
            frame.with_clip(plot, |frame| {
                text(
                    frame,
                    plot.x + 8.0,
                    top + 9.0,
                    msg.to_owned(),
                    muted,
                    10.5,
                    false,
                );
            });
        };
        let Basis::Time(timeframe) = self.basis else {
            return note(frame, "Market delta: time charts only");
        };
        if timeframe.to_milliseconds() < 60_000 {
            return note(frame, "Market delta: 1-minute charts and up");
        }
        let Some(series) = self.series.first() else {
            return;
        };
        let symbol = series.ticker_info.ticker.to_string();
        let Some(asset) = market_flow::asset_of(&symbol) else {
            return note(frame, "Market delta: no coin markets for this symbol");
        };
        let show = self.input_str(ID, "show", "Spot and Futures");
        let cvd = self.input_str(ID, "style_mode", "Delta bars") == "CVD";
        let daily = self.input_str(ID, "anchor", "Visible range") == "Day";
        let spot_c = self.input_color(ID, "spot_color", Color::from_rgb8(247, 147, 26));
        let perp_c = self.input_color(ID, "perp_color", Color::from_rgb8(70, 140, 255));
        let buy_c = self.input_color(ID, "buy_color", Color::from_rgb8(38, 166, 154));
        let sell_c = self.input_color(ID, "sell_color", Color::from_rgb8(239, 83, 80));
        let absorption = self.input_bool(ID, "show_absorption", true);
        let abs_len = self.input_f64(ID, "abs_len", 20.0).clamp(5.0, 200.0) as usize;
        let abs_mult = self.input_f64(ID, "abs_mult", 2.5).clamp(1.2, 10.0);
        let abs_move = self.input_f64(ID, "abs_move", 0.5).clamp(0.1, 2.0);
        let show_share = self.input_bool(ID, "show_share", true);
        // Settings > Data > Show sizes as: coins (oz for gold), lots, or $
        let (in_coin, coin_div, unit) = match data::util::size_display() {
            data::util::SizeDisplay::Usd => (false, 1.0, String::new()),
            data::util::SizeDisplay::Lots => {
                let lot = data::util::lot_units(&symbol);
                let lot = if lot.is_finite() && lot > 0.0 {
                    lot
                } else {
                    1.0
                };
                (true, lot, " lots".to_owned())
            }
            data::util::SizeDisplay::Units => (
                true,
                1.0,
                if asset == "GOLD" {
                    " oz".to_owned()
                } else {
                    format!(" {asset}")
                },
            ),
        };
        let amount = |v: f64| {
            if in_coin {
                let sign = if v < 0.0 { "-" } else { "+" };
                format!("{sign}{}{unit}", data::util::fmt_size_value(v.abs()))
            } else {
                signed_money(v)
            }
        };

        // the bars on screen plus the ones the averages look back on
        let klines: Vec<exchange::Kline> = self
            .bars_with_footprint()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        let spacing = scene.logical_bar_spacing().max(0.5);
        let xs: Vec<Option<f32>> = klines
            .iter()
            .map(|k| {
                Self::x_of_time(scene, k.time.as_u64())
                    .filter(|x| *x >= plot.x - spacing && *x <= plot.x + plot.width + spacing)
            })
            .collect();
        let Some(first_vis) = xs.iter().position(Option::is_some) else {
            return;
        };
        let last_vis = xs.iter().rposition(Option::is_some).unwrap_or(first_vis);
        let start = first_vis.saturating_sub(abs_len);
        let tf_ms = timeframe.to_milliseconds();
        let ranges: Vec<(u64, u64)> = (start..=last_vis)
            .map(|i| {
                let open = klines[i].time.as_u64();
                let close = klines
                    .get(i + 1)
                    .map_or(open + tf_ms, |next| next.time.as_u64());
                (open, close)
            })
            .collect();
        let interval = timeframe.to_string();

        // per chosen exchange: its bars
        let chosen: Vec<usize> = VENUES
            .iter()
            .enumerate()
            .filter(|(_, v)| self.input_bool(ID, v.input, v.on))
            .map(|(i, _)| i)
            .collect();
        let flows: Vec<(usize, Vec<Option<BarFlow>>)> = chosen
            .iter()
            .map(|&v| (v, market_flow::bars(&asset, v, Some(&interval), &ranges)))
            .collect();
        let side_of = |group: Group, bar: usize| {
            let mut side = Side::default();
            for (v, bars) in &flows {
                if VENUES[*v].group != group {
                    continue;
                }
                side.chosen += 1;
                if let Some(f) = bars[bar] {
                    if in_coin {
                        side.buy += f.buy_coin / coin_div;
                        side.sell += f.sell_coin / coin_div;
                    } else {
                        side.buy += f.buy;
                        side.sell += f.sell;
                    }
                    side.with_data += 1;
                    side.complete += usize::from(f.complete);
                }
            }
            side
        };
        let spot: Vec<Side> = (0..ranges.len()).map(|b| side_of(Group::Spot, b)).collect();
        let perp: Vec<Side> = (0..ranges.len())
            .map(|b| side_of(Group::Futures, b))
            .collect();

        let names = |group: Group| {
            let n: Vec<&str> = chosen
                .iter()
                .filter(|v| VENUES[**v].group == group)
                .map(|v| VENUES[*v].name)
                .collect();
            match n.len() {
                0 => "none chosen".to_owned(),
                // many exchanges: the count, their names are in the settings
                1..=4 => n.join(" · "),
                k => format!("{k} exchanges"),
            }
        };
        // exchanges that give nothing yet, with why
        let waiting = |group: Group| {
            chosen
                .iter()
                .filter(|v| VENUES[**v].group == group)
                .filter(|v| {
                    flows
                        .iter()
                        .all(|(fv, bars)| fv != *v || bars.iter().all(Option::is_none))
                })
                .map(|v| {
                    let status = market_flow::status(&asset, *v);
                    if status.is_empty() {
                        format!("{} …", VENUES[*v].name)
                    } else {
                        format!("{} {status}", VENUES[*v].name)
                    }
                })
                .collect::<Vec<_>>()
        };

        let row_of = |label: &str, color: Color, f: &dyn Fn(usize) -> (Option<f64>, bool)| {
            let mut values = Vec::with_capacity(ranges.len());
            let mut whole = Vec::with_capacity(ranges.len());
            for b in 0..ranges.len() {
                let (v, w) = f(b);
                values.push(v);
                whole.push(w);
            }
            Row {
                label: label.to_owned(),
                color,
                values,
                whole,
            }
        };
        let spot_row = || {
            row_of(&format!("Spot Δ ({})", names(Group::Spot)), spot_c, &|b| {
                (spot[b].any().then(|| spot[b].delta()), spot[b].whole())
            })
        };
        let perp_row = || {
            row_of(
                &format!("Futures Δ ({})", names(Group::Futures)),
                perp_c,
                &|b| (perp[b].any().then(|| perp[b].delta()), perp[b].whole()),
            )
        };
        let rows: Vec<Row> = match show.as_str() {
            "Spot" => vec![spot_row()],
            "Futures" => vec![perp_row()],
            "Spot minus Futures" => vec![row_of("Spot − Futures Δ", spot_c, &|b| {
                (
                    (spot[b].any() && perp[b].any()).then(|| spot[b].delta() - perp[b].delta()),
                    spot[b].whole() && perp[b].whole(),
                )
            })],
            _ => vec![spot_row(), perp_row()],
        };

        let vis = |b: usize| xs[start + b];
        let row_h = band_h / rows.len() as f32;
        frame.with_clip(plot, |frame| {
            frame.fill_rectangle(
                Point::new(plot.x, top),
                Size::new(plot.width, band_h),
                palette.background.base.color.scale_alpha(0.78),
            );
            for (r, row) in rows.iter().enumerate() {
                let r_top = top + r as f32 * row_h;
                let r_bottom = r_top + row_h;
                frame.stroke(
                    &canvas::Path::line(
                        Point::new(plot.x, r_top),
                        Point::new(plot.x + plot.width, r_top),
                    ),
                    canvas::Stroke::default()
                        .with_color(palette.background.strong.color.scale_alpha(0.5))
                        .with_width(1.0),
                );
                let inner_top = r_top + 16.0;
                let inner_h = (r_bottom - inner_top - 3.0).max(4.0);
                // the values drawn: per bar, or summed from the first bar on screen / each day
                let mut shown: Vec<(usize, f64)> = Vec::new();
                let mut cum = 0.0;
                let mut day = None;
                for b in 0..ranges.len() {
                    if vis(b).is_none() {
                        continue;
                    }
                    let Some(v) = row.values[b] else { continue };
                    if cvd {
                        let d = ranges[b].0 / DAY_MS;
                        if daily && day != Some(d) {
                            day = Some(d);
                            cum = 0.0;
                        }
                        cum += v;
                        shown.push((b, cum));
                    } else {
                        shown.push((b, v));
                    }
                }
                let last = shown.last().map(|(_, v)| *v);
                let whole_now = row.whole.last().copied().unwrap_or(false);
                let mut label = match last {
                    Some(v) => format!("{} {}", row.label, amount(v)),
                    None => format!("{} loading…", row.label),
                };
                let group = if r == 1 || show == "Futures" {
                    Group::Futures
                } else {
                    Group::Spot
                };
                if show != "Spot minus Futures" {
                    let side = if group == Group::Spot { &spot } else { &perp };
                    if let Some(s) = side.last() {
                        let live = chosen
                            .iter()
                            .filter(|v| VENUES[**v].group == group)
                            .filter(|v| market_flow::status(&asset, **v) == "live")
                            .count();
                        label.push_str(&format!("  {live}/{} live", s.chosen));
                    }
                    let mut waiting = waiting(group);
                    if waiting.len() > 3 {
                        let more = waiting.len() - 3;
                        waiting.truncate(3);
                        waiting.push(format!("+{more} more"));
                    }
                    if !waiting.is_empty() {
                        label.push_str(&format!("  ({})", waiting.join(", ")));
                    }
                } else if !whole_now {
                    label.push_str("  (not every exchange yet)");
                }
                text(
                    frame,
                    plot.x + 8.0,
                    r_top + 9.0,
                    label,
                    row.color,
                    10.5,
                    false,
                );
                if shown.is_empty() {
                    continue;
                }
                if cvd {
                    let lo = shown.iter().map(|p| p.1).fold(f64::MAX, f64::min).min(0.0);
                    let hi = shown.iter().map(|p| p.1).fold(f64::MIN, f64::max).max(0.0);
                    let span = (hi - lo).max(1e-9);
                    let y_of = |v: f64| inner_top + inner_h - ((v - lo) / span) as f32 * inner_h;
                    let mut path = canvas::path::Builder::new();
                    for (k, (b, v)) in shown.iter().enumerate() {
                        let p = Point::new(vis(*b).unwrap_or_default(), y_of(*v));
                        if k == 0 {
                            path.move_to(p);
                        } else {
                            path.line_to(p);
                        }
                    }
                    frame.stroke(
                        &path.build(),
                        canvas::Stroke::default()
                            .with_color(row.color)
                            .with_width(1.6),
                    );
                    let zero = y_of(0.0);
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(plot.x, zero),
                            Point::new(plot.x + plot.width, zero),
                        ),
                        dashed(&[2.0, 4.0])
                            .with_color(row.color.scale_alpha(0.35))
                            .with_width(1.0),
                    );
                } else {
                    // scaled to the 95th percentile so one huge bar does not flatten the rest
                    // (taller ones are cut at the edge)
                    let mut sizes: Vec<f64> = shown.iter().map(|p| p.1.abs()).collect();
                    sizes.sort_by(f64::total_cmp);
                    let max = sizes
                        .get(((sizes.len() as f64 * 0.95) as usize).min(sizes.len() - 1))
                        .copied()
                        .unwrap_or(0.0)
                        .max(1e-9);
                    let zero = inner_top + inner_h / 2.0;
                    let half = inner_h / 2.0;
                    let w = (spacing * 0.7).max(1.0);
                    for (b, v) in &shown {
                        let x = vis(*b).unwrap_or_default();
                        let h = ((v.abs() / max).min(1.0)) as f32 * half;
                        let c = if *v >= 0.0 { buy_c } else { sell_c };
                        // a bar not every chosen exchange has from its start: faint
                        let c = if row.whole[*b] {
                            c
                        } else {
                            c.scale_alpha(0.35)
                        };
                        let y = if *v >= 0.0 { zero - h } else { zero };
                        frame.fill_rectangle(
                            Point::new(x - w / 2.0, y),
                            Size::new(w, h.max(0.5)),
                            c,
                        );
                    }
                    frame.stroke(
                        &canvas::Path::line(
                            Point::new(plot.x, zero),
                            Point::new(plot.x + plot.width, zero),
                        ),
                        dashed(&[2.0, 4.0])
                            .with_color(muted.scale_alpha(0.35))
                            .with_width(1.0),
                    );
                }
            }
            if show_share {
                let (mut s, mut p) = (0.0, 0.0);
                for b in 0..ranges.len() {
                    if vis(b).is_some() && spot[b].any() && perp[b].any() {
                        s += spot[b].buy + spot[b].sell;
                        p += perp[b].buy + perp[b].sell;
                    }
                }
                if s + p > 0.0 {
                    text(
                        frame,
                        plot.x + plot.width - 8.0,
                        top + 9.0,
                        format!("Spot {:.0}% of volume on screen", 100.0 * s / (s + p)),
                        muted,
                        10.5,
                        true,
                    );
                }
            }
        });

        if !absorption {
            return;
        }
        // absorption: delta far above its average while the candle hardly moves or moves
        // against it; counted on each side and on each exchange of that side
        let anchor = scene
            .primary
            .series_percent_anchors
            .first()
            .copied()
            .flatten();
        let y_of = |price: f64| scene.map_primary_plot_with_anchor_f32(price as f32, anchor);
        let body = |b: usize| {
            let k = &klines[start + b];
            k.close.to_f64() - k.open.to_f64()
        };
        let avg = |b: usize, f: &dyn Fn(usize) -> Option<f64>| {
            let from = b.saturating_sub(abs_len);
            let vals: Vec<f64> = (from..b).filter_map(f).map(f64::abs).collect();
            (vals.len() * 2 >= abs_len).then(|| vals.iter().sum::<f64>() / vals.len() as f64)
        };
        let groups: Vec<(Group, Color)> = match show.as_str() {
            "Spot" => vec![(Group::Spot, spot_c)],
            "Futures" => vec![(Group::Futures, perp_c)],
            _ => vec![(Group::Spot, spot_c), (Group::Futures, perp_c)],
        };
        frame.with_clip(plot, |frame| {
            for b in 0..ranges.len() {
                let Some(x) = vis(b) else { continue };
                let Some(avg_body) = avg(b, &|i| Some(body(i))) else {
                    continue;
                };
                let move_ = body(b);
                let k = &klines[start + b];
                let mut tags: Vec<(String, Color, bool)> = Vec::new();
                for (group, color) in &groups {
                    // the exchanges of this side with the whole bar (Binance's history alone
                    // on bars from before VAYNEX listened), measured against their own past
                    let set: Vec<&Vec<Option<BarFlow>>> = flows
                        .iter()
                        .filter(|(v, bars)| {
                            VENUES[*v].group == *group && bars[b].is_some_and(|f| f.complete)
                        })
                        .map(|(_, bars)| bars)
                        .collect();
                    if set.is_empty() {
                        continue;
                    }
                    let set_delta = |i: usize| {
                        set.iter().try_fold(0.0, |sum, bars| {
                            bars[i].filter(|f| f.complete).map(|f| sum + f.buy - f.sell)
                        })
                    };
                    let Some(d) = set_delta(b) else { continue };
                    let Some(avg_d) = avg(b, &set_delta) else {
                        continue;
                    };
                    let against = move_ != 0.0 && move_.signum() != d.signum();
                    if d.abs() < abs_mult * avg_d
                        || !(move_.abs() <= abs_move * avg_body || against)
                    {
                        continue;
                    }
                    // the same on each exchange of this side
                    let mut on = 0;
                    for (v, bars) in &flows {
                        if VENUES[*v].group != *group {
                            continue;
                        }
                        let vd = |i: usize| bars[i].filter(|f| f.complete).map(|f| f.buy - f.sell);
                        if let (Some(own), Some(own_avg)) = (vd(b), avg(b, &vd))
                            && own.signum() == d.signum()
                            && own.abs() >= abs_mult * own_avg
                        {
                            on += 1;
                        }
                    }
                    let name = if *group == Group::Spot { "S" } else { "F" };
                    tags.push((format!("{name} {on}/{}", set.len()), *color, d > 0.0));
                }
                // buying soaked up: above the high; selling soaked up: below the low
                let (mut above, mut below) = (0.0_f32, 0.0_f32);
                for (tag, color, bought) in tags {
                    let size = 6.0;
                    let (y, dir) = if bought {
                        above += 1.0;
                        (y_of(k.high.to_f64()) - 6.0 - (above - 1.0) * 14.0, -1.0)
                    } else {
                        below += 1.0;
                        (y_of(k.low.to_f64()) + 6.0 + (below - 1.0) * 14.0, 1.0)
                    };
                    let mut tri = canvas::path::Builder::new();
                    tri.move_to(Point::new(x - size / 2.0, y));
                    tri.line_to(Point::new(x + size / 2.0, y));
                    tri.line_to(Point::new(x, y - dir * size));
                    tri.close();
                    frame.fill(&tri.build(), color);
                    if spacing >= 10.0 {
                        text(frame, x + 5.0, y + dir * -3.0, tag, color, 9.5, false);
                    }
                }
            }
        });
    }
}

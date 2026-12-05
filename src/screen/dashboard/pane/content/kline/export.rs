use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use data::chart::kline::indicators::{OutputValueType, display_name};
use data::chart::kline::viewport::XAxis;

use super::KlineChart;

pub(super) struct Snapshot {
    file_name: String,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Snapshot {
    pub(super) fn visible(chart: &KlineChart) -> Option<Self> {
        let series = chart.data.base_series()?;
        let axis = XAxis::for_series(chart.basis, chart.data.series())?;
        let bounds = axis.data_bounds(chart.data.series())?;
        let width = chart.viewport.plot_width?;
        let world = chart.viewport.horizontal_world;
        let (left, right, right_edge) = axis.visible_window(
            bounds,
            chart.indicators.instances.max_positive_output_offset(),
            world,
            width,
        );
        let left_edge = right_edge - width / world.spacing();
        let window = series.bar_unit_window(axis, left, right);
        let composition = &chart.indicators.composition;
        let channels: Vec<_> = chart
            .selected_indicators()
            .into_iter()
            .filter(|&id| composition.indicator_shown(id))
            .filter_map(|id| {
                chart
                    .indicators
                    .indicator(id)
                    .map(|indicator| (id, &indicator.kind))
            })
            .flat_map(|(id, kind)| {
                kind.output_channels()
                    .iter()
                    .filter(|channel| channel.value_type == OutputValueType::Number)
                    .map(move |channel| (id, kind, channel))
            })
            .collect();
        let mut header: Vec<String> = [
            "Time UTC",
            "Unix ms",
            "Symbol",
            "Exchange",
            "Chart interval",
            "Open",
            "High",
            "Low",
            "Close",
            "Volume",
            "Buy volume",
            "Sell volume",
            "Delta",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        header.extend(
            channels
                .iter()
                .enumerate()
                .map(|(index, (_, kind, channel))| {
                    format!("{} · {} ({})", display_name(kind), channel.label, index + 1)
                }),
        );
        let ticker = chart.data.base_ticker();
        let symbol_name = ticker.ticker.to_full_symbol_and_type().0;
        let symbol = text_field(&symbol_name);
        let exchange = text_field(&ticker.exchange().to_string());
        let basis = text_field(&chart.basis.to_string());
        let host = chart.data.indicator_host();
        let rows: Vec<_> = window
            .values()
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, unit)| unit as f32 >= left_edge - 0.5 && unit as f32 <= right_edge + 0.5)
            .filter_map(|(relative, unit)| {
                let index = window.start_index() + relative;
                let bar = series.point_at(index)?.kline;
                let ms = bar.time.as_u64();
                let date = chrono::DateTime::from_timestamp_millis(ms as i64)?;
                let buy = bar.volume.buy_qty().map(|qty| qty.to_f64());
                let sell = bar.volume.sell_qty().map(|qty| qty.to_f64());
                let mut row = vec![
                    date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    ms.to_string(),
                    symbol.clone(),
                    exchange.clone(),
                    basis.clone(),
                    bar.open.to_f64().to_string(),
                    bar.high.to_f64().to_string(),
                    bar.low.to_f64().to_string(),
                    bar.close.to_f64().to_string(),
                    bar.volume.total().to_f64().to_string(),
                    number(buy),
                    number(sell),
                    number(buy.zip(sell).map(|(b, s)| b - s)),
                ];
                row.extend(channels.iter().map(|(id, _, channel)| {
                    let source = if channel.offset_bars == 0 {
                        Some(index)
                    } else {
                        let source_unit = axis.source_unit(unit, i64::from(channel.offset_bars));
                        let source = series.bar_unit_window(axis, source_unit, source_unit);
                        source
                            .values()
                            .iter()
                            .position(|&value| value == source_unit)
                            .map(|relative| source.start_index() + relative)
                    };
                    number(
                        source
                            .and_then(|index| series.indicator_source_index_for_visual(index))
                            .and_then(|index| host.output_value_for(*id, &channel.id, index))
                            .and_then(|value| value.as_number()),
                    )
                }));
                Some(row)
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        let file_stem = symbol_name.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        Some(Self {
            file_name: format!("VAYNEX-{file_stem}.csv"),
            header,
            rows,
        })
    }

    pub(super) async fn save(self) -> Option<String> {
        let destination = rfd::AsyncFileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name(&self.file_name)
            .save_file()
            .await?;
        let mut path = destination.path().to_path_buf();
        if path.extension().is_none() {
            path.set_extension("csv");
        }
        let count = self.rows.len();
        Some(
            match tokio::task::spawn_blocking(move || self.write(&path)).await {
                Ok(Ok(())) => format!("Saved {count} visible bars to CSV"),
                Ok(Err(error)) => format!("CSV export failed ({error})"),
                Err(error) => format!("CSV export interrupted ({error})"),
            },
        )
    }

    fn write(self, path: &Path) -> io::Result<()> {
        let mut writer = BufWriter::new(File::create(path)?);
        writer.write_all(b"\xef\xbb\xbf")?;
        write_record(
            &mut writer,
            self.header.iter().map(|value| text_field(value)),
        )?;
        for row in self.rows {
            write_record(&mut writer, row)?;
        }
        writer.flush()
    }
}

fn number(value: Option<f64>) -> String {
    value
        .filter(|v| v.is_finite())
        .map_or_else(String::new, |v| v.to_string())
}

fn text_field(value: &str) -> String {
    if value
        .trim_start_matches(' ')
        .starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
    {
        format!("'{value}")
    } else {
        value.to_owned()
    }
}

fn write_record(
    writer: &mut impl Write,
    fields: impl IntoIterator<Item = String>,
) -> io::Result<()> {
    for (index, field) in fields.into_iter().enumerate() {
        if index != 0 {
            writer.write_all(b",")?;
        }
        if field.contains([',', '"', '\n', '\r']) {
            write!(writer, "\"{}\"", field.replace('"', "\"\""))?;
        } else {
            writer.write_all(field.as_bytes())?;
        }
    }
    writer.write_all(b"\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_preserves_quotes_and_signed_numbers_and_escapes_text_formulas() {
        let mut output = Vec::new();
        write_record(
            &mut output,
            [text_field("=x,\"y\""), number(Some(-1.0)), number(None)],
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "\"'=x,\"\"y\"\"\",-1,\r\n"
        );
    }
}

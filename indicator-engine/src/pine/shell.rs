//! Generate the native declaration "shell" for a Pine program.
//!
//! The shell declares the same inputs, plots, styles and fills in the engine's
//! own language, so the host's settings panel, legend and data window work
//! unchanged. Its calculations are never run: the Pine interpreter produces
//! the frame outputs for the shell's plot ids.

use super::ir::*;
use super::runtime::input_id;
use super::value::{V, transparency_of};
use std::fmt::Write as _;

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' | '\r' | '\t' => out.push(' '),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

/// Nearest theme role for a Pine colour (the legend swatch and settings slot;
/// the chart itself draws the exact colour).
pub fn role_of(color: u32) -> &'static str {
    let r = f64::from((color >> 16) & 0xff) / 255.0;
    let g = f64::from((color >> 8) & 0xff) / 255.0;
    let b = f64::from(color & 0xff) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if max <= 0.0 || delta / max < 0.2 {
        return "neutral";
    }
    let hue = if max == r {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    match hue {
        h if !(15.0..340.0).contains(&h) => "danger",
        h if h < 70.0 => "warning",
        h if h < 175.0 => "success",
        h if h < 255.0 => "primary",
        _ => "secondary",
    }
}

/// `#RRGGBBAA` from ARGB.
fn hex(color: u32) -> String {
    format!("#{:06X}{:02X}", color & 0x00ff_ffff, color >> 24)
}

fn color_literal(color: u32) -> String {
    format!(
        "color.rgb({}, {}, {}, {})",
        (color >> 16) & 0xff,
        (color >> 8) & 0xff,
        color & 0xff,
        (color >> 24) & 0xff
    )
}

pub fn generate(program: &Program, id: &str) -> String {
    generate_with(program, id, None)
}

/// `generate` with the description a bundled Pine source gives in its header.
pub fn generate_with(program: &Program, id: &str, description: Option<&str>) -> String {
    let mut out = String::new();
    let title = &program.title;
    let _ = writeln!(out, "language(1)");
    let _ = writeln!(
        out,
        "indicator({}, id = {}, sourceable = true, description = {})",
        quote(title),
        quote(id),
        quote(description.unwrap_or("Imported TradingView Pine Script indicator."))
    );
    let layer = program.short_title.as_deref().unwrap_or(title);
    if program.overlay {
        let _ = writeln!(
            out,
            "display(view = \"primary_overlay\", layer_name = {})",
            quote(layer)
        );
    } else {
        let _ = writeln!(
            out,
            "display(attachment = \"panel\", layer_name = {})",
            quote(layer)
        );
        let precision = match program.precision {
            Some(decimals) => format!("fixed_step:{}", number(10f64.powi(-i32::from(decimals)))),
            None => "base_ticker_min_tick".to_owned(),
        };
        let labels = if program.volume_format {
            ", axis_labels = \"abbreviated\""
        } else {
            ""
        };
        let _ = writeln!(out, "format(precision = {}{labels})", quote(&precision));
    }

    for (index, input) in program.inputs.iter().enumerate() {
        let name = input_id(index);
        let label = if input.title.is_empty() {
            format!("Input {}", index + 1)
        } else {
            input.title.clone()
        };
        let mut extra = String::new();
        if let Some(group) = &input.group {
            let _ = write!(extra, ", group = {}", quote(group));
        }
        if let Some(tooltip) = &input.tooltip {
            let _ = write!(extra, ", tooltip = {}", quote(tooltip));
        }
        if let Some(inline) = &input.inline {
            let _ = write!(extra, ", inline = {}", quote(inline));
        }
        let bounds = |extra: &mut String| {
            if let Some(min) = input.min {
                let _ = write!(extra, ", min = {}", number(min));
            }
            if let Some(max) = input.max {
                let _ = write!(extra, ", max = {}", number(max));
            }
            if let Some(step) = input.step.filter(|step| *step > 0.0) {
                let _ = write!(extra, ", step = {}", number(step));
            }
        };
        let options = |values: &[V]| -> String {
            values
                .iter()
                .map(|value| match value {
                    V::Str(text) => quote(text),
                    V::Int(v) => quote(&v.to_string()),
                    V::Float(v) => quote(&super::value::format_number(*v)),
                    other => quote(other.type_name()),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let line = match input.kind {
            InputKind::Int | InputKind::Float if !input.options.is_empty() => {
                let default = match &input.default {
                    V::Int(v) => v.to_string(),
                    V::Float(v) => super::value::format_number(*v),
                    _ => String::new(),
                };
                format!(
                    "{name} = input.string({}, {}, options = [{}]{extra})",
                    quote(&default),
                    quote(&label),
                    options(&input.options)
                )
            }
            InputKind::Int => {
                bounds(&mut extra);
                let default = match input.default {
                    V::Int(v) => v,
                    _ => 0,
                };
                format!("{name} = input.int({default}, {}{extra})", quote(&label))
            }
            InputKind::Float => {
                bounds(&mut extra);
                format!(
                    "{name} = input.float({}, {}{extra})",
                    number(input.default.f()),
                    quote(&label)
                )
            }
            InputKind::Bool => {
                format!(
                    "{name} = input.bool({}, {}{extra})",
                    input.default.truthy(),
                    quote(&label)
                )
            }
            InputKind::Str => {
                let default = input.default.as_str().unwrap_or("").to_owned();
                let opts = if input.options.is_empty() {
                    String::new()
                } else {
                    format!(", options = [{}]", options(&input.options))
                };
                format!(
                    "{name} = input.string({}, {}{opts}{extra})",
                    quote(&default),
                    quote(&label)
                )
            }
            InputKind::Color => {
                let color = input.default.color().unwrap_or(0xffff_ffff);
                format!(
                    "{name} = input.color({}, {}{extra})",
                    color_literal(color),
                    quote(&label)
                )
            }
            InputKind::Source => {
                let field = match input.source_field.unwrap_or(Field::Close) {
                    Field::Open => "chart.open",
                    Field::High => "chart.high",
                    Field::Low => "chart.low",
                    Field::Hl2 => "chart.hl2",
                    Field::Hlc3 => "chart.hlc3",
                    Field::Ohlc4 => "chart.ohlc4",
                    Field::Hlcc4 => "chart.hlcc4",
                    Field::Volume => "chart.volume",
                    _ => "chart.close",
                };
                let mut extra = String::new();
                if let Some(group) = &input.group {
                    let _ = write!(extra, ", group = {}", quote(group));
                }
                // price-pane overlays draw on the main chart, where sources bind to chart data only
                if program.overlay {
                    extra.push_str(", allow_indicator = false");
                }
                format!("{name} = input.source({field}, {}{extra})", quote(&label))
            }
        };
        let _ = writeln!(out, "{line}");
    }

    let mut has_layer = false;
    for (index, plot) in program.plots.iter().enumerate() {
        let slot = format!("c{index}");
        let style = match plot.kind {
            PlotKind::Line | PlotKind::Circles | PlotKind::Cross => "line",
            PlotKind::Step => "step",
            PlotKind::Histogram | PlotKind::Columns => "histogram",
            PlotKind::Area => "area",
        };
        let mark = match plot.kind {
            PlotKind::Circles => ", mark = \"point\"",
            PlotKind::Cross => ", mark = \"cross\"",
            _ => "",
        };
        let precision = match plot.precision.or(program.precision) {
            Some(decimals) => format!("decimals:{decimals}"),
            None => "instrument".to_owned(),
        };
        let visibility = if plot.hidden {
            ", display = \"none\", layer = false"
        } else {
            ""
        };
        if !plot.hidden {
            has_layer = true;
        }
        let offset = if plot.offset != 0 {
            format!(", offset = {}", plot.offset)
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "plot(0.0, id = {}, title = {}, style = {}, width = {}, precision = {}, color_slot = {}{mark}{offset}{visibility})",
            quote(&plot.id),
            quote(&plot.title),
            quote(style),
            number(f64::from(plot.width.clamp(0.5, 64.0))),
            quote(&precision),
            quote(&slot)
        );
    }
    if !has_layer {
        // drawing-only scripts (shapes, backgrounds) still need one numeric layer
        let _ = writeln!(
            out,
            "plot(0.0, id = \"anchor\", title = \"Anchor\", display = \"none\", color_slot = \"anchor\")"
        );
        let _ = writeln!(out, "style(\"anchor\", title = \"Anchor\")");
    }
    for (index, plot) in program.plots.iter().enumerate() {
        let role = plot.color.map_or("primary", role_of);
        let line = plot.dash;
        let exact = plot
            .color
            .map_or(String::new(), |c| format!(", color = {}", quote(&hex(c))));
        let _ = writeln!(
            out,
            "style(\"c{index}\", title = {}, role = {}, line = {}{exact})",
            quote(&plot.title),
            quote(role),
            quote(line)
        );
    }
    for (index, fill) in program.fills.iter().enumerate() {
        let Some(color) = fill.color else { continue };
        let opacity = ((100.0 - transparency_of(color)) / 100.0).clamp(0.02, 1.0);
        let _ = writeln!(
            out,
            "style(\"f{index}\", title = {}, role = {}, color = {})",
            quote(&fill.title),
            quote(role_of(color)),
            quote(&hex(color | 0xff00_0000))
        );
        let _ = writeln!(
            out,
            "fill(upper = {}, lower = {}, geometry = \"series_band\", color_slot = \"f{index}\", opacity = {})",
            quote(&fill.upper),
            quote(&fill.lower),
            number(opacity)
        );
    }
    out
}

//! Pine runtime values.

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum V {
    #[default]
    Na,
    Int(i64),
    Float(f64),
    Bool(bool),
    /// ARGB.
    Color(u32),
    Str(Arc<str>),
    Tuple(Arc<[V]>),
    /// Handle returned by `plot()` / `hline()` (an output id), usable by `fill()`.
    PlotRef(u32),
    /// A reference to a heap object: array, matrix, map, UDT object, drawing.
    Ref(u32),
}

impl V {
    pub fn float(value: f64) -> V {
        if value.is_finite() {
            V::Float(value)
        } else {
            V::Na
        }
    }

    pub fn is_na(&self) -> bool {
        match self {
            V::Na => true,
            V::Float(value) => !value.is_finite(),
            _ => false,
        }
    }

    /// Numeric view; `na` and non-numbers are NaN.
    pub fn f(&self) -> f64 {
        match self {
            V::Int(value) => *value as f64,
            V::Float(value) => *value,
            V::Bool(value) => f64::from(u8::from(*value)),
            _ => f64::NAN,
        }
    }

    /// Condition view: only `true` (or a non-zero, non-na number) is true.
    pub fn truthy(&self) -> bool {
        match self {
            V::Bool(value) => *value,
            V::Int(value) => *value != 0,
            V::Float(value) => value.is_finite() && *value != 0.0,
            _ => false,
        }
    }

    pub fn str(text: &str) -> V {
        V::Str(Arc::from(text))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            V::Str(text) => Some(text),
            _ => None,
        }
    }

    pub fn color(&self) -> Option<u32> {
        match self {
            V::Color(color) => Some(*color),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            V::Na => "na",
            V::Int(_) => "int",
            V::Float(_) => "float",
            V::Bool(_) => "bool",
            V::Color(_) => "color",
            V::Str(_) => "string",
            V::Tuple(_) => "tuple",
            V::PlotRef(_) => "plot",
            V::Ref(_) => "object",
        }
    }
}

/// A Pine colour with 0..100 transparency applied (0 = opaque).
pub fn with_transparency(color: u32, transparency: f64) -> u32 {
    let transparency = transparency.clamp(0.0, 100.0);
    let alpha = ((100.0 - transparency) / 100.0 * 255.0).round() as u32;
    (alpha << 24) | (color & 0x00ff_ffff)
}

pub fn transparency_of(color: u32) -> f64 {
    let alpha = f64::from((color >> 24) & 0xff);
    ((255.0 - alpha) / 255.0 * 100.0 * 100.0).round() / 100.0
}

/// Pine's built-in colour constants (v5/v6 palette).
pub fn named_color(name: &str) -> Option<u32> {
    let rgb = match name {
        "aqua" => 0x00BCD4,
        "black" => 0x363A45,
        "blue" => 0x2196F3,
        "fuchsia" => 0xE040FB,
        "gray" => 0x787B86,
        "green" => 0x4CAF50,
        "lime" => 0x00E676,
        "maroon" => 0x880E4F,
        "navy" => 0x311B92,
        "olive" => 0x808000,
        "orange" => 0xFF9800,
        "purple" => 0x9C27B0,
        "red" => 0xFF5252,
        "silver" => 0xB2B5BE,
        "teal" => 0x00897B,
        "white" => 0xFFFFFF,
        "yellow" => 0xFFEB3B,
        _ => return None,
    };
    Some(0xff00_0000 | rgb)
}

/// Format a number the way `str.tostring` does without a format string.
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return "NaN".to_owned();
    }
    if value == value.trunc() && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let text = format!("{value:.10}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    text.to_owned()
}

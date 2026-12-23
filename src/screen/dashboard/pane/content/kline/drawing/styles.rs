//! Drawing styles saved under a name ("Support", "Resistance"), for every chart. Kept in the
//! data folder.

use data::chart::kline::drawing::{DrawingStyle, DrawingTool};
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, MutexGuard};

const FILE: &str = "drawing-styles.json";
pub(super) const NAME_LENGTH: usize = 24;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct SavedStyle {
    pub name: String,
    /// The tool it was saved from: that tool takes all of it, another one the line's look.
    pub tool: DrawingTool,
    pub style: DrawingStyle,
}

impl SavedStyle {
    pub fn apply(&self, tool: DrawingTool, style: &mut DrawingStyle) {
        if tool == self.tool {
            *style = DrawingStyle {
                shown_on: style.shown_on,
                ..self.style
            };
            return;
        }
        style.stroke_color = self.style.stroke_color;
        style.stroke_width = self.style.stroke_width;
        style.line_style = self.style.line_style;
        style.opacity = self.style.opacity;
        if let Some(fill) = &mut style.fill_color {
            fill.accent = self.style.stroke_color.accent;
            fill.shade = self.style.stroke_color.shade;
        }
    }
}

fn slot() -> MutexGuard<'static, Option<Vec<SavedStyle>>> {
    static STYLES: Mutex<Option<Vec<SavedStyle>>> = Mutex::new(None);
    let mut slot = STYLES.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_none() {
        let text = std::fs::read_to_string(data::data_path(Some(FILE))).unwrap_or_default();
        *slot = Some(parse(&text));
    }
    slot
}

/// One style this version cannot read does not lose the others.
fn parse(text: &str) -> Vec<SavedStyle> {
    serde_json::from_str::<Vec<serde_json::Value>>(text)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|style| serde_json::from_value(style).ok())
        .collect()
}

fn change(edit: impl FnOnce(&mut Vec<SavedStyle>)) {
    let mut slot = slot();
    let styles = slot.get_or_insert_default();
    edit(styles);
    let written = serde_json::to_string_pretty(styles)
        .map_err(std::io::Error::other)
        .and_then(|text| std::fs::write(data::data_path(Some(FILE)), text));
    if let Err(error) = written {
        log::warn!("The saved drawing styles could not be saved: {error}");
    }
}

pub(super) fn all() -> Vec<SavedStyle> {
    slot().clone().unwrap_or_default()
}

pub(super) fn find(name: &str) -> Option<SavedStyle> {
    all().into_iter().find(|style| style.name == name)
}

/// Save a style; one of the same name is replaced. False without a name.
pub(super) fn save(name: &str, tool: DrawingTool, style: DrawingStyle) -> bool {
    let name: String = name.trim().chars().take(NAME_LENGTH).collect();
    if name.is_empty() {
        return false;
    }
    change(|styles| put(styles, SavedStyle { name, tool, style }));
    true
}

fn put(styles: &mut Vec<SavedStyle>, style: SavedStyle) {
    match styles.iter_mut().find(|s| s.name == style.name) {
        Some(old) => *old = style,
        None => styles.push(style),
    }
}

pub(super) fn delete(name: &str) {
    change(|styles| styles.retain(|style| style.name != name));
}

#[cfg(test)]
mod tests {
    use super::*;
    use data::chart::kline::drawing::{LineStyle, ShownOn};

    fn saved(tool: DrawingTool) -> SavedStyle {
        let mut style = tool.default_style();
        style.stroke_width = 3.0;
        style.line_style = LineStyle::Dashed;
        style.extend_right = true;
        SavedStyle {
            name: "แนวรับ".to_owned(),
            tool,
            style,
        }
    }

    #[test]
    fn the_same_tool_takes_all_but_its_time_frames() {
        let saved = saved(DrawingTool::Trendline);
        let mut style = DrawingTool::Trendline.default_style();
        style.shown_on = ShownOn {
            from_ms: 0,
            to_ms: 900_000,
        };
        let shown = style.shown_on;
        saved.apply(DrawingTool::Trendline, &mut style);
        assert_eq!(style.stroke_width, 3.0);
        assert!(style.extend_right);
        assert_eq!(style.shown_on, shown);
    }

    #[test]
    fn another_tool_takes_the_line_only() {
        let mut style = DrawingTool::FibRetracement.default_style();
        let (fib, extend) = (style.fib, style.extend_right);
        saved(DrawingTool::Trendline).apply(DrawingTool::FibRetracement, &mut style);
        assert_eq!(style.line_style, LineStyle::Dashed);
        assert_eq!((style.fib, style.extend_right), (fib, extend));
    }

    #[test]
    fn a_name_is_kept_once_and_the_file_reads_back() {
        let mut styles = Vec::new();
        put(&mut styles, saved(DrawingTool::Trendline));
        put(&mut styles, saved(DrawingTool::Box));
        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].tool, DrawingTool::Box);
        let text = serde_json::to_string(&styles).unwrap();
        assert_eq!(parse(&text), styles);
        let with_unknown = text.replacen('[', r#"[{"name":"x","tool":"FromTheFuture"},"#, 1);
        assert_eq!(parse(&with_unknown), styles);
        assert!(parse("not json").is_empty());
    }
}

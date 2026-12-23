//! The starred drawing tools, shown in a bar beside every chart's drawing tools. Kept in the
//! data folder, one tool a line in the order they were starred, after a "folded" line while the
//! bar is folded.

use data::chart::kline::DrawingTool;
use std::sync::{Mutex, MutexGuard};

const FILE: &str = "drawing-favorites.txt";
const FOLDED: &str = "folded";

#[derive(Debug, Clone, Default, PartialEq)]
struct Favorites {
    folded: bool,
    tools: Vec<DrawingTool>,
}

fn slot() -> MutexGuard<'static, Option<Favorites>> {
    static FAVORITES: Mutex<Option<Favorites>> = Mutex::new(None);
    let mut slot = FAVORITES.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_none() {
        let text = std::fs::read_to_string(data::data_path(Some(FILE))).unwrap_or_default();
        *slot = Some(Favorites::parse(&text));
    }
    slot
}

fn change(edit: impl FnOnce(&mut Favorites)) {
    let mut slot = slot();
    let favorites = slot.get_or_insert_default();
    edit(favorites);
    if let Err(error) = std::fs::write(data::data_path(Some(FILE)), favorites.text()) {
        log::warn!("The favorite drawing tools could not be saved: {error}");
    }
}

pub(super) fn all() -> Vec<DrawingTool> {
    slot().as_ref().map(|f| f.tools.clone()).unwrap_or_default()
}

/// The bar is open, not folded to its strip.
pub(super) fn open() -> bool {
    slot().as_ref().is_none_or(|f| !f.folded)
}

pub(super) fn toggle_open() {
    change(|f| f.folded = !f.folded);
}

/// A favorite dragged from one place to another.
pub(super) fn reorder(index: usize, target: usize) {
    change(|f| {
        let _ = data::util::reorder_vec(&mut f.tools, index, target);
    });
}

/// Star / unstar a tool, on every chart.
pub(super) fn toggle(tool: DrawingTool) {
    change(|f| f.toggle(tool));
}

impl Favorites {
    fn toggle(&mut self, tool: DrawingTool) {
        if self.tools.contains(&tool) {
            self.tools.retain(|t| *t != tool);
        } else {
            self.tools.push(tool);
        }
    }

    /// Unknown names (a tool of a newer version) and repeats are left out.
    fn parse(text: &str) -> Self {
        let mut favorites = Self::default();
        for line in text.lines().map(str::trim) {
            if line == FOLDED {
                favorites.folded = true;
            } else if let Ok(tool) =
                serde_json::from_value::<DrawingTool>(serde_json::Value::String(line.to_owned()))
                && !favorites.tools.contains(&tool)
            {
                favorites.tools.push(tool);
            }
        }
        favorites
    }

    fn text(&self) -> String {
        let folded = self.folded.then(|| format!("{FOLDED}\n"));
        let tools = self.tools.iter().map(|tool| format!("{tool:?}\n"));
        folded.into_iter().chain(tools).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data::chart::kline::drawing::ToolGroup;

    #[test]
    fn every_tool_and_the_fold_survive_the_file() {
        let tools: Vec<_> = ToolGroup::ALL
            .iter()
            .flat_map(|group| group.tools().iter().copied())
            .collect();
        for folded in [false, true] {
            let favorites = Favorites {
                folded,
                tools: tools.clone(),
            };
            assert_eq!(Favorites::parse(&favorites.text()), favorites);
        }
    }

    #[test]
    fn unknown_names_and_repeats_are_skipped() {
        let favorites = Favorites::parse("Trendline\r\nFromTheFuture\n\n Box \nTrendline\n");
        assert_eq!(favorites.tools, [DrawingTool::Trendline, DrawingTool::Box]);
        assert!(!favorites.folded);
    }

    #[test]
    fn a_star_adds_at_the_end_and_takes_off_again() {
        let mut favorites = Favorites::parse("Box");
        favorites.toggle(DrawingTool::Ray);
        assert_eq!(favorites.tools, [DrawingTool::Box, DrawingTool::Ray]);
        favorites.toggle(DrawingTool::Box);
        assert_eq!(favorites.tools, [DrawingTool::Ray]);
    }
}

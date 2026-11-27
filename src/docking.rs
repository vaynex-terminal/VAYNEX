//! Drag-and-drop docking of chart tabs and panes, browser / trading-platform style:
//! - a tab dragged along the tab strip moves there (a line shows where it lands);
//! - a tab or a pane header released outside our windows becomes a window of its own;
//! - a pane header (a pop-out window's too) released on the tab strip becomes a tab there;
//! - a tab or pane over a chart shows the half it would take (left / right / top / bottom) and
//!   is split in beside that chart on release, in the main window or a pop-out window.
//!
//! The window a drag starts in keeps the mouse captured until release, so the drop target is
//! found from the cursor's screen position (`widget::dock::locate`) and the bounds the tab strip
//! and the grids recorded when drawn.

use crate::screen::dashboard::{self, Dashboard, dock, pane};
use crate::widget::dock::{self as zones, Key};
use crate::widget::toast::Toast;
use crate::{Flowsurface, Message, layout::LayoutId, modal, window};

use iced::widget::pane_grid::{self, Configuration, Edge};
use iced::{Color, Element, Point, Rectangle, Size, Task};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Tab(uuid::Uuid),
    Pane(window::Id, pane_grid::Pane),
}

#[derive(Debug, Clone, Copy)]
pub enum Target {
    /// Into the tab strip, before the tab at this index (the end when past the last tab).
    Strip(usize),
    /// Beside a pane of a window's grid; `zone` is the half it would take (window coordinates).
    Split {
        window: window::Id,
        pane: Option<pane_grid::Pane>,
        edge: Edge,
        zone: Rectangle,
    },
    /// The middle of the main window: a whole tab of its own, shown (Chrome style).
    /// `zone` is the area highlighted while over it (window coordinates).
    FullTab {
        zone: Rectangle,
    },
    /// The shown tab over the edge of its own charts: it keeps that half and the tab next to it
    /// fills the other half (Chrome split view). `zone` is the half highlighted.
    SplitWithNeighbor {
        edge: Edge,
        zone: Rectangle,
    },
    /// A window of its own at this screen point (physical pixels).
    NewWindow((i32, i32)),
    Nothing,
}

#[derive(Debug, Clone, Copy)]
pub struct Drag {
    pub source: Source,
    start: Option<(i32, i32)>,
    start_local: Option<Point>,
    last_local: Option<(window::Id, Point)>,
    pub moved: bool,
    pub target: Target,
    /// Started from a header's grip: the app (not the grid) ends it on release.
    pub via_grip: bool,
    /// Started on a header's symbol: released without moving, it opens the symbol list.
    pub click_opens_list: bool,
}

/// Physical pixels the cursor moves before a press becomes a drag.
const DRAG_START: f32 = 6.0;
const TAB_TIP: &str = "Drag to move, split or open in a new window";

pub fn tab_tip() -> &'static str {
    TAB_TIP
}

impl Flowsurface {
    pub(crate) fn dock_start(&mut self, source: Source) {
        self.dock = Some(Drag {
            source,
            start: zones::cursor(),
            start_local: None,
            last_local: None,
            moved: false,
            target: Target::Nothing,
            via_grip: false,
            click_opens_list: false,
        });
    }

    pub(crate) fn dock_moved(&mut self, window: window::Id, position: Point) {
        let Some(mut drag) = self.dock else {
            return;
        };
        // a mouse reports far more moves than the screen shows: once a drag is under way, take
        // one about every 8 ms (each one redraws the window), so the drag stays smooth
        static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        if drag.moved
            && let Ok(mut last) = LAST.lock()
        {
            if last.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(8)) {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        drag.last_local = Some((window, position));
        if !drag.moved {
            drag.moved = match (drag.start, zones::cursor()) {
                (Some(a), Some(b)) => {
                    let (dx, dy) = ((b.0 - a.0) as f32, (b.1 - a.1) as f32);
                    dx.hypot(dy) > DRAG_START
                }
                _ => match drag.start_local {
                    Some(start) => start.distance(position) > DRAG_START,
                    None => {
                        drag.start_local = Some(position);
                        false
                    }
                },
            };
        }
        if drag.moved {
            let target = self.dock_target(&drag);
            if std::mem::discriminant(&target) != std::mem::discriminant(&drag.target) {
                log::debug!("dock hover: {target:?} (event from {window:?} at {position:?})");
            }
            drag.target = target;
        }
        self.dock = Some(drag);
    }

    /// The mouse button went up: a tab drag ends here (a pane drag ends with the grid's
    /// `Dropped` / `Canceled`).
    pub(crate) fn dock_released(&mut self) -> Task<Message> {
        let Some(drag) = self.dock else {
            return Task::none();
        };
        let id = match drag.source {
            Source::Tab(id) => id,
            Source::Pane(window, pane) if drag.via_grip => {
                return self.dock_pane_released(window, pane);
            }
            Source::Pane(..) => return Task::none(),
        };
        self.dock = None;
        if !drag.moved {
            return self.update(Message::TabSelect(id));
        }
        let target = self.dock_target(&drag);
        self.dock_apply(drag.source, target)
    }

    /// A pane header was released outside its grid's own drop regions.
    pub(crate) fn dock_pane_released(
        &mut self,
        window: window::Id,
        pane: pane_grid::Pane,
    ) -> Task<Message> {
        let drag = self.dock.take();
        let Some(mut drag) = drag.filter(|drag| drag.source == Source::Pane(window, pane)) else {
            return Task::none();
        };
        if !drag.moved {
            // a click on the header's symbol: its symbol list
            if drag.click_opens_list {
                return Task::done(Message::Dashboard {
                    layout_id: None,
                    event: dashboard::Message::Pane(
                        window,
                        pane::Message::PaneEvent(pane, pane::symbol_list_event()),
                    ),
                });
            }
            return Task::none();
        }
        drag.source = self.normalize(drag.source);
        let target = self.dock_target(&drag);
        if matches!(target, Target::Nothing)
            && window != self.main_window.id
            && let (Some(start), Some(now)) = (drag.start, zones::cursor())
        {
            // a pop-out's header released off any dock target: the window just moves there
            let (from, to) = (
                zones::logical(start, &self.window_handles),
                zones::logical(now, &self.window_handles),
            );
            let delta = to - from;
            return iced::window::position(window).then(move |position| match position {
                Some(position) => iced::window::move_to(window, position + delta),
                None => Task::none(),
            });
        }
        self.dock_apply(drag.source, target)
    }

    /// The main window's only pane is its whole tab.
    fn normalize(&self, source: Source) -> Source {
        match source {
            Source::Pane(window, _)
                if window == self.main_window.id && self.active_dashboard().panes.len() <= 1 =>
            {
                match self.layout_manager.active_layout_id() {
                    Some(active) => Source::Tab(active.unique),
                    None => source,
                }
            }
            _ => source,
        }
    }

    fn can_leave(&self, source: Source) -> bool {
        match self.normalize(source) {
            Source::Tab(_) => self.layout_manager.layouts.len() > 1,
            Source::Pane(window, _) if window == self.main_window.id => {
                self.active_dashboard().panes.len() > 1
            }
            Source::Pane(window, _) => self
                .active_dashboard()
                .popout
                .get(&window)
                .is_some_and(|(panes, _)| panes.len() > 1),
        }
    }

    pub(crate) fn dock_target(&self, drag: &Drag) -> Target {
        let source = self.normalize(drag.source);
        let main = self.main_window.id;
        let active = self.layout_manager.active_layout_id().map(|l| l.unique);
        let screen = zones::cursor();
        let located = match screen {
            Some(point) => zones::locate(
                point,
                &self.window_handles,
                f32::from(self.settings.scale_factor),
            ),
            None => drag.last_local,
        };
        let Some((window, point)) = located else {
            return match screen {
                Some(point) if self.can_leave(source) => Target::NewWindow(point),
                _ => Target::Nothing,
            };
        };

        if window == main {
            if let Some(strip) = zones::bounds(Key::TabStrip)
                && strip.expand(6.0).contains(point)
            {
                return Target::Strip(self.strip_index(point.x));
            }
            // the middle of the charts: the dragged chart becomes a whole tab of its own
            if let Some(bounds) = zones::bounds(Key::Grid(main)) {
                let middle = Rectangle::new(
                    Point::new(
                        bounds.x + bounds.width * 0.3,
                        bounds.y + bounds.height * 0.3,
                    ),
                    Size::new(bounds.width * 0.4, bounds.height * 0.4),
                );
                let already_whole = match source {
                    Source::Tab(id) => Some(id) == active,
                    Source::Pane(window, _) => {
                        window == main && self.active_dashboard().panes.len() <= 1
                    }
                };
                if middle.contains(point) && !already_whole {
                    return Target::FullTab { zone: bounds };
                }
            }
            // the shown tab over the edges of its own charts: split with the tab next to it
            if let Source::Tab(id) = source
                && Some(id) == active
                && self.layout_manager.layouts.len() > 1
                && let Some(bounds) = zones::bounds(Key::Grid(main))
                && bounds.contains(point)
            {
                let middle = Rectangle::new(
                    Point::new(
                        bounds.x + bounds.width * 0.3,
                        bounds.y + bounds.height * 0.3,
                    ),
                    Size::new(bounds.width * 0.4, bounds.height * 0.4),
                );
                if middle.contains(point) {
                    return Target::Nothing;
                }
                let edge = dock::edge_at(bounds, point);
                return Target::SplitWithNeighbor {
                    edge,
                    zone: dock::half(bounds, edge),
                };
            }
            let over_own_tab = matches!(source, Source::Tab(id) if Some(id) == active);
            if !over_own_tab
                && let Some(bounds) = zones::bounds(Key::Grid(main))
                && let Some((pane, edge, zone)) = dock::hover(
                    &self.active_dashboard().panes,
                    bounds,
                    dashboard::GRID_SPACING,
                    dashboard::MAIN_MIN_PANE,
                    point,
                )
                // a chart of this window beside another one of it (not beside itself)
                && !matches!(source, Source::Pane(from, dragged) if from == main && dragged == pane)
            {
                return Target::Split {
                    window: main,
                    pane: Some(pane),
                    edge,
                    zone,
                };
            }
            return Target::Nothing;
        }

        let Some((panes, _)) = self.active_dashboard().popout.get(&window) else {
            return Target::Nothing;
        };
        let own = match source {
            Source::Pane(from, _) => from == window,
            // the only tab cannot leave the main window
            Source::Tab(_) => self.layout_manager.layouts.len() <= 1,
        };
        if !own
            && let Some(bounds) = zones::bounds(Key::Grid(window))
            && let Some((pane, edge, zone)) = dock::hover(
                panes,
                bounds,
                dashboard::GRID_SPACING,
                dashboard::POPOUT_MIN_PANE,
                point,
            )
        {
            return Target::Split {
                window,
                pane: Some(pane),
                edge,
                zone,
            };
        }
        Target::Nothing
    }

    fn tab_rects(&self) -> Vec<Rectangle> {
        self.layout_manager
            .layouts
            .iter()
            .filter_map(|layout| zones::bounds(Key::Tab(layout.id.unique)))
            .collect()
    }

    fn strip_index(&self, x: f32) -> usize {
        let rects = self.tab_rects();
        rects
            .iter()
            .position(|rect| x < rect.center_x())
            .unwrap_or(rects.len())
    }

    pub(crate) fn dock_apply(&mut self, source: Source, target: Target) -> Task<Message> {
        let main = self.main_window.id;
        if !matches!(target, Target::Nothing) {
            log::info!("dock: {source:?} -> {target:?}");
        }
        match (source, target) {
            (_, Target::Nothing) => Task::none(),
            (Source::Tab(id), Target::FullTab { .. }) => self.update(Message::TabSelect(id)),
            (Source::Tab(id), Target::SplitWithNeighbor { edge, .. }) => {
                let layouts = &self.layout_manager.layouts;
                let Some(index) = layouts.iter().position(|l| l.id.unique == id) else {
                    return Task::none();
                };
                let neighbour = if index > 0 { index - 1 } else { index + 1 };
                let Some(other) = layouts.get(neighbour).map(|l| l.id.unique) else {
                    return Task::none();
                };
                let Some((grid, switch)) = self.take_tab(other) else {
                    return Task::none();
                };
                let Some(config) = dock::into_configuration(grid) else {
                    return switch;
                };
                let opposite = match edge {
                    Edge::Left => Edge::Right,
                    Edge::Right => Edge::Left,
                    Edge::Top => Edge::Bottom,
                    Edge::Bottom => Edge::Top,
                };
                self.active_dashboard_mut()
                    .dock_into(main, None, opposite, config, main);
                switch
            }
            (Source::Pane(..), Target::SplitWithNeighbor { .. }) => Task::none(),
            (Source::Pane(window, pane), Target::FullTab { .. }) => {
                let end = self.layout_manager.layouts.len();
                self.dock_apply(Source::Pane(window, pane), Target::Strip(end))
            }
            (Source::Tab(id), Target::Strip(index)) => {
                let layouts = &mut self.layout_manager.layouts;
                if let Some(from) = layouts.iter().position(|l| l.id.unique == id) {
                    let tab = layouts.remove(from);
                    let index = if from < index { index - 1 } else { index }.min(layouts.len());
                    layouts.insert(index, tab);
                }
                Task::none()
            }
            (
                Source::Tab(id),
                Target::Split {
                    window, pane, edge, ..
                },
            ) => {
                let Some((grid, switch)) = self.take_tab(id) else {
                    return Task::none();
                };
                let Some(config) = dock::into_configuration(grid) else {
                    return switch;
                };
                // a pop-out target moved along to the newly active tab with the switch
                self.active_dashboard_mut()
                    .dock_into(window, pane, edge, config, main);
                switch
            }
            (Source::Tab(id), Target::NewWindow(point)) => {
                let Some((grid, switch)) = self.take_tab(id) else {
                    return Task::none();
                };
                let open = self.open_window(grid, point);
                switch.chain(open)
            }
            (Source::Pane(window, pane), Target::Strip(index)) => {
                let (taken, close) = self.active_dashboard_mut().take_pane(window, pane, main);
                let close = self.map_dashboard_task(close, None);
                let Some(state) = taken else {
                    return close;
                };
                let id = self.insert_tab(index, pane_grid::State::new(state).0);
                close.chain(self.update(Message::Layouts(
                    modal::layout_manager::Message::SelectActive(id),
                )))
            }
            (
                Source::Pane(window, pane),
                Target::Split {
                    window: into,
                    pane: beside,
                    edge,
                    ..
                },
            ) => {
                let (taken, close) = self.active_dashboard_mut().take_pane(window, pane, main);
                if let Some(state) = taken {
                    self.active_dashboard_mut().dock_into(
                        into,
                        beside,
                        edge,
                        Configuration::Pane(state),
                        main,
                    );
                }
                self.map_dashboard_task(close, None)
            }
            (Source::Pane(window, pane), Target::NewWindow(point)) => {
                let (taken, close) = self.active_dashboard_mut().take_pane(window, pane, main);
                let close = self.map_dashboard_task(close, None);
                let Some(state) = taken else {
                    return close;
                };
                close.chain(self.open_window(pane_grid::State::new(state).0, point))
            }
        }
    }

    /// Takes a tab out of the strip (switching to its neighbour first when it is active).
    /// The last tab stays.
    fn take_tab(
        &mut self,
        id: uuid::Uuid,
    ) -> Option<(pane_grid::State<pane::State>, Task<Message>)> {
        let layouts = &self.layout_manager.layouts;
        if layouts.len() <= 1 {
            return None;
        }
        let index = layouts.iter().position(|l| l.id.unique == id)?;
        let mut switch = Task::none();
        if self.layout_manager.active_layout_id().map(|l| l.unique) == Some(id) {
            let neighbour = layouts[if index > 0 { index - 1 } else { 1 }].id.unique;
            switch = self.update(Message::Layouts(
                modal::layout_manager::Message::SelectActive(neighbour),
            ));
        }
        let index = self
            .layout_manager
            .layouts
            .iter()
            .position(|l| l.id.unique == id)?;
        let layout = self.layout_manager.layouts.remove(index);
        zones::forget(Key::Tab(id));
        let (grid, popouts) = layout.dashboard.into_grid();
        let main = self.main_window.id;
        self.active_dashboard_mut().adopt_popouts(popouts, main);
        Some((grid, switch))
    }

    /// A new tab showing `grid` at `index` of the strip; returns its id.
    fn insert_tab(&mut self, index: usize, grid: pane_grid::State<pane::State>) -> uuid::Uuid {
        let chart_settings = self.active_dashboard().chart_settings;
        let id = LayoutId {
            unique: uuid::Uuid::new_v4(),
            name: self.layout_manager.generate_unique_layout_name(),
        };
        let unique = id.unique;
        let layouts = &mut self.layout_manager.layouts;
        let index = index.min(layouts.len());
        layouts.insert(
            index,
            crate::layout::Layout {
                id,
                dashboard: Dashboard::with_panes(grid, chart_settings),
            },
        );
        unique
    }

    fn open_window(
        &mut self,
        grid: pane_grid::State<pane::State>,
        point: (i32, i32),
    ) -> Task<Message> {
        let main = self.main_window.id;
        // the window's title bar under the cursor
        let at = zones::logical(point, &self.window_handles);
        let position = Point::new((at.x - 160.0).max(0.0), (at.y - 14.0).max(0.0));
        let size = zones::bounds(Key::Grid(main))
            .map(|grid| {
                Size::new(
                    grid.width.clamp(640.0, 1400.0),
                    grid.height.clamp(420.0, 900.0),
                )
            })
            .unwrap_or(Size::new(1000.0, 700.0));
        let task = self
            .active_dashboard_mut()
            .open_window(grid, Some(position), size, main);
        self.map_dashboard_task(task, None)
    }

    /// Where the ⧉ button and "Pop out" put a window: by the cursor.
    fn popout_point(&self) -> (i32, i32) {
        zones::cursor().unwrap_or((200, 200))
    }

    /// The ⧉ button of a tab: the tab moves into a window of its own.
    pub(crate) fn tab_popout(&mut self, id: uuid::Uuid) -> Task<Message> {
        let point = self.popout_point();
        if self.layout_manager.layouts.len() > 1 {
            return self.dock_apply(
                Source::Tab(id),
                Target::NewWindow((point.0 + 40, point.1 + 40)),
            );
        }
        // the only tab: its focused pane goes, when there are others
        let main = self.main_window.id;
        let dashboard = self.active_dashboard();
        if dashboard.panes.len() > 1 {
            let pane = match dashboard.focus {
                Some((window, pane)) if window == main => Some(pane),
                _ => dashboard.panes.iter().next().map(|(pane, _)| *pane),
            };
            if let Some(pane) = pane {
                return self.dock_apply(
                    Source::Pane(main, pane),
                    Target::NewWindow((point.0 + 40, point.1 + 40)),
                );
            }
        }
        self.notifications.push(Toast::warn(
            "The main window keeps its last chart. Open another tab (+) first, then drag this one out.".to_string(),
        ));
        Task::none()
    }

    /// The "Pop out" button of a pane header in the main window.
    pub(crate) fn pane_popout(&mut self) -> Task<Message> {
        let main = self.main_window.id;
        let dashboard = self.active_dashboard();
        let pane = match dashboard.focus {
            Some((window, pane)) if window == main => Some(pane),
            _ => dashboard.panes.iter().next().map(|(pane, _)| *pane),
        };
        let Some(pane) = pane else {
            return Task::none();
        };
        let source = self.normalize(Source::Pane(main, pane));
        match source {
            Source::Tab(id) => self.tab_popout(id),
            source => {
                let point = self.popout_point();
                self.dock_apply(source, Target::NewWindow((point.0 + 40, point.1 + 40)))
            }
        }
    }

    /// A pop-out window is closing: its charts come back as a tab instead of being lost.
    pub(crate) fn dock_window_closed(&mut self, window: window::Id) -> Task<Message> {
        if self
            .dock
            .is_some_and(|drag| matches!(drag.source, Source::Pane(from, _) if from == window))
        {
            self.dock = None;
        }
        zones::forget(Key::Grid(window));
        self.window_handles.remove(&window);
        let grid = self.active_dashboard_mut().take_popout_grid(window);
        let main = self.main_window.id;
        let _ = self.active_dashboard_mut().refresh_streams(main);
        if let Some(grid) = grid {
            let empty = grid
                .iter()
                .all(|(_, state)| matches!(data::Pane::from(state), data::Pane::Starter { .. }));
            if !empty {
                let end = self.layout_manager.layouts.len();
                self.insert_tab(end, grid);
                self.notifications.push(Toast::info(
                    "The window's chart is back as a tab".to_string(),
                ));
            }
        }
        window::close(window)
    }

    /// Drop feedback drawn over a window: where the tab lands, the half a chart would take.
    pub(crate) fn dock_zones(&self, window: window::Id) -> Element<'_, Message> {
        let mut rects = Vec::new();
        if let Some(drag) = self.dock.filter(|drag| drag.moved) {
            let accent = self.theme.current().extended_palette().primary.base.color;
            match drag.target {
                Target::Strip(index) if window == self.main_window.id => {
                    let tabs = self.tab_rects();
                    let x = match (tabs.get(index), tabs.last()) {
                        (Some(tab), _) => Some((tab.x - 3.0, tab)),
                        (None, Some(last)) => Some((last.x + last.width + 1.0, last)),
                        _ => None,
                    };
                    if let Some((x, tab)) = x {
                        rects.push((
                            Rectangle::new(
                                Point::new(x, tab.y - 2.0),
                                Size::new(3.0, tab.height + 4.0),
                            ),
                            accent,
                        ));
                    }
                }
                Target::Split {
                    window: into, zone, ..
                } if into == window => {
                    rects.push((zone.shrink(2.0), Color { a: 0.22, ..accent }));
                }
                Target::FullTab { zone } if window == self.main_window.id => {
                    rects.push((zone.shrink(2.0), Color { a: 0.16, ..accent }));
                }
                Target::SplitWithNeighbor { zone, .. } if window == self.main_window.id => {
                    rects.push((zone.shrink(2.0), Color { a: 0.22, ..accent }));
                }
                _ => {}
            }
        }
        zones::zones(rects)
    }

    /// The card's text for a drag: what is dragged, and what releasing it here does.
    fn ghost_text(&self, drag: &Drag) -> (String, String) {
        let title = match drag.source {
            Source::Tab(id) => self.tab_title(id),
            Source::Pane(window, pane) => self
                .active_dashboard()
                .get_pane(self.main_window.id, window, pane)
                .and_then(|state| state.saved_ticker())
                .map_or_else(|| "Chart".to_string(), |t| t.display_symbol_and_type().0),
        };
        let hint = match drag.target {
            Target::Strip(_) => "Move here (tab bar)",
            Target::Split { .. } | Target::SplitWithNeighbor { .. } => "Split here",
            Target::FullTab { .. } => "Open as a full tab",
            Target::NewWindow(_) => "New window here",
            Target::Nothing => "Release outside for a new window",
        };
        (title, hint.to_string())
    }

    /// The card follows the mouse on every screen while a drag is under way.
    pub(crate) fn dock_card(&self) {
        match self.dock.filter(|drag| drag.moved) {
            Some(drag) => {
                if let Some((x, y)) = zones::cursor() {
                    let (title, hint) = self.ghost_text(&drag);
                    zones::ghost_show(&title, &hint, (x + 18, y + 20));
                }
            }
            None => zones::ghost_hide(),
        }
    }
}

//! Pane-grid surgery for drag-and-drop docking: a whole grid (a tab, a pop-out window) or one
//! pane goes beside a pane of another grid, as a left / right / top / bottom split.

use iced::widget::pane_grid::{self, Axis, Configuration, Edge, Node, Pane};
use iced::{Point, Rectangle};
use std::collections::BTreeMap;

/// The grid as a configuration (its pane states moved out), `None` when it has no panes.
pub fn into_configuration<T>(state: pane_grid::State<T>) -> Option<Configuration<T>> {
    let node = state.layout().clone();
    let mut panes = state.panes;
    build(&node, &mut panes, &mut None)
}

/// `other` placed at `edge` of `target` (beside the whole grid when `target` is `None` or not
/// in the grid).
pub fn insert_beside<T>(
    state: pane_grid::State<T>,
    target: Option<Pane>,
    edge: Edge,
    other: Configuration<T>,
) -> pane_grid::State<T> {
    let node = state.layout().clone();
    let mut panes = state.panes;
    let target = target.filter(|pane| panes.contains_key(pane));
    let mut insert = None;
    let mut other = Some(other);
    if let Some(pane) = target {
        insert = other.take().map(|other| (pane, edge, other));
    }
    let built = build(&node, &mut panes, &mut insert);
    let other = other.or(insert.map(|(_, _, other)| other));
    let config = match (built, other) {
        (Some(existing), Some(other)) => split(existing, edge, other),
        (Some(existing), None) => existing,
        (None, Some(other)) => other,
        // `other` is either still here or was placed inside `built`
        (None, None) => unreachable!("the docked grid is always placed"),
    };
    pane_grid::State::with_configuration(config)
}

#[cfg(test)]
fn insert_beside_root<T>(
    state: pane_grid::State<T>,
    edge: Edge,
    other: Configuration<T>,
) -> pane_grid::State<T> {
    insert_beside(state, None, edge, other)
}

fn split<T>(existing: Configuration<T>, edge: Edge, other: Configuration<T>) -> Configuration<T> {
    let axis = match edge {
        Edge::Left | Edge::Right => Axis::Vertical,
        Edge::Top | Edge::Bottom => Axis::Horizontal,
    };
    let (a, b) = match edge {
        Edge::Left | Edge::Top => (other, existing),
        Edge::Right | Edge::Bottom => (existing, other),
    };
    Configuration::Split {
        axis,
        ratio: 0.5,
        a: Box::new(a),
        b: Box::new(b),
    }
}

fn build<T>(
    node: &Node,
    panes: &mut BTreeMap<Pane, T>,
    insert: &mut Option<(Pane, Edge, Configuration<T>)>,
) -> Option<Configuration<T>> {
    match node {
        Node::Split {
            axis, ratio, a, b, ..
        } => {
            let a = build(a, panes, insert);
            let b = build(b, panes, insert);
            match (a, b) {
                (Some(a), Some(b)) => Some(Configuration::Split {
                    axis: *axis,
                    ratio: *ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            }
        }
        Node::Pane(pane) => {
            let state = panes.remove(pane)?;
            if insert.as_ref().is_some_and(|(target, _, _)| target == pane)
                && let Some((_, edge, other)) = insert.take()
            {
                Some(split(Configuration::Pane(state), edge, other))
            } else {
                Some(Configuration::Pane(state))
            }
        }
    }
}

/// The pane under `point` (grid coordinates, the grid at `bounds`) and the half it is in.
pub fn hover<T>(
    state: &pane_grid::State<T>,
    bounds: Rectangle,
    spacing: f32,
    min_size: f32,
    point: Point,
) -> Option<(Pane, Edge, Rectangle)> {
    if !bounds.contains(point) {
        return None;
    }
    let regions: Vec<(Pane, Rectangle)> = match state.maximized() {
        Some(pane) => vec![(pane, Rectangle::with_size(bounds.size()))],
        None => state
            .layout()
            .pane_regions(spacing, min_size, bounds.size())
            .into_iter()
            .collect(),
    };
    let local = Point::new(point.x - bounds.x, point.y - bounds.y);
    let (pane, region) = regions
        .into_iter()
        .find(|(_, region)| region.contains(local))?;
    let region = Rectangle {
        x: region.x + bounds.x,
        y: region.y + bounds.y,
        ..region
    };
    let edge = edge_at(region, point);
    Some((pane, edge, half(region, edge)))
}

/// The edge nearest the point, by the diagonals (left / right when nearer a side than the top).
pub fn edge_at(region: Rectangle, point: Point) -> Edge {
    let u = (point.x - region.x) / region.width.max(1.0) - 0.5;
    let v = (point.y - region.y) / region.height.max(1.0) - 0.5;
    if u.abs() >= v.abs() {
        if u < 0.0 { Edge::Left } else { Edge::Right }
    } else if v < 0.0 {
        Edge::Top
    } else {
        Edge::Bottom
    }
}

pub fn half(region: Rectangle, edge: Edge) -> Rectangle {
    match edge {
        Edge::Left => Rectangle {
            width: region.width / 2.0,
            ..region
        },
        Edge::Right => Rectangle {
            x: region.x + region.width / 2.0,
            width: region.width / 2.0,
            ..region
        },
        Edge::Top => Rectangle {
            height: region.height / 2.0,
            ..region
        },
        Edge::Bottom => Rectangle {
            y: region.y + region.height / 2.0,
            height: region.height / 2.0,
            ..region
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(config: &Configuration<u32>, out: &mut Vec<u32>) {
        match config {
            Configuration::Pane(v) => out.push(*v),
            Configuration::Split { a, b, .. } => {
                leaves(a, out);
                leaves(b, out);
            }
        }
    }

    fn order(state: pane_grid::State<u32>) -> Vec<u32> {
        let mut out = vec![];
        leaves(&into_configuration(state).unwrap(), &mut out);
        out
    }

    #[test]
    fn insert_left_of_a_pane_keeps_every_state() {
        let (mut state, first) = pane_grid::State::new(1u32);
        let (second, _) = state.split(Axis::Vertical, first, 2).unwrap();
        let state = insert_beside(state, Some(second), Edge::Left, Configuration::Pane(3));
        assert_eq!(state.len(), 3);
        assert_eq!(order(state), vec![1, 3, 2]);
    }

    #[test]
    fn insert_a_grid_below_the_whole_grid() {
        let (state, _) = pane_grid::State::new(1u32);
        let other = Configuration::Split {
            axis: Axis::Vertical,
            ratio: 0.5,
            a: Box::new(Configuration::Pane(2)),
            b: Box::new(Configuration::Pane(3)),
        };
        let state = insert_beside_root(state, Edge::Bottom, other);
        assert_eq!(state.len(), 3);
        assert_eq!(order(state), vec![1, 2, 3]);
    }

    #[test]
    fn edges_by_diagonals() {
        let r = Rectangle::new(Point::ORIGIN, iced::Size::new(200.0, 100.0));
        assert!(matches!(edge_at(r, Point::new(10.0, 50.0)), Edge::Left));
        assert!(matches!(edge_at(r, Point::new(190.0, 50.0)), Edge::Right));
        assert!(matches!(edge_at(r, Point::new(100.0, 5.0)), Edge::Top));
        assert!(matches!(edge_at(r, Point::new(100.0, 95.0)), Edge::Bottom));
    }
}

//! Profile geometry lives in logical units. The stock three splits keep their existing
//! sizing rules; custom trees and detached tools must still fit a shorter viewport.
use std::collections::HashMap;

use eframe::egui::{Rect, Vec2, vec2};
use egui_dock::{DockState, Node, NodeIndex, NodePath, Surface, SurfaceIndex, Tree};

use super::super::Tab;

#[derive(Default)]
pub(in crate::workspace) struct Fit {
    bounds: Option<Rect>,
    pub(super) windows: HashMap<SurfaceIndex, [u16; 4]>,
    // Split direction, requested fraction, last fitted fraction.
    splits: HashMap<NodePath, (bool, f32, f32)>,
}

pub(super) fn relative(tree: &Tree<Tab>, bounds: Rect) -> [u16; 4] {
    let Some(rect) = tree.root_node().and_then(Node::rect).filter(|r| r.is_positive() && bounds.is_positive()) else {
        return [100, 100, 460, 540];
    };
    let unit = |v: f32| (v * 1000.0).round().clamp(0.0, 1000.0) as u16;
    let offset = rect.min - bounds.min;
    [
        unit(offset.x / bounds.width()),
        unit(offset.y / bounds.height()),
        unit(rect.width() / bounds.width()),
        unit(rect.height() / bounds.height()),
    ]
}

impl Fit {
    pub(in crate::workspace) fn resize(&mut self, dock: &mut DockState<Tab>, bounds: Rect, stock: bool) {
        if self.bounds == Some(bounds) || !bounds.is_positive() {
            return;
        }
        let previous = self.bounds.replace(bounds);
        for (index, surface) in dock.iter_surfaces_mut_indexed() {
            let (tree, size) = match surface {
                Surface::Main(tree) if !stock => (tree, bounds.size()),
                Surface::Window(tree, state) => {
                    let raw = self.windows.remove(&index).unwrap_or_else(|| relative(tree, previous.unwrap_or(bounds)));
                    let [x, y, w, h] = raw.map(|v| f32::from(v) / 1000.0);
                    // Leave room to grab a window by its title, and do not cover the main menu.
                    let room = bounds.size() * 0.9;
                    let size = (bounds.size() * vec2(w, h)).max(vec2(220.0, 140.0)).min(room);
                    let offset = (bounds.size() * vec2(x, y)).min(bounds.size() - size - Vec2::splat(8.0)).max(Vec2::ZERO);
                    state.set_position(bounds.min + offset).set_size(size);
                    (tree, size)
                }
                _ => continue,
            };
            if !tree.is_empty() {
                self.fit(tree, NodePath::new(index, NodeIndex::root()), size);
            }
        }
    }

    fn fit(&mut self, tree: &mut Tree<Tab>, path: NodePath, size: Vec2) {
        let vertical = tree[path.node].is_vertical();
        let (Node::Vertical(split) | Node::Horizontal(split)) = &mut tree[path.node] else { return };
        let fraction = split.fraction;
        let wanted = self
            .splits
            .get(&path)
            .filter(|(axis, _, last)| *axis == vertical && *last == fraction)
            .map_or(fraction, |(_, requested, _)| *requested);
        let axis = usize::from(vertical);
        // Keep space for the actual separator. If the screen cannot accommodate
        // both minima, divide the available space instead of moving a leaf offscreen.
        let min = if vertical { 100.0 } else { 156.0 };
        let limit = (min / size[axis].max(1.0)).min(0.5);
        let fitted = wanted.clamp(limit, 1.0 - limit);
        split.fraction = fitted;
        self.splits.insert(path, (vertical, wanted, fitted));
        let mut first = size;
        let mut second = size;
        first[axis] = (size[axis] * fitted - 2.0).max(0.0);
        second[axis] = (size[axis] * (1.0 - fitted) - 2.0).max(0.0);
        self.fit(tree, path.left_node(), first);
        self.fit(tree, path.right_node(), second);
    }
}

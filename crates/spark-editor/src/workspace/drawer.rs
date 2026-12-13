//! The lower drawer is a normal dock leaf, not a separate copy of the active panel.
//! Resizing only adjusts the stock splits. A manually redocked workspace belongs to its user.

use super::{Tab, Workspace, tab_visible};
use crate::settings::WorkspaceLayout;
use eframe::egui::Vec2;
use egui_dock::{DockState, Node, NodePath};

#[derive(Default)]
pub(super) struct Geometry {
    size: Vec2,
    preferences: WorkspaceLayout,
}

pub(super) fn is_panel(tab: &Tab) -> bool {
    matches!(tab, Tab::Explorer | Tab::Console | Tab::Problems | Tab::Debug | Tab::Profiler | Tab::Scene)
}

fn drawer(dock: &DockState<Tab>) -> Option<NodePath> {
    let path = NodePath::MAIN_ROOT.right_node();
    let leaf = dock.leaf(path).ok()?;
    (matches!(dock.node(NodePath::MAIN_ROOT), Ok(Node::Vertical(_))) && !leaf.tabs.is_empty() && leaf.tabs.iter().all(is_panel))
        .then_some(path)
}

fn dimensions(size: Vec2, layout: WorkspaceLayout) -> (f32, f32, f32) {
    // At 150% on a 1366x768 screen, after the menu and status bar, about 440 logical points remain.
    // Keep at least one usable row in the drawer and enough room for both side panels.
    let available = size.max(Vec2::splat(1.0));
    let height = if layout.drawer_height == 0 { (available.y * 0.21).clamp(116.0, 224.0) } else { layout.drawer_height as f32 };
    let width = if layout.sidebar_width == 0 { (available.x * 0.22).clamp(282.0, 364.0) } else { layout.sidebar_width as f32 };
    let hierarchy = if layout.hierarchy_share == 0 { 0.34 } else { layout.hierarchy_share as f32 / 1000.0 };
    let bottom = height.clamp(96.0, (available.y - 198.0).max(96.0));
    let side = width.clamp(158.0, (available.x - 240.0).max(158.0));
    ((1.0 - bottom / available.y).clamp(0.35, 0.96), (1.0 - side / available.x).clamp(0.38, 0.96), hierarchy.clamp(0.15, 0.85))
}

impl Workspace {
    pub(super) fn restore_layout(&mut self, layout: WorkspaceLayout) {
        self.geometry = Geometry { preferences: layout, ..Default::default() };
        self.explorer.set_view_options(!layout.tree_view, !layout.hide_folders);
        self.fold_drawer(layout.folded);
    }

    pub(super) fn layout_preferences(&self) -> WorkspaceLayout {
        let (cards, folders) = self.explorer.view_options();
        WorkspaceLayout {
            folded: self.drawer_state().is_some_and(|(_, folded)| folded),
            tree_view: !cards,
            hide_folders: !folders,
            ..self.geometry.preferences
        }
    }

    pub(super) fn drawer_state(&self) -> Option<(&Tab, bool)> {
        let leaf = self.dock.leaf(drawer(&self.dock)?).ok()?;
        Some((leaf.tabs.get(leaf.active.0)?, leaf.collapsed))
    }

    pub(super) fn fold_drawer(&mut self, folded: bool) {
        let Some(bottom) = drawer(&self.dock) else { return };
        let root = NodePath::MAIN_ROOT;
        // Only the direct child of the main split is handled here. Never fold documents or floating windows.
        let node = &mut self.dock[bottom];
        if folded {
            node.set_tab_bar_hidden(false);
        }
        node.set_collapsed(folded);
        let count = self.dock[root.left_node()].collapsed_leaf_count() + self.dock[bottom].collapsed_leaf_count();
        self.dock[root].set_collapsed_leaf_count(count);
    }

    pub(super) fn reveal_drawer_tab(&mut self, tab: &Tab) {
        if let Some(path) = drawer(&self.dock)
            && self.dock[path].is_collapsed()
            && self.dock.find_tab(tab).map_or_else(|| is_panel(tab), |at| at.node_path() == path)
        {
            self.fold_drawer(false);
        }
    }

    /// The pre-draw snapshot lets us persist only user changes, not temporary constraints imposed by a smaller window.
    pub(super) fn fit_dock(&mut self, size: Vec2) -> Option<[f32; 3]> {
        let before = self.standard_splits()?;
        if self.geometry.size == size {
            return Some(before);
        }
        let (top, left, hierarchy) = dimensions(size, self.geometry.preferences);
        let root = NodePath::MAIN_ROOT;
        if let Node::Vertical(s) = &mut self.dock[root] {
            s.fraction = top;
        }
        if let Node::Horizontal(s) = &mut self.dock[root.left_node()] {
            s.fraction = left;
        }
        if let Node::Vertical(s) = &mut self.dock[root.left_node().right_node()] {
            s.fraction = hierarchy;
        }
        self.geometry.size = size;
        Some([top, left, hierarchy])
    }

    fn standard_splits(&self) -> Option<[f32; 3]> {
        drawer(&self.dock)?;
        let root = NodePath::MAIN_ROOT;
        let upper = root.left_node();
        let sidebar = upper.right_node();
        if self.dock.find_tab(&Tab::SceneView)?.node_path() != upper.left_node()
            || self.dock.find_tab(&Tab::Hierarchy)?.node_path() != sidebar.left_node()
            || self.dock.find_tab(&Tab::Inspector)?.node_path() != sidebar.right_node()
        {
            return None;
        }
        let Node::Vertical(top) = self.dock.node(root).ok()? else { return None };
        let Node::Horizontal(left) = self.dock.node(upper).ok()? else { return None };
        let Node::Vertical(hierarchy) = self.dock.node(sidebar).ok()? else { return None };
        Some([top.fraction, left.fraction, hierarchy.fraction])
    }

    pub(super) fn resized_splits(&mut self, before: Option<[f32; 3]>) {
        let (Some(before), Some(after)) = (before, self.standard_splits()) else { return };
        let prefs = &mut self.geometry.preferences;
        let size = self.geometry.size;
        if before[0] != after[0] {
            prefs.drawer_height = ((1.0 - after[0]) * size.y).round() as u16;
        }
        if before[1] != after[1] {
            prefs.sidebar_width = ((1.0 - after[1]) * size.x).round() as u16;
        }
        if before[2] != after[2] {
            prefs.hierarchy_share = (after[2] * 1000.0).round() as u16;
        }
    }

    /// egui_dock allows several visible document leaves. Their iteration
    /// order is a screen position, not the user's current editing target.
    pub(super) fn focused_work(&self) -> Option<&Tab> {
        let leaf = self.dock.leaf(self.dock.focused_leaf()?).ok()?;
        if leaf.collapsed {
            return None;
        }
        let tab = leaf.tabs.get(leaf.active.0)?;
        matches!(
            tab,
            Tab::Doc(_) | Tab::Asset(_) | Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview | Tab::Viewport | Tab::Start
        )
        .then_some(tab)
    }

    pub(super) fn editing_scene_visible(&self) -> bool {
        [Tab::SceneView, Tab::MaterialPreview, Tab::AnimationPreview].iter().any(|tab| tab_visible(&self.dock, tab))
    }

    pub(super) fn editing_tab(&self) -> Option<Tab> {
        let visible = |tab: &Tab| {
            matches!(tab, Tab::Doc(_) | Tab::Asset(_) | Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview | Tab::Start)
                && tab_visible(&self.dock, tab)
        };
        if let Some(tab) = self.work_tab().filter(|tab| visible(tab)) {
            return Some(tab.clone());
        }
        if self.scene_focus {
            if let Some(tab @ (Tab::MaterialPreview | Tab::AnimationPreview)) = self.focused_work() {
                return Some(tab.clone());
            }
            if let Some(tab) = [Tab::SceneView, Tab::MaterialPreview, Tab::AnimationPreview].into_iter().find(visible) {
                return Some(tab);
            }
        }
        if let Some(tab) = self.focused_work().filter(|tab| visible(tab)) {
            return Some(tab.clone());
        }
        self.dock.iter_all_tabs().map(|(_, tab)| tab).find(|tab| visible(tab)).cloned()
    }

    pub(super) fn return_from_play(&mut self) {
        let Some(tab) = self.before_play.take() else { return };
        // If a script or asset was intentionally opened during the run, do not switch away from that edit.
        if !self.scene_focus
            && self.focused_work().is_none_or(|tab| matches!(tab, Tab::Viewport))
            && tab_visible(&self.dock, &Tab::Viewport)
            && let Some(at) = self.dock.find_tab(&tab)
        {
            // show_tab restores editing focus (including both studios).
            self.show_tab(tab);
            self.dock.set_focused_node_and_surface(at.node_path());
        }
    }
}

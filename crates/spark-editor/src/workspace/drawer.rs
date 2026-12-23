//! The lower drawer is a normal dock leaf, not a separate copy of the active panel.
//! Resizing only adjusts the stock splits. A manually redocked workspace belongs to its user.

use super::{Tab, Workspace, tab_visible};
use crate::settings::WorkspaceLayout;
use eframe::egui::Vec2;
use egui_dock::{DockState, Node, NodePath};

#[derive(Default)]
pub(super) struct Geometry {
    size: Vec2,
    short_drawer: bool,
    folded_before_short: bool,
    compact: bool,
    preferences: WorkspaceLayout,
    // Chat width is temporary: don't persist it as the Inspector preference.
    assistant_width: u16,
    assistant_side: bool,
    assistant_auto: Option<bool>,
    assistant_return: Option<Tab>,
}

pub(super) fn is_panel(tab: &Tab) -> bool {
    matches!(
        tab,
        Tab::Explorer
            | Tab::History
            | Tab::Console
            | Tab::Problems
            | Tab::Debug
            | Tab::Debugger
            | Tab::Git
            | Tab::Collab
            | Tab::Packages
            | Tab::Profiler
            | Tab::Timeline
            | Tab::Scene
    )
}

const ROOT: NodePath = NodePath::MAIN_ROOT;
const WORK: NodePath = ROOT.left_node();
const CENTER: NodePath = WORK.right_node();
const NARROW: f32 = 700.;

fn drawer(dock: &DockState<Tab>) -> Option<NodePath> {
    // Older named layouts have a bottom split across the whole window.
    // In all topologies only fold a dedicated leaf of tools, never a document.
    [ROOT, WORK, CENTER].into_iter().find_map(|split| {
        if !matches!(dock.node(split), Ok(Node::Vertical(_))) {
            return None;
        }
        let path = split.right_node();
        let leaf = dock.leaf(path).ok()?;
        let drawer_only = leaf.tabs.iter().all(|tab| is_panel(tab) || (split == WORK && *tab == Tab::Hierarchy));
        (drawer_only && leaf.tabs.iter().any(is_panel)).then_some(path)
    })
}

fn dimensions(size: Vec2, layout: WorkspaceLayout, compact: bool) -> [f32; 3] {
    let area = size.max(Vec2::splat(1.));
    let height = if layout.drawer_height == 0 { (area.y * 0.28).clamp(144., 286.) } else { layout.drawer_height as f32 };
    let width = if layout.sidebar_width == 0 { (area.x * 0.26).clamp(280., 440.) } else { layout.sidebar_width as f32 };
    let hierarchy = if layout.hierarchy_width == 0 { (area.x * 0.17).clamp(164., 316.) } else { layout.hierarchy_width as f32 };
    let bottom = height.clamp(96., (area.y - 198.).max(96.));
    // Keep an editable viewport even when a wider previous screen allowed
    // large sidebars. Temporary constraints must not overwrite those choices.
    let min_work = if compact { 230. } else { 438. };
    let side = width.clamp(158., (area.x - min_work).max(158.));
    let left = (1. - side / area.x).clamp(0.38, 0.96);
    let work = (left * area.x).max(1.);
    let tree = if compact { 0. } else { hierarchy.clamp(150., (work - 280.).max(150.)) / work };
    [(1. - bottom / area.y).clamp(0.35, 0.96), left, tree]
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
            folded: if self.geometry.short_drawer {
                self.geometry.folded_before_short
            } else {
                self.drawer_state().is_some_and(|(_, folded)| folded)
            },
            tree_view: !cards,
            hide_folders: !folders,
            ..self.geometry.preferences
        }
    }

    pub(super) fn drawer_state(&self) -> Option<(&Tab, bool)> {
        let leaf = self.dock.leaf(drawer(&self.dock)?).ok()?;
        Some((leaf.tabs.get(leaf.active.0)?, leaf.collapsed))
    }

    pub(super) fn can_resize_drawer(&self) -> bool {
        self.layout_fit.is_none() && !self.geometry.short_drawer && self.standard_splits().is_some()
    }

    pub(super) fn resize_drawer(&mut self, height: u16) {
        if self.can_resize_drawer() {
            self.fold_drawer(false);
            self.geometry.preferences.drawer_height = height;
            self.geometry.size = Vec2::ZERO;
        }
    }

    pub(super) fn fold_drawer(&mut self, folded: bool) {
        let Some(bottom) = drawer(&self.dock) else { return };
        let node = &mut self.dock[bottom];
        if folded {
            node.set_tab_bar_hidden(false);
        }
        node.set_collapsed(folded);
        // egui_dock stores aggregate counts at each level, not just at root.
        let mut current = bottom;
        while let Some(parent) = current.node.parent() {
            current.node = parent;
            let count = self.dock[current.left_node()].collapsed_leaf_count() + self.dock[current.right_node()].collapsed_leaf_count();
            self.dock[current].set_collapsed_leaf_count(count);
        }
    }

    pub(super) fn reveal_drawer_tab(&mut self, tab: &Tab) {
        if let Some(path) = drawer(&self.dock)
            && self.dock[path].is_collapsed()
            && self.dock.find_tab(tab).map_or_else(|| is_panel(tab), |at| at.node_path() == path)
        {
            self.fold_drawer(false);
        }
    }

    /// Only reflow a known stock layout. Moving one tab preserves document
    /// order, focus, collapsed state, pending edits and the selected tool.
    fn arrange_hierarchy(&mut self, compact: bool) {
        let focused =
            self.dock.focused_leaf().and_then(|path| self.dock.leaf(path).ok()).and_then(|leaf| leaf.tabs.get(leaf.active.0)).cloned();
        let folded = self.drawer_state().is_some_and(|(_, collapsed)| collapsed);
        let at = self.dock.find_tab(&Tab::Hierarchy).expect("checked stock layout");
        let hierarchy = self.dock.remove_tab(at).expect("checked hierarchy");
        if compact {
            let tools = self.dock.leaf_mut(WORK.right_node()).expect("stock drawer");
            tools.tabs.push(hierarchy);
            tools.tab_bar_hidden = false;
            if focused == Some(Tab::Hierarchy) && !folded {
                tools.active.0 = tools.tabs.len() - 1;
            }
        } else {
            self.dock.main_surface_mut().split_left(WORK.node, 0.22, vec![hierarchy]);
        }
        self.geometry.compact = compact;
        self.fold_drawer(folded);
        if let Some(at) = focused.and_then(|tab| self.dock.find_tab(&tab)) {
            self.dock.set_focused_node_and_surface(at.node_path());
        }
    }

    /// Only the two stock hosts are interchangeable. A detached tab or an
    /// explicitly redocked assistant stays where the user placed it.
    pub(super) fn assistant_document(&self) -> Option<bool> {
        let current = self.dock.find_tab(&Tab::Assistant)?.node_path();
        let center = self.dock.find_tab(&Tab::SceneView)?.node_path();
        let side = self.dock.find_tab(&Tab::Inspector)?.node_path();
        (center != side && (current == side || current == center)).then_some(current == center)
    }

    pub(super) fn assistant_mounted(&mut self, beside_code: bool) {
        self.geometry.assistant_auto = self.assistant_document().filter(|_| beside_code && self.layout_fit.is_none());
    }

    pub(super) fn toggle_assistant_host(&mut self) {
        if let Some(document) = self.assistant_document() {
            self.geometry.assistant_auto = None;
            self.move_assistant(!document);
        }
    }

    /// Move the one existing tab, not a second chat instance. Neither host
    /// can disappear: one retains the Scene tab, the other the Inspector.
    fn move_assistant(&mut self, document: bool) {
        let target = if document { Tab::SceneView } else { Tab::Inspector };
        let Some(to) = self.dock.find_tab(&target).map(|p| p.node_path()) else { return };
        let Some(from) = self.dock.find_tab(&Tab::Assistant) else { return };
        if from.node_path() == to {
            return;
        }
        let was_focused = self.dock.focused_leaf() == Some(from.node_path());
        if document {
            self.geometry.assistant_return = self.dock.leaf(to).ok().and_then(|leaf| leaf.tabs.get(leaf.active.0)).cloned();
        } else if let Some(previous) = self.geometry.assistant_return.take()
            && let Some(back) = self.dock.find_tab(&previous)
            && back.node_path() == from.node_path()
        {
            let _ = self.dock.set_active_tab(back);
        }
        let Some(tab) = self.dock.remove_tab(from) else { return };
        self.dock.leaf_mut(to).expect("host tab remains").append_tab(tab);
        if was_focused {
            self.dock.set_focused_node_and_surface(to);
        }
    }

    /// Only follow compact/wide transitions while our automatic placement
    /// still matches. Never activate a background conversation on resize.
    fn fit_assistant(&mut self, compact: bool) -> bool {
        if let Some(previous) = self.geometry.assistant_auto {
            if self.assistant_document() != Some(previous) {
                self.geometry.assistant_auto = None;
            } else if previous != compact && tab_visible(&self.dock, &Tab::Assistant) {
                self.move_assistant(compact);
                self.geometry.assistant_auto = Some(compact);
            }
        }
        self.assistant_document() == Some(false) && tab_visible(&self.dock, &Tab::Assistant)
    }

    /// The pre-draw snapshot lets us persist only user changes, not temporary constraints imposed by a smaller window.
    pub(super) fn fit_dock(&mut self, size: Vec2) -> Option<[f32; 3]> {
        // A named profile owns its topology and resize policy, even if its
        // split paths happen to coincide with the stock arrangement.
        if self.layout_fit.is_some() {
            return None;
        }
        let before = self.standard_splits()?;
        let compact = size.x < NARROW || (size.x < 960. && size.y < 480.);
        let assistant_side = self.fit_assistant(size.x < 1000.);
        let short = size.y < 330.;
        if short != self.geometry.short_drawer {
            if short {
                self.geometry.folded_before_short = self.drawer_state().is_some_and(|(_, folded)| folded);
                self.fold_drawer(true);
            } else {
                self.fold_drawer(self.geometry.folded_before_short);
            }
            self.geometry.short_drawer = short;
        }
        if self.geometry.size == size && self.geometry.assistant_side == assistant_side {
            return Some(before);
        }
        self.geometry.assistant_side = assistant_side;
        if compact != self.geometry.compact {
            self.arrange_hierarchy(compact);
        }
        let mut preferences = self.geometry.preferences;
        if assistant_side {
            preferences.sidebar_width = match self.geometry.assistant_width {
                0 => (size.x * 0.30).clamp(412., 480.) as u16,
                width => width,
            };
        }
        let after = dimensions(size, preferences, compact);
        let center = if compact { WORK } else { CENTER };
        if let Node::Vertical(s) = &mut self.dock[center] {
            s.fraction = after[0];
        }
        if let Node::Horizontal(s) = &mut self.dock[ROOT] {
            s.fraction = after[1];
        }
        if let Node::Horizontal(s) = &mut self.dock[WORK] {
            s.fraction = after[2];
        }
        self.geometry.size = size;
        Some(after)
    }

    fn standard_splits(&self) -> Option<[f32; 3]> {
        let compact = self.geometry.compact;
        let center = if compact { WORK } else { CENTER };
        let hierarchy = if compact { center.right_node() } else { WORK.left_node() };
        if drawer(&self.dock)? != center.right_node()
            || self.dock.find_tab(&Tab::SceneView)?.node_path() != center.left_node()
            || self.dock.find_tab(&Tab::Hierarchy)?.node_path() != hierarchy
            || self.dock.find_tab(&Tab::Inspector)?.node_path() != ROOT.right_node()
            || (!compact && self.dock.leaf(hierarchy).ok()?.tabs.len() != 1)
        {
            return None;
        }
        let Node::Horizontal(side) = self.dock.node(ROOT).ok()? else { return None };
        let Node::Vertical(top) = self.dock.node(center).ok()? else { return None };
        let tree = match self.dock.node(WORK).ok()? {
            Node::Horizontal(split) => split.fraction,
            Node::Vertical(_) if compact => 0.,
            _ => return None,
        };
        Some([top.fraction, side.fraction, tree])
    }

    pub(super) fn resized_splits(&mut self, before: Option<[f32; 3]>) {
        let (Some(before), Some(after)) = (before, self.standard_splits()) else { return };
        let prefs = &mut self.geometry.preferences;
        let size = self.geometry.size;
        if before[0] != after[0] {
            prefs.drawer_height = ((1.0 - after[0]) * size.y).round() as u16;
        }
        if before[1] != after[1] {
            let width = ((1.0 - after[1]) * size.x).round() as u16;
            if self.geometry.assistant_side {
                self.geometry.assistant_width = width;
            } else {
                prefs.sidebar_width = width;
            }
        }
        if before[2] != after[2] && !self.geometry.compact {
            prefs.hierarchy_width = (after[2] * after[1] * size.x).round() as u16;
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
            Tab::Doc(_)
                | Tab::Asset(_)
                | Tab::SceneView
                | Tab::MaterialPreview
                | Tab::AnimationPreview
                | Tab::StateGraph
                | Tab::ParticlePreview
                | Tab::Viewport
                | Tab::Start
        )
        .then_some(tab)
    }

    pub(super) fn editing_scene_visible(&self) -> bool {
        [Tab::SceneView, Tab::MaterialPreview, Tab::AnimationPreview, Tab::StateGraph, Tab::ParticlePreview]
            .iter()
            .any(|tab| tab_visible(&self.dock, tab))
    }

    pub(super) fn editing_tab(&self) -> Option<Tab> {
        let visible = |tab: &Tab| {
            matches!(
                tab,
                Tab::Doc(_)
                    | Tab::Asset(_)
                    | Tab::SceneView
                    | Tab::MaterialPreview
                    | Tab::AnimationPreview
                    | Tab::StateGraph
                    | Tab::ParticlePreview
                    | Tab::Start
            ) && tab_visible(&self.dock, tab)
        };
        if let Some(tab) = self.work_tab().filter(|tab| visible(tab)) {
            return Some(tab.clone());
        }
        if self.scene_focus {
            if let Some(tab @ (Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview)) = self.focused_work()
            {
                return Some(tab.clone());
            }
            if let Some(tab) = [Tab::SceneView, Tab::MaterialPreview, Tab::AnimationPreview, Tab::StateGraph, Tab::ParticlePreview]
                .into_iter()
                .find(visible)
            {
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

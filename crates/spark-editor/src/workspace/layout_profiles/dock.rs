//! Only the arrangement crosses project boundaries. Never serialize Tab, egui state,
//! absolute coordinates, file names, inspector targets or a document's contents.
use std::collections::{HashSet, VecDeque};

use egui_dock::{DockState, Node, NodeIndex, SurfaceIndex, Tree};
use serde::{Deserialize, Serialize};

use super::super::{Tab, Workspace, default_layout};
use super::fit::{Fit, relative};
use crate::settings::{Settings, WorkspaceLayout};

// Stable, language-independent keys. Files and asset previews bind to the *current*
// tab strip, in the same surface/leaf/tab order in which the dock enumerates it.
const PANELS: &[(&str, Tab)] = &[
    ("start", Tab::Start),
    ("scene", Tab::SceneView),
    ("game", Tab::Viewport),
    ("hierarchy", Tab::Hierarchy),
    ("inspector", Tab::Inspector),
    ("project", Tab::Explorer),
    ("console", Tab::Console),
    ("history", Tab::History),
    ("problems", Tab::Problems),
    ("debug", Tab::Debug),
    ("debugger", Tab::Debugger),
    ("git", Tab::Git),
    ("collab", Tab::Collab),
    ("packages", Tab::Packages),
    ("profiler", Tab::Profiler),
    ("timeline", Tab::Timeline),
    ("live", Tab::Scene),
    ("material", Tab::MaterialPreview),
    ("animation", Tab::AnimationPreview),
    ("states", Tab::StateGraph),
    ("particles", Tab::ParticlePreview),
    ("assistant", Tab::Assistant),
];

/// A panel of an extension keeps its place, whether the extension runs next time or not.
const EXTENSION: &str = "extension:";

fn file(tab: &Tab) -> bool {
    matches!(tab, Tab::Doc(_) | Tab::Asset(_))
}

fn slot(tab: &Tab) -> Option<String> {
    if file(tab) {
        return Some("document".into());
    }
    if let Tab::Extension(key) = tab {
        return Some(format!("{EXTENSION}{key}"));
    }
    PANELS.iter().find(|(_, panel)| panel == tab).map(|(key, _)| (*key).to_owned())
}

#[derive(Serialize, Deserialize)]
struct Profile {
    version: u8,
    preferences: WorkspaceLayout,
    surfaces: Vec<Board>,
}

// Breadth first, without vacant nodes. No raw indices into egui's sparse binary tree.
#[derive(Serialize, Deserialize)]
struct Board {
    window: Option<[u16; 4]>,
    nodes: Vec<Part>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Part {
    Split { vertical: bool, share: u16 },
    Tabs { slots: Vec<String>, active: usize, hidden: bool },
}

// egui_dock allocates a complete binary tree. Bound depth, not just the input byte count.
const MAX_LEVEL: usize = 10;
const MAX_SURFACES: usize = 32;
const MAX_PARTS: usize = 255;

/// Traverse the same breadth-first split records as populate, without opening any tabs.
pub(super) fn preview(ui: &mut eframe::egui::Ui, snapshot: &toml::Value) {
    use crate::{i18n::t, theme};
    use eframe::egui::{self, vec2};
    let Ok(profile) = snapshot.clone().try_into::<Profile>() else {
        return;
    };
    let Some(main) = profile.surfaces.first() else {
        return;
    };
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 78.), egui::Sense::hover());
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 4., theme::INPUT_BG);
    let bounds = egui::Rect::from_center_size(area.center(), vec2((area.width() - 12.).clamp(1., 184.), 68.));
    let mut queue = VecDeque::from([bounds]);
    let mut count = 0;
    for part in main.nodes.iter().take(MAX_PARTS) {
        let Some(rect) = queue.pop_front() else {
            break;
        };
        match part {
            Part::Split { vertical, share } => {
                let mut a = rect;
                let mut b = rect;
                let fraction = f32::from(*share).clamp(1., 999.) / 1000.;
                if *vertical {
                    a.max.y += rect.height() * (fraction - 1.);
                    b.min.y = a.max.y;
                } else {
                    a.max.x += rect.width() * (fraction - 1.);
                    b.min.x = a.max.x;
                }
                queue.extend([a, b]);
            }
            Part::Tabs { slots, active, .. } => {
                count += 1;
                let leaf = rect.shrink(1.5);
                if leaf.width() < 2. || leaf.height() < 3. {
                    continue;
                }
                let main = matches!(
                    slots.get(*active).map(String::as_str),
                    Some("scene" | "game" | "document" | "material" | "animation" | "particles")
                );
                painter.rect_filled(leaf, 2., if main { theme::ACCENT.gamma_multiply(0.26) } else { theme::RAISED });
                let mut tab = leaf;
                tab.max.y += 3. - leaf.height();
                tab.max.x = leaf.left() + (leaf.width() * 0.55).min(28.);
                painter.rect_filled(tab, 1., if main { theme::ACCENT } else { theme::TEXT_FAINT });
            }
        }
    }
    if area.width() > 380. {
        painter.text(
            area.left_center() + vec2(12., 0.),
            egui::Align2::LEFT_CENTER,
            format!("{} · {count}", t("sections.regions")),
            egui::FontId::proportional(12.),
            theme::TEXT_DIM,
        );
    }
}

impl Board {
    fn capture(tree: &Tree<Tab>, window: Option<[u16; 4]>) -> Option<Self> {
        let mut nodes = Vec::new();
        for (index, node) in tree.iter().enumerate() {
            if !node.is_empty() && (NodeIndex(index).level() > MAX_LEVEL || nodes.len() >= MAX_PARTS) {
                return None;
            }
            nodes.push(match node {
                Node::Empty => continue,
                Node::Leaf(group) => Part::Tabs {
                    slots: group.tabs.iter().map(slot).collect::<Option<_>>()?,
                    active: group.active.0,
                    hidden: group.tab_bar_hidden,
                },
                Node::Horizontal(split) | Node::Vertical(split) => {
                    Part::Split { vertical: node.is_vertical(), share: (split.fraction * 1000.0).round().clamp(1.0, 999.0) as u16 }
                }
            });
        }
        (!nodes.is_empty()).then_some(Self { window, nodes })
    }

    fn populate(self, tree: &mut Tree<Tab>, files: &mut VecDeque<Tab>, seen: &mut HashSet<Tab>) -> Option<()> {
        if self.nodes.len() > MAX_PARTS {
            return None;
        }
        let mut queue = VecDeque::from([NodeIndex::root()]);
        for part in self.nodes {
            let at = queue.pop_front()?;
            match part {
                Part::Split { vertical, share } => {
                    if at.level() >= MAX_LEVEL || !(1..1000).contains(&share) {
                        return None;
                    }
                    let fraction = f32::from(share) / 1000.0;
                    // The marker is replaced by the corresponding group before the dock can be installed.
                    let marker = vec![Tab::Start];
                    queue.extend(if vertical { tree.split_below(at, fraction, marker) } else { tree.split_right(at, fraction, marker) });
                }
                Part::Tabs { slots, active, hidden } => {
                    if active >= slots.len() {
                        return None;
                    }
                    let group = tree.leaf_mut(at).ok()?;
                    group.tabs.clear();
                    for (i, key) in slots.into_iter().enumerate() {
                        let tab = if key == "document" {
                            let Some(tab) = files.pop_front() else { continue };
                            tab
                        } else {
                            let tab = match key.strip_prefix(EXTENSION) {
                                Some(panel) => Tab::Extension(panel.to_owned()),
                                None => PANELS.iter().find(|(name, _)| *name == key)?.1.clone(),
                            };
                            if !seen.insert(tab.clone()) {
                                return None;
                            }
                            tab
                        };
                        if i == active {
                            group.active.0 = group.tabs.len();
                        }
                        group.tabs.push(tab);
                    }
                    group.tab_bar_hidden = hidden && group.tabs.len() == 1 && !file(&group.tabs[0]);
                }
            }
        }
        queue.is_empty().then_some(())
    }
}

impl Workspace {
    pub(in crate::workspace) fn layout_snapshot(&self) -> Option<toml::Value> {
        let bounds = self.dock.main_surface().root_node()?.rect()?;
        let mut surfaces = Vec::new();
        for (index, surface) in self.dock.iter_surfaces_indexed() {
            let Some(tree) = surface.node_tree() else { continue };
            let window = (!index.is_main()).then(|| relative(tree, bounds));
            surfaces.push(Board::capture(tree, window)?);
        }
        if surfaces.len() > MAX_SURFACES {
            return None;
        }
        toml::Value::try_from(Profile { version: 1, preferences: self.layout_preferences(), surfaces }).ok()
    }

    /// Build and validate the whole replacement away from the live dock. A malformed
    /// profile cannot strand a dirty document or move the target of Save/Undo.
    pub(in crate::workspace) fn apply_layout(&mut self, settings: &Settings, name: &str) -> bool {
        let Some(profile) = settings.layout_profiles.get(name).and_then(|v| v.clone().try_into::<Profile>().ok()) else { return false };
        let preferences = profile.preferences;
        let Some((dock, fit)) = profile.bind(&self.dock) else { return false };
        let target = self.work_tab().cloned().unwrap_or(Tab::SceneView);
        self.dock = dock;
        self.dock_lang = None;
        self.layout_fit = Some(fit);
        self.viewport.maximized = false;
        self.restore_layout(preferences);
        self.show_tab(target);
        true
    }
}

impl Profile {
    fn bind(self, current: &DockState<Tab>) -> Option<(DockState<Tab>, Fit)> {
        if self.version != 1 || self.surfaces.is_empty() || self.surfaces.len() > MAX_SURFACES {
            return None;
        }
        let mut dock = DockState::new(vec![Tab::Start]);
        let mut seen = HashSet::new();
        let mut fit = Fit::default();
        let mut files = current.iter_all_tabs().filter(|(_, tab)| file(tab)).map(|(_, tab)| tab.clone()).collect::<VecDeque<_>>();
        for (i, board) in self.surfaces.into_iter().enumerate() {
            let index = match (i, board.window) {
                (0, None) => SurfaceIndex::main(),
                (0, Some(_)) | (_, None) => return None,
                (_, Some(rect)) => {
                    let index = dock.add_window(vec![Tab::Start]);
                    fit.windows.insert(index, rect);
                    index
                }
            };
            board.populate(&mut dock[index], &mut files, &mut seen)?;
        }
        if default_layout().iter_all_tabs().any(|(_, tab)| !seen.contains(tab)) {
            return None;
        }
        // Fewer files than in the saved arrangement: remove empty document-only leaves
        // and windows, recomputing the next path after each promotion of its sibling.
        loop {
            let empty = dock.iter_leaves().find(|(_, group)| group.tabs.is_empty()).map(|(at, _)| at);
            let Some(at) = empty else { break };
            dock.remove_leaf(at);
        }
        if dock.main_surface().is_empty() {
            return None;
        }
        // Surplus files and open studios (including pending material edits) stay available.
        let center = dock.find_tab_from(file).or_else(|| dock.find_tab(&Tab::SceneView))?.node_path();
        let group = dock.leaf_mut(center).ok()?;
        group.tabs.extend(files);
        for (_, tab) in current.iter_all_tabs() {
            if matches!(tab, Tab::MaterialPreview | Tab::AnimationPreview | Tab::Start) && !seen.contains(tab) {
                group.tabs.push(tab.clone());
            }
        }
        if group.tabs.len() > 1 {
            group.tab_bar_hidden = false;
        }
        Some((dock, fit))
    }
}

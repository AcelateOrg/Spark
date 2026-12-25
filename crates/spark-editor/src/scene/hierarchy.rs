//! The Hierarchy panel: the tree of the nodes of a [`SceneDocument`].
//!
//! The panel owns only view state (what is expanded, the search text, a rename in progress). Everything it changes
//! goes through the document, so each action is one undo step; what the document rejects becomes a
//! [`SceneEvent::Error`].
//!
//! A scene can have many thousands of nodes, so the tree is flattened once per frame into the list of visible
//! [`Row`]s and only the rows inside the scroll viewport are drawn. The flattening, the search filter and the
//! drop-position maths are free functions, tested without a window.

use std::collections::HashSet;
use std::path::Path;

use eframe::egui::{self, Align, Color32, FontId, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use engine::{NodeId, Vec3};
use spark_reflect::Value;

use super::document::{NewNode, NodeKind, PrefabRole, SceneDocument};
use super::view::{AssetKind, assign, attach_script, game_file, refusal};
use super::{AssetDrag, SceneEvent};
use crate::dnd::{self, Verb};
use crate::i18n::{t, tf};
use crate::keys::{self, Cmd};
use crate::theme;

const ROW: f32 = 25.0;
const INDENT: f32 = 16.0;
/// The width of the visibility toggle at the right edge of a row.
const EYE: f32 = 26.0;

/// Use the recipe, not the name: a renamed sphere and an imported model keep their symbols.
/// Borrow the source instead of cloning potentially large triangle lists for every painted row.
pub fn kind_icon(doc: &SceneDocument, id: &NodeId) -> (&'static str, Color32) {
    use engine::{LightKind, MeshSource};
    use theme::icon;

    let object = || doc.object(id).and_then(|oid| doc.world.scene.get(oid));
    match doc.node_kind(id) {
        NodeKind::Camera => (icon::CAMERA, theme::component_color("camera")),
        NodeKind::Light => {
            let spot = object().and_then(|node| node.light).is_some_and(|l| matches!(l.kind, LightKind::Spot { .. }));
            (if spot { icon::SPOT_LIGHT } else { icon::POINT_LIGHT }, theme::WARN)
        }
        NodeKind::Prefab => (icon::PREFAB, theme::INFO),
        NodeKind::Mesh => {
            let glyph = match object().and_then(|node| node.mesh).map(|mesh| doc.world.assets.mesh_source(mesh)) {
                Some(MeshSource::Sphere { .. }) => icon::SPHERE,
                Some(MeshSource::Cylinder { .. }) => icon::CYLINDER,
                Some(MeshSource::Plane { .. }) => icon::PLANE,
                Some(MeshSource::Quad { .. }) => icon::QUAD,
                Some(MeshSource::Asset { .. } | MeshSource::AssetLod { .. } | MeshSource::Triangles { .. }) => icon::MODEL,
                _ => icon::CUBE,
            };
            (glyph, theme::component_color("mesh"))
        }
        NodeKind::Empty => object()
            .and_then(|node| {
                Some(if node.water.is_some() {
                    (icon::WATER, theme::component_color("water"))
                } else if node.foliage.is_some() {
                    (icon::FOLIAGE, theme::component_color("foliage"))
                } else if node.terrain_spec.is_some() {
                    (icon::TERRAIN, theme::component_color("terrain"))
                } else {
                    return None;
                })
            })
            .unwrap_or((icon::EMPTY, theme::TEXT_DIM)),
    }
}

/// A drag belongs to one document revision and one selection. Cache only
/// feedback for its last destination; the actual move still validates again.
pub struct NodeDrag {
    scene: std::path::PathBuf,
    revision: u64,
    selection: Vec<NodeId>,
    pub ids: Vec<NodeId>,
    preview: std::sync::Mutex<Option<MovePreview>>,
}

struct MovePreview {
    parent: Option<NodeId>,
    reason: Option<String>,
}

impl NodeDrag {
    fn new(doc: &SceneDocument, ids: Vec<NodeId>) -> Self {
        Self { scene: doc.path().into(), revision: doc.revision(), selection: doc.selection().to_vec(), ids, preview: Default::default() }
    }

    fn reason(&self, doc: &SceneDocument, parent: Option<&NodeId>) -> Option<String> {
        if self.scene != doc.path() || self.revision != doc.revision() || self.selection != doc.selection() {
            return Some(t("hierarchy.selection_changed").into());
        }
        let mut cached = self.preview.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = &*cached
            && last.parent.as_ref() == parent
        {
            return last.reason.clone();
        }
        let reason = doc.move_error(&self.ids, parent);
        *cached = Some(MovePreview { parent: parent.cloned(), reason: reason.clone() });
        reason
    }

    /// An invalid row still consumes its release. Otherwise the background
    /// could interpret it as a valid request to detach the whole selection.
    fn offer(
        &self,
        doc: &SceneDocument,
        response: &egui::Response,
        parent: Option<NodeId>,
        index: Option<usize>,
        actions: &mut Vec<Action>,
    ) -> bool {
        let reason = self.reason(doc, parent.as_ref());
        if let Some(message) = &reason {
            response.ctx.set_cursor_icon(egui::CursorIcon::NotAllowed);
            // Hovered is always false while dragging. Show the cursor
            // immediately but respect the normal tooltip delay for the text.
            let delay = response.ctx.global_style().interaction.tooltip_delay;
            let wait = delay - response.ctx.input(|i| i.pointer.time_since_last_movement());
            if wait > 0. {
                response.ctx.request_repaint_after_secs(wait);
            } else {
                egui::Tooltip::for_widget(response).at_pointer().show(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(message).color(theme::WARN)).wrap());
                });
            }
        }
        let valid = reason.is_none();
        match (&reason, &parent) {
            (Some(message), _) => dnd::hint(&response.ctx, Verb::No, message.clone()),
            (None, Some(id)) => dnd::hint(&response.ctx, Verb::Move, tf("drop.into", &[("name", &doc.display_name(id))])),
            (None, None) => dnd::hint(&response.ctx, Verb::Move, t("drop.to_root")),
        }
        if response.dnd_release_payload::<NodeDrag>().is_some() {
            actions.push(match reason {
                Some(error) => Action::InvalidDrop(error),
                None => Action::Move { ids: self.ids.clone(), parent, index },
            });
        }
        valid
    }
}

/// One visible line of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: NodeId,
    pub depth: usize,
    /// The parent node (`None` for a root) and the position among its children: where a drop next to this row goes.
    pub parent: Option<NodeId>,
    pub index: usize,
    pub has_children: bool,
    /// Whether the children are shown (always `false` without children and in a filtered list).
    pub open: bool,
}

/// The tree as the list of visible rows, top to bottom: the children of a node follow it when `is_open(id, depth)`.
pub fn build_rows(doc: &SceneDocument, is_open: impl Fn(&NodeId, usize) -> bool) -> Vec<Row> {
    let mut rows = Vec::new();
    // An explicit stack: a scene may be nested deeper than the call stack likes.
    let mut stack: Vec<(NodeId, usize, Option<NodeId>, usize)> =
        doc.roots().into_iter().enumerate().rev().map(|(i, id)| (id, 0, None, i)).collect();
    while let Some((id, depth, parent, index)) = stack.pop() {
        let children = doc.children(&id);
        let has_children = !children.is_empty();
        let open = has_children && is_open(&id, depth);
        if open {
            stack.extend(children.into_iter().enumerate().rev().map(|(i, c)| (c, depth + 1, Some(id.clone()), i)));
        }
        rows.push(Row { id, depth, parent, index, has_children, open });
    }
    rows
}

/// Every node whose name matches `needle`, in document order, as a flat list (a search result has no tree).
pub fn filter_rows(doc: &SceneDocument, needle: &str) -> Vec<Row> {
    let needle = needle.trim().to_lowercase();
    let mut rows = build_rows(doc, |_, _| true);
    let component = needle.strip_prefix("type:").and_then(|key| engine::registry::registry().component(key.trim()));
    rows.retain(|r| {
        if let Some(component) = component {
            return doc.object(&r.id).is_some_and(|o| (component.get)(&doc.world.scene[o]).is_some());
        }
        let name = doc.name(&r.id);
        if matches(&name, r.id.as_ref(), &needle) {
            return true;
        }
        if !needle.contains('/') {
            return false;
        }
        let mut segments = vec![doc.display_name(&r.id)];
        let mut parent = doc.parent(&r.id);
        while let Some(p) = parent {
            segments.push(doc.display_name(&p));
            parent = doc.parent(&p);
        }
        segments.reverse();
        segments.join("/").to_lowercase().contains(&needle)
    });
    let exact = needle.trim_start_matches('#');
    rows.sort_by_key(|r| r.id.as_ref().to_lowercase() != exact);
    for r in &mut rows {
        r.depth = 0;
        r.has_children = false;
        r.open = false;
    }
    rows
}

/// A copied ID with a hash is an exact lookup. Unqualified terms also match display names.
pub fn matches(name: &str, id: &str, needle_lower: &str) -> bool {
    let id = id.to_lowercase();
    if let Some(key) = needle_lower.strip_prefix('#') {
        return id == key;
    }
    needle_lower.is_empty()
        || name.to_lowercase().contains(needle_lower)
        || id == needle_lower
        || (name.is_empty() && id.contains(needle_lower))
}

/// Where on a row something is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropZone {
    /// The top quarter: insert before the row.
    Before,
    /// The middle: make it a child of the row.
    On,
    /// The bottom quarter: insert after the row.
    After,
}

pub fn drop_zone(row_top: f32, row_height: f32, pointer_y: f32) -> DropZone {
    let f = (pointer_y - row_top) / row_height.max(1.0);
    if f < 0.25 {
        DropZone::Before
    } else if f > 0.75 {
        DropZone::After
    } else {
        DropZone::On
    }
}

/// The new parent and the position among its children for a drop on `row` (`index` `None` = at the end).
pub fn drop_target(row: &Row, zone: DropZone) -> (Option<NodeId>, Option<usize>) {
    match zone {
        DropZone::Before => (row.parent.clone(), Some(row.index)),
        DropZone::On => (Some(row.id.clone()), None),
        // Below an open node the next line is its first child: the insertion line promises that place.
        DropZone::After if row.open => (Some(row.id.clone()), Some(0)),
        DropZone::After => (row.parent.clone(), Some(row.index + 1)),
    }
}

/// The index to give [`SceneDocument::reparent`] for "insert before the sibling that is at `index` now": the
/// document counts positions after the moved nodes left their old place, so the moved nodes that sit before the
/// insertion point among the same siblings do not count.
pub fn insertion_index(siblings: &[NodeId], moved: &[NodeId], index: usize) -> usize {
    let before = siblings.iter().take(index).filter(|s| moved.contains(s)).count();
    index - before.min(index)
}

/// The game path (`prefabs/door.prefab`, forward slashes) of a dragged file, when it is a prefab inside the game.
pub fn prefab_game_path(root: &Path, file: &Path) -> Option<String> {
    if !file.extension().is_some_and(|e| e.eq_ignore_ascii_case("prefab")) {
        return None;
    }
    let rel = file.strip_prefix(root).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// An inline rename in progress.
struct Rename {
    id: NodeId,
    text: String,
    /// The text field still has to take the keyboard focus (the first frame).
    focus: bool,
}

/// What the user did this frame. Collected while drawing and applied afterwards, so the rows of one frame all show
/// the same state of the document.
enum Action {
    Select(NodeId),
    Toggle(NodeId),
    Range(NodeId),
    ClearSelection,
    Focus(NodeId),
    Reveal(NodeId),
    Script(NodeId),
    SetOpen(NodeId, usize, bool),
    EditorVisibility(NodeId, bool),
    SetVisible(NodeId, bool),
    Create(NewNode, Option<NodeId>),
    Duplicate,
    StartRename(NodeId),
    Rename(NodeId, String),
    Delete,
    MoveToRoot,
    InvalidDrop(String),
    Move {
        ids: Vec<NodeId>,
        parent: Option<NodeId>,
        index: Option<usize>,
    },
    /// Project files dropped on a node or on the empty space.
    Files {
        files: Vec<std::path::PathBuf>,
        target: Option<NodeId>,
    },
    Branch(NodeId, bool),
    Lock(NodeId, bool),
    Command(Cmd),
    /// Save the node as a prefab file and make it an instance of it.
    MakePrefab(NodeId),
}

/// The Hierarchy panel of the scene editor.
#[derive(Default)]
pub struct HierarchyPanel {
    /// Open nodes below the roots. Roots are open by default, so for them the closed ones are remembered instead
    /// (two sets rather than one "toggled" set: a node keeps its state when it moves to or from the root).
    expanded: HashSet<NodeId>,
    collapsed_roots: HashSet<NodeId>,
    // Expansion changes invalidate this explicitly. Selection/hover never rebuild a large scene.
    cached_rows: Option<(std::path::PathBuf, u64, String, Vec<Row>)>,
    filter: String,
    previous_filter: Option<String>,
    /// The whole tree is one tab stop, not one per currently painted row.
    tree_focus: Option<egui::Id>,
    renaming: Option<Rename>,
    /// A node to scroll to on the next frame (set by [`HierarchyPanel::reveal`]).
    scroll_to: Option<NodeId>,
}

impl HierarchyPanel {
    pub(crate) fn editing(&self) -> bool {
        self.renaming.is_some()
    }

    /// Starts the inline rename of a node (F2).
    pub fn start_rename(&mut self, id: NodeId) {
        self.filter.clear();
        self.renaming = Some(Rename { id, text: String::new(), focus: true });
    }

    /// Expands the ancestors of a node and scrolls to it (after a pick in the scene view).
    pub fn reveal(&mut self, doc: &SceneDocument, id: &NodeId) {
        let mut cur = doc.parent(id);
        while let Some(p) = cur {
            self.open(&p);
            cur = doc.parent(&p);
        }
        self.scroll_to = Some(id.clone());
    }

    fn is_open(&self, id: &NodeId, depth: usize) -> bool {
        if depth == 0 { !self.collapsed_roots.contains(id) } else { self.expanded.contains(id) }
    }

    /// Opens a node wherever it is in the tree.
    fn open(&mut self, id: &NodeId) {
        self.cached_rows = None;
        self.expanded.insert(id.clone());
        self.collapsed_roots.remove(id);
    }

    fn set_open(&mut self, id: NodeId, depth: usize, open: bool) {
        self.cached_rows = None;
        if depth == 0 {
            if open {
                self.collapsed_roots.remove(&id);
            } else {
                self.collapsed_roots.insert(id);
            }
        } else if open {
            self.expanded.insert(id);
        } else {
            self.expanded.remove(&id);
        }
    }

    pub fn owns_keyboard(&self, ctx: &egui::Context) -> bool {
        self.tree_focus.is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    /// The scene document remains the sole source of both primary and multi-selection.
    /// No commands can affect hidden rows while a filter is active.
    fn navigate(&mut self, ui: &egui::Ui, doc: &SceneDocument, rows: &[Row], actions: &mut Vec<Action>) {
        let pressed = ui.input_mut(|input| {
            [Key::ArrowDown, Key::ArrowUp, Key::Home, Key::End, Key::ArrowLeft, Key::ArrowRight, Key::Enter, Key::Space]
                .into_iter()
                .find(|k| input.consume_key(Modifiers::NONE, *k))
        });
        // Changing nodes that the filter hides would be a surprise.
        let all_shown = || {
            let shown: HashSet<_> = rows.iter().map(|r| &r.id).collect();
            (doc.selection().len() == 1 && self.filter.trim().is_empty()) || doc.selection().iter().all(|s| shown.contains(s))
        };
        for cmd in [Cmd::Rename, Cmd::Duplicate, Cmd::Delete] {
            if ui.input_mut(|i| keys::pressed(i, cmd))
                && let Some(id) = doc.primary()
                && (cmd == Cmd::Rename || all_shown())
            {
                actions.push(match cmd {
                    Cmd::Rename => Action::StartRename(id.clone()),
                    Cmd::Duplicate => Action::Duplicate,
                    _ => Action::Delete,
                });
            }
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::ArrowDown) || i.consume_key(Modifiers::SHIFT, Key::ArrowUp)) {
            let down = ui.input(|i| i.key_down(Key::ArrowDown));
            if let Some(at) = doc.primary().and_then(|id| rows.iter().position(|row| &row.id == id)) {
                let next = if down { (at + 1).min(rows.len() - 1) } else { at.saturating_sub(1) };
                self.scroll_to = Some(rows[next].id.clone());
                actions.push(Action::Range(rows[next].id.clone()));
            }
            return;
        }
        let Some(key) = pressed else { return };
        if rows.is_empty() {
            return;
        }
        let current = doc.primary().and_then(|id| rows.iter().position(|row| &row.id == id));
        let next = match key {
            Key::Home => 0,
            Key::End => rows.len() - 1,
            Key::ArrowUp => current.map_or(rows.len() - 1, |i| i.saturating_sub(1)),
            Key::ArrowDown => current.map_or(0, |i| (i + 1).min(rows.len() - 1)),
            Key::Enter | Key::Space if current.is_none() => 0,
            _ => {
                let Some(i) = current else { return };
                let row = &rows[i];
                let id = row.id.clone();
                match key {
                    Key::ArrowRight if row.has_children && !row.open => actions.push(Action::SetOpen(id, row.depth, true)),
                    Key::ArrowLeft if row.open => actions.push(Action::SetOpen(id, row.depth, false)),
                    Key::ArrowRight if row.open && row.has_children => {
                        if let Some(child) = rows.get(i + 1) {
                            self.scroll_to = Some(child.id.clone());
                            actions.push(Action::Select(child.id.clone()));
                        }
                    }
                    Key::ArrowLeft if self.filter.trim().is_empty() => {
                        if let Some(parent) = &row.parent {
                            self.scroll_to = Some(parent.clone());
                            actions.push(Action::Select(parent.clone()));
                        }
                    }
                    Key::Enter => actions.push(Action::Focus(id)),
                    Key::Space => actions.push(Action::Select(id)),
                    _ => {}
                }
                return;
            }
        };
        self.scroll_to = Some(rows[next].id.clone());
        actions.push(Action::Select(rows[next].id.clone()));
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, failed: &HashSet<NodeId>, events: &mut Vec<SceneEvent>) {
        let mut actions = Vec::new();
        let panel_id = ui.id().with(("hierarchy", doc.path()));
        if let Some((name, count, remaining)) = doc.recent_deletion() {
            ui.ctx().request_repaint_after(remaining);
            let text = format!("{} · {name} ({count})", t("studio.removed"));
            let undo = ui
                .horizontal(|ui| {
                    let width = (ui.available_width() - 86.).max(1.);
                    ui.add_sized([width, 24.], egui::Label::new(egui::RichText::new(&text).color(theme::WARN)).truncate())
                        .on_hover_text(&text);
                    ui.button(t("scene.undo")).on_hover_text(Cmd::Undo.keys()).clicked()
                })
                .inner;
            if undo && let Err(error) = doc.undo() {
                events.push(SceneEvent::Error(error));
            }
        }
        let search = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let add = theme::icon_button(ui, theme::icon::PLUS, false, t("hierarchy.create"));
                egui::Popup::menu(&add).show(|ui| create_items(ui, None, &mut actions));
                let reveal = !self.filter.is_empty() && doc.primary().is_some() && ui.available_width() >= 112.0;
                let restore = self.filter.is_empty() && self.previous_filter.is_some() && ui.available_width() >= 112.0;
                let response = theme::search_field(
                    ui,
                    &mut self.filter,
                    t("hierarchy.search"),
                    ui.available_width() - if reveal || restore { 28.0 } else { 0.0 },
                );
                if response.changed() {
                    self.previous_filter = None;
                } else if restore
                    && theme::icon_button_sized(ui, theme::icon::ARROW_LEFT, false, t("hierarchy.return_results"), 24.0).clicked()
                {
                    self.filter = self.previous_filter.take().unwrap_or_default();
                    self.scroll_to = doc.primary().cloned();
                }
                if reveal
                    && theme::icon_button_sized(ui, theme::icon::LOCAL, false, t("hierarchy.restore_selection"), 24.0).clicked()
                    && let Some(id) = doc.primary()
                {
                    actions.push(Action::Reveal(id.clone()));
                }
                response
            })
            .inner;
        if search.changed()
            && self.filter.is_empty()
            && let Some(id) = doc.primary()
        {
            self.reveal(doc, id);
        }
        ui.add_space(4.0);

        // A rename starts with the current name; the node may be gone by now (undo).
        if let Some(r) = &mut self.renaming {
            if doc.object(&r.id).is_none() {
                self.renaming = None;
            } else if r.focus && r.text.is_empty() {
                r.text = doc.name(&r.id);
            }
        }

        let filtering = !self.filter.trim().is_empty();
        let (path, revision, query, rows) = self
            .cached_rows
            .take()
            .filter(|(path, revision, query, _)| path == doc.path() && *revision == doc.revision() && query == &self.filter)
            .unwrap_or_else(|| {
                let rows = if filtering { filter_rows(doc, &self.filter) } else { build_rows(doc, |id, depth| self.is_open(id, depth)) };
                (doc.path().into(), doc.revision(), self.filter.clone(), rows)
            });

        // The empty space of the panel: made before the rows, so the rows are on top of it.
        let mut expand_tree = None;
        if ui.available_height() > 112. {
            let name = doc.path().file_name().unwrap_or_default().to_string_lossy();
            let tree = !filtering && ui.available_width() >= 148. && rows.iter().any(|r| r.has_children);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.;
                let w = ui.available_width() - if tree { 28. } else { 0. };
                ui.allocate_ui_with_layout(vec2(w, 26.), egui::Layout::top_down(Align::Min), |ui| {
                    ui.set_width(w);
                    theme::panel_header(
                        ui,
                        if filtering { theme::icon::SEARCH } else { theme::icon::SCENE },
                        &name,
                        &rows.len().to_string(),
                        theme::INFO,
                    );
                });
                if tree {
                    let closed = rows.iter().any(|r| r.has_children && !r.open);
                    let (glyph, label) = if closed {
                        (theme::icon::CARET_RIGHT, "sections.expand_all")
                    } else {
                        (theme::icon::CARET_DOWN, "sections.collapse_all")
                    };
                    if theme::icon_button_sized(ui, glyph, false, t(label), 26.).clicked() {
                        expand_tree = Some(closed);
                    }
                }
            });
        }
        let list_rect = ui.available_rect_before_wrap();
        let background = ui.interact(list_rect, panel_id.with("background"), Sense::click());
        self.tree_focus = Some(background.id);
        let valid = ui.is_enabled() && self.renaming.is_none() && !egui::Popup::is_any_open(ui.ctx());
        if valid && search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(row) = rows.first() {
                actions.push(Action::Reveal(row.id.clone()));
                background.request_focus();
            }
        } else if valid && background.has_focus() && !ui.ctx().text_edit_focused() {
            self.navigate(ui, doc, &rows, &mut actions);
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    background.id,
                    egui::EventFilter { vertical_arrows: true, horizontal_arrows: true, ..Default::default() },
                )
            });
        }
        let focused = background.has_focus();
        if focused && doc.primary().is_none() {
            theme::focus_ring(ui, list_rect);
        }

        ui.spacing_mut().item_spacing.y = 0.0;
        let row_height = if filtering { 44. } else { ROW };
        let mut area = egui::ScrollArea::vertical().id_salt((panel_id, filtering)).auto_shrink([false, false]);
        if let Some(i) = self.scroll_to.take().and_then(|id| rows.iter().position(|r| r.id == id)) {
            area = area.vertical_scroll_offset((i as f32 * row_height - (list_rect.height() - row_height) * 0.5).max(0.0));
        }
        let mut renaming = self.renaming.take();
        let mut rename_done = false;
        // A drop that a row took must not also count as a drop on the empty space behind it.
        let mut row_took_drop = false;
        let mut unfold = None;
        area.show_rows(ui, row_height, rows.len(), |ui, range| {
            dnd::autoscroll(ui, list_rect);
            if rows.is_empty() {
                ui.add_space(6.0);
                ui.vertical_centered(|ui| {
                    if filtering {
                        theme::symbol_label(ui, theme::icon::SEARCH, 22., theme::TEXT_FAINT);
                        ui.colored_label(theme::TEXT_DIM, t("hierarchy.no_results"));
                        if ui.button(t("asset_browser.clear")).clicked() {
                            self.filter.clear();
                            self.previous_filter = None;
                            if let Some(id) = doc.primary() {
                                self.reveal(doc, id);
                            }
                        }
                    } else {
                        let add = ui.button(format!("{}  {}", theme::icon::PLUS, t("hierarchy.create_here")));
                        egui::Popup::menu(&add).show(|ui| create_items(ui, None, &mut actions));
                    }
                });
            }
            for row in &rows[range] {
                let ctx = RowCtx { doc, failed, filtering, panel_id, focused };
                let editing = renaming.as_mut().filter(|r| r.id == row.id);
                let out = draw_row(ui, &ctx, row, editing, &mut actions);
                rename_done |= out.rename_done;
                row_took_drop |= out.took_drop;
                unfold = out.unfold.or(unfold.take());
            }
        });
        if let Some((id, depth)) = unfold {
            actions.push(Action::SetOpen(id, depth, true));
        }
        self.renaming = if rename_done { None } else { renaming };
        if (rename_done && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape)))
            || actions
                .iter()
                .any(|a| matches!(a, Action::Select(_) | Action::Range(_) | Action::Toggle(_) | Action::SetOpen(..) | Action::Reveal(_)))
        {
            background.request_focus();
        }

        if background.clicked() && background.interact_pointer_pos().is_some() {
            actions.push(Action::ClearSelection);
        }
        background.context_menu(|ui| node_menu(ui, doc, None, filtering, &mut actions));
        if !row_took_drop {
            if let Some(drag) = background.dnd_hover_payload::<NodeDrag>() {
                drag.offer(doc, &background, None, None, &mut actions);
            } else if offer_files(doc, &background, None, &mut actions) {
                dnd::mark(ui.painter(), list_rect.shrink(1.0), true);
            }
        }

        // The rows shown this frame, for Shift+click.
        let order: Vec<NodeId> =
            if actions.iter().any(|a| matches!(a, Action::Range(_))) { rows.iter().map(|r| r.id.clone()).collect() } else { Vec::new() };
        if let Some(expand) = expand_tree {
            self.cached_rows = None;
            self.expanded.clear();
            self.collapsed_roots.clear();
            if expand {
                self.expanded.extend(build_rows(doc, |_, _| true).into_iter().filter(|r| r.has_children && r.depth > 0).map(|r| r.id));
            } else {
                self.collapsed_roots.extend(rows.iter().filter(|r| r.depth == 0 && r.has_children).map(|r| r.id.clone()));
            }
            ui.ctx().request_repaint();
        } else {
            self.cached_rows = Some((path, revision, query, rows));
        }
        for action in actions {
            if let Err(e) = self.dispatch(doc, action, &order, events) {
                events.push(SceneEvent::Error(e));
            }
        }
    }

    fn dispatch(&mut self, doc: &mut SceneDocument, action: Action, order: &[NodeId], events: &mut Vec<SceneEvent>) -> Result<(), String> {
        let deleted = matches!(action, Action::Delete) && !doc.selection().is_empty();
        self.apply(doc, action, order, events)?;
        if deleted {
            events.push(SceneEvent::Info(t("studio.deleted").into()));
        }
        Ok(())
    }

    /// Reuse the hierarchy's target handling, labels and command path in the
    /// scene. Only a root creation needs the camera ray's world-space point.
    pub(super) fn canvas_menu(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        target: Option<&NodeId>,
        hit: Vec3,
        events: &mut Vec<SceneEvent>,
    ) {
        let mut actions = Vec::new();
        if let Some(node) = target {
            ui.strong(doc.display_name(node));
            ui.menu_button(format!("{}  {}", theme::icon::PLUS, t("view_tools.create_here")), |ui| create_items(ui, None, &mut actions));
        }
        node_menu(ui, doc, target, false, &mut actions);
        for action in actions {
            ui.close();
            let result = if let Action::Create(what, None) = action {
                super::view::root_position(doc, hit + Vec3::Y * what.lift())
                    .and_then(|p| doc.create(&what, None, p))
                    .map(|id| self.reveal(doc, &id))
            } else {
                if let Action::StartRename(id) = &action {
                    self.filter.clear();
                    self.reveal(doc, id);
                    events.push(SceneEvent::ShowHierarchy);
                }
                self.dispatch(doc, action, &[], events)
            };
            if let Err(error) = result {
                events.push(SceneEvent::Error(error));
            }
        }
    }

    fn move_nodes(&mut self, doc: &mut SceneDocument, ids: &[NodeId], parent: Option<&NodeId>, index: Option<usize>) -> Result<(), String> {
        let index = index.map(|i| {
            let siblings = parent.map_or_else(|| doc.roots(), |id| doc.children(id));
            insertion_index(&siblings, ids, i)
        });
        // Roots default to open and children to closed. Carry the visible
        // branch state across that boundary, but only on a successful move.
        let depth = usize::from(parent.is_some());
        let branches: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                let previous = usize::from(doc.parent(id).is_some());
                if previous == depth || doc.world.scene[doc.object(id)?].child_ids().is_empty() {
                    return None;
                }
                Some((id.clone(), self.is_open(id, previous)))
            })
            .collect();
        doc.reparent(ids, parent, index)?;
        for (id, open) in branches {
            self.set_open(id, depth, open);
        }
        if let Some(p) = parent {
            self.open(p);
        }
        Ok(())
    }

    fn apply(&mut self, doc: &mut SceneDocument, action: Action, order: &[NodeId], events: &mut Vec<SceneEvent>) -> Result<(), String> {
        match action {
            Action::Select(id) => doc.select(id),
            Action::Toggle(id) => doc.toggle(id),
            Action::Range(id) => doc.select_range(order, &id),
            Action::ClearSelection => doc.clear_selection(),
            Action::Focus(id) => events.push(SceneEvent::Focus(id)),
            Action::Reveal(id) => {
                self.previous_filter = Some(std::mem::take(&mut self.filter));
                doc.select(id.clone());
                self.reveal(doc, &id);
            }
            Action::Script(id) => {
                if let Some(script) = script_path(doc, &id) {
                    events.push(super::open_script(doc.root(), script));
                }
            }
            Action::SetOpen(id, depth, open) => self.set_open(id, depth, open),
            Action::SetVisible(id, visible) => doc.set_property(&[id], "visible", Value::Bool(visible), false)?,
            Action::EditorVisibility(id, visible) => {
                if visible {
                    doc.hidden.remove(&id);
                } else {
                    doc.hidden.insert(id);
                }
            }
            Action::Branch(id, open) => {
                self.cached_rows = None;
                let mut todo = vec![id];
                while let Some(id) = todo.pop() {
                    let depth = usize::from(doc.parent(&id).is_some());
                    todo.extend(doc.children(&id));
                    self.set_open(id, depth, open);
                }
            }
            Action::Lock(id, on) => {
                // On one of several selected nodes the lock means all of them.
                let ids = if doc.is_selected(&id) { doc.selection().to_vec() } else { vec![id] };
                for id in ids {
                    if on {
                        doc.locked.insert(id);
                    } else {
                        doc.locked.remove(&id);
                    }
                }
            }
            Action::Command(cmd) => events.push(SceneEvent::Command(cmd)),
            Action::Create(what, parent) => {
                // A child appears at its parent's origin; a root rests on the ground.
                let position = if parent.is_some() { Vec3::ZERO } else { Vec3::new(0.0, what.lift(), 0.0) };
                doc.create(&what, parent.as_ref(), position)?;
                if let Some(p) = &parent {
                    self.open(p);
                }
            }
            Action::Duplicate => {
                doc.duplicate_selected()?;
            }
            Action::StartRename(id) => self.start_rename(id),
            Action::Rename(id, name) => doc.rename(&id, name.trim())?,
            Action::Delete => {
                doc.delete_selected()?;
            }
            Action::InvalidDrop(error) => return Err(error),
            Action::MoveToRoot => {
                let ids = doc.selected_roots();
                self.move_nodes(doc, &ids, None, None)?;
            }
            Action::Move { ids, parent, index } => self.move_nodes(doc, &ids, parent.as_ref(), index)?,
            Action::MakePrefab(id) => {
                // The workspace asks for the path before the document owns the file.
                events.push(SceneEvent::MakePrefab(id));
            }
            Action::Files { files, target } => self.take_files(doc, &files, target, events)?,
        }
        Ok(())
    }
}

impl HierarchyPanel {
    /// Prefabs and models become children, everything else goes to the node itself.
    fn take_files(
        &mut self,
        doc: &mut SceneDocument,
        files: &[std::path::PathBuf],
        target: Option<NodeId>,
        events: &mut Vec<SceneEvent>,
    ) -> Result<(), String> {
        for file in files {
            let kind = AssetKind::of(file);
            let Some(path) = game_file(doc, file) else { return Err(t("inspect_ui.bad_asset").into()) };
            match (kind, &target) {
                (AssetKind::Prefab, _) => drop(doc.instantiate_prefab(&path, target.as_ref(), Vec3::ZERO)?),
                (AssetKind::Model, _) | (AssetKind::Image, None) => {
                    let parent = target.clone();
                    let id = doc.as_one("history.placed", |doc| {
                        let id = doc.place_asset(&path, Vec3::ZERO, kind == AssetKind::Model)?;
                        if let Some(parent) = &parent {
                            doc.reparent(std::slice::from_ref(&id), Some(parent), None)?;
                            let place = [("transform.position", [0.0; 3]), ("transform.rotation", [0.0; 3]), ("transform.scale", [1.0; 3])];
                            for (field, value) in place {
                                doc.set_property(std::slice::from_ref(&id), field, Value::Vec3(value), false)?;
                            }
                        }
                        Ok(id)
                    })?;
                    doc.select(id);
                }
                (AssetKind::Script, Some(id)) => {
                    let ids = if doc.is_selected(id) { doc.selection().to_vec() } else { vec![id.clone()] };
                    if !attach_script(doc, &ids, &path, false)? {
                        events.push(SceneEvent::ReplaceScript(ids, path));
                    }
                }
                (AssetKind::Image | AssetKind::Shader, Some(id)) => {
                    let ids = if doc.is_selected(id) { doc.selection().to_vec() } else { vec![id.clone()] };
                    assign(doc, &ids, &path, kind)?;
                }
                _ => return Err(refusal(kind).into()),
            }
        }
        if let Some(p) = &target {
            self.open(p);
        }
        Ok(())
    }
}

/// Files over a row (or over the empty space): says what they would do and takes the drop.
fn offer_files(doc: &SceneDocument, response: &egui::Response, target: Option<&NodeId>, actions: &mut Vec<Action>) -> bool {
    let Some(drag) = response.dnd_hover_payload::<AssetDrag>() else { return false };
    let files = if drag.1.is_empty() { vec![drag.0.clone()] } else { drag.1.clone() };
    let kind = AssetKind::of(&drag.0);
    let name = target.map(|id| doc.display_name(id)).unwrap_or_default();
    let mixed = files.iter().any(|f| AssetKind::of(f) != kind);
    let ctx = &response.ctx;
    let valid = match (kind, target) {
        _ if mixed => {
            dnd::hint(ctx, Verb::No, t("drop.mixed"));
            false
        }
        (AssetKind::Prefab | AssetKind::Model, Some(_)) => {
            dnd::hint(ctx, Verb::Create, tf("drop.into", &[("name", &name)]));
            true
        }
        (AssetKind::Prefab | AssetKind::Model | AssetKind::Image, None) => {
            dnd::hint(ctx, Verb::Create, t("drop.to_root"));
            true
        }
        (AssetKind::Script | AssetKind::Image | AssetKind::Shader, Some(_)) if files.len() == 1 => {
            let key = match kind {
                AssetKind::Script => "drop.script_to",
                AssetKind::Shader => "drop.shader_to",
                _ => "drop.texture_to",
            };
            dnd::hint(ctx, Verb::Assign, tf(key, &[("name", &name)]));
            true
        }
        _ => {
            dnd::hint(ctx, Verb::No, refusal(kind));
            false
        }
    };
    if response.dnd_release_payload::<AssetDrag>().is_some() && valid {
        actions.push(Action::Files { files, target: target.cloned() });
    }
    valid
}

/// What every row of a frame needs to draw itself.
struct RowCtx<'a> {
    doc: &'a SceneDocument,
    failed: &'a HashSet<NodeId>,
    filtering: bool,
    panel_id: egui::Id,
    focused: bool,
}

fn script_path<'a>(doc: &'a SceneDocument, id: &NodeId) -> Option<&'a str> {
    doc.world.scene[doc.object(id)?].script().map(|script| script.path.as_str())
}

#[derive(Default)]
struct RowOut {
    rename_done: bool,
    took_drop: bool,
    /// A drag rested on this closed branch: open it.
    unfold: Option<(NodeId, usize)>,
}

fn draw_row(ui: &mut egui::Ui, ctx: &RowCtx, row: &Row, editing: Option<&mut Rename>, actions: &mut Vec<Action>) -> RowOut {
    let mut out = RowOut::default();
    let doc = ctx.doc;
    let id = &row.id;
    let width = ui.available_width().max(1.0);
    let (_, rect) = ui.allocate_space(vec2(width, if ctx.filtering { 44. } else { ROW }));
    // The id comes from the node, not from the position in the list: a drag survives scrolling.
    let key: &str = id.as_ref();
    let mut resp = ui.interact(rect, ctx.panel_id.with(("row", key)), Sense::CLICK | Sense::DRAG);
    let selected = doc.is_selected(id);
    let is_failed = ctx.failed.contains(id);
    if is_failed {
        resp = resp.on_hover_text(t("hierarchy.script_failed"));
    }

    let painter = ui.painter().with_clip_rect(rect);
    if selected {
        painter.rect_filled(rect, 1.0, theme::SELECT);
        painter.rect_filled(Rect::from_min_size(rect.min + vec2(0.0, 5.0), vec2(2.0, ROW - 10.0)), 1.0, theme::ACCENT);
    } else if resp.hovered() {
        painter.rect_filled(rect, 1.0, Color32::from_white_alpha(9));
    }
    // Faint guides show the depth of nested rows.
    let indent = row.depth.min(((width - 136.0) / INDENT).max(0.0) as usize);
    for d in 0..indent {
        let gx = rect.left() + 10.0 + d as f32 * INDENT;
        painter.vline(gx, rect.y_range(), Stroke::new(1.0, Color32::from_white_alpha(25)));
    }

    let y = rect.center().y;
    let mut x = rect.left() + 6.0 + indent as f32 * INDENT;
    let arrow_rect = Rect::from_min_size(pos2(x - 3.0, rect.top()), vec2(INDENT + 3.0, ROW));
    if row.has_children {
        let caret = if row.open { theme::icon::CARET_DOWN } else { theme::icon::CARET_RIGHT };
        theme::symbol(&painter, pos2(x + 5.5, y), caret, 11.0, theme::TEXT_FAINT);
    }
    x += INDENT;

    let role = doc.prefab_role(id);
    let (glyph, glyph_color) = kind_icon(doc, id);
    theme::symbol(&painter, pos2(x + 8.0, y), glyph, 16.0, glyph_color);
    x += 22.0;

    let eye_rect = Rect::from_min_max(pos2(rect.right() - EYE, rect.top()), rect.right_bottom());
    let script = script_path(doc, id).filter(|_| width >= 152.0 && editing.is_none());
    let locked = doc.is_locked(id) || doc.locked_by(id).is_some();
    // The lock takes its place next to the eye when it is on, or while the row is under the pointer.
    let shows_lock = locked || (resp.hovered() && width >= 176.);
    let lock_rect = eye_rect.translate(vec2(-EYE + 4., 0.));
    let script_rect = if shows_lock { lock_rect.translate(vec2(-EYE + 4., 0.)) } else { eye_rect.translate(vec2(-EYE, 0.0)) };
    let name_right = if script.is_some() {
        script_rect.left()
    } else if shows_lock {
        lock_rect.left()
    } else {
        eye_rect.left()
    };
    let name_rect = Rect::from_min_max(pos2(x, rect.top()), pos2((name_right - if is_failed { 16.0 } else { 0.0 }).max(x), rect.bottom()));
    let visible = !doc.hidden.contains(id);
    let dim = !visible || locked || doc.masked(id);

    if let Some(rename) = editing {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(name_rect).layout(egui::Layout::left_to_right(Align::Center)));
        let edit =
            child.add(egui::TextEdit::singleline(&mut rename.text).font(FontId::proportional(13.5)).desired_width(name_rect.width()));
        if rename.focus {
            edit.request_focus();
            rename.focus = false;
        } else if edit.lost_focus() || super::finish_edit(ui) {
            edit.surrender_focus();
            // Escape gives the focus up without a change; Enter or a click elsewhere commits.
            if !ui.input(|i| i.key_pressed(Key::Escape)) {
                actions.push(Action::Rename(id.clone(), rename.text.clone()));
            }
            out.rename_done = true;
        }
    } else {
        let name = doc.name(id);
        let member = matches!(role, Some(PrefabRole::Member(_)));
        let (text, color) = match (&role, name.is_empty()) {
            (_, true) => (id.to_string(), theme::TEXT_DIM),
            (Some(PrefabRole::Root(_)), _) => (name, theme::INFO),
            (Some(PrefabRole::Member(_)), _) => (name, theme::TEXT_DIM),
            (None, _) => (name, if dim { theme::TEXT_DIM } else { theme::TEXT }),
        };
        if ctx.filtering {
            let parent = row.parent.as_ref().map(|p| format!("{} / ", doc.display_name(p))).unwrap_or_default();
            painter.with_clip_rect(name_rect).text(
                pos2(name_rect.left(), y + 8.),
                egui::Align2::LEFT_CENTER,
                format!("{parent}#{id}"),
                FontId::proportional(11.5),
                theme::TEXT_DIM,
            );
        }
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), selected, &text));
        let mut job = egui::text::LayoutJob::simple_singleline(text, FontId::proportional(13.5), color);
        job.sections[0].format.italics = member;
        let galley = painter.layout_job(job);
        resp = resp.on_hover_ui(|ui| {
            let pointer = ui.input(|i| i.pointer.hover_pos());
            if pointer.is_some_and(|p| eye_rect.contains(p)) {
                ui.label(t("studio.hidden"));
            } else if shows_lock && pointer.is_some_and(|p| lock_rect.contains(p)) {
                ui.label(if locked { t("lock.unlock") } else { t("lock.lock") });
            } else if let Some(path) = script.filter(|_| pointer.is_some_and(|p| script_rect.contains(p))) {
                ui.label(t("hierarchy.script"));
                ui.monospace(path);
            } else {
                ui.strong(galley.text());
                if let Some(parent) = &row.parent {
                    ui.label(format!("{} / {}", doc.name(parent), key));
                } else {
                    ui.monospace(key);
                }
                if let Some(name) = doc.locked_by(id) {
                    ui.colored_label(theme::WARN, tf("collab.lock_of", &[("name", &name)]));
                }
                for peer in doc.peers().iter().filter(|p| p.selected.contains(id)) {
                    ui.colored_label(peer.colour, &peer.name);
                }
                ui.weak(t("hierarchy.keys"));
            }
        });
        let pos = pos2(name_rect.left(), y - galley.size().y * 0.5 - if ctx.filtering { 8. } else { 0. });
        painter.with_clip_rect(name_rect).galley(pos, galley, color);
    }
    // Who else works on it.
    let here: Vec<_> = doc.peers().iter().filter(|p| p.selected.contains(id)).collect();
    for (at, peer) in here.iter().take(4).enumerate() {
        let shift = if is_failed { 20.0 } else { 6.0 };
        painter.circle_filled(pos2(name_right - shift - at as f32 * 9.0, y), 3.5, peer.colour);
    }
    if is_failed {
        theme::symbol(&painter, pos2(name_right - 8.5, y), theme::icon::WARN, 13.0, theme::ERROR);
    }
    // The eye shows only where it matters: on hidden nodes, and on the row under the pointer.
    if !visible || resp.hovered() {
        let glyph = if visible { theme::icon::EYE } else { theme::icon::EYE_SLASH };
        let hot = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| eye_rect.contains(p));
        let color = if hot { Color32::WHITE } else { theme::TEXT_DIM };
        theme::symbol(&painter, eye_rect.center(), glyph, 15.0, color);
    }

    if shows_lock {
        let hot = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| lock_rect.contains(p));
        let glyph = if locked { theme::icon::LOCK } else { theme::icon::LOCK_OPEN };
        let color = if hot {
            Color32::WHITE
        } else if locked {
            theme::WARN
        } else {
            theme::TEXT_FAINT
        };
        theme::symbol(&painter, lock_rect.center(), glyph, 14.0, color);
    }
    if script.is_some() {
        let hot = resp.hovered() && ui.input(|i| i.pointer.hover_pos().is_some_and(|p| script_rect.contains(p)));
        theme::symbol(&painter, script_rect.center(), theme::icon::SCRIPT, 15.0, if hot { theme::TEXT } else { theme::OK });
    }
    if ctx.focused && doc.primary() == Some(id) {
        theme::focus_ring(ui, rect);
    }
    let pointer = resp.interact_pointer_pos();
    let on_arrow = row.has_children && pointer.is_some_and(|p| arrow_rect.contains(p));
    let on_eye = pointer.is_some_and(|p| eye_rect.contains(p));
    let on_lock = shows_lock && pointer.is_some_and(|p| lock_rect.contains(p));
    let on_script = script.is_some() && pointer.is_some_and(|p| script_rect.contains(p));
    if resp.clicked() {
        if on_script {
            actions.push(Action::Select(id.clone()));
            actions.push(Action::Script(id.clone()));
        } else if on_lock {
            actions.push(Action::Lock(id.clone(), !locked));
        } else if on_arrow {
            // Alt on the arrow opens or closes the whole branch.
            if ui.input(|i| i.modifiers.alt) {
                actions.push(Action::Branch(id.clone(), !row.open));
            } else {
                actions.push(Action::SetOpen(id.clone(), row.depth, !row.open));
            }
        } else if on_eye {
            actions.push(Action::EditorVisibility(id.clone(), !visible));
        } else {
            let modifiers = ui.input(|i| i.modifiers);
            actions.push(if modifiers.command {
                Action::Toggle(id.clone())
            } else if modifiers.shift {
                Action::Range(id.clone())
            } else {
                Action::Select(id.clone())
            });
        }
    }
    if resp.double_clicked() && !on_arrow && !on_eye && !on_script && !on_lock {
        actions.push(Action::Focus(id.clone()));
    }
    // The menu acts on the selection: a right click on a row outside it selects that row first.
    if resp.secondary_clicked() && !selected {
        actions.push(Action::Select(id.clone()));
    }
    resp.context_menu(|ui| node_menu(ui, doc, Some(id), ctx.filtering, actions));

    if resp.drag_started_by(egui::PointerButton::Primary) {
        let ids = if selected { doc.selected_roots() } else { vec![id.clone()] };
        let item = dnd::Item { icon: glyph, color: glyph_color, label: doc.display_name(id), count: ids.len() };
        dnd::begin(ui.ctx(), NodeDrag::new(doc, ids), item);
    }
    if egui::DragAndDrop::has_any_payload(ui.ctx())
        && row.has_children
        && !row.open
        && resp.contains_pointer()
        && dnd::dwell(ui.ctx(), resp.id, 0.65)
    {
        out.unfold = Some((id.clone(), row.depth));
    }

    // Drops. A node cannot be dropped on itself; between rows only makes sense in the tree, not in a search result.
    if let Some(drag) = resp.dnd_hover_payload::<NodeDrag>() {
        out.took_drop = true;
        if drag.ids.contains(id) {
            let _ = resp.dnd_release_payload::<NodeDrag>();
            return out;
        }
        let pointer_y = ui.input(|i| i.pointer.interact_pos()).map_or(y, |p| p.y);
        let zone = if ctx.filtering { DropZone::On } else { drop_zone(rect.top(), rect.height(), pointer_y) };
        let (parent, index) = drop_target(row, zone);
        let valid = drag.offer(doc, &resp, parent, index, actions);
        let color = if valid { theme::ACCENT } else { theme::WARN };
        let stroke = Stroke::new(2.0, color);
        let line_x = (rect.left() + 6.0 + row.depth as f32 * INDENT)..=rect.right();
        match zone {
            DropZone::Before => drop(painter.hline(line_x, rect.top() + 1.0, stroke)),
            DropZone::After => drop(painter.hline(line_x, rect.bottom() - 1.0, stroke)),
            DropZone::On => drop(painter.rect_stroke(rect, 3.0, Stroke::new(1.5, color), StrokeKind::Inside)),
        }
    } else if resp.dnd_hover_payload::<AssetDrag>().is_some() {
        out.took_drop = true;
        if offer_files(doc, &resp, Some(id), actions) {
            dnd::mark(&painter, rect, true);
        }
    }
    out
}

/// The "create" entries: under `parent`, or as a root.
fn create_items(ui: &mut egui::Ui, parent: Option<&NodeId>, actions: &mut Vec<Action>) {
    use theme::icon;
    let items = [
        (icon::EMPTY, t("hierarchy.empty"), NewNode::Empty, true),
        (icon::CUBE, t("hierarchy.cube"), NewNode::cube(), false),
        (icon::SPHERE, t("hierarchy.sphere"), NewNode::sphere(), false),
        (icon::CYLINDER, t("hierarchy.cylinder"), NewNode::cylinder(), false),
        (icon::PLANE, t("hierarchy.plane"), NewNode::plane(), false),
        (icon::QUAD, t("hierarchy.quad"), NewNode::quad(), false),
        (icon::MODEL, t("hierarchy.solid"), NewNode::Solid, true),
        (icon::POINT_LIGHT, t("hierarchy.point_light"), NewNode::PointLight, false),
        (icon::SPOT_LIGHT, t("hierarchy.spot_light"), NewNode::SpotLight, true),
        (icon::CAMERA, t("hierarchy.camera"), NewNode::Camera, false),
    ];
    for (glyph, label, what, separator_after) in items {
        if ui.button(format!("{glyph}  {label}")).clicked() {
            actions.push(Action::Create(what, parent.cloned()));
        }
        if separator_after {
            ui.separator();
        }
    }
}

/// The context menu of a row (`target`) or of the empty space (`None`). Everything but "create" acts on the
/// selection, which a right click on a row has already moved to that row.
fn node_menu(ui: &mut egui::Ui, doc: &SceneDocument, target: Option<&NodeId>, filtering: bool, actions: &mut Vec<Action>) {
    use theme::icon;
    if let Some(id) = target {
        let (glyph, tint) = kind_icon(doc, id);
        ui.horizontal(|ui| {
            theme::symbol_label(ui, glyph, 16., tint);
            ui.add(egui::Label::new(egui::RichText::new(doc.display_name(id)).strong()).truncate()).on_hover_text(id.to_string());
        });
        ui.separator();
        if filtering && ui.button(format!("{}  {}", icon::LOCAL, t("hierarchy.reveal_match"))).clicked() {
            actions.push(Action::Reveal(id.clone()));
        }
        if theme::menu_action(ui, icon::FRAME, t("hierarchy.frame"), &Cmd::Frame.keys(), true).clicked() {
            actions.push(Action::Focus(id.clone()));
        }
        if let Some(oid) = doc.object(id) {
            let mut shown = !doc.hidden.contains(id);
            if ui.checkbox(&mut shown, t("studio.editor_visible")).changed() {
                actions.push(Action::EditorVisibility(id.clone(), shown));
            }
            let mut game = doc.world.scene[oid].visible;
            if ui.checkbox(&mut game, t("studio.game_visible")).changed() {
                actions.push(Action::SetVisible(id.clone(), game));
            }
        }
        if script_path(doc, id).is_some() && ui.button(format!("{}  {}", icon::SCRIPT, t("hierarchy.script"))).clicked() {
            actions.push(Action::Script(id.clone()));
        }
        ui.separator();
    }
    ui.menu_button(format!("{}  {}", icon::PLUS, t("hierarchy.create")), |ui| create_items(ui, target, actions));
    ui.separator();
    let any = target.is_some() || !doc.selection().is_empty();
    let rename = target.or(doc.primary());
    let mut command = |ui: &mut egui::Ui, glyph: &str, cmd: Cmd, enabled: bool| {
        if theme::menu_action(ui, glyph, cmd.label(), &cmd.keys(), enabled).clicked() {
            actions.push(Action::Command(cmd));
            ui.close();
        }
    };
    command(ui, icon::BROOM_NEW, Cmd::Cut, any);
    command(ui, icon::COPY, Cmd::Copy, any);
    command(ui, icon::IMPORT, Cmd::Paste, true);
    if theme::menu_action(ui, icon::COPY, t("hierarchy.duplicate"), &Cmd::Duplicate.keys(), any).clicked() {
        actions.push(Action::Duplicate);
    }
    if let (true, Some(id)) =
        (theme::menu_action(ui, icon::TEXT_T, t("hierarchy.rename"), &Cmd::Rename.keys(), rename.is_some()).clicked(), rename)
    {
        actions.push(Action::StartRename(id.clone()));
    }
    if theme::menu_action(ui, icon::TRASH, t("hierarchy.delete"), &Cmd::Delete.keys(), any).clicked() {
        actions.push(Action::Delete);
    }
    ui.separator();
    let mut command = |ui: &mut egui::Ui, glyph: &str, cmd: Cmd, enabled: bool| {
        if theme::menu_action(ui, glyph, cmd.label(), &cmd.keys(), enabled).clicked() {
            actions.push(Action::Command(cmd));
            ui.close();
        }
    };
    command(ui, icon::HIERARCHY, Cmd::Group, any);
    if any && doc.selection().iter().any(|id| !doc.children(id).is_empty()) {
        command(ui, icon::HIERARCHY, Cmd::Ungroup, true);
    }
    command(ui, icon::MOVE, Cmd::DropFloor, any);
    if target.is_some_and(|id| super::view::has_camera(doc, id)) {
        ui.menu_button(format!("{}   {}", icon::CAMERA, t("menus.camera")), |ui| {
            for cmd in [Cmd::LookThrough, Cmd::AlignCamera, Cmd::AlignView, Cmd::ActivateCamera, Cmd::LockCamera] {
                command(ui, icon::CAMERA, cmd, true);
            }
        });
    }
    ui.menu_button(format!("{}   {}", icon::EYE, t("menus.visibility")), |ui| {
        for (glyph, cmd) in [
            (icon::LOCAL, Cmd::Isolate),
            (icon::PLUS, Cmd::IsolateAdd),
            (icon::CLOSE, Cmd::IsolateRemove),
            (icon::EYE_SLASH, Cmd::HideSelected),
            (icon::EYE_SLASH, Cmd::HideOthers),
        ] {
            command(ui, glyph, cmd, any);
        }
        command(ui, icon::EYE, Cmd::ShowAll, !doc.hidden.is_empty() || doc.isolated.is_some());
    });
    ui.menu_button(format!("{}   {}", icon::LOCK, t("menus.lock")), |ui| {
        command(ui, icon::LOCK, Cmd::LockSelected, any);
        command(ui, icon::LOCK, Cmd::LockChildren, any);
        command(ui, icon::LOCK_OPEN, Cmd::UnlockSelected, any);
        command(ui, icon::LOCK_OPEN, Cmd::UnlockAll, !doc.locked.is_empty());
    });
    if let Some(id) = target {
        ui.menu_button(format!("{}   {}", icon::COPY, t("hierarchy.copy_as")), |ui| {
            let mut path = vec![doc.display_name(id)];
            let mut parent = doc.parent(id);
            while let Some(p) = parent {
                path.push(doc.display_name(&p));
                parent = doc.parent(&p);
            }
            path.reverse();
            for (label, text) in [
                (t("hierarchy.copy_name"), doc.name(id)),
                (t("hierarchy.copy_path"), path.join("/")),
                (t("hierarchy.copy_id"), format!("#{id}")),
            ] {
                if ui.button(label).on_hover_text(&text).clicked() {
                    ui.ctx().copy_text(text);
                    ui.close();
                }
            }
        });
        if !doc.children(id).is_empty() {
            for (open, label) in [(true, t("hierarchy.expand_branch")), (false, t("hierarchy.collapse_branch"))] {
                let glyph = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
                if theme::menu_action(ui, glyph, label, "", true).clicked() {
                    actions.push(Action::Branch(id.clone(), open));
                    ui.close();
                }
            }
        }
        ui.separator();
    }
    if ui.add_enabled(any, egui::Button::new(format!("{}  {}", icon::ROOT, t("hierarchy.move_to_root")))).clicked() {
        actions.push(Action::MoveToRoot);
    }
    if let (true, Some(id)) =
        (ui.add_enabled(rename.is_some(), egui::Button::new(format!("{}  {}", icon::PREFAB, t("hierarchy.make_prefab")))).clicked(), rename)
    {
        actions.push(Action::MakePrefab(id.clone()));
    }
}

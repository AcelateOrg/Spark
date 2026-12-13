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
use super::{AssetDrag, SceneEvent};
use crate::i18n::t;
use crate::theme;

const ROW: f32 = 24.0;
const INDENT: f32 = 16.0;
/// The width of the visibility toggle at the right edge of a row.
const EYE: f32 = 24.0;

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
        NodeKind::Empty => (icon::EMPTY, theme::TEXT_DIM),
    }
}

/// A drag belongs to one document revision and one selection. Cache only
/// feedback for its last destination; the actual move still validates again.
struct NodeDrag {
    scene: std::path::PathBuf,
    revision: u64,
    selection: Vec<NodeId>,
    ids: Vec<NodeId>,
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
    rows.retain(|r| matches(&doc.name(&r.id), r.id.as_ref(), &needle));
    for r in &mut rows {
        r.depth = 0;
        r.has_children = false;
        r.open = false;
    }
    rows
}

/// Whether a node is found by the (already lowercased) search text: by its name, or by its id when it has no name
/// (that is what its row shows).
pub fn matches(name: &str, id: &str, needle_lower: &str) -> bool {
    let shown = if name.is_empty() { id } else { name };
    needle_lower.is_empty() || shown.to_lowercase().contains(needle_lower)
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
    Prefab {
        path: String,
        parent: Option<NodeId>,
    },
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
    filter: String,
    /// The whole tree is one tab stop, not one per currently painted row.
    tree_focus: Option<egui::Id>,
    renaming: Option<Rename>,
    /// A node to scroll to on the next frame (set by [`HierarchyPanel::reveal`]).
    scroll_to: Option<NodeId>,
}

impl HierarchyPanel {
    /// Starts the inline rename of a node (F2).
    pub fn start_rename(&mut self, id: NodeId) {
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
        self.expanded.insert(id.clone());
        self.collapsed_roots.remove(id);
    }

    fn set_open(&mut self, id: NodeId, depth: usize, open: bool) {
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
            [
                Key::ArrowDown,
                Key::ArrowUp,
                Key::Home,
                Key::End,
                Key::ArrowLeft,
                Key::ArrowRight,
                Key::Enter,
                Key::Space,
                Key::Delete,
                Key::D,
                Key::F2,
            ]
            .into_iter()
            .find(|k| input.consume_key(if *k == Key::D { Modifiers::COMMAND } else { Modifiers::NONE }, *k))
        });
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
                    Key::F2 => actions.push(Action::StartRename(id)),
                    Key::Delete | Key::D
                        if doc.selection().len() == 1 || doc.selection().iter().all(|s| rows.iter().any(|r| &r.id == s)) =>
                    {
                        actions.push(if key == Key::D { Action::Duplicate } else { Action::Delete })
                    }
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
        let search = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let add = theme::icon_button(ui, theme::icon::PLUS, false, t("hierarchy.create"));
                egui::Popup::menu(&add).show(|ui| create_items(ui, None, &mut actions));
                let reveal = !self.filter.is_empty() && doc.primary().is_some() && ui.available_width() >= 112.0;
                let response = theme::search_field(
                    ui,
                    &mut self.filter,
                    t("hierarchy.search"),
                    ui.available_width() - if reveal { 28.0 } else { 0.0 },
                );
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
        let rows = if filtering { filter_rows(doc, &self.filter) } else { build_rows(doc, |id, depth| self.is_open(id, depth)) };

        // The empty space of the panel: made before the rows, so the rows are on top of it.
        let list_rect = ui.available_rect_before_wrap();
        let background = ui.interact(list_rect, panel_id.with("background"), Sense::click());
        self.tree_focus = Some(background.id);
        let valid = ui.is_enabled() && self.renaming.is_none() && !egui::Popup::is_any_open(ui.ctx());
        if valid && search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(row) = rows.first() {
                actions.push(Action::Select(row.id.clone()));
                self.scroll_to = Some(row.id.clone());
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
        let mut area = egui::ScrollArea::vertical().id_salt((panel_id, filtering)).auto_shrink([false, false]);
        if let Some(i) = self.scroll_to.take().and_then(|id| rows.iter().position(|r| r.id == id)) {
            area = area.vertical_scroll_offset((i as f32 * ROW - (list_rect.height() - ROW) * 0.5).max(0.0));
        }
        let mut renaming = self.renaming.take();
        let mut rename_done = false;
        // A drop that a row took must not also count as a drop on the empty space behind it.
        let mut row_took_drop = false;
        area.show_rows(ui, ROW, rows.len(), |ui, range| {
            if rows.is_empty() {
                ui.add_space(6.0);
                ui.vertical_centered(|ui| {
                    if filtering {
                        ui.colored_label(theme::TEXT_DIM, t("hierarchy.no_results"));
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
            }
        });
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
            } else if let Some(path) = background.dnd_hover_payload::<AssetDrag>().and_then(|a| prefab_game_path(doc.root(), &a.0)) {
                ui.painter().rect_stroke(list_rect.shrink(1.0), 3.0, Stroke::new(1.5, theme::ACCENT), StrokeKind::Inside);
                if background.dnd_release_payload::<AssetDrag>().is_some() {
                    actions.push(Action::Prefab { path, parent: None });
                }
            }
        }

        // The rows shown this frame, for Shift+click.
        let order: Vec<NodeId> =
            if actions.iter().any(|a| matches!(a, Action::Range(_))) { rows.into_iter().map(|r| r.id).collect() } else { Vec::new() };
        for action in actions {
            if let Err(e) = self.apply(doc, action, &order, events) {
                events.push(SceneEvent::Error(e));
            }
        }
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
                self.apply(doc, action, &[], events)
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
                self.filter.clear();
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
            Action::Prefab { path, parent } => {
                doc.instantiate_prefab(&path, parent.as_ref(), Vec3::ZERO)?;
                if let Some(p) = &parent {
                    self.open(p);
                }
            }
        }
        Ok(())
    }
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
}

fn draw_row(ui: &mut egui::Ui, ctx: &RowCtx, row: &Row, editing: Option<&mut Rename>, actions: &mut Vec<Action>) -> RowOut {
    let mut out = RowOut::default();
    let doc = ctx.doc;
    let id = &row.id;
    let width = ui.available_width().max(1.0);
    let (_, rect) = ui.allocate_space(vec2(width, ROW));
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
        painter.rect_filled(rect, 4.0, theme::SELECT);
        painter.rect_filled(Rect::from_min_size(rect.min + vec2(0.0, 5.0), vec2(2.0, ROW - 10.0)), 1.0, theme::ACCENT);
    } else if resp.hovered() {
        painter.rect_filled(rect, 4.0, Color32::from_white_alpha(9));
    }
    // Faint guides show the depth of nested rows.
    let indent = row.depth.min(((width - 136.0) / INDENT).max(0.0) as usize);
    for d in 0..indent {
        let gx = rect.left() + 10.0 + d as f32 * INDENT;
        painter.vline(gx, rect.y_range(), Stroke::new(1.0, Color32::from_white_alpha(12)));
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
    let script_rect = eye_rect.translate(vec2(-EYE, 0.0));
    let name_right = if script.is_some() { script_rect.left() } else { eye_rect.left() };
    let name_rect = Rect::from_min_max(pos2(x, rect.top()), pos2((name_right - if is_failed { 16.0 } else { 0.0 }).max(x), rect.bottom()));
    let visible = doc.object(id).is_some_and(|o| doc.world.scene[o].visible);

    if let Some(rename) = editing {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(name_rect).layout(egui::Layout::left_to_right(Align::Center)));
        let edit =
            child.add(egui::TextEdit::singleline(&mut rename.text).font(FontId::proportional(13.5)).desired_width(name_rect.width()));
        if rename.focus {
            edit.request_focus();
            rename.focus = false;
        } else if edit.lost_focus() {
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
            (None, _) => (name, if visible { theme::TEXT } else { theme::TEXT_DIM }),
        };
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), selected, &text));
        let mut job = egui::text::LayoutJob::simple_singleline(text, FontId::proportional(13.5), color);
        job.sections[0].format.italics = member;
        let galley = painter.layout_job(job);
        resp = resp.on_hover_ui(|ui| {
            let pointer = ui.input(|i| i.pointer.hover_pos());
            if pointer.is_some_and(|p| eye_rect.contains(p)) {
                ui.label(t("hierarchy.visibility"));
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
                ui.weak(t("hierarchy.keys"));
            }
        });
        let pos = pos2(name_rect.left(), y - galley.size().y * 0.5);
        painter.with_clip_rect(name_rect).galley(pos, galley, color);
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
    let on_script = script.is_some() && pointer.is_some_and(|p| script_rect.contains(p));
    if resp.clicked() {
        if on_script {
            actions.push(Action::Select(id.clone()));
            actions.push(Action::Script(id.clone()));
        } else if on_arrow {
            actions.push(Action::SetOpen(id.clone(), row.depth, !row.open));
        } else if on_eye {
            actions.push(Action::SetVisible(id.clone(), !visible));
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
    if resp.double_clicked() && !on_arrow && !on_eye && !on_script {
        actions.push(Action::Focus(id.clone()));
    }
    // The menu acts on the selection: a right click on a row outside it selects that row first.
    if resp.secondary_clicked() && !selected {
        actions.push(Action::Select(id.clone()));
    }
    resp.context_menu(|ui| node_menu(ui, doc, Some(id), ctx.filtering, actions));

    if resp.drag_started() {
        let ids = if selected { doc.selected_roots() } else { vec![id.clone()] };
        egui::DragAndDrop::set_payload(ui.ctx(), NodeDrag::new(doc, ids));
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
    } else if let Some(path) = resp.dnd_hover_payload::<AssetDrag>().and_then(|a| prefab_game_path(doc.root(), &a.0)) {
        painter.rect_stroke(rect, 3.0, Stroke::new(1.5, theme::ACCENT), StrokeKind::Inside);
        if resp.dnd_release_payload::<AssetDrag>().is_some() {
            actions.push(Action::Prefab { path, parent: Some(id.clone()) });
            out.took_drop = true;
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
        (icon::QUAD, t("hierarchy.quad"), NewNode::quad(), true),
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
        if filtering && ui.button(format!("{}  {}", icon::LOCAL, t("hierarchy.reveal_match"))).clicked() {
            actions.push(Action::Reveal(id.clone()));
        }
        if ui.button(format!("{}  {}", icon::CAMERA, t("hierarchy.frame"))).clicked() {
            actions.push(Action::Focus(id.clone()));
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
    if ui.add_enabled(any, egui::Button::new(format!("{}  {}", icon::COPY, t("hierarchy.duplicate")))).clicked() {
        actions.push(Action::Duplicate);
    }
    if let (true, Some(id)) =
        (ui.add_enabled(rename.is_some(), egui::Button::new(format!("{}  {}", icon::TEXT_T, t("hierarchy.rename")))).clicked(), rename)
    {
        actions.push(Action::StartRename(id.clone()));
    }
    if ui.add_enabled(any, egui::Button::new(format!("{}  {}", icon::TRASH, t("hierarchy.delete")))).clicked() {
        actions.push(Action::Delete);
    }
    ui.separator();
    if ui.add_enabled(any, egui::Button::new(format!("{}  {}", icon::ROOT, t("hierarchy.move_to_root")))).clicked() {
        actions.push(Action::MoveToRoot);
    }
    if let (true, Some(id)) =
        (ui.add_enabled(rename.is_some(), egui::Button::new(format!("{}  {}", icon::PREFAB, t("hierarchy.make_prefab")))).clicked(), rename)
    {
        actions.push(Action::MakePrefab(id.clone()));
    }
}

#[cfg(test)]
mod reparent;

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> SceneDocument {
        // Nothing is read or written: a new scene exists only in memory until it is saved.
        let root = std::env::temp_dir().join("spark-editor-hierarchy-test");
        SceneDocument::new_scene(&root, &root.join("a.scene"))
    }

    /// `Group(Cube(Sphere) Camera) Light`
    fn sample(doc: &mut SceneDocument) -> [NodeId; 5] {
        let group = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        let cube = doc.create(&NewNode::cube(), Some(&group), Vec3::ZERO).unwrap();
        let sphere = doc.create(&NewNode::sphere(), Some(&cube), Vec3::ZERO).unwrap();
        let camera = doc.create(&NewNode::Camera, Some(&group), Vec3::ZERO).unwrap();
        let light = doc.create(&NewNode::PointLight, None, Vec3::ZERO).unwrap();
        [group, cube, sphere, camera, light]
    }

    fn show(doc: &SceneDocument, rows: &[Row]) -> String {
        rows.iter().map(|r| format!("{}{}", ">".repeat(r.depth), doc.name(&r.id))).collect::<Vec<_>>().join(" ")
    }

    fn root_names(doc: &SceneDocument) -> String {
        doc.roots().iter().map(|r| doc.name(r)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn tree_keys_follow_the_clicked_row_not_a_hover_or_a_hidden_selection() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, 1.5);
        let mut doc = doc();
        let [group, cube, sphere, _, _] = sample(&mut doc);
        doc.select(group.clone());
        let mut panel = HierarchyPanel::default();
        let mut events = Vec::new();
        let mut draw = |panel: &mut HierarchyPanel, doc: &mut SceneDocument, input| {
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(235.0, 352.0))),
                events: input,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| panel.ui(ui, doc, &HashSet::new(), &mut events));
            out.textures_delta.clear();
            out
        };
        let key = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let _ = draw(&mut panel, &mut doc, vec![]);
        let frame = draw(&mut panel, &mut doc, vec![]);
        let pos = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Cube" => Some(t.visual_bounding_rect().center()),
                _ => None,
            })
            .expect("visible Cube row");
        let _ = draw(&mut panel, &mut doc, vec![Event::PointerMoved(pos), key(Key::Delete)]);
        assert_eq!(doc.node_count(), 5, "hover must not redirect Delete");
        for pressed in [true, false] {
            let _ = draw(
                &mut panel,
                &mut doc,
                vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }],
            );
        }
        assert_eq!(doc.primary(), Some(&cube));
        assert!(panel.owns_keyboard(&ctx));
        let _ = draw(&mut panel, &mut doc, vec![]);
        let _ = draw(&mut panel, &mut doc, vec![key(Key::ArrowRight)]);
        let _ = draw(&mut panel, &mut doc, vec![key(Key::ArrowRight)]);
        assert_eq!(doc.primary(), Some(&sphere));
        let _ = draw(&mut panel, &mut doc, vec![key(Key::Enter)]);
        panel.filter = "light".into();
        let _ = draw(&mut panel, &mut doc, vec![key(Key::Delete)]);
        assert_eq!(doc.primary(), Some(&sphere));
        assert_eq!(doc.node_count(), 5);
        assert!(events.contains(&SceneEvent::Focus(sphere)));
    }

    #[test]
    fn rows_follow_the_tree_and_the_open_state() {
        let mut doc = doc();
        let [group, cube, _, camera, light] = sample(&mut doc);
        let all = build_rows(&doc, |_, _| true);
        assert_eq!(show(&doc, &all), "Empty >Cube >>Sphere >Camera Point Light");
        assert_eq!((all[3].parent.clone(), all[3].index), (Some(group.clone()), 1));
        assert_eq!((all[4].parent.clone(), all[4].index, all[4].id.clone()), (None, 1, light));
        assert!(all[0].open && all[1].has_children && !all[2].has_children && !all[2].open);

        let none = build_rows(&doc, |_, _| false);
        assert_eq!(show(&doc, &none), "Empty Point Light");
        assert!(none[0].has_children && !none[0].open);

        // The default of a new panel: roots open, the rest closed.
        let mut panel = HierarchyPanel::default();
        assert_eq!(show(&doc, &build_rows(&doc, |id, d| panel.is_open(id, d))), "Empty >Cube >Camera Point Light");
        panel.set_open(cube.clone(), 1, true);
        panel.set_open(group.clone(), 0, false);
        assert_eq!(show(&doc, &build_rows(&doc, |id, d| panel.is_open(id, d))), "Empty Point Light");
        panel.set_open(group, 0, true);
        assert_eq!(show(&doc, &build_rows(&doc, |id, d| panel.is_open(id, d))), "Empty >Cube >>Sphere >Camera Point Light");
        panel.set_open(cube, 1, false);
        assert_eq!(show(&doc, &build_rows(&doc, |id, d| panel.is_open(id, d))), "Empty >Cube >Camera Point Light");
        let _ = camera;
    }

    #[test]
    fn reveal_opens_every_ancestor() {
        let mut doc = doc();
        let [group, _, sphere, _, _] = sample(&mut doc);
        let mut panel = HierarchyPanel::default();
        panel.set_open(group, 0, false);
        panel.reveal(&doc, &sphere);
        let rows = build_rows(&doc, |id, d| panel.is_open(id, d));
        assert!(rows.iter().any(|r| r.id == sphere), "{}", show(&doc, &rows));
        assert_eq!(panel.scroll_to, Some(sphere));
    }

    #[test]
    fn the_filter_gives_a_flat_list() {
        let mut doc = doc();
        let [_, cube, ..] = sample(&mut doc);
        let rows = filter_rows(&doc, "  CAM ");
        assert_eq!(show(&doc, &rows), "Camera");
        assert!(rows.iter().all(|r| r.depth == 0 && !r.has_children && !r.open));
        // Found inside closed nodes too, in document order.
        assert_eq!(show(&doc, &filter_rows(&doc, "e")), "Empty Cube Sphere Camera");
        assert!(filter_rows(&doc, "nothing").is_empty());
        // An unnamed node is found by the id its row shows.
        doc.rename(&cube, "").unwrap();
        let id: &str = cube.as_ref();
        assert_eq!(filter_rows(&doc, id).len(), 1);

        assert!(matches("Big Crate", "n1", "crate"));
        assert!(matches("", "crate_7", "crate"));
        assert!(!matches("Door", "crate_7", "crate"), "a named node is not found by its id");
        assert!(matches("Door", "d", ""));
    }

    #[test]
    fn drop_zones_are_the_quarters_of_a_row() {
        assert_eq!(drop_zone(100.0, 20.0, 100.0), DropZone::Before);
        assert_eq!(drop_zone(100.0, 20.0, 104.0), DropZone::Before);
        assert_eq!(drop_zone(100.0, 20.0, 106.0), DropZone::On);
        assert_eq!(drop_zone(100.0, 20.0, 114.0), DropZone::On);
        assert_eq!(drop_zone(100.0, 20.0, 116.0), DropZone::After);
        assert_eq!(drop_zone(100.0, 0.0, 100.0), DropZone::Before, "no division by zero");
    }

    #[test]
    fn drop_targets() {
        let mut doc = doc();
        let [group, cube, _, _, light] = sample(&mut doc);
        let rows = build_rows(&doc, |id, _| *id == group);
        let (group_row, cube_row, light_row) = (&rows[0], &rows[1], &rows[3]);
        assert_eq!(drop_target(cube_row, DropZone::On), (Some(cube.clone()), None));
        assert_eq!(drop_target(cube_row, DropZone::Before), (Some(group.clone()), Some(0)));
        assert_eq!(drop_target(cube_row, DropZone::After), (Some(group.clone()), Some(1)), "a closed node: after it, not inside");
        assert_eq!(drop_target(group_row, DropZone::After), (Some(group.clone()), Some(0)), "an open node: its first child");
        assert_eq!(drop_target(group_row, DropZone::Before), (None, Some(0)));
        assert_eq!(drop_target(light_row, DropZone::After), (None, Some(2)));
        let _ = light;
    }

    #[test]
    fn reordering_among_the_same_siblings() {
        let mut doc = doc();
        let a = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        let b = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let c = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        let roots = doc.roots();
        assert_eq!(insertion_index(&roots, std::slice::from_ref(&a), 2), 1, "the moved node leaves a gap before the target");
        assert_eq!(insertion_index(&roots, std::slice::from_ref(&c), 1), 1);
        assert_eq!(insertion_index(&roots, std::slice::from_ref(&a), 0), 0);
        assert_eq!(insertion_index(&[], std::slice::from_ref(&a), 3), 3);

        // The whole path of a drop: "Empty" dropped on the bottom quarter of "Cube".
        let mut panel = HierarchyPanel::default();
        let mut events = Vec::new();
        let rows = build_rows(&doc, |_, _| true);
        let (parent, index) = drop_target(&rows[1], DropZone::After);
        panel.apply(&mut doc, Action::Move { ids: vec![a.clone()], parent, index }, &[], &mut events).unwrap();
        assert_eq!(root_names(&doc), "Cube Empty Sphere");
        // And back up: "Sphere" on the top quarter of "Cube".
        let rows = build_rows(&doc, |_, _| true);
        let (parent, index) = drop_target(&rows[0], DropZone::Before);
        panel.apply(&mut doc, Action::Move { ids: vec![c.clone()], parent, index }, &[], &mut events).unwrap();
        assert_eq!(root_names(&doc), "Sphere Cube Empty");
        // On a row: a child, and the new parent opens to show it.
        panel.apply(&mut doc, Action::Move { ids: vec![c.clone()], parent: Some(b.clone()), index: None }, &[], &mut events).unwrap();
        assert_eq!(doc.parent(&c), Some(b.clone()));
        assert!(panel.is_open(&b, 1) && panel.is_open(&b, 0));
        // What the document rejects comes back as an error.
        assert!(panel.apply(&mut doc, Action::Move { ids: vec![b.clone()], parent: Some(c), index: None }, &[], &mut events).is_err());
        assert!(events.is_empty());
    }

    #[test]
    fn actions_go_through_the_document() {
        let mut doc = doc();
        let mut panel = HierarchyPanel::default();
        let mut events = Vec::new();
        panel.apply(&mut doc, Action::Create(NewNode::cube(), None), &[], &mut events).unwrap();
        let cube = doc.primary().cloned().unwrap();
        let y = doc.world.scene[doc.object(&cube).unwrap()].transform.position.y;
        assert!((y - 0.5).abs() < 1e-6, "a root rests on the ground");
        panel.apply(&mut doc, Action::Create(NewNode::PointLight, Some(cube.clone())), &[], &mut events).unwrap();
        let light = doc.primary().cloned().unwrap();
        assert_eq!(doc.world.scene[doc.object(&light).unwrap()].transform.position, Vec3::ZERO, "a child sits at its parent");
        assert_eq!(doc.parent(&light), Some(cube.clone()));

        panel.apply(&mut doc, Action::SetVisible(cube.clone(), false), &[], &mut events).unwrap();
        assert!(!doc.world.scene[doc.object(&cube).unwrap()].visible);
        panel.apply(&mut doc, Action::Rename(cube.clone(), " Crate ".into()), &[], &mut events).unwrap();
        assert_eq!(doc.name(&cube), "Crate");
        panel.apply(&mut doc, Action::MoveToRoot, &[], &mut events).unwrap();
        assert_eq!(doc.parent(&light), None);
        panel.apply(&mut doc, Action::Range(cube.clone()), &[cube.clone(), light.clone()], &mut events).unwrap();
        assert_eq!(doc.selection().len(), 2);
        panel.apply(&mut doc, Action::Delete, &[], &mut events).unwrap();
        assert_eq!(doc.node_count(), 0);
        // "Save as prefab" is the workspace's job: the panel only asks for a path.
        panel.apply(&mut doc, Action::MakePrefab(cube.clone()), &[], &mut events).unwrap();
        assert_eq!(events, vec![SceneEvent::MakePrefab(cube.clone())]);
        events.clear();
        panel.apply(&mut doc, Action::Focus(cube.clone()), &[], &mut events).unwrap();
        assert_eq!(events, vec![SceneEvent::Focus(cube)]);
    }

    #[test]
    fn only_prefabs_of_the_game_are_accepted() {
        let root = Path::new("/games/demo");
        assert_eq!(prefab_game_path(root, Path::new("/games/demo/prefabs/door.prefab")).as_deref(), Some("prefabs/door.prefab"));
        assert_eq!(prefab_game_path(root, Path::new("/games/demo/door.PREFAB")).as_deref(), Some("door.PREFAB"));
        assert_eq!(prefab_game_path(root, Path::new("/games/demo/models/door.glb")), None);
        assert_eq!(prefab_game_path(root, Path::new("/elsewhere/door.prefab")), None);
    }

    #[test]
    fn ten_thousand_nodes_flatten_quickly() {
        let mut doc = doc();
        for g in 0..100 {
            let group = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
            for _ in 0..99 {
                doc.create(&NewNode::Empty, Some(&group), Vec3::ZERO).unwrap();
            }
            let _ = g;
        }
        let rows = build_rows(&doc, |_, _| true);
        assert_eq!(rows.len(), 10_000);
        assert_eq!(build_rows(&doc, |_, _| false).len(), 100);
        assert_eq!(rows[100].depth, 0);
        assert_eq!((rows[199].depth, rows[199].index), (1, 98));
    }
}

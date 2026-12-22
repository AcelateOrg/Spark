//! Visual editing of an interface file (`*.ui.toml`): the screen as the game draws it, the tree of its elements and
//! their fields. The code tab owns the text, its drafts and the save; an edit here writes the text anew.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use engine::script::ui_preview::UiPreview;
use engine::ui_file::{self, CONTROLS, FIELDS, Field, FieldKind, Fields, KINDS, STYLE_FIELDS, UiFile, UiNode, get, set};
use spark_reflect::Value;

use super::file_view::FileView;
use crate::i18n::{t, tf};
use crate::preview::gpu::Surface;
use crate::theme::{self, icon};

const HISTORY: usize = 100;
const HANDLE: f32 = 7.0;
const SNAP: f32 = 8.0;
/// Frames drawn after an edit, for colors and sizes that change smoothly.
const SETTLE: u32 = 30;
const SCREENS: [(&str, [f32; 2]); 6] = [
    ("1280 × 720", [1280.0, 720.0]),
    ("1920 × 1080", [1920.0, 1080.0]),
    ("2560 × 1080", [2560.0, 1080.0]),
    ("1280 × 800", [1280.0, 800.0]),
    ("1024 × 768", [1024.0, 768.0]),
    ("720 × 1280", [720.0, 1280.0]),
];

type NodePath = Vec<usize>;

pub(super) fn is_interface(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().ends_with(ui_file::SUFFIX))
}

/// What the inspector edits.
#[derive(Clone, Debug, PartialEq)]
enum Pick {
    Node(NodePath),
    Style(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Grip {
    /// Which sides follow the mouse: left, top, right, bottom.
    sides: [bool; 4],
}

struct Drag {
    grip: Grip,
    from: Rect,
    moved: Vec2,
}

struct Cx<'a> {
    /// Named styles of the file.
    styles: Vec<String>,
    root: &'a Path,
}

/// An edit that waits until the file is not borrowed any more.
enum Edit {
    Field { style: bool, name: &'static str, value: Option<Value> },
    Add(NodePath, UiNode),
    Remove(NodePath),
    Duplicate(NodePath),
    Move { from: NodePath, to: NodePath },
    AddStyle,
    RemoveStyle(String),
    RenameStyle(String, String),
    Screen([f32; 2]),
}

#[derive(Default)]
pub(super) struct InterfaceEditor {
    as_text: bool,
    file: UiFile,
    /// Text the file was read from or written to.
    seen: Option<String>,
    error: Option<String>,
    pick: Option<Pick>,
    undo: Vec<UiFile>,
    redo: Vec<UiFile>,
    /// The field being dragged or typed in: its steps are one undo.
    gesture: Option<String>,
    preview: Option<UiPreview>,
    surface: Surface,
    preview_error: Option<String>,
    rects: Vec<(NodePath, [f32; 4])>,
    stale: bool,
    settle: u32,
    /// The controls work, as in the game.
    live: bool,
    /// Move and resize in steps.
    free: bool,
    drag: Option<Drag>,
    rename: Option<(String, String)>,
    root: PathBuf,
}

/// What a new file starts with.
pub(super) fn empty() -> String {
    UiFile::default().write()
}

impl FileView for InterfaceEditor {
    fn as_text(&self) -> bool {
        self.as_text
    }

    fn set_as_text(&mut self, on: bool) {
        self.as_text = on;
    }

    fn badge(&self) -> (&'static str, &'static str) {
        (icon::LAYOUT, t("interface.status"))
    }

    fn select(&mut self, id: &str, text: &str) {
        self.sync(text);
        let mut found = None;
        self.file.root.walk(&mut Vec::new(), &mut |path, node| {
            if node.id() == Some(id) {
                found = Some(path.to_vec());
            }
        });
        if let Some(path) = found {
            self.pick = Some(Pick::Node(path));
        }
    }

    fn history(&mut self, redo: bool, text: &mut String) {
        self.sync(text);
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some(file) = from.pop() else { return };
        to.push(std::mem::replace(&mut self.file, file));
        self.gesture = None;
        self.write(text);
    }

    fn files_changed(&mut self) {
        // A picture may be another one now: the preview starts over.
        self.preview = None;
    }

    fn ui(&mut self, ui: &mut egui::Ui, root: &Path, text: &mut String) -> bool {
        self.sync(text);
        if self.root != root {
            self.root = root.to_owned();
        }
        if self.as_text || self.error.is_some() {
            ui.horizontal_wrapped(|ui| match &self.error {
                Some(e) => {
                    ui.colored_label(theme::ERROR, e);
                }
                None if ui.button(format!("{}  {}", icon::LAYOUT, t("interface.show"))).clicked() => self.as_text = false,
                None => {}
            });
            return !(self.as_text || self.error.is_some());
        }
        let mut edits = Vec::new();
        self.toolbar(ui, text, &mut edits);
        self.screen(ui, root, &mut edits);
        self.keys(ui, &mut edits);
        self.finish(ui, edits, text);
        !self.as_text
    }

    fn panel(&mut self, ui: &mut egui::Ui, inspector: bool, text: &mut String) {
        self.sync(text);
        if let Some(e) = &self.error {
            ui.colored_label(theme::ERROR, e);
            return;
        }
        let mut edits = Vec::new();
        egui::ScrollArea::vertical().id_salt(("interface-panel", inspector)).auto_shrink([false, false]).show(ui, |ui| {
            if inspector {
                self.inspector(ui, &mut edits);
            } else {
                self.tree(ui, &mut edits);
            }
        });
        self.finish(ui, edits, text);
    }
}

impl InterfaceEditor {
    /// Reads the text again when something else changed it.
    fn sync(&mut self, text: &str) {
        if self.seen.as_deref() == Some(text) {
            return;
        }
        self.seen = Some(text.to_owned());
        match UiFile::parse(text) {
            Ok(file) => {
                self.file = file;
                self.error = None;
                self.stale = true;
                if let Some(Pick::Node(path)) = &self.pick
                    && self.file.root.at(path).is_none()
                {
                    self.pick = None;
                }
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn write(&mut self, text: &mut String) {
        *text = self.file.write();
        self.seen = Some(text.clone());
        self.stale = true;
    }

    fn remember(&mut self, gesture: Option<String>) {
        if gesture.is_none() || self.gesture != gesture {
            if self.undo.len() >= HISTORY {
                self.undo.remove(0);
            }
            self.undo.push(self.file.clone());
            self.redo.clear();
        }
        self.gesture = gesture;
    }

    fn apply(&mut self, edit: Edit, text: &mut String) {
        match edit {
            Edit::Field { style, name, value } => {
                let Some(pick) = self.pick.clone() else { return };
                self.remember(Some(format!("{pick:?} {style} {name}")));
                let list = if style { STYLE_FIELDS } else { FIELDS };
                let fields = match &pick {
                    Pick::Node(path) => {
                        let Some(node) = self.file.root.at_mut(path) else { return };
                        if style { &mut node.style } else { &mut node.fields }
                    }
                    Pick::Style(name) => match self.file.styles.iter_mut().find(|(n, _)| n == name) {
                        Some((_, fields)) => fields,
                        None => return,
                    },
                };
                // `true` turns the default shadow on; off is no shadow at all.
                let value = value.filter(|v| !(style && name == "shadow" && *v == Value::Bool(false)));
                set(fields, list, name, value);
            }
            Edit::Add(parent, mut node) => {
                self.remember(None);
                self.name(&mut node);
                let Some(at) = self.file.root.at_mut(&parent) else { return };
                at.children.push(node);
                let index = at.children.len() - 1;
                self.pick = Some(Pick::Node([parent, vec![index]].concat()));
            }
            Edit::Remove(path) => {
                let Some((&last, parent)) = path.split_last() else { return };
                self.remember(None);
                if let Some(parent) = self.file.root.at_mut(parent) {
                    parent.children.remove(last);
                }
                self.pick = Some(Pick::Node(parent.to_vec()));
            }
            Edit::Duplicate(path) => {
                let Some((&last, parent)) = path.split_last() else { return };
                let Some(mut copy) = self.file.root.at(&path).cloned() else { return };
                self.remember(None);
                self.name(&mut copy);
                if let Some(parent) = self.file.root.at_mut(parent) {
                    parent.children.insert(last + 1, copy);
                }
                self.pick = Some(Pick::Node([parent, &[last + 1]].concat()));
            }
            Edit::Move { from, mut to } => {
                let (Some((&last, parent)), false) = (from.split_last(), to.starts_with(&from)) else { return };
                self.remember(None);
                let Some(node) = self.file.root.at_mut(parent).map(|p| p.children.remove(last)) else { return };
                // What followed the node in its parent moved up by one.
                if to.len() > parent.len() && to.starts_with(parent) && to[parent.len()] > last {
                    to[parent.len()] -= 1;
                }
                let Some((index, target)) = to.split_last() else { return };
                if let Some(target) = self.file.root.at_mut(target) {
                    let index = (*index).min(target.children.len());
                    target.children.insert(index, node);
                }
                self.pick = Some(Pick::Node(to));
            }
            Edit::AddStyle => {
                self.remember(None);
                let name = (1..).map(|n| format!("style_{n}")).find(|n| self.file.styles.iter().all(|(s, _)| s != n)).unwrap_or_default();
                self.file.styles.push((name.clone(), Vec::new()));
                self.pick = Some(Pick::Style(name));
            }
            Edit::RemoveStyle(name) => {
                self.remember(None);
                self.file.styles.retain(|(n, _)| *n != name);
                rename_style(&mut self.file, &name, None);
                self.pick = None;
            }
            Edit::RenameStyle(from, to) => {
                if to.is_empty() || self.file.styles.iter().any(|(n, _)| *n == to) {
                    return;
                }
                self.remember(None);
                if let Some(style) = self.file.styles.iter_mut().find(|(n, _)| *n == from) {
                    style.0.clone_from(&to);
                }
                rename_style(&mut self.file, &from, Some(&to));
                self.pick = Some(Pick::Style(to));
            }
            Edit::Screen(size) => {
                self.remember(None);
                self.file.size = size;
            }
        }
        self.write(text);
    }

    /// Gives a new element and what is in it ids nobody has yet.
    fn name(&self, node: &mut UiNode) {
        let mut taken = std::collections::HashSet::new();
        self.file.root.walk(&mut Vec::new(), &mut |_, n| taken.extend(n.id().map(String::from)));
        fn walk(node: &mut UiNode, taken: &mut std::collections::HashSet<String>) {
            if node.id().is_some() || CONTROLS.contains(&node.kind.as_str()) {
                let base = node.id().unwrap_or(&node.kind).trim_end_matches(|c: char| c.is_ascii_digit() || c == '_').to_string();
                let id = (1..).map(|n| format!("{base}_{n}")).find(|id| !taken.contains(id)).unwrap_or_default();
                taken.insert(id.clone());
                set(&mut node.fields, FIELDS, "id", Some(Value::Str(id)));
            }
            for child in &mut node.children {
                walk(child, taken);
            }
        }
        walk(node, &mut taken);
    }

    fn finish(&mut self, ui: &egui::Ui, edits: Vec<Edit>, text: &mut String) {
        for edit in edits {
            self.apply(edit, text);
            ui.ctx().request_repaint();
        }
        if ui.input(|i| i.pointer.any_released()) {
            self.gesture = None;
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, text: &str, edits: &mut Vec<Edit>) {
        ui.horizontal_wrapped(|ui| {
            ui.menu_button(format!("{}  {}", icon::PLUS, t("interface.add")), |ui| self.add_menu(ui, edits));
            ui.separator();
            if theme::command_button(ui, icon::RUN, t("interface.live"), self.live, t("interface.live_hint")).clicked() {
                self.live = !self.live;
                self.drag = None;
            }
            if theme::icon_button(ui, icon::SNAP, !self.free, t("interface.snap")).clicked() {
                self.free = !self.free;
            }
            ui.separator();
            let size = self.file.size;
            let name = format!("{} × {}", size[0], size[1]);
            egui::ComboBox::from_id_salt("interface-screen").selected_text(name).show_ui(ui, |ui| {
                for (name, screen) in SCREENS {
                    if ui.selectable_label(size == screen, name).clicked() && size != screen {
                        edits.push(Edit::Screen(screen));
                    }
                }
            });
            ui.separator();
            if ui.button("TOML").on_hover_text(t("asset.open_text")).clicked() {
                self.as_text = true;
            }
            if text.lines().any(|l| l.trim_start().starts_with('#')) {
                ui.colored_label(theme::WARN, icon::WARN).on_hover_text(t("interface.comments"));
            }
        });
    }

    /// Where a new element goes: into the selected container, or next to the selected element.
    fn target(&self) -> NodePath {
        let Some(Pick::Node(path)) = &self.pick else { return Vec::new() };
        let mut path = path.clone();
        while self.file.root.at(&path).is_some_and(|n| !n.is_container()) {
            path.pop();
        }
        path
    }

    fn add_menu(&self, ui: &mut egui::Ui, edits: &mut Vec<Edit>) {
        for kind in KINDS {
            // Its parts are written in the text of the file.
            if kind == "rich_text" {
                continue;
            }
            if theme::menu_action(ui, kind_icon(kind), kind_name(kind), "", true).clicked() {
                let parent = self.target();
                let free = self.file.root.at(&parent).is_some_and(|p| matches!(p.kind.as_str(), "overlay" | "panel"));
                edits.push(Edit::Add(parent, new_node(kind, free)));
                ui.close();
            }
        }
    }

    fn keys(&self, ui: &egui::Ui, edits: &mut Vec<Edit>) {
        if self.live || ui.ctx().text_edit_focused() || !ui.rect_contains_pointer(ui.max_rect()) {
            return;
        }
        let Some(Pick::Node(path)) = &self.pick else { return };
        let (delete, copy) = ui.input_mut(|i| {
            (i.consume_key(egui::Modifiers::NONE, egui::Key::Delete), i.consume_key(egui::Modifiers::COMMAND, egui::Key::D))
        });
        if delete && !path.is_empty() {
            edits.push(Edit::Remove(path.clone()));
        }
        if copy && !path.is_empty() {
            edits.push(Edit::Duplicate(path.clone()));
        }
        let step = if ui.input(|i| i.modifiers.shift) { SNAP } else { 1.0 };
        let mut by = Vec2::ZERO;
        for (key, dir) in [
            (egui::Key::ArrowLeft, vec2(-1.0, 0.0)),
            (egui::Key::ArrowRight, vec2(1.0, 0.0)),
            (egui::Key::ArrowUp, vec2(0.0, -1.0)),
            (egui::Key::ArrowDown, vec2(0.0, 1.0)),
        ] {
            by += dir * ui.input(|i| i.num_presses(key)) as f32 * step;
        }
        if by != Vec2::ZERO && self.is_free(path) {
            edits.push(anchor_edit(moved(self.anchor(path), [true; 4], by)));
        }
    }

    // ---- the screen ----------------------------------------------------------------------------

    fn draw_preview(&mut self, ui: &egui::Ui, root: &Path, rect: Rect) {
        let ppp = ui.ctx().pixels_per_point();
        let size = ((rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32);
        if self.preview.is_none() {
            let mut world = engine::World::new();
            engine::physics::install(&mut world);
            match UiPreview::new(root, world) {
                Ok(mut preview) => {
                    preview.set_language(crate::i18n::lang().code(), &texts(root));
                    self.preview = Some(preview);
                    self.stale = true;
                }
                Err(e) => {
                    self.preview_error = Some(e);
                    return;
                }
            }
        }
        let Some(preview) = &mut self.preview else { return };
        if std::mem::take(&mut self.stale) {
            self.preview_error = preview.set(&self.file).err();
            self.settle = SETTLE;
        }
        let mouse = ui.input(|i| {
            let at = i.pointer.latest_pos().filter(|p| self.live && rect.contains(*p))?;
            let at = (at - rect.min) * ppp;
            Some((engine::Vec2::new(at.x, at.y), i.pointer.primary_down()))
        });
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        if let Err(e) = preview.frame(size, dt, mouse) {
            self.preview_error = Some(e);
        }
        self.rects = preview.rects(&self.file);
        self.surface.set_gpu(crate::preview::gpu::shared(ui.ctx()).as_ref());
        if let Some(e) = self.surface.draw_canvas(ui, rect, &mut preview.world) {
            self.preview_error = Some(e);
        }
        if self.live || self.settle > 0 {
            self.settle = self.settle.saturating_sub(1);
            ui.ctx().request_repaint();
        }
    }

    fn screen(&mut self, ui: &mut egui::Ui, root: &Path, edits: &mut Vec<Edit>) {
        if let Some(e) = &self.preview_error {
            ui.add(egui::Label::new(RichText::new(e).color(theme::ERROR)).wrap());
        }
        let (area, response) = ui.allocate_exact_size(ui.available_size().max(vec2(32.0, 32.0)), Sense::click_and_drag());
        let [w, h] = self.file.size;
        let zoom = ((area.width() - 24.0) / w).min((area.height() - 24.0) / h).max(0.02);
        let screen = Rect::from_center_size(area.center(), vec2(w, h) * zoom);
        ui.painter().rect_filled(area, 0.0, theme::BG);
        checker(ui, screen);
        self.draw_preview(ui, root, screen);
        ui.painter().rect_stroke(screen, 0.0, Stroke::new(1.0, theme::BORDER), StrokeKind::Outside);
        if self.live {
            return;
        }
        let place = |r: &[f32; 4]| Rect::from_min_size(screen.min + vec2(r[0], r[1]) * zoom, vec2(r[2], r[3]) * zoom);
        let pointer = response.hover_pos().or_else(|| response.interact_pointer_pos());
        // The innermost, last drawn element under the mouse.
        let under = pointer.and_then(|p| self.rects.iter().rev().find(|(path, r)| !path.is_empty() && place(r).contains(p)));
        let hovered = under.map(|(path, _)| path.clone());
        if let Some((_, r)) = under.filter(|_| self.drag.is_none()) {
            ui.painter().rect_stroke(place(r), 0.0, Stroke::new(1.0, theme::INFO.gamma_multiply(0.7)), StrokeKind::Inside);
        }
        let picked = match &self.pick {
            Some(Pick::Node(path)) => self.rects.iter().find(|(p, _)| p == path).map(|(p, r)| (p.clone(), place(r))),
            _ => None,
        };
        let mut grip = None;
        if let Some((path, rect)) = &picked {
            ui.painter().rect_stroke(*rect, 0.0, Stroke::new(1.5, theme::ACCENT), StrokeKind::Outside);
            if self.is_free(path) {
                for (at, sides) in handles(*rect) {
                    let dot = Rect::from_center_size(at, Vec2::splat(HANDLE));
                    ui.painter().rect(dot, 1.0, Color32::WHITE, Stroke::new(1.0, theme::ACCENT), StrokeKind::Inside);
                    if pointer.is_some_and(|p| dot.expand(3.0).contains(p)) {
                        grip = Some(Grip { sides });
                    }
                }
                if grip.is_none() && pointer.is_some_and(|p| rect.contains(p)) {
                    grip = Some(Grip { sides: [true; 4] });
                }
            }
        }
        if let Some(grip) = self.drag.as_ref().map(|d| d.grip).or(grip) {
            ui.ctx().set_cursor_icon(cursor(grip));
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            let pressed = ui.input(|i| i.pointer.press_origin()).or(pointer);
            let on_picked = picked.as_ref().is_some_and(|(_, r)| pressed.is_some_and(|p| r.expand(HANDLE).contains(p)));
            if !on_picked && let Some(path) = hovered.clone() {
                // Grab and move in one go.
                grip = self.is_free(&path).then_some(Grip { sides: [true; 4] });
                self.pick = Some(Pick::Node(path));
            }
            let from = match &self.pick {
                Some(Pick::Node(path)) => self.rects.iter().find(|(p, _)| p == path).map(|(_, r)| *r),
                _ => None,
            };
            if let (Some(grip), Some(r)) = (grip, from) {
                self.drag = Some(Drag { grip, from: Rect::from_min_size(pos2(r[0], r[1]), vec2(r[2], r[3])), moved: Vec2::ZERO });
                self.gesture = None;
            }
        }
        if let (Some(Pick::Node(path)), Some(drag)) = (&self.pick, &mut self.drag) {
            let before = drag.step(self.free);
            drag.moved += response.drag_delta() / zoom;
            let by = drag.step(self.free) - before;
            if by != Vec2::ZERO {
                let sides = drag.grip.sides;
                let anchor = self.file.root.at(path).map(anchor_of).unwrap_or_default();
                edits.push(anchor_edit(moved(anchor, sides, by)));
            }
            if response.drag_stopped() || !response.dragged() {
                self.drag = None;
            }
        }
        if response.clicked() || response.secondary_clicked() {
            self.pick = Some(Pick::Node(hovered.unwrap_or_default()));
        }
        response.context_menu(|ui| self.node_menu(ui, edits));
    }

    fn node_menu(&self, ui: &mut egui::Ui, edits: &mut Vec<Edit>) {
        ui.menu_button(format!("{}  {}", icon::PLUS, t("interface.add")), |ui| self.add_menu(ui, edits));
        let Some(Pick::Node(path)) = self.pick.as_ref().filter(|p| **p != Pick::Node(Vec::new())) else { return };
        if theme::menu_action(ui, icon::COPY, t("interface.duplicate"), "Ctrl+D", true).clicked() {
            edits.push(Edit::Duplicate(path.clone()));
            ui.close();
        }
        if theme::menu_action(ui, icon::TRASH, t("interface.remove"), "Del", true).clicked() {
            edits.push(Edit::Remove(path.clone()));
            ui.close();
        }
    }

    /// Placed by an anchor: its parent leaves the place to it.
    fn is_free(&self, path: &[usize]) -> bool {
        let Some((_, parent)) = path.split_last() else { return false };
        self.file.root.at(parent).is_some_and(|p| matches!(p.kind.as_str(), "overlay" | "panel"))
    }

    fn anchor(&self, path: &[usize]) -> Anchor {
        self.file.root.at(path).map(anchor_of).unwrap_or_default()
    }

    // ---- the tree ------------------------------------------------------------------------------

    fn tree(&mut self, ui: &mut egui::Ui, edits: &mut Vec<Edit>) {
        ui.menu_button(format!("{}  {}", icon::PLUS, t("interface.add")), |ui| self.add_menu(ui, edits));
        ui.add_space(4.0);
        let mut rows = Vec::new();
        self.file
            .root
            .walk(&mut Vec::new(), &mut |path, node| rows.push((path.to_vec(), title(node), node.is_container(), node.kind.clone())));
        for (path, name, container, kind) in rows {
            let selected = self.pick == Some(Pick::Node(path.clone()));
            let row = ui
                .horizontal(|ui| {
                    ui.add_space(path.len() as f32 * 14.0);
                    let text = RichText::new(format!("{}  {name}", kind_icon(&kind)));
                    ui.add(egui::Button::selectable(selected, text).right_text("").truncate().sense(Sense::click_and_drag()))
                })
                .inner;
            if !path.is_empty() {
                row.dnd_set_drag_payload(path.clone());
            }
            if row.clicked() || row.secondary_clicked() || row.drag_started() {
                self.pick = Some(Pick::Node(path.clone()));
            }
            if let (Some(p), Some(_)) = (ui.input(|i| i.pointer.hover_pos()), row.dnd_hover_payload::<NodePath>()) {
                let part = (p.y - row.rect.top()) / row.rect.height();
                let line = |y| {
                    ui.painter().hline(row.rect.x_range(), y, Stroke::new(2.0, theme::ACCENT));
                };
                let to = match (path.split_last(), container) {
                    // The edges of a row put it before or after, the middle puts it in.
                    (Some((last, parent)), true) if part < 0.25 => (line(row.rect.top()), [parent, &[*last]].concat()).1,
                    (Some((last, parent)), false) if part < 0.5 => (line(row.rect.top()), [parent, &[*last]].concat()).1,
                    (Some((last, parent)), false) => (line(row.rect.bottom()), [parent, &[last + 1]].concat()).1,
                    _ => {
                        ui.painter().rect_stroke(row.rect, 2.0, Stroke::new(1.5, theme::ACCENT), StrokeKind::Inside);
                        [path.clone(), vec![usize::MAX]].concat()
                    }
                };
                if let Some(from) = row.dnd_release_payload::<NodePath>()
                    && *from != to
                {
                    let mut to = to;
                    if to.last() == Some(&usize::MAX) {
                        to.pop();
                        let end = self.file.root.at(&to).map_or(0, |n| n.children.len());
                        to.push(end);
                    }
                    edits.push(Edit::Move { from: from.to_vec(), to });
                }
            }
            row.context_menu(|ui| self.node_menu(ui, edits));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            theme::caption(ui, t("interface.styles"));
            if theme::icon_button(ui, icon::PLUS, false, t("interface.add_style")).clicked() {
                edits.push(Edit::AddStyle);
            }
        });
        for (name, _) in &self.file.styles {
            let pick = Pick::Style(name.clone());
            let button = egui::Button::selectable(self.pick.as_ref() == Some(&pick), format!("{}  {name}", icon::MATERIAL));
            let row = ui.add(button.right_text("").truncate());
            if row.clicked() || row.secondary_clicked() {
                self.pick = Some(pick);
            }
            row.context_menu(|ui| {
                if theme::menu_action(ui, icon::TRASH, t("interface.remove"), "", true).clicked() {
                    edits.push(Edit::RemoveStyle(name.clone()));
                    ui.close();
                }
            });
        }
    }

    // ---- the fields ----------------------------------------------------------------------------

    fn inspector(&mut self, ui: &mut egui::Ui, edits: &mut Vec<Edit>) {
        let cx = Cx { styles: self.file.styles.iter().map(|(n, _)| n.clone()).collect(), root: &self.root.clone() };
        match self.pick.clone() {
            None => {
                theme::empty_state(ui, icon::LAYOUT, t("interface.nothing"));
            }
            Some(Pick::Style(name)) => {
                let mut draft = match &self.rename {
                    Some((of, draft)) if *of == name => draft.clone(),
                    _ => name.clone(),
                };
                theme::form_row(ui, t("interface.style_name"), |ui| {
                    let field = ui.add(egui::TextEdit::singleline(&mut draft).desired_width(f32::INFINITY));
                    if field.lost_focus() && draft != name {
                        edits.push(Edit::RenameStyle(name.clone(), draft.trim().to_owned()));
                    }
                });
                self.rename = Some((name.clone(), draft));
                let Some((_, fields)) = self.file.styles.iter().find(|(n, _)| *n == name) else { return };
                for f in STYLE_FIELDS.iter().filter(|f| f.name != "name" && f.on.is_empty()) {
                    row(ui, f, fields, true, "", &cx, edits);
                }
            }
            Some(Pick::Node(path)) => {
                let Some(node) = self.file.root.at(&path) else { return };
                theme::panel_header(ui, kind_icon(&node.kind), kind_name(&node.kind), node.id().unwrap_or(""), theme::INFO);
                let has = |f: &Field| f.on.is_empty() || f.on.contains(&node.kind.as_str());
                let free = self.is_free(&path);
                let (place, own): (Vec<Field>, Vec<Field>) = FIELDS
                    .iter()
                    .filter(|f| has(f))
                    .partition(|f| matches!(f.name, "anchor" | "size" | "grow" | "shrink" | "basis" | "min_size" | "max_size" | "cross"));
                if theme::property_group(ui, "interface-element", t("interface.element"), false) {
                    for f in &own {
                        row(ui, f, &node.fields, false, &node.kind, &cx, edits);
                    }
                }
                if !path.is_empty() && theme::property_group(ui, "interface-place", t("interface.place"), false) {
                    if free {
                        let rect = |p: &[usize]| self.rects.iter().find(|(q, _)| q == p).map(|(_, r)| *r);
                        let parent = rect(&path[..path.len() - 1]).map(|r| inset(r, self.pad(&path[..path.len() - 1])));
                        anchor_ui(ui, anchor_of(node), rect(&path), parent, edits);
                    } else {
                        for f in place.iter().filter(|f| f.name != "anchor") {
                            row(ui, f, &node.fields, false, &node.kind, &cx, edits);
                        }
                    }
                }
                if theme::property_group(ui, "interface-style", t("interface.style"), false) {
                    for f in STYLE_FIELDS.iter().filter(|f| has(f)) {
                        row(ui, f, &node.style, true, &node.kind, &cx, edits);
                    }
                }
            }
        }
    }

    /// The `pad` of a container, its own or that of its named style.
    fn pad(&self, path: &[usize]) -> f32 {
        let Some(node) = self.file.root.at(path) else { return 0.0 };
        if let Some(pad) = get(&node.style, "pad").and_then(number) {
            return pad;
        }
        let mut name = get(&node.style, "name");
        for _ in 0..8 {
            let Some(Value::Str(style)) = name else { break };
            let Some((_, fields)) = self.file.styles.iter().find(|(n, _)| n == style) else { break };
            if let Some(pad) = get(fields, "pad").and_then(number) {
                return pad;
            }
            name = get(fields, "extends");
        }
        0.0
    }
}

impl Drag {
    /// How far the mouse took the element, in whole steps unless it moves freely.
    fn step(&self, free: bool) -> Vec2 {
        if free {
            return self.moved.round();
        }
        let [left, top, ..] = self.grip.sides;
        let edge = pos2(if left { self.from.left() } else { self.from.right() }, if top { self.from.top() } else { self.from.bottom() });
        let snap = |edge: f32, by: f32| if by.abs() < 0.5 { 0.0 } else { ((edge + by) / SNAP).round() * SNAP - edge };
        vec2(snap(edge.x, self.moved.x), snap(edge.y, self.moved.y))
    }
}

/// Fractions of the parent and distances from them: left, top, right, bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Anchor {
    at: [f32; 4],
    offset: [f32; 4],
}

impl Default for Anchor {
    fn default() -> Self {
        Self { at: [0.0, 0.0, 1.0, 1.0], offset: [0.0; 4] }
    }
}

const ANCHOR_AT: [&str; 4] = ["x0", "y0", "x1", "y1"];
const ANCHOR_OFFSET: [&str; 4] = ["left", "top", "right", "bottom"];

fn anchor_of(node: &UiNode) -> Anchor {
    let mut out = Anchor::default();
    if let Some(Value::Map(fields)) = get(&node.fields, "anchor") {
        for i in 0..4 {
            if let Some(v) = get(fields, ANCHOR_AT[i]).and_then(number) {
                out.at[i] = v;
            }
            if let Some(v) = get(fields, ANCHOR_OFFSET[i]).and_then(number) {
                out.offset[i] = v;
            }
        }
    }
    out
}

/// Sides that follow the mouse go by `by`. The offsets of the right and the bottom point inwards.
fn moved(mut a: Anchor, sides: [bool; 4], by: Vec2) -> Anchor {
    for (i, delta) in [by.x, by.y, -by.x, -by.y].into_iter().enumerate() {
        if sides[i] {
            a.offset[i] += delta;
        }
    }
    a
}

fn anchor_value(a: Anchor) -> Value {
    let plain = Anchor::default();
    let mut fields = Fields::new();
    for ((name, at), usual) in ANCHOR_AT.iter().zip(a.at).zip(plain.at) {
        if at != usual {
            fields.push(((*name).into(), float(at)));
        }
    }
    for (name, offset) in ANCHOR_OFFSET.iter().zip(a.offset) {
        if offset != 0.0 {
            fields.push(((*name).into(), float(offset)));
        }
    }
    Value::Map(fields)
}

fn anchor_edit(a: Anchor) -> Edit {
    let value = (a != Anchor::default()).then(|| anchor_value(a));
    Edit::Field { style: false, name: "anchor", value }
}

/// The same rectangle held by other points of the parent.
fn hold(at: [f32; 4], rect: [f32; 4], parent: [f32; 4]) -> Anchor {
    let [x, y, w, h] = rect;
    let [px, py, pw, ph] = parent;
    let offset = [x - (px + pw * at[0]), y - (py + ph * at[1]), (px + pw * at[2]) - (x + w), (py + ph * at[3]) - (y + h)];
    Anchor { at, offset: offset.map(|v| (v * 10.0).round() / 10.0) }
}

fn inset([x, y, w, h]: [f32; 4], pad: f32) -> [f32; 4] {
    [x + pad, y + pad, w - pad * 2.0, h - pad * 2.0]
}

fn anchor_ui(ui: &mut egui::Ui, now: Anchor, rect: Option<[f32; 4]>, parent: Option<[f32; 4]>, edits: &mut Vec<Edit>) {
    // Which part of the parent it keeps to: three columns and three rows, and all of the width or height.
    let spans = [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0), (0.0, 1.0)];
    theme::form_row(ui, t("interface.anchor"), |ui| {
        let (area, response) = ui.allocate_exact_size(vec2(108.0, 84.0), Sense::click());
        let cell = vec2(area.width() / 4.0, area.height() / 4.0);
        for (column, x) in spans.iter().enumerate() {
            for (line, y) in spans.iter().enumerate() {
                let r = Rect::from_min_size(area.min + vec2(column as f32 * cell.x, line as f32 * cell.y), cell).shrink(2.0);
                let at = [x.0, y.0, x.1, y.1];
                let over = response.hover_pos().is_some_and(|p| r.contains(p));
                let fill = if now.at == at {
                    theme::ACCENT_DIM
                } else if over {
                    theme::RAISED
                } else {
                    theme::INPUT_BG
                };
                ui.painter().rect_filled(r, 2.0, fill);
                let inner = r.shrink(3.0);
                let mark = Rect::from_min_max(
                    pos2(
                        egui::lerp(inner.x_range(), x.0) - if x.0 == x.1 { x.0 * 5.0 } else { 0.0 },
                        egui::lerp(inner.y_range(), y.0) - if y.0 == y.1 { y.0 * 5.0 } else { 0.0 },
                    ),
                    pos2(
                        egui::lerp(inner.x_range(), x.1) + if x.0 == x.1 { (1.0 - x.0) * 5.0 } else { 0.0 },
                        egui::lerp(inner.y_range(), y.1) + if y.0 == y.1 { (1.0 - y.0) * 5.0 } else { 0.0 },
                    ),
                );
                ui.painter().rect_filled(mark, 1.0, theme::TEXT);
                if response.clicked()
                    && over
                    && let (Some(rect), Some(parent)) = (rect, parent)
                {
                    edits.push(anchor_edit(hold(at, rect, parent)));
                }
            }
        }
        response.on_hover_text(t("interface.anchor_hint"));
    });
    if let (Some(rect), Some(parent)) = (rect, parent) {
        theme::form_row(ui, t("interface.rect"), |ui| {
            let mut next = [rect[0] - parent[0], rect[1] - parent[1], rect[2], rect[3]].map(|v| (v * 10.0).round() / 10.0);
            let before = next;
            for (v, name) in next.iter_mut().zip(["X ", "Y ", "W ", "H "]) {
                ui.add(egui::DragValue::new(v).prefix(name).speed(1.0).max_decimals(1));
            }
            if next != before {
                let size = [next[2].max(1.0), next[3].max(1.0)];
                edits.push(anchor_edit(hold(now.at, [next[0] + parent[0], next[1] + parent[1], size[0], size[1]], parent)));
            }
        });
    }
}

/// One field: its caption, a control for its kind, and a button that clears it.
fn row(ui: &mut egui::Ui, f: &Field, fields: &Fields, style: bool, kind: &str, cx: &Cx, edits: &mut Vec<Edit>) {
    let now = get(fields, f.name);
    let label = caption(f.name);
    let mut next = None;
    ui.push_id((style, f.name), |ui| {
        theme::form_row(ui, label, |ui| {
            if let Some(value) = control(ui, f, now, kind, cx) {
                next = Some(Some(value));
            }
            if now.is_some() && theme::icon_button(ui, icon::CLOSE, false, t("interface.clear")).clicked() {
                next = Some(None);
            }
        });
    });
    if let Some(value) = next {
        edits.push(Edit::Field { style, name: f.name, value });
    }
}

fn control(ui: &mut egui::Ui, f: &Field, now: Option<&Value>, kind: &str, cx: &Cx) -> Option<Value> {
    let text_of = |v: Option<&Value>| match v {
        Some(Value::Str(s)) => s.clone(),
        _ => String::new(),
    };
    match f.kind {
        FieldKind::Text => text(ui, &text_of(now)).map(Value::Str),
        FieldKind::Texture => {
            let mut out = text(ui, &text_of(now)).map(Value::Str);
            if let Some(file) = ui.response().dnd_release_payload::<crate::scene::AssetDrag>()
                && let Ok(path) = file.0.strip_prefix(cx.root)
            {
                out = Some(Value::Str(path.to_string_lossy().replace('\\', "/")));
            }
            out
        }
        FieldKind::Number { min, max, step } => {
            let mut v = now.and_then(number).unwrap_or(0.0);
            let mut field = egui::DragValue::new(&mut v)
                .range(min..=max)
                // Only a hand changes a value: one that is out of range stays as it is written.
                .clamp_existing_to_range(false)
                .speed(f64::from(step))
                .max_decimals(3);
            if now.is_none() {
                field = field.custom_formatter(|_, _| "–".into());
            }
            ui.add(field).changed().then(|| float(v))
        }
        FieldKind::Switch => {
            let mut on = match now {
                Some(Value::Bool(b)) => *b,
                // A shadow written out in full.
                Some(_) => true,
                None => f.name == "visible",
            };
            theme::switch(ui, &mut on, false, "", f.name).changed().then_some(Value::Bool(on))
        }
        FieldKind::Color => {
            if let Some(Value::Map(_)) = now {
                ui.label(RichText::new(t("interface.in_text")).color(theme::TEXT_DIM));
                return None;
            }
            let mut c = now.and_then(color).unwrap_or([255, 255, 255, 0]);
            let changed = ui.color_edit_button_srgba_unmultiplied(&mut c).changed();
            let [r, g, b, a] = c;
            if now.is_some() {
                ui.label(RichText::new(format!("#{r:02x}{g:02x}{b:02x}{a:02x}")).monospace().color(theme::TEXT_DIM));
            }
            changed.then(|| Value::Str(if a == 255 { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("#{r:02x}{g:02x}{b:02x}{a:02x}") }))
        }
        FieldKind::Choice(names) => choice(ui, f.name, &text_of(now), names.iter().copied()),
        FieldKind::Style => choice(ui, f.name, &text_of(now), cx.styles.iter().map(String::as_str)),
        FieldKind::Four => {
            let mut v = match now {
                Some(Value::List(l)) if l.len() == 4 => [0, 1, 2, 3].map(|i| number(&l[i]).unwrap_or(0.0)),
                Some(v) => [number(v).unwrap_or(0.0); 4],
                None => [0.0; 4],
            };
            let id = ui.id().with("four");
            let mut each = ui.data(|d| d.get_temp(id)).unwrap_or(v.iter().any(|x| *x != v[0]));
            let mut changed = false;
            for x in v.iter_mut().take(if each { 4 } else { 1 }) {
                let field = egui::DragValue::new(x).range(0.0..=4096.0).clamp_existing_to_range(false).max_decimals(1);
                changed |= ui.add(if now.is_none() { field.custom_formatter(|_, _| "–".into()) } else { field }).changed();
            }
            if theme::icon_button(ui, icon::SQUARES, each, t("interface.each")).clicked() {
                each = !each;
                ui.data_mut(|d| d.insert_temp(id, each));
                changed |= !each && now.is_some();
            }
            changed.then(|| if each { Value::List(v.iter().map(|x| float(*x)).collect()) } else { float(v[0]) })
        }
        FieldKind::Size => {
            let now = now.map(size_text).unwrap_or_default();
            text(ui, &now).and_then(|s| size_value(&s))
        }
        FieldKind::Sizes | FieldKind::Texts => {
            let items = match now {
                Some(Value::List(l)) => l.iter().map(size_text).collect::<Vec<_>>().join(", "),
                _ => String::new(),
            };
            let list = text(ui, &items)?;
            let parts = list.split(',').map(str::trim).filter(|p| !p.is_empty());
            if f.kind == FieldKind::Texts {
                return Some(Value::List(parts.map(|p| Value::Str(p.into())).collect()));
            }
            Some(Value::List(parts.filter_map(size_value).collect()))
        }
        FieldKind::Value => match kind {
            "checkbox" => {
                let mut on = matches!(now, Some(Value::Bool(true)));
                theme::switch(ui, &mut on, false, "", f.name).changed().then_some(Value::Bool(on))
            }
            "slider" | "progress" => {
                let mut v = now.and_then(number).unwrap_or(0.0);
                ui.add(egui::DragValue::new(&mut v).speed(0.01).max_decimals(3)).changed().then(|| float(v))
            }
            "dropdown" => {
                let mut v = now.and_then(number).unwrap_or(1.0) as i64;
                ui.add(egui::DragValue::new(&mut v).range(1..=4096).clamp_existing_to_range(false)).changed().then_some(Value::Int(v))
            }
            _ => text(ui, &text_of(now)).map(Value::Str),
        },
        FieldKind::Anchor | FieldKind::Raw => {
            ui.label(RichText::new(t("interface.in_text")).color(theme::TEXT_DIM));
            None
        }
    }
}

/// A line of text; the new text when it was changed.
pub(super) fn text(ui: &mut egui::Ui, now: &str) -> Option<String> {
    // A size is no size while it is typed, so the field keeps what is typed until it is left.
    let id = ui.id().with("text");
    let mut draft = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| now.to_owned());
    let field = ui.add(egui::TextEdit::singleline(&mut draft).id(id).desired_width((ui.available_width() - 34.0).max(60.0)));
    if field.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, draft.clone()));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
    }
    (field.changed() && draft != now).then_some(draft)
}

pub(super) fn choice<'a>(ui: &mut egui::Ui, id: &str, now: &str, names: impl Iterator<Item = &'a str>) -> Option<Value> {
    let mut out = None;
    egui::ComboBox::from_id_salt(id).selected_text(now).show_ui(ui, |ui| {
        for name in names {
            if ui.selectable_label(now == name, name).clicked() && now != name {
                out = Some(Value::Str(name.into()));
            }
        }
    });
    out
}

pub(super) fn number(v: &Value) -> Option<f32> {
    match v {
        Value::Float(f) => Some(*f as f32),
        Value::Int(i) => Some(*i as f32),
        _ => None,
    }
}

pub(super) fn float(v: f32) -> Value {
    if v.fract() == 0.0 { Value::Int(v as i64) } else { Value::Float(f64::from(v)) }
}

fn size_text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        v => number(v).map(|n| n.to_string()).unwrap_or_default(),
    }
}

/// `40`, `*` or `2*`.
fn size_value(text: &str) -> Option<Value> {
    let text = text.trim();
    if let Some(weight) = text.strip_suffix('*') {
        let ok = weight.is_empty() || weight.parse::<f32>().is_ok_and(|w| w > 0.0);
        return ok.then(|| Value::Str(text.into()));
    }
    text.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(float)
}

pub(super) fn color(v: &Value) -> Option<[u8; 4]> {
    let Value::Str(text) = v else { return None };
    engine::Color::parse(text).map(engine::Color::to_rgba8)
}

fn rename_style(file: &mut UiFile, from: &str, to: Option<&str>) {
    let fix = |fields: &mut Fields, key: &str| {
        if matches!(get(fields, key), Some(Value::Str(name)) if name == from) {
            set(fields, STYLE_FIELDS, key, to.map(|t| Value::Str(t.into())));
        }
    };
    for (_, fields) in &mut file.styles {
        fix(fields, "extends");
    }
    fn walk(node: &mut UiNode, fix: &dyn Fn(&mut Fields, &str)) {
        fix(&mut node.style, "name");
        for child in &mut node.children {
            walk(child, fix);
        }
    }
    walk(&mut file.root, &fix);
}

fn handles(r: Rect) -> [(Pos2, [bool; 4]); 8] {
    [
        (r.left_top(), [true, true, false, false]),
        (r.center_top(), [false, true, false, false]),
        (r.right_top(), [false, true, true, false]),
        (r.right_center(), [false, false, true, false]),
        (r.right_bottom(), [false, false, true, true]),
        (r.center_bottom(), [false, false, false, true]),
        (r.left_bottom(), [true, false, false, true]),
        (r.left_center(), [true, false, false, false]),
    ]
}

fn cursor(grip: Grip) -> egui::CursorIcon {
    match grip.sides {
        [true, true, true, true] => egui::CursorIcon::Move,
        [true, true, ..] | [_, _, true, true] => egui::CursorIcon::ResizeNwSe,
        [true, _, _, true] | [_, true, true, _] => egui::CursorIcon::ResizeNeSw,
        [true, ..] | [_, _, true, _] => egui::CursorIcon::ResizeHorizontal,
        _ => egui::CursorIcon::ResizeVertical,
    }
}

/// Squares behind the screen: an interface is see-through.
fn checker(ui: &egui::Ui, rect: Rect) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 0.0, Color32::from_rgb(0x3a, 0x3f, 0x48));
    let side = 16.0;
    for y in 0..(rect.height() / side).ceil() as i32 {
        for x in (y % 2..(rect.width() / side).ceil() as i32).step_by(2) {
            let at = rect.min + vec2(x as f32, y as f32) * side;
            painter.rect_filled(Rect::from_min_size(at, Vec2::splat(side)), 0.0, Color32::from_rgb(0x42, 0x47, 0x51));
        }
    }
}

/// Files with the texts of the game.
fn texts(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for dir in ["locales", "locale", "lang", "assets/locales"] {
        let Ok(files) = std::fs::read_dir(root.join(dir)) else { continue };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name.ends_with(".csv") || name.ends_with(".json") {
                out.push(format!("{dir}/{name}"));
            }
        }
    }
    out.sort();
    out
}

fn title(node: &UiNode) -> String {
    let said = ["text", "text_key"].iter().find_map(|k| match get(&node.fields, k) {
        Some(Value::Str(s)) if !s.is_empty() => Some(s.chars().take(24).collect::<String>()),
        _ => None,
    });
    match (node.id(), said) {
        (Some(id), _) => id.to_owned(),
        (None, Some(text)) => format!("«{text}»"),
        (None, None) => kind_name(&node.kind).to_owned(),
    }
}

/// An element that can be seen as soon as it is added.
fn new_node(kind: &str, free: bool) -> UiNode {
    let mut node = UiNode::new(kind);
    let text = |s: &str| Value::Str(s.into());
    let (mut w, mut h) = (200.0, 40.0);
    let mut put = |name: &str, value: Value| set(&mut node.fields, FIELDS, name, Some(value));
    match kind {
        "label" => put("text", text(t("interface.new_text"))),
        "button" => put("text", text(t("interface.new_button"))),
        "image" => (w, h) = (128.0, 128.0),
        "progress" => {
            put("value", Value::Float(0.5));
            h = 16.0;
        }
        "slider" => h = 24.0,
        "checkbox" => (w, h) = (28.0, 28.0),
        "text_area" => (w, h) = (300.0, 120.0),
        "dropdown" => {
            let options = ["1", "2", "3"].map(|n| Value::Str(tf("interface.option", &[("n", &n)])));
            put("options", Value::List(options.to_vec()));
        }
        "grid" => {
            put("columns", Value::List(vec![text("*"), text("*")]));
            put("rows", Value::List(vec![text("*"), text("*")]));
            (w, h) = (320.0, 240.0);
        }
        "text_field" => {}
        _ => (w, h) = (320.0, 240.0),
    }
    if free {
        let half = [w / 2.0, h / 2.0];
        let anchor = Anchor { at: [0.5; 4], offset: [-half[0], -half[1], -half[0], -half[1]] };
        put("anchor", anchor_value(anchor));
    }
    node
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "overlay" => icon::SQUARES,
        "row" => icon::LAYOUT,
        "column" => icon::LIST,
        "grid" => icon::GRID,
        "scroll" => icon::FILE_TEXT,
        "panel" => icon::PLANE,
        "label" | "rich_text" | "text_field" | "text_area" => icon::TEXT_T,
        "image" => icon::IMAGE,
        "progress" => icon::PROFILER,
        "checkbox" => icon::CHECK_MARK,
        "slider" => icon::INSPECTOR,
        "dropdown" => icon::CARET_DOWN,
        _ => icon::SELECT,
    }
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "overlay" => t("interface.kind_overlay"),
        "row" => t("interface.kind_row"),
        "column" => t("interface.kind_column"),
        "grid" => t("interface.kind_grid"),
        "scroll" => t("interface.kind_scroll"),
        "panel" => t("interface.kind_panel"),
        "label" => t("interface.kind_label"),
        "rich_text" => t("interface.kind_rich_text"),
        "image" => t("interface.kind_image"),
        "progress" => t("interface.kind_progress"),
        "button" => t("interface.kind_button"),
        "checkbox" => t("interface.kind_checkbox"),
        "slider" => t("interface.kind_slider"),
        "text_field" => t("interface.kind_text_field"),
        "text_area" => t("interface.kind_text_area"),
        _ => t("interface.kind_dropdown"),
    }
}

fn caption(field: &str) -> &'static str {
    macro_rules! captions {
        ($($name:literal),* $(,)?) => {
            match field {
                $($name => t(concat!("interface.f_", $name)),)*
                _ => "",
            }
        };
    }
    captions!(
        "id",
        "text",
        "text_key",
        "text_align",
        "text_valign",
        "spans",
        "texture",
        "tint",
        "options",
        "value",
        "min",
        "max",
        "columns",
        "rows",
        "visible",
        "label",
        "tooltip",
        "size",
        "grow",
        "shrink",
        "basis",
        "min_size",
        "max_size",
        "cross",
        "name",
        "background",
        "hover",
        "pressed",
        "gradient",
        "border",
        "border_width",
        "radius",
        "shadow",
        "blur",
        "image",
        "image_border",
        "image_scale",
        "image_tile",
        "text_size",
        "outline",
        "outline_color",
        "glow",
        "glow_color",
        "transition",
        "pad",
        "gap",
        "align",
        "justify",
        "wrap",
    )
}

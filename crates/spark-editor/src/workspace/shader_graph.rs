//! A material graph (`*.graph.toml`) as boxes and wires, with the material on an object in the corner.

mod forms;
mod preview;

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use eframe::egui::epaint::CubicBezierShape;
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Modifiers, PointerButton, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2,
};
use engine::shader_graph::{self, Graph, Input, KINDS, Kind, Node, Problem, Width};

use super::file_view::FileView;
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use forms::free_name;
use preview::{Code, Preview, Shape, output_width, widths};

const HISTORY: usize = 100;
const WIDTH: f32 = 168.0;
const HEAD: f32 = 26.0;
const ROW: f32 = 20.0;
const GRID: f32 = 10.0;
/// How near a socket a wire snaps to it.
const NEAR: f32 = 14.0;

pub(super) fn is_graph(path: &Path) -> bool {
    shader_graph::is_graph_file(path)
}

/// What a new file starts with.
pub(super) fn empty() -> String {
    Graph::starter().write()
}

fn kind_title(kind: &'static str) -> &'static str {
    crate::i18n::find(&format!("graph.kinds.{kind}")).unwrap_or(kind)
}

fn kind_hint(kind: &str) -> &'static str {
    crate::i18n::find(&format!("graph.hints.{kind}")).unwrap_or_default()
}

fn group_title(group: &'static str) -> &'static str {
    crate::i18n::find(&format!("graph.groups.{group}")).unwrap_or(group)
}

fn group_color(group: &str) -> Color32 {
    let (r, g, b) = match group {
        "output" => (0xff, 0x98, 0x4f),
        "input" => (0xe0, 0x6c, 0x75),
        "texture" => (0x5f, 0xc8, 0x7a),
        "coordinates" => (0x4a, 0xc0, 0xc0),
        "pattern" => (0xd8, 0xa6, 0x4a),
        "light" => (0xe9, 0xd9, 0x6a),
        "color" => (0xc6, 0x7a, 0xf0),
        "math" => (0x5a, 0xa6, 0xf5),
        "vector" => (0x8a, 0x8f, 0xf5),
        _ => (0xa0, 0xa2, 0xaa),
    };
    Color32::from_rgb(r, g, b)
}

fn width_color(width: usize) -> Color32 {
    match width {
        1 => Color32::from_rgb(0xb4, 0xb8, 0xc0),
        2 => Color32::from_rgb(0x5f, 0xc8, 0x7a),
        3 => Color32::from_rgb(0xe9, 0xb9, 0x49),
        _ => Color32::from_rgb(0xc6, 0x7a, 0xf0),
    }
}

/// One end of a wire.
#[derive(Clone, Debug, PartialEq)]
struct Plug {
    node: String,
    socket: &'static str,
    output: bool,
}

/// The menu that adds a node, and the wire it is added to.
struct Adding {
    at: Pos2,
    place: Pos2,
    filter: String,
    wire: Option<Plug>,
    fresh: bool,
}

pub(super) struct GraphEditor {
    as_text: bool,
    file: Graph,
    /// Text the file was read from or written to.
    seen: Option<String>,
    error: Option<String>,
    problem: Option<Problem>,
    undo: Vec<Graph>,
    redo: Vec<Graph>,
    gesture: Option<String>,
    /// The value a field changes in this frame: the steps of a drag are one undo.
    touch: Option<String>,
    /// Sockets that were changed last, see [`Code::of`].
    hot: Vec<(String, String)>,
    pan: Vec2,
    zoom: f32,
    fit: bool,
    reveal: bool,
    picked: BTreeSet<String>,
    moving: Option<Vec2>,
    /// The corner a frame around nodes is pulled from, in graph units.
    framing: Option<Pos2>,
    pulling: Option<Plug>,
    /// The pulled wire was on an input before.
    detached: bool,
    adding: Option<Adding>,
    /// The node whose value the preview shows instead of the material.
    show: Option<String>,
    preview: Option<Result<Preview, String>>,
    /// What the preview shows is older than the file.
    stale: bool,
    code: bool,
}

impl Default for GraphEditor {
    fn default() -> Self {
        Self {
            as_text: false,
            file: Graph::default(),
            seen: None,
            error: None,
            problem: None,
            undo: Vec::new(),
            redo: Vec::new(),
            gesture: None,
            touch: None,
            hot: Vec::new(),
            pan: Vec2::ZERO,
            zoom: 1.0,
            fit: true,
            reveal: false,
            picked: BTreeSet::new(),
            moving: None,
            framing: None,
            pulling: None,
            detached: false,
            adding: None,
            show: None,
            preview: None,
            stale: true,
            code: false,
        }
    }
}

fn node_size(kind: &Kind) -> Vec2 {
    vec2(WIDTH, HEAD + (kind.outputs.len() + kind.inputs.len()) as f32 * ROW + 6.0)
}

fn node_rect(node: &Node) -> Rect {
    let size = node.kind().map_or(vec2(WIDTH, HEAD), node_size);
    Rect::from_min_size(pos2(node.at[0], node.at[1]), size)
}

/// Sockets of a node with their places: outputs first, on the right.
fn plugs(node: &Node) -> impl Iterator<Item = (Plug, Pos2)> + '_ {
    let at = pos2(node.at[0], node.at[1]);
    let kind = node.kind();
    let outputs = kind.into_iter().flat_map(|k| k.outputs.iter().map(|o| (o.name, true)));
    let inputs = kind.into_iter().flat_map(|k| k.inputs.iter().map(|s| (s.name, false)));
    outputs.chain(inputs).enumerate().map(move |(row, (socket, output))| {
        let x = if output { WIDTH } else { 0.0 };
        (Plug { node: node.id.clone(), socket, output }, at + vec2(x, HEAD + (row as f32 + 0.5) * ROW))
    })
}

fn wire(paint: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    let pull = ((b.x - a.x).abs() * 0.5).clamp(24.0, 160.0).min(a.distance(b));
    let points = [a, a + vec2(pull, 0.0), b - vec2(pull, 0.0), b];
    paint.add(CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, stroke));
}

fn short(v: &[f32]) -> String {
    v.iter().map(|v| format!("{}", (v * 100.0).round() / 100.0)).collect::<Vec<_>>().join(", ")
}

/// Puts a wire between two ends, whichever way it was pulled.
fn connect(graph: &mut Graph, a: &Plug, b: &Plug) -> bool {
    let (from, to) = if a.output { (a, b) } else { (b, a) };
    if from.output == to.output || from.node == to.node || graph.circles(&from.node, &to.node) {
        return false;
    }
    let Some(node) = graph.nodes.iter_mut().find(|n| n.id == to.node) else { return false };
    node.inputs.insert(to.socket.to_owned(), Input::Wire { node: from.node.clone(), output: from.socket.to_owned() });
    true
}

/// The socket at a point.
fn end(graph: &Graph, p: Pos2, output: Option<bool>) -> Option<Plug> {
    let ends = graph.nodes.iter().flat_map(plugs).filter(|(plug, _)| output.is_none_or(|o| plug.output == o));
    let near = ends.map(|(plug, at)| (at.distance(p), plug)).filter(|(d, _)| *d < NEAR);
    near.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, plug)| plug)
}

/// The node at a point.
fn under(graph: &Graph, p: Pos2) -> Option<String> {
    graph.nodes.iter().rev().find(|n| node_rect(n).contains(p)).map(|n| n.id.clone())
}

/// The socket of a node another end fits best: a free one before one with a wire.
fn fitting(node: &Node, end: &Plug) -> Option<Plug> {
    let kind = node.kind()?;
    let socket = if end.output {
        let free = |s: &&shader_graph::Socket| !matches!(node.inputs.get(s.name), Some(Input::Wire { .. }));
        // `noise` into `texture coordinates` is rarely meant when there is another socket.
        let plain = |s: &&shader_graph::Socket| s.from.is_none();
        let sockets = || kind.inputs.iter();
        sockets().filter(free).find(plain).or_else(|| sockets().find(free)).or_else(|| sockets().next())?.name
    } else {
        kind.outputs.first()?.name
    };
    Some(Plug { node: node.id.clone(), socket, output: !end.output })
}

/// Puts the nodes into columns: the surface on the right, everything to the left of what it goes into.
fn arrange(graph: &mut Graph) {
    let mut column: HashMap<String, usize> = HashMap::new();
    let mut open: Vec<(String, usize)> = graph.nodes.iter().map(|n| (n.id.clone(), 0)).collect();
    while let Some((id, at)) = open.pop() {
        let known = column.get(&id).copied();
        // A circle would go on for ever.
        if known.is_some_and(|k| k >= at) || at > graph.nodes.len() {
            continue;
        }
        column.insert(id.clone(), at);
        for input in graph.node(&id).iter().flat_map(|n| n.inputs.values()) {
            if let Input::Wire { node, .. } = input {
                open.push((node.clone(), at + 1));
            }
        }
    }
    let last = column.values().copied().max().unwrap_or(0);
    let mut before: Vec<(String, f32)> = Vec::new();
    for at in 0..=last {
        // As high as what they go into, so that few wires cross.
        let aim = |node: &Node| {
            let users = graph.nodes.iter().flat_map(|user| {
                plugs(user).filter(|(p, _)| !p.output).filter_map(|(plug, place)| {
                    let to_it = matches!(user.inputs.get(plug.socket), Some(Input::Wire { node: from, .. }) if *from == node.id);
                    let y = before.iter().find(|(id, _)| *id == user.id)?.1;
                    to_it.then_some(y + place.y - user.at[1])
                })
            });
            let users: Vec<f32> = users.collect();
            if users.is_empty() { 0.0 } else { users.iter().sum::<f32>() / users.len() as f32 }
        };
        let mut row: Vec<(String, f32, f32)> = graph
            .nodes
            .iter()
            .filter(|n| column.get(&n.id) == Some(&at))
            .map(|n| (n.id.clone(), aim(n), node_rect(n).height() + 30.0))
            .collect();
        row.sort_by(|a, b| a.1.total_cmp(&b.1));
        let tall: f32 = row.iter().map(|r| r.2).sum();
        let middle = row.iter().map(|r| r.1).sum::<f32>() / row.len().max(1) as f32;
        let mut y = middle - tall * 0.5;
        for (id, _, height) in row {
            if let Some(node) = graph.nodes.iter_mut().find(|n| n.id == id) {
                let place = snap(vec2(-(at as f32) * (WIDTH + 70.0), y));
                node.at = [place.x, place.y];
                before.push((id, place.y));
            }
            y += height;
        }
    }
}

fn remove(graph: &mut Graph, gone: &BTreeSet<String>) {
    graph.nodes.retain(|n| !gone.contains(&n.id));
    for node in &mut graph.nodes {
        node.inputs.retain(|_, input| !matches!(input, Input::Wire { node, .. } if gone.contains(node)));
    }
}

/// Adds nodes with new names. Wires between them stay, wires to others stay while those exist.
fn paste(graph: &mut Graph, other: &Graph, by: Vec2) -> BTreeSet<String> {
    let mut names: HashMap<String, String> = HashMap::new();
    let has_surface = graph.nodes.iter().any(|n| n.kind == "surface");
    let nodes: Vec<&Node> = other.nodes.iter().filter(|n| !(has_surface && n.kind == "surface")).collect();
    for node in &nodes {
        let name = free_name(&node.id, |n| graph.node(n).is_some() || names.values().any(|v| v == n));
        names.insert(node.id.clone(), name);
    }
    for param in &other.params {
        if graph.params.iter().all(|p| p.name != param.name) {
            graph.params.push(param.clone());
        }
    }
    for node in nodes {
        let mut node = node.clone();
        node.id = names[&node.id].clone();
        node.at = [node.at[0] + by.x, node.at[1] + by.y];
        node.inputs.retain(|_, input| match input {
            Input::Wire { node, .. } => match names.get(node) {
                Some(new) => {
                    node.clone_from(new);
                    true
                }
                None => graph.node(node).is_some(),
            },
            Input::Value(_) => true,
        });
        graph.nodes.push(node);
    }
    names.into_values().collect()
}

impl GraphEditor {
    /// Reads the text again when something else changed it.
    fn sync(&mut self, text: &str) {
        if self.seen.as_deref() == Some(text) {
            return;
        }
        self.seen = Some(text.to_owned());
        match Graph::parse(text) {
            Ok(mut file) => {
                // Written by hand, without places.
                if file.nodes.len() > 1 && file.nodes.iter().all(|n| n.at == [0.0, 0.0]) {
                    arrange(&mut file);
                }
                self.file = file;
                self.error = None;
                self.look();
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Finds what is wrong, and lets go of what is not there any more.
    fn look(&mut self) {
        self.picked.retain(|id| self.file.node(id).is_some());
        self.show = self.show.take().filter(|id| self.file.node(id).is_some());
        self.stale = true;
    }

    fn write(&mut self, text: &mut String) {
        *text = self.file.write();
        self.seen = Some(text.clone());
        self.look();
    }

    /// Takes the edits of a frame: the file against what it was before.
    fn finish(&mut self, ui: &egui::Ui, before: Graph, text: &mut String) {
        let touch = self.touch.take();
        if self.file != before {
            if touch.is_none() || self.gesture != touch {
                if self.undo.len() >= HISTORY {
                    self.undo.remove(0);
                }
                self.undo.push(before);
                self.redo.clear();
            }
            self.gesture = touch;
            self.write(text);
            ui.ctx().request_repaint();
        }
        // Not in the frame of the release: what the drop does belongs to the drag.
        let busy = ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) || ui.ctx().memory(|m| m.focused().is_some());
        if !busy {
            self.gesture = None;
        }
    }

    fn heat(&mut self, node: &str, socket: &str) {
        let key = (node.to_owned(), socket.to_owned());
        if !self.hot.contains(&key) {
            // A few are enough, and every one of them takes room.
            if self.hot.len() >= 4 {
                self.hot.remove(0);
            }
            self.hot.push(key);
        }
    }

    fn refresh(&mut self) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        self.problem = self.file.to_wgsl(None).err();
        let Ok(preview) = self.preview.get_or_insert_with(Preview::new) else { return };
        let code = match Code::of(&self.file, self.show.as_deref(), &self.hot) {
            Ok(code) => code,
            Err(problem) => {
                self.problem.get_or_insert(problem);
                return;
            }
        };
        if let Err(message) = preview.set(&code)
            && self.problem.is_none()
        {
            let node = preview::blame(&self.file, &code.wgsl, &message);
            let message = message.lines().next().unwrap_or_default().trim_start_matches("graph: ").trim_start_matches("error: ").to_owned();
            self.problem = Some(Problem { node, message });
        }
    }

    // ---- the canvas ------------------------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui, text: &str) {
        ui.horizontal_wrapped(|ui| {
            let add = ui.button(format!("{}  {}", icon::PLUS, t("graph.add")));
            if add.clicked() {
                self.adding =
                    Some(Adding { at: Pos2::ZERO, place: add.rect.left_bottom(), filter: String::new(), wire: None, fresh: true });
            }
            if theme::icon_button_sized(ui, icon::FRAME, false, t("state_graph.fit"), 22.0).clicked() {
                self.fit = true;
            }
            if theme::icon_button_sized(ui, icon::SQUARES, false, t("graph.arrange"), 22.0).clicked() {
                arrange(&mut self.file);
                self.fit = true;
            }
            ui.separator();
            if ui.selectable_label(self.code, "WGSL").on_hover_text(t("graph.wgsl_hint")).clicked() {
                self.code = !self.code;
            }
            if ui.button("TOML").on_hover_text(t("asset.open_text")).clicked() {
                self.as_text = true;
            }
            if text.lines().any(|l| l.trim_start().starts_with('#')) {
                ui.colored_label(theme::WARN, icon::WARN).on_hover_text(t("interface.comments"));
            }
            if let Some(id) = &self.show {
                ui.separator();
                let label = format!("{}  {}  {}", icon::EYE, tf("graph.shown", &[("id", id)]), icon::CLOSE);
                if ui.button(RichText::new(label).color(theme::ACCENT)).clicked() {
                    self.show = None;
                    self.stale = true;
                }
            }
            if let Some(problem) = self.problem.clone() {
                let words = RichText::new(format!("{}  {problem}", icon::WARN)).color(theme::ERROR);
                if ui.add(egui::Label::new(words).truncate().sense(Sense::click())).clicked()
                    && let Some(id) = problem.node
                {
                    self.picked = [id].into();
                    self.reveal = true;
                }
            } else {
                ui.weak(t("graph.hint"));
            }
        });
    }

    fn keys(&mut self, ui: &egui::Ui, pointer: Option<Pos2>) {
        if ui.ctx().text_edit_focused() || pointer.is_none() || self.adding.is_some() {
            return;
        }
        let (delete, copy, all) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace),
                i.consume_key(Modifiers::COMMAND, Key::D),
                i.consume_key(Modifiers::COMMAND, Key::A),
            )
        });
        if delete {
            remove(&mut self.file, &std::mem::take(&mut self.picked));
        }
        if copy {
            self.duplicate();
        }
        if all {
            self.picked = self.file.nodes.iter().map(|n| n.id.clone()).collect();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F)) {
            self.fit = true;
        }
        for event in ui.input(|i| i.events.clone()) {
            match event {
                egui::Event::Copy | egui::Event::Cut if !self.picked.is_empty() => {
                    ui.ctx().copy_text(self.part().write());
                    if event == egui::Event::Cut {
                        remove(&mut self.file, &std::mem::take(&mut self.picked));
                    }
                }
                egui::Event::Paste(text) => {
                    if let (Ok(part), Some(at)) = (Graph::parse(&text), pointer) {
                        let corner = part.nodes.iter().fold(pos2(f32::MAX, f32::MAX), |c, n| c.min(pos2(n.at[0], n.at[1])));
                        self.picked = paste(&mut self.file, &part, snap(at - corner));
                    }
                }
                _ => {}
            }
        }
    }

    /// The selected nodes as a graph of their own, with the parameters they use.
    fn part(&self) -> Graph {
        let nodes: Vec<Node> = self.file.nodes.iter().filter(|n| self.picked.contains(&n.id)).cloned().collect();
        let used = |name: &str| nodes.iter().any(|n| n.kind == "param" && n.setting("param") == name);
        Graph { params: self.file.params.iter().filter(|p| used(&p.name)).cloned().collect(), nodes }
    }

    fn duplicate(&mut self) {
        let part = self.part();
        self.picked = paste(&mut self.file, &part, vec2(30.0, 30.0));
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 0.0, theme::INPUT_BG);
        let side = (rect.width().min(rect.height()) * 0.42).clamp(90.0, 260.0);
        let corner = Rect::from_min_size(rect.right_top() + vec2(-side - 10.0, 10.0), Vec2::splat(side));
        // Beside the preview and not behind it.
        let free = Rect::from_min_max(rect.min, pos2(corner.left().max(rect.center().x), rect.bottom()));
        if std::mem::take(&mut self.fit) {
            self.see(free, None);
        }
        if std::mem::take(&mut self.reveal) {
            self.see(free, Some(self.zoom));
        }
        let over = ui.input(|i| i.pointer.latest_pos()).filter(|p| response.contains_pointer() && !corner.contains(*p));
        if let Some(pointer) = over.filter(|_| self.adding.is_none()) {
            let factor = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta().y * 0.004).exp());
            if factor != 1.0 {
                let zoom = (self.zoom * factor).clamp(0.2, 2.0);
                let from = pointer - rect.min - self.pan;
                self.pan = pointer - rect.min - from * (zoom / self.zoom);
                self.zoom = zoom;
            }
        }
        let (zoom, origin) = (self.zoom, rect.min + self.pan);
        let to_graph = |p: Pos2| ((p - origin) / zoom).to_pos2();
        dots(&paint, rect, origin, zoom);

        let pointer = over.map(to_graph);
        self.keys(ui, pointer);
        self.wires(&paint, origin, pointer);
        let widths = widths(&self.file);
        for node in &self.file.nodes {
            let by = self.moving.filter(|_| self.picked.contains(&node.id)).unwrap_or_default();
            self.draw_node(
                &paint,
                node,
                origin + (vec2(node.at[0], node.at[1]) + by) * zoom,
                widths.get(&node.id).copied().unwrap_or(1),
                pointer,
            );
        }
        if let (Some(a), Some(b)) = (self.framing, pointer) {
            let frame = Rect::from_two_pos(origin + a.to_vec2() * zoom, origin + b.to_vec2() * zoom);
            paint.rect(frame, 0.0, theme::ACCENT.gamma_multiply(0.12), (1.0, theme::ACCENT), StrokeKind::Inside);
        }

        // ---- the mouse
        let extend = ui.input(|i| i.modifiers.shift || i.modifiers.command);
        let press = ui.input(|i| i.pointer.press_origin()).filter(|p| rect.contains(*p) && !corner.contains(*p)).map(to_graph);
        if response.drag_started_by(PointerButton::Primary)
            && let Some(p) = press
        {
            if let Some(plug) = end(&self.file, p, None) {
                self.pulling = Some(self.take_end(plug));
            } else if let Some(id) = under(&self.file, p) {
                if !self.picked.contains(&id) {
                    if !extend {
                        self.picked.clear();
                    }
                    self.picked.insert(id);
                }
                self.moving = Some(Vec2::ZERO);
            } else if extend {
                self.framing = Some(p);
            }
        }
        let delta = response.drag_delta();
        if let Some(by) = &mut self.moving {
            *by += delta / zoom;
        } else if self.pulling.is_none() && self.framing.is_none() && response.dragged() {
            self.pan += delta;
        }
        if response.drag_stopped() {
            self.dropped(ui.input(|i| i.pointer.latest_pos()).filter(|p| rect.contains(*p)).map(|p| (p, to_graph(p))));
        }
        if response.double_clicked()
            && let Some(p) = pointer
        {
            match under(&self.file, p) {
                Some(id) => {
                    self.show = (self.show.as_ref() != Some(&id)).then_some(id);
                    self.stale = true;
                }
                None => {
                    self.adding = Some(Adding { at: p, place: origin + p.to_vec2() * zoom, filter: String::new(), wire: None, fresh: true })
                }
            }
        } else if response.clicked()
            && let Some(p) = pointer
        {
            match under(&self.file, p) {
                Some(id) if extend => {
                    if !self.picked.remove(&id) {
                        self.picked.insert(id);
                    }
                }
                Some(id) => {
                    // The last one touched is drawn on top.
                    self.picked = [id].into();
                }
                None if !extend => self.picked.clear(),
                None => {}
            }
        }
        self.menu(&response, pointer);
        if self.file.nodes.is_empty() {
            paint.text(rect.center(), Align2::CENTER_CENTER, t("graph.empty"), FontId::proportional(13.0), theme::TEXT_DIM);
        }
        self.corner(ui, corner);
        self.add_menu(ui);
        if self.pulling.is_some() || self.moving.is_some() {
            ui.ctx().request_repaint();
        }
    }

    /// Brings all nodes, or the selected ones, into view.
    fn see(&mut self, rect: Rect, zoom: Option<f32>) {
        let mut bounds = Rect::NOTHING;
        for node in self.file.nodes.iter().filter(|n| zoom.is_none() || self.picked.contains(&n.id)) {
            bounds = bounds.union(node_rect(node));
        }
        if !bounds.is_finite() || bounds.is_negative() {
            bounds = Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0));
        }
        let room = (rect.size() - vec2(60.0, 60.0)).max(Vec2::splat(40.0));
        self.zoom = zoom.unwrap_or_else(|| (room.x / bounds.width()).min(room.y / bounds.height()).clamp(0.2, 1.0));
        self.pan = rect.size() * 0.5 - bounds.center().to_vec2() * self.zoom;
    }

    /// A wire pulled off an input goes on from where it came from.
    fn take_end(&mut self, plug: Plug) -> Plug {
        if plug.output {
            return plug;
        }
        let source = self.file.node(&plug.node).and_then(|n| n.inputs.get(plug.socket)).cloned();
        if let Some(Input::Wire { node, output }) = source
            && let Some(socket) = self.file.node(&node).and_then(Node::kind).and_then(|k| k.outputs.iter().find(|o| o.name == output))
        {
            if let Some(node) = self.file.nodes.iter_mut().find(|n| n.id == plug.node) {
                node.inputs.remove(plug.socket);
            }
            // The pull and the drop are one undo step.
            self.detached = true;
            self.touch = Some("wire".into());
            return Plug { node, socket: socket.name, output: true };
        }
        plug
    }

    fn dropped(&mut self, at: Option<(Pos2, Pos2)>) {
        if let Some(by) = self.moving.take() {
            let by = snap(by);
            for node in self.file.nodes.iter_mut().filter(|n| self.picked.contains(&n.id)) {
                node.at = [node.at[0] + by.x, node.at[1] + by.y];
            }
        }
        let Some((screen, p)) = at else {
            (self.pulling, self.framing, self.detached) = (None, None, false);
            return;
        };
        if let Some(from) = self.framing.take() {
            let frame = Rect::from_two_pos(from, p);
            self.picked.extend(self.file.nodes.iter().filter(|n| frame.intersects(node_rect(n))).map(|n| n.id.clone()));
        }
        let Some(from) = self.pulling.take() else { return };
        let moved = std::mem::take(&mut self.detached);
        let to =
            end(&self.file, p, Some(!from.output)).or_else(|| under(&self.file, p).and_then(|id| fitting(self.file.node(&id)?, &from)));
        match to {
            Some(to) => {
                if connect(&mut self.file, &from, &to) && moved {
                    self.touch = Some("wire".into());
                }
            }
            // Pulled off and dropped into nothing: the wire is gone. A new one asks for a node.
            None if !moved => {
                self.adding = Some(Adding { at: p, place: screen, filter: String::new(), wire: Some(from), fresh: true });
            }
            None => {}
        }
    }

    fn menu(&mut self, response: &egui::Response, pointer: Option<Pos2>) {
        let ctx = &response.ctx;
        let id = response.id.with("menu");
        if response.secondary_clicked() {
            ctx.data_mut(|d| d.insert_temp(id, pointer));
            match pointer.and_then(|p| under(&self.file, p)) {
                Some(node) if !self.picked.contains(&node) => self.picked = [node].into(),
                Some(_) => {}
                None => {
                    let place = ctx.input(|i| i.pointer.latest_pos()).unwrap_or_default();
                    self.adding = pointer.map(|at| Adding { at, place, filter: String::new(), wire: None, fresh: true });
                }
            }
        }
        let at: Option<Pos2> = ctx.data(|d| d.get_temp(id)).flatten();
        let Some(node) = at.and_then(|p| under(&self.file, p)) else { return };
        response.context_menu(|ui| {
            let shown = self.show.as_ref() == Some(&node);
            if theme::menu_action(ui, icon::EYE, if shown { t("graph.show_all") } else { t("graph.show") }, "", true).clicked() {
                self.show = (!shown).then(|| node.clone());
                self.stale = true;
                ui.close();
            }
            if theme::menu_action(ui, icon::COPY, t("graph.duplicate"), "Ctrl+D", true).clicked() {
                self.duplicate();
                ui.close();
            }
            if theme::menu_action(ui, icon::CLOSE, t("graph.disconnect_all"), "", true).clicked() {
                for node in self.file.nodes.iter_mut().filter(|n| self.picked.contains(&n.id)) {
                    node.inputs.retain(|_, input| matches!(input, Input::Value(_)));
                }
                ui.close();
            }
            if theme::menu_action(ui, icon::TRASH, t("graph.remove"), "Delete", true).clicked() {
                remove(&mut self.file, &std::mem::take(&mut self.picked));
                ui.close();
            }
        });
    }

    fn wires(&self, paint: &egui::Painter, origin: Pos2, pointer: Option<Pos2>) {
        let zoom = self.zoom;
        let mut places: HashMap<(&str, &str, bool), Pos2> = HashMap::new();
        for node in &self.file.nodes {
            let by = self.moving.filter(|_| self.picked.contains(&node.id)).unwrap_or_default();
            for (plug, at) in plugs(node) {
                places.insert((node.id.as_str(), plug.socket, plug.output), origin + (at.to_vec2() + by) * zoom);
            }
        }
        let widths = widths(&self.file);
        for node in &self.file.nodes {
            for (socket, input) in &node.inputs {
                let Input::Wire { node: from, output } = input else { continue };
                let (Some(a), Some(b)) =
                    (places.get(&(from.as_str(), output.as_str(), true)), places.get(&(node.id.as_str(), socket.as_str(), false)))
                else {
                    continue;
                };
                let width = output_width(&self.file, from, output, widths.get(from).copied().unwrap_or(1));
                let on = self.picked.contains(from) || self.picked.contains(&node.id);
                let color = if on { width_color(width) } else { width_color(width).gamma_multiply(0.55) };
                wire(paint, *a, *b, Stroke::new(if on { 2.5 } else { 2.0 } * zoom.max(0.5), color));
            }
        }
        if let (Some(from), Some(p)) = (&self.pulling, pointer)
            && let Some(a) = places.get(&(from.node.as_str(), from.socket, from.output))
        {
            let p = origin + p.to_vec2() * zoom;
            let (a, b) = if from.output { (*a, p) } else { (p, *a) };
            wire(paint, a, b, Stroke::new(2.5 * zoom.max(0.5), theme::ACCENT));
        }
    }

    fn draw_node(&self, paint: &egui::Painter, node: &Node, at: Pos2, any: usize, pointer: Option<Pos2>) {
        let Some(kind) = node.kind() else { return };
        let zoom = self.zoom;
        let r = Rect::from_min_size(at, node_size(kind) * zoom);
        if !paint.clip_rect().intersects(r.expand(8.0)) {
            return;
        }
        let picked = self.picked.contains(&node.id);
        let broken = self.problem.as_ref().is_some_and(|p| p.node.as_ref() == Some(&node.id));
        let line = if broken {
            theme::ERROR
        } else if picked {
            theme::ACCENT
        } else {
            theme::CHECKBOX_BORDER
        };
        let color = group_color(kind.group);
        paint.rect_filled(r, 5.0 * zoom, theme::SURFACE);
        let head = Rect::from_min_size(r.min, vec2(r.width(), HEAD * zoom));
        let round = (5.0 * zoom) as u8;
        paint.rect_filled(head, egui::CornerRadius { nw: round, ne: round, sw: 0, se: 0 }, color.gamma_multiply(0.28));
        paint.rect_stroke(r, 5.0 * zoom, (if picked || broken { 2.0 } else { 1.0 }, line), StrokeKind::Inside);
        // Letters nobody can read are not drawn.
        if zoom < 0.32 {
            return;
        }
        let inner = paint.with_clip_rect(r.shrink(2.0).intersect(paint.clip_rect()));
        let title = match kind.name {
            "param" => node.setting("param").to_owned(),
            "texture" | "triplanar" => format!("{} · {}", kind_title(kind.name), node.setting("map")),
            _ => kind_title(kind.name).to_owned(),
        };
        inner.text(head.left_center() + vec2(9.0 * zoom, 0.0), Align2::LEFT_CENTER, title, FontId::proportional(12.5 * zoom), theme::TEXT);
        if self.show.as_ref() == Some(&node.id) {
            theme::symbol(&inner, head.right_center() - vec2(13.0 * zoom, 0.0), icon::EYE, 14.0 * zoom, theme::ACCENT);
        }
        let font = FontId::proportional(11.5 * zoom);
        for (plug, place) in plugs(node) {
            let y = at.y + (place.y - node.at[1]) * zoom;
            let socket = kind.inputs.iter().find(|s| !plug.output && s.name == plug.socket);
            let width = match socket.map(|s| s.width) {
                Some(Width::Of(n)) => n,
                Some(Width::Any) => any,
                None => output_width(&self.file, &node.id, plug.socket, any),
            };
            let dot = pos2(if plug.output { r.right() } else { r.left() }, y);
            let near = pointer.is_some_and(|p| p.distance(place) < NEAR) && self.moving.is_none();
            let wanted = self.pulling.as_ref().is_none_or(|from| from.output != plug.output && from.node != node.id);
            let color = if wanted { width_color(width) } else { theme::RAISED };
            paint.circle(dot, if near && wanted { 6.5 } else { 4.5 } * zoom, color, (1.0, theme::INPUT_BG));
            let Some(socket) = socket else {
                inner.text(pos2(r.right() - 11.0 * zoom, y), Align2::RIGHT_CENTER, plug.socket, font.clone(), theme::TEXT_DIM);
                continue;
            };
            inner.text(pos2(r.left() + 11.0 * zoom, y), Align2::LEFT_CENTER, plug.socket, font.clone(), theme::TEXT);
            let value = match node.inputs.get(plug.socket) {
                Some(Input::Wire { .. }) => continue,
                Some(Input::Value(v)) => v.as_slice(),
                None if socket.from.is_some() => continue,
                None => socket.default,
            };
            let right = pos2(r.right() - 9.0 * zoom, y);
            if let (true, [red, green, blue, ..]) = (socket.color, value) {
                let swatch = Rect::from_min_max(right - vec2(30.0, 6.5) * zoom, right + vec2(0.0, 6.5) * zoom);
                let color = Color32::from(egui::Rgba::from_rgb(red.min(1.0), green.min(1.0), blue.min(1.0)));
                inner.rect(swatch, 2.0, color, (1.0, theme::BORDER), StrokeKind::Inside);
            } else {
                inner.text(right, Align2::RIGHT_CENTER, short(value), font.clone(), theme::TEXT_FAINT);
            }
        }
    }

    fn corner(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let mut error = None;
        match &mut self.preview {
            Some(Ok(preview)) => {
                error = preview.ui(ui, rect);
                let bar = Rect::from_min_size(rect.min + vec2(4.0, 4.0), vec2(rect.width() - 8.0, 22.0));
                let mut bar = ui.new_child(egui::UiBuilder::new().id_salt("graph-shapes").max_rect(bar));
                bar.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (shape, glyph, name) in [
                        (Shape::Sphere, icon::SPHERE, t("preview.shape_sphere")),
                        (Shape::Cube, icon::CUBE, t("hierarchy.cube")),
                        (Shape::Plane, icon::PLANE, t("hierarchy.plane")),
                    ] {
                        if theme::icon_button_sized(ui, glyph, preview.shape == shape, name, 20.0).clicked() {
                            preview.shape = shape;
                        }
                    }
                });
            }
            Some(Err(e)) => error = Some(e.clone()),
            None => {}
        }
        ui.painter().rect_stroke(rect, 4.0, (1.0, theme::BORDER), StrokeKind::Outside);
        if let Some(e) = error {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, e, FontId::proportional(11.0), theme::ERROR);
        }
    }

    fn add_menu(&mut self, ui: &mut egui::Ui) {
        let Some(mut adding) = self.adding.take() else { return };
        let mut chosen: Option<(&'static Kind, Option<String>)> = None;
        let needle = adding.filter.trim().to_lowercase();
        let area = egui::Area::new(ui.id().with("graph-add")).order(egui::Order::Foreground).constrain(true).fixed_pos(adding.place);
        let shown = area.show(ui.ctx(), |ui| {
            theme::overlay_frame().show(ui, |ui| {
                ui.set_width(250.0);
                let field = theme::search_field(ui, &mut adding.filter, t("graph.find"), 250.0);
                if adding.fresh {
                    field.request_focus();
                }
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                    let fits = |kind: &Kind| match &adding.wire {
                        Some(from) if from.output => !kind.inputs.is_empty(),
                        Some(_) => !kind.outputs.is_empty(),
                        None => true,
                    };
                    let mut first = true;
                    let mut offer = |ui: &mut egui::Ui, kind: &'static Kind, param: Option<&str>| {
                        let title = param.unwrap_or_else(|| kind_title(kind.name));
                        let hit = ui.selectable_label(first && !needle.is_empty(), title).on_hover_text(kind_hint(kind.name));
                        if hit.clicked() || enter && std::mem::take(&mut first) {
                            chosen = Some((kind, param.map(str::to_owned)));
                        }
                        first = false;
                    };
                    for group in preview::groups() {
                        let matches = |kind: &&Kind| {
                            kind.group == group
                                && fits(kind)
                                && (needle.is_empty() || kind.name.contains(&needle) || kind_title(kind.name).to_lowercase().contains(&needle))
                                // One surface, and parameters by their own names.
                                && !(kind.name == "surface" && self.file.nodes.iter().any(|n| n.kind == "surface"))
                                && kind.name != "param"
                        };
                        let kinds: Vec<&Kind> = KINDS.iter().filter(matches).collect();
                        let params: Vec<&str> = match group {
                            "input" if adding.wire.as_ref().is_none_or(|w| !w.output) => {
                                self.file.params.iter().map(|p| p.name.as_str()).filter(|n| n.to_lowercase().contains(&needle)).collect()
                            }
                            _ => Vec::new(),
                        };
                        if kinds.is_empty() && params.is_empty() {
                            continue;
                        }
                        theme::subsection(ui, group_title(group));
                        ui.indent(group, |ui| {
                            for param in params {
                                if let Some(kind) = shader_graph::kind("param") {
                                    offer(ui, kind, Some(param));
                                }
                            }
                            for kind in kinds {
                                offer(ui, kind, None);
                            }
                        });
                    }
                });
            })
        });
        let away = !adding.fresh && ui.input(|i| i.pointer.any_pressed()) && !shown.response.contains_pointer();
        if let Some((kind, param)) = chosen {
            self.add(kind, param, &adding, ui);
        } else if !away && !ui.input(|i| i.key_pressed(Key::Escape)) {
            adding.fresh = false;
            self.adding = Some(adding);
        }
    }

    fn add(&mut self, kind: &'static Kind, param: Option<String>, adding: &Adding, ui: &egui::Ui) {
        let mut at = adding.at;
        if at == Pos2::ZERO && adding.wire.is_none() {
            // From the button: into the middle of the view.
            at = ((ui.max_rect().size() * 0.4 - self.pan) / self.zoom).to_pos2();
        }
        if adding.wire.as_ref().is_some_and(|w| !w.output) {
            at.x -= WIDTH;
        }
        let at = snap(at.to_vec2());
        let id = free_name(param.as_deref().unwrap_or(kind.name), |n| self.file.node(n).is_some());
        let mut node = Node { id: id.clone(), kind: kind.name.into(), at: [at.x, at.y], ..Default::default() };
        if let Some(param) = param {
            node.settings.insert("param".into(), param);
        }
        let end = adding.wire.as_ref().and_then(|from| Some((from, fitting(&node, from)?)));
        self.file.nodes.push(node);
        if let Some((from, to)) = end {
            connect(&mut self.file, from, &to);
        }
        self.picked = [id].into();
    }
}

fn snap(v: Vec2) -> Vec2 {
    vec2((v.x / GRID).round() * GRID, (v.y / GRID).round() * GRID)
}

fn dots(paint: &egui::Painter, rect: Rect, origin: Pos2, zoom: f32) {
    let step = GRID * 5.0 * zoom;
    if step < 9.0 {
        return;
    }
    let mut x = rect.left() + (origin.x - rect.left()).rem_euclid(step);
    while x < rect.right() {
        paint.vline(x, rect.y_range(), (1.0, theme::BORDER.gamma_multiply(0.45)));
        x += step;
    }
    let mut y = rect.top() + (origin.y - rect.top()).rem_euclid(step);
    while y < rect.bottom() {
        paint.hline(rect.x_range(), y, (1.0, theme::BORDER.gamma_multiply(0.45)));
        y += step;
    }
}

impl FileView for GraphEditor {
    fn as_text(&self) -> bool {
        self.as_text
    }

    fn set_as_text(&mut self, on: bool) {
        self.as_text = on;
    }

    fn badge(&self) -> (&'static str, &'static str) {
        (icon::SHADER, t("graph.status"))
    }

    fn select(&mut self, id: &str, text: &str) {
        self.sync(text);
        if self.file.node(id).is_some() {
            self.picked = [id.to_owned()].into();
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

    fn files_changed(&mut self) {}

    fn ui(&mut self, ui: &mut egui::Ui, _root: &Path, text: &mut String) -> bool {
        self.sync(text);
        if self.as_text || self.error.is_some() {
            ui.horizontal_wrapped(|ui| match &self.error {
                Some(e) => {
                    ui.colored_label(theme::ERROR, e);
                }
                None if ui.button(format!("{}  {}", icon::SHADER, t("graph.open"))).clicked() => self.as_text = false,
                None => {}
            });
            return !(self.as_text || self.error.is_some());
        }
        self.refresh();
        let before = self.file.clone();
        self.toolbar(ui, text);
        if self.code {
            let mut code = self.file.to_wgsl(self.show.as_deref()).unwrap_or_else(|p| p.to_string());
            egui::Panel::bottom("graph-code").default_size(220.0).resizable(true).show(ui, |ui| {
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::TextEdit::multiline(&mut code).code_editor().interactive(true).desired_width(f32::INFINITY));
                });
            });
        }
        self.canvas(ui);
        self.finish(ui, before, text);
        !self.as_text
    }

    fn panel(&mut self, ui: &mut egui::Ui, inspector: bool, text: &mut String) {
        self.sync(text);
        if let Some(e) = &self.error {
            ui.colored_label(theme::ERROR, e);
            return;
        }
        if !inspector {
            self.node_list(ui);
            return;
        }
        let before = self.file.clone();
        egui::ScrollArea::vertical().id_salt("graph-inspector").auto_shrink([false, false]).show(ui, |ui| self.picked_form(ui));
        self.finish(ui, before, text);
    }
}

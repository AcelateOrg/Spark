//! The State graph panel draws the `animator` component: states as boxes, transitions as arrows, groups as boxes to go into.
//! Every edit replaces the component as one undo step, so the machine is checked by the same rules as a file.

use eframe::egui::{self, Align2, FontId, Key, PointerButton, Pos2, Rect, RichText, Sense, Vec2, pos2, vec2};
use engine::NodeId;
use engine::anim_graph::{AnimMachine, BlendSample, BlendSpace, MachineState, MachineTransition};
use spark_reflect::Reflect;

use crate::i18n::{t, tf};
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

const BOX: Vec2 = vec2(150., 46.);
/// Where the box that stands for every state is, relative to the corner of the others.
const ANY: Vec2 = vec2(0., -100.);
const GRID: f32 = 10.;

#[derive(Clone, Debug, PartialEq)]
enum Pick {
    State(String),
    Transition(usize),
}

pub(super) struct StateGraphPanel {
    owner: Option<NodeId>,
    /// The group that is open.
    level: Option<String>,
    pan: Vec2,
    zoom: f32,
    /// Shows all boxes in the next frame.
    fit: bool,
    pick: Option<Pick>,
    /// The box that is moved, with its new place.
    moving: Option<(String, Pos2)>,
    /// The state a new transition is pulled from; `None` inside = from any state.
    pulling: Option<Option<String>>,
    /// Text that is being typed, by the field it is for.
    draft: Option<(egui::Id, String)>,
}

impl Default for StateGraphPanel {
    fn default() -> Self {
        Self { owner: None, level: None, pan: Vec2::ZERO, zoom: 1., fit: true, pick: None, moving: None, pulling: None, draft: None }
    }
}

/// Where a state is drawn: its own place, or one in a grid.
fn place(machine: &AnimMachine, state: &MachineState) -> Pos2 {
    if let Some(p) = state.place {
        return pos2(p.x, p.y);
    }
    let index = machine.states.iter().filter(|s| s.parent == state.parent).position(|s| s.name == state.name).unwrap_or(0);
    // Every other one lower: an arrow over a box in between stays visible.
    pos2((index % 4) as f32 * 220., (index / 4) as f32 * 190. + (index % 2) as f32 * 80.)
}

/// The box of a state on this level: the state, or the group around it.
fn shown<'a>(machine: &'a AnimMachine, level: Option<&str>, name: &str) -> Option<&'a MachineState> {
    let mut state = machine.state(name)?;
    for _ in 0..machine.states.len() {
        if state.parent.as_deref() == level {
            return Some(state);
        }
        state = machine.state(state.parent.as_deref()?)?;
    }
    None
}

fn is_group(machine: &AnimMachine, name: &str) -> bool {
    machine.states.iter().any(|s| s.parent.as_deref() == Some(name))
}

/// Gives a state another name everywhere it is used.
fn rename(machine: &mut AnimMachine, old: &str, new: &str) {
    let put = |name: &mut String| {
        if name == old {
            *name = new.to_string();
        }
    };
    put(&mut machine.initial);
    for state in &mut machine.states {
        put(&mut state.name);
        state.parent.iter_mut().for_each(put);
        state.start.iter_mut().for_each(put);
        for sample in state.blend_space.iter_mut().flat_map(|b| &mut b.samples) {
            sample.state.iter_mut().for_each(put);
        }
    }
    for transition in &mut machine.transitions {
        put(&mut transition.to);
        transition.from.iter_mut().for_each(put);
    }
}

/// Removes a state, what is inside it and everything that leads to them.
fn remove(machine: &mut AnimMachine, name: &str) {
    let mut gone = vec![name.to_string()];
    let mut i = 0;
    while let Some(parent) = gone.get(i).cloned() {
        gone.extend(machine.states.iter().filter(|s| s.parent.as_ref() == Some(&parent)).map(|s| s.name.clone()));
        i += 1;
    }
    let lost = |name: &String| gone.contains(name);
    machine.states.retain(|s| !lost(&s.name));
    machine.transitions.retain(|t| !lost(&t.to) && !t.from.as_ref().is_some_and(lost));
    for state in &mut machine.states {
        state.start = state.start.take().filter(|s| !lost(s));
        if let Some(blend) = &mut state.blend_space {
            blend.samples.retain(|s| !s.state.as_ref().is_some_and(lost));
        }
    }
    if lost(&machine.initial) {
        machine.initial = machine.states.first().map(|s| s.name.clone()).unwrap_or_default();
    }
}

fn new_state(machine: &AnimMachine, level: Option<&str>, at: Pos2, clip: Option<String>) -> MachineState {
    let base = clip.clone().unwrap_or_else(|| "state".into());
    let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}_{n}") }).find(|n| machine.state(n).is_none());
    MachineState {
        name: name.unwrap_or(base),
        clip,
        parent: level.map(str::to_string),
        place: Some(engine::Vec2::new(at.x, at.y)),
        ..Default::default()
    }
}

/// Where the line from the middle of a box to a point leaves the box.
fn edge(rect: Rect, to: Pos2) -> Pos2 {
    let (c, d) = (rect.center(), to - rect.center());
    let k = (rect.width() * 0.5 / d.x.abs().max(1e-3)).min(rect.height() * 0.5 / d.y.abs().max(1e-3));
    c + d * k.min(1.)
}

fn distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-3)).clamp(0., 1.);
    (a + ab * t).distance(p)
}

impl StateGraphPanel {
    pub(super) fn ui(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let Some(id) = doc.primary().cloned() else {
            theme::empty_state(ui, icon::ANIMATOR, t("state_graph.select"));
            return;
        };
        if self.owner.as_ref() != Some(&id) {
            *self = Self { owner: Some(id.clone()), ..Default::default() };
        }
        let Some(object) = doc.object(&id) else { return };
        let Some(saved) = doc.world.scene[object].animator.clone() else {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.5 - 40.).max(8.));
                ui.label(tf("state_graph.none", &[("name", &doc.display_name(&id))]));
                ui.add_space(6.);
                if ui.button(format!("{}  {}", icon::PLUS, t("state_graph.create"))).clicked()
                    && let Err(e) = doc.add_component(std::slice::from_ref(&id), "animator", None)
                {
                    events.push(SceneEvent::Error(e));
                }
            });
            return;
        };
        let clips = super::sequencer::clips(doc, object);
        let mut machine = saved.clone();
        if self.level.as_ref().is_some_and(|l| machine.state(l).is_none()) {
            self.level = None;
        }
        match &self.pick {
            Some(Pick::State(name)) if machine.state(name).is_none() => self.pick = None,
            Some(Pick::Transition(i)) if *i >= machine.transitions.len() => self.pick = None,
            _ => {}
        }
        let wide = ui.available_width() > 480.;
        if wide {
            egui::Panel::right("state-graph-details")
                .default_size(280.)
                .size_range(220.0..=420.0)
                .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::same(8)))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.details(ui, &mut machine, &clips));
                });
        }
        self.path(ui, &machine);
        self.canvas(ui, &mut machine, &clips);
        if machine != saved {
            let dragging = ui.input(|i| i.pointer.any_down());
            if let Err(e) = doc.set_property(std::slice::from_ref(&id), "animator", machine.to_value(), dragging) {
                events.push(SceneEvent::Error(e));
            }
        }
        if ui.input(|i| i.pointer.any_released()) {
            doc.end_interaction();
        }
    }

    /// The groups down to the open one.
    fn path(&mut self, ui: &mut egui::Ui, machine: &AnimMachine) {
        ui.horizontal_wrapped(|ui| {
            let mut names = Vec::new();
            let mut at = self.level.clone();
            while let Some(name) = at {
                at = machine.state(&name).and_then(|s| s.parent.clone());
                names.push(name);
            }
            if ui.selectable_label(self.level.is_none(), t("state_graph.root")).clicked() {
                self.enter(None);
            }
            for name in names.into_iter().rev() {
                ui.weak("/");
                if ui.selectable_label(self.level.as_ref() == Some(&name), &name).clicked() {
                    self.enter(Some(name));
                }
            }
            if theme::icon_button_sized(ui, icon::FRAME, false, t("state_graph.fit"), 22.).clicked() {
                self.fit = true;
            }
            ui.weak(t("state_graph.hint"));
        });
    }

    fn enter(&mut self, level: Option<String>) {
        self.level = level;
        self.pick = None;
        self.fit = true;
    }

    fn canvas(&mut self, ui: &mut egui::Ui, machine: &mut AnimMachine, clips: &[String]) {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 0., theme::INPUT_BG);
        // Without a pan of its own the middle of the boxes is in the middle of the view.
        let level = self.level.clone();
        let mut bounds = Rect::NOTHING;
        for state in machine.states.iter().filter(|s| s.parent == level) {
            bounds = bounds.union(Rect::from_min_size(place(machine, state), BOX));
        }
        if !bounds.is_finite() || bounds.is_negative() {
            bounds = Rect::from_min_size(Pos2::ZERO, BOX);
        }
        let anywhere = bounds.min + ANY;
        bounds = bounds.union(Rect::from_min_size(anywhere, BOX));
        if std::mem::take(&mut self.fit) {
            let room = (rect.size() - Vec2::splat(40.)).max(Vec2::splat(40.));
            self.zoom = (room.x / bounds.width()).min(room.y / bounds.height()).clamp(0.25, 1.);
            self.pan = Vec2::ZERO;
        }
        let middle = if self.moving.is_some() { ui.data(|d| d.get_temp(response.id)).unwrap_or(bounds.center()) } else { bounds.center() };
        ui.data_mut(|d| d.insert_temp(response.id, middle));
        if let Some(pointer) = response.hover_pos() {
            let factor = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta().y * 0.004).exp());
            if factor != 1. {
                let zoom = (self.zoom * factor).clamp(0.25, 2.);
                let from = pointer - rect.center() - self.pan;
                self.pan = pointer - rect.center() - from * (zoom / self.zoom);
                self.zoom = zoom;
            }
        }
        let zoom = self.zoom;
        let origin = rect.center() + self.pan;
        let to_screen = |p: Pos2| origin + (p - middle) * zoom;
        let to_graph = |p: Pos2| middle + (p - origin) / zoom;
        let step = GRID * 5. * zoom;
        if step > 8. {
            let first = to_screen(Pos2::ZERO);
            let mut x = rect.left() + (first.x - rect.left()).rem_euclid(step);
            while x < rect.right() {
                paint.vline(x, rect.y_range(), (1., theme::BORDER.gamma_multiply(0.5)));
                x += step;
            }
            let mut y = rect.top() + (first.y - rect.top()).rem_euclid(step);
            while y < rect.bottom() {
                paint.hline(rect.x_range(), y, (1., theme::BORDER.gamma_multiply(0.5)));
                y += step;
            }
        }

        let boxes: Vec<(Option<String>, Rect)> = std::iter::once((None, Rect::from_min_size(to_screen(anywhere), BOX * zoom)))
            .chain(machine.states.iter().filter(|s| s.parent == level).map(|s| {
                let at = self.moving.as_ref().filter(|(name, _)| *name == s.name).map_or_else(|| place(machine, s), |(_, at)| *at);
                (Some(s.name.clone()), Rect::from_min_size(to_screen(at), BOX * zoom))
            }))
            .collect();
        let find = |name: Option<&str>| boxes.iter().find(|(n, _)| n.as_deref() == name).map(|(_, r)| *r);
        let under = |p: Pos2| boxes.iter().rev().find(|(_, r)| r.contains(p)).map(|(n, _)| n.clone());

        // Arrows. The ones back run beside the ones there.
        let mut arrows = Vec::new();
        for (i, transition) in machine.transitions.iter().enumerate() {
            let Some(to) = shown(machine, level.as_deref(), &transition.to) else { continue };
            let from = match &transition.from {
                None => None,
                Some(name) => match shown(machine, level.as_deref(), name) {
                    Some(state) => Some(state.name.as_str()),
                    None => continue,
                },
            };
            if from == Some(to.name.as_str()) {
                continue;
            }
            if let (Some(a), Some(b)) = (find(from), find(Some(&to.name))) {
                let side = (b.center() - a.center()).normalized().rot90() * 7. * zoom;
                arrows.push((i, edge(a, b.center()) + side, edge(b, a.center()) + side));
            }
        }
        let pointer = response.hover_pos();
        let near = pointer.filter(|p| under(*p).is_none()).and_then(|p| {
            let hits = arrows.iter().map(|(i, a, b)| (*i, distance(p, *a, *b))).filter(|(_, d)| *d < 7.);
            hits.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
        });
        for (i, a, b) in &arrows {
            let color = if self.pick == Some(Pick::Transition(*i)) {
                theme::ACCENT
            } else if near == Some(*i) {
                theme::TEXT
            } else {
                theme::TEXT_FAINT
            };
            arrow(&paint, *a, *b, color, zoom);
        }
        if let (Some(from), Some(p)) = (&self.pulling, pointer)
            && let Some(a) = find(from.as_deref())
        {
            arrow(&paint, edge(a, p), p, theme::ACCENT, zoom);
        }
        for (name, r) in &boxes {
            let hovered = pointer.is_some_and(|p| r.contains(p));
            self.state_box(&paint, machine, name.as_deref(), *r, hovered, zoom);
        }

        // The strip on the right of a box pulls a transition, the rest of it moves the box.
        let press = ui.input(|i| i.pointer.press_origin()).filter(|p| rect.contains(*p));
        if response.drag_started_by(PointerButton::Primary)
            && let Some(p) = press
            && let Some(name) = under(p)
        {
            let r = find(name.as_deref()).unwrap_or(rect);
            if p.x > r.right() - 18. * zoom || name.is_none() {
                self.pulling = Some(name);
            } else if let Some(name) = name {
                self.pick = Some(Pick::State(name.clone()));
                self.moving = Some((name, to_graph(r.min)));
            }
        }
        let delta = response.drag_delta();
        if let Some((_, at)) = &mut self.moving {
            *at += delta / zoom;
        } else if self.pulling.is_none() && response.dragged() {
            self.pan += delta;
        }
        if response.drag_stopped() {
            if let Some((name, at)) = self.moving.take() {
                let at = engine::Vec2::new((at.x / GRID).round() * GRID, (at.y / GRID).round() * GRID);
                // The others keep the places they were drawn in when one gets its own.
                let places: Vec<_> = machine.states.iter().map(|s| place(machine, s)).collect();
                for (state, p) in machine.states.iter_mut().zip(places).filter(|(s, _)| s.parent == level) {
                    state.place = Some(if state.name == name { at } else { engine::Vec2::new(p.x, p.y) });
                }
                // The view stays where it is although the middle of the boxes moved.
                let mut after = Rect::NOTHING;
                for state in machine.states.iter().filter(|s| s.parent == level) {
                    after = after.union(Rect::from_min_size(place(machine, state), BOX));
                }
                after = after.union(Rect::from_min_size(after.min + ANY, BOX));
                self.pan += (after.center() - middle) * zoom;
            }
            if let Some(from) = self.pulling.take()
                && let Some(Some(to)) = ui.input(|i| i.pointer.latest_pos()).and_then(under)
                && from.as_ref() != Some(&to)
            {
                machine.transitions.push(MachineTransition { from, to, after: Some(1.), fade: 0.2, ..Default::default() });
                self.pick = Some(Pick::Transition(machine.transitions.len() - 1));
            }
        }
        if response.double_clicked()
            && let Some(p) = pointer
        {
            match under(p) {
                Some(Some(name)) if is_group(machine, &name) => self.enter(Some(name)),
                Some(_) => {}
                None => self.add(machine, to_graph(p), clips.first().cloned()),
            }
        } else if response.clicked() {
            self.pick = match pointer.and_then(under) {
                Some(name) => name.map(Pick::State),
                None => near.map(Pick::Transition),
            };
        }
        if response.secondary_clicked() {
            ui.data_mut(|d| d.insert_temp(response.id.with("menu"), pointer));
            if let Some(Some(name)) = pointer.and_then(under) {
                self.pick = Some(Pick::State(name));
            }
        }
        response.context_menu(|ui| {
            let at: Option<Pos2> = ui.data(|d| d.get_temp(response.id.with("menu"))).flatten();
            let Some(at) = at else { return };
            if let Some(Some(name)) = under(at) {
                if theme::menu_action(ui, icon::RUN, t("state_graph.make_start"), "", true).clicked() {
                    match level.as_deref().and_then(|l| machine.states.iter_mut().find(|s| s.name == l)) {
                        Some(group) => group.start = Some(name.clone()),
                        None => machine.initial.clone_from(&name),
                    }
                    ui.close();
                }
                let plays = machine.state(&name).is_some_and(|s| s.clip.is_some() || s.blend_space.is_some());
                if theme::menu_action(ui, icon::FOLDER_OPEN, t("state_graph.enter"), "", !plays).clicked() {
                    self.enter(Some(name.clone()));
                    ui.close();
                }
                if theme::menu_action(ui, icon::TRASH, t("state_graph.delete"), "Delete", true).clicked() {
                    remove(machine, &name);
                    ui.close();
                }
            } else {
                for clip in clips.iter().take(24) {
                    if theme::menu_action(ui, icon::ANIMATOR, &tf("state_graph.add_clip", &[("clip", clip)]), "", true).clicked() {
                        self.add(machine, to_graph(at), Some(clip.clone()));
                        ui.close();
                    }
                }
                if theme::menu_action(ui, icon::FOLDER_PLUS, t("state_graph.add_empty"), "", true).clicked() {
                    self.add(machine, to_graph(at), None);
                    ui.close();
                }
            }
        });
        if response.hovered() && !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(Key::Delete)) {
            match self.pick.take() {
                Some(Pick::State(name)) => remove(machine, &name),
                Some(Pick::Transition(i)) => drop(machine.transitions.remove(i)),
                None => {}
            }
        }
        if machine.states.iter().all(|s| s.parent != level) {
            paint.text(rect.center(), Align2::CENTER_CENTER, t("state_graph.empty"), FontId::proportional(13.), theme::TEXT_DIM);
        }
    }

    fn add(&mut self, machine: &mut AnimMachine, at: Pos2, clip: Option<String>) {
        let state = new_state(machine, self.level.as_deref(), at - BOX * 0.5, clip);
        if machine.initial.is_empty() {
            machine.initial.clone_from(&state.name);
        }
        self.pick = Some(Pick::State(state.name.clone()));
        machine.states.push(state);
    }

    fn state_box(&self, paint: &egui::Painter, machine: &AnimMachine, name: Option<&str>, r: Rect, hovered: bool, zoom: f32) {
        let state = name.and_then(|n| machine.state(n));
        let start = match self.level.as_deref().and_then(|l| machine.state(l)) {
            Some(group) => group
                .start
                .as_deref()
                .or_else(|| machine.states.iter().find(|s| s.parent.as_deref() == Some(&group.name)).map(|s| s.name.as_str())),
            None => Some(machine.initial.as_str()),
        };
        let group = name.is_some_and(|n| is_group(machine, n));
        let picked = name.is_some_and(|n| self.pick == Some(Pick::State(n.to_string())));
        let line = if picked {
            theme::ACCENT
        } else if name.is_some() && name == start {
            theme::OK
        } else {
            theme::CHECKBOX_BORDER
        };
        let fill = if hovered { theme::RAISED } else { theme::SURFACE };
        if group {
            let back = r.translate(vec2(4., 4.) * zoom);
            paint.rect(back, 4., theme::PANEL, (1., line), egui::StrokeKind::Inside);
        }
        paint.rect(r, 4., fill, (if picked { 2. } else { 1. }, line), egui::StrokeKind::Inside);
        let inner = paint.with_clip_rect(r.shrink(3.).intersect(paint.clip_rect()));
        let title = name.unwrap_or(t("state_graph.any"));
        inner.text(r.min + vec2(9., 7.) * zoom, Align2::LEFT_TOP, title, FontId::proportional(13. * zoom), theme::TEXT);
        let what = match state {
            Some(s) if group => {
                tf("state_graph.states", &[("count", &machine.states.iter().filter(|o| o.parent.as_ref() == Some(&s.name)).count())])
            }
            Some(MachineState { blend_space: Some(b), .. }) => tf("state_graph.blend_of", &[("count", &b.samples.len())]),
            Some(s) => s.clip.clone().unwrap_or_else(|| "—".into()),
            None => String::new(),
        };
        inner.text(r.min + vec2(9., 26.) * zoom, Align2::LEFT_TOP, what, FontId::proportional(11. * zoom), theme::TEXT_DIM);
        if hovered {
            theme::symbol(paint, r.right_center() - vec2(10., 0.) * zoom, icon::ARROW_RIGHT, 13. * zoom, theme::ACCENT);
        }
    }

    /// A text field that counts when it is left, so half a name is never an edit.
    fn text(&mut self, ui: &mut egui::Ui, salt: &str, value: &str) -> Option<String> {
        let id = ui.make_persistent_id((salt, &self.pick.as_ref().map(|p| format!("{p:?}"))));
        let mut text = self.draft.as_ref().filter(|(i, _)| *i == id).map_or(value, |(_, text)| text).to_string();
        let field = ui.add(egui::TextEdit::singleline(&mut text).id(id).desired_width(150.));
        if field.changed() {
            self.draft = Some((id, text.clone()));
        }
        if field.lost_focus() && self.draft.as_ref().is_some_and(|(i, _)| *i == id) {
            self.draft = None;
            return (text != value).then_some(text);
        }
        None
    }

    fn details(&mut self, ui: &mut egui::Ui, machine: &mut AnimMachine, clips: &[String]) {
        match self.pick.clone() {
            Some(Pick::State(name)) => self.state_details(ui, machine, clips, &name),
            Some(Pick::Transition(i)) => self.transition_details(ui, machine, i),
            None => {
                ui.strong(t("state_graph.machine"));
                ui.add_space(4.);
                ui.weak(t("state_graph.triggers"));
                let mut gone = None;
                for (i, name) in machine.triggers.clone().iter().enumerate() {
                    ui.horizontal(|ui| {
                        if let Some(text) = self.text(ui, &format!("trigger{i}"), name) {
                            machine.triggers[i] = text;
                        }
                        if theme::icon_button_sized(ui, icon::TRASH, false, t("studio.remove"), 20.).clicked() {
                            gone = Some(i);
                        }
                    });
                }
                if let Some(i) = gone {
                    machine.triggers.remove(i);
                }
                if ui.button(format!("{}  {}", icon::PLUS, t("inspector.add"))).clicked() {
                    machine.triggers.push(format!("trigger_{}", machine.triggers.len() + 1));
                }
            }
        }
    }

    fn state_details(&mut self, ui: &mut egui::Ui, machine: &mut AnimMachine, clips: &[String], name: &str) {
        let Some(index) = machine.states.iter().position(|s| s.name == name) else { return };
        let group = is_group(machine, name);
        ui.strong(if group { t("state_graph.group") } else { t("state_graph.state") });
        ui.add_space(4.);
        ui.horizontal(|ui| {
            ui.weak(t("state_graph.name"));
            if let Some(new) = self.text(ui, "name", name)
                && !new.is_empty()
                && machine.state(&new).is_none()
            {
                rename(machine, name, &new);
                self.pick = Some(Pick::State(new));
            }
        });
        if group {
            let children: Vec<String> =
                machine.states.iter().filter(|s| s.parent.as_deref() == Some(name)).map(|s| s.name.clone()).collect();
            let state = &mut machine.states[index];
            ui.horizontal(|ui| {
                ui.weak(t("state_graph.first"));
                let shown = state.start.clone().or_else(|| children.first().cloned()).unwrap_or_default();
                egui::ComboBox::from_id_salt("group-start").selected_text(shown).show_ui(ui, |ui| {
                    for child in children {
                        ui.selectable_value(&mut state.start, Some(child.clone()), child);
                    }
                });
            });
            ui.checkbox(&mut state.remember, t("state_graph.remember"));
            return;
        }
        let others: Vec<String> =
            machine.states.iter().filter(|s| s.name != name && !is_group(machine, &s.name)).map(|s| s.name.clone()).collect();
        let state = &mut machine.states[index];
        let kind = match (&state.clip, &state.blend_space) {
            (_, Some(_)) => 2,
            (Some(_), _) => 1,
            _ => 0,
        };
        let mut chosen = kind;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut chosen, 1, t("state_graph.clip"));
            ui.selectable_value(&mut chosen, 2, t("state_graph.blend"));
            ui.selectable_value(&mut chosen, 0, t("state_graph.nothing"));
        });
        if chosen != kind {
            state.clip = (chosen == 1).then(|| clips.first().cloned().unwrap_or_default());
            state.blend_space = (chosen == 2).then(|| BlendSpace {
                x: "speed".into(),
                y: None,
                samples: clips
                    .iter()
                    .take(2)
                    .enumerate()
                    .map(|(i, clip)| BlendSample { x: i as f32, clip: clip.clone(), ..Default::default() })
                    .collect(),
            });
        }
        if let Some(clip) = &mut state.clip {
            clip_box(ui, "clip", clip, clips);
        }
        if let Some(blend) = &mut state.blend_space {
            ui.horizontal(|ui| {
                ui.weak("X");
                if let Some(new) = self.text(ui, "blend-x", &blend.x) {
                    blend.x = new;
                }
            });
            ui.horizontal(|ui| {
                let mut two = blend.y.is_some();
                if ui.checkbox(&mut two, "Y").changed() {
                    blend.y = two.then(|| "side".to_string());
                }
                if let Some(y) = blend.y.clone()
                    && let Some(new) = self.text(ui, "blend-y", &y)
                {
                    blend.y = Some(new);
                }
            });
            let two = blend.y.is_some();
            if two {
                blend_map(ui, blend);
            }
            let mut gone = None;
            for (i, sample) in blend.samples.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut sample.x).speed(0.02).max_decimals(3));
                        if two {
                            ui.add(egui::DragValue::new(&mut sample.y).speed(0.02).max_decimals(3));
                        }
                        let shown = sample.state.as_ref().map_or_else(|| sample.clip.clone(), |s| format!("[{s}]"));
                        egui::ComboBox::from_id_salt("sample").width(100.).selected_text(shown).show_ui(ui, |ui| {
                            for clip in clips {
                                if ui.selectable_label(sample.state.is_none() && sample.clip == *clip, clip).clicked() {
                                    sample.clip.clone_from(clip);
                                    sample.state = None;
                                }
                            }
                            ui.separator();
                            for other in &others {
                                if ui.selectable_label(sample.state.as_ref() == Some(other), format!("[{other}]")).clicked() {
                                    sample.state = Some(other.clone());
                                    sample.clip.clear();
                                }
                            }
                        });
                        if theme::icon_button_sized(ui, icon::TRASH, false, t("studio.remove"), 20.).clicked() {
                            gone = Some(i);
                        }
                    });
                });
            }
            if let Some(i) = gone.filter(|_| blend.samples.len() > 1) {
                blend.samples.remove(i);
            }
            if ui.button(format!("{}  {}", icon::PLUS, t("inspector.add"))).clicked() {
                let x = blend.samples.iter().fold(-1f32, |x, s| x.max(s.x)) + 1.;
                blend.samples.push(BlendSample { x, clip: clips.first().cloned().unwrap_or_default(), ..Default::default() });
            }
        }
        ui.horizontal(|ui| {
            ui.weak(t("state_graph.speed"));
            ui.add(egui::DragValue::new(&mut state.speed).range(-100. ..=100.).speed(0.01).max_decimals(3));
        });
        ui.checkbox(&mut state.looping, t("state_graph.looping"));
    }

    fn transition_details(&mut self, ui: &mut egui::Ui, machine: &mut AnimMachine, i: usize) {
        let names: Vec<String> = machine.states.iter().map(|s| s.name.clone()).collect();
        let transition = &mut machine.transitions[i];
        ui.strong(t("state_graph.transition"));
        ui.add_space(4.);
        ui.horizontal(|ui| {
            let from = transition.from.clone().unwrap_or_else(|| t("state_graph.any").into());
            egui::ComboBox::from_id_salt("from").width(100.).selected_text(from).show_ui(ui, |ui| {
                ui.selectable_value(&mut transition.from, None, t("state_graph.any"));
                for name in &names {
                    ui.selectable_value(&mut transition.from, Some(name.clone()), name);
                }
            });
            theme::symbol_label(ui, icon::ARROW_RIGHT, 14., theme::TEXT_DIM);
            egui::ComboBox::from_id_salt("to").width(100.).selected_text(transition.to.as_str()).show_ui(ui, |ui| {
                for name in &names {
                    ui.selectable_value(&mut transition.to, name.clone(), name);
                }
            });
        });
        ui.weak(t("state_graph.when"));
        let mut gone = None;
        for (k, text) in transition.when.clone().iter().enumerate() {
            ui.horizontal(|ui| {
                if let Some(new) = self.text(ui, &format!("when{k}"), text) {
                    transition.when[k] = new;
                }
                if theme::icon_button_sized(ui, icon::TRASH, false, t("studio.remove"), 20.).clicked() {
                    gone = Some(k);
                }
            });
        }
        if let Some(k) = gone {
            transition.when.remove(k);
            // A transition needs something to wait for.
            if transition.when.is_empty() && transition.after.is_none() {
                transition.after = Some(1.);
            }
        }
        if ui.button(format!("{}  {}", icon::PLUS, t("inspector.add"))).clicked() {
            transition.when.push("speed > 0.1".into());
        }
        ui.horizontal(|ui| {
            let mut wait = transition.after.is_some();
            if ui.checkbox(&mut wait, t("state_graph.after")).changed() {
                transition.after = wait.then_some(1.);
            }
            if let Some(after) = &mut transition.after {
                ui.add(egui::DragValue::new(after).range(0. ..=1000.).speed(0.01).max_decimals(3));
            }
        });
        ui.horizontal(|ui| {
            ui.weak(t("state_graph.fade"));
            ui.add(egui::DragValue::new(&mut transition.fade).range(0. ..=100.).speed(0.01).max_decimals(3));
        });
        ui.checkbox(&mut transition.inertial, t("state_graph.inertial")).on_hover_text(t("state_graph.inertial_hint"));
        // The first one that fits is taken.
        ui.horizontal(|ui| {
            ui.weak(tf("state_graph.order", &[("n", &(i + 1))]));
            let last = machine.transitions.len() - 1;
            for (glyph, to, on) in [(icon::ARROW_LEFT, i.wrapping_sub(1), i > 0), (icon::ARROW_RIGHT, i + 1, i < last)] {
                ui.add_enabled_ui(on, |ui| {
                    if theme::icon_button_sized(ui, glyph, false, t("state_graph.order_hint"), 20.).clicked() {
                        machine.transitions.swap(i, to);
                        self.pick = Some(Pick::Transition(to));
                    }
                });
            }
        });
        if ui.button(RichText::new(format!("{}  {}", icon::TRASH, t("state_graph.delete"))).color(theme::ERROR)).clicked() {
            machine.transitions.remove(i);
            self.pick = None;
        }
    }
}

fn clip_box(ui: &mut egui::Ui, salt: &str, clip: &mut String, clips: &[String]) {
    egui::ComboBox::from_id_salt(salt).width(180.).selected_text(clip.as_str()).show_ui(ui, |ui| {
        for name in clips {
            ui.selectable_value(clip, name.clone(), name);
        }
    });
}

/// The samples of a blend with two axes as dots that can be moved.
fn blend_map(ui: &mut egui::Ui, blend: &mut BlendSpace) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(240.), 150.), Sense::hover());
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, 2., theme::INPUT_BG);
    let id = ui.id().with("blend-map");
    let reach = blend.samples.iter().fold(1f32, |r, s| r.max(s.x.abs()).max(s.y.abs())) * 1.25;
    // The scale stays while a dot is dragged.
    let reach = if ui.input(|i| i.pointer.any_down()) { ui.data(|d| d.get_temp(id)).unwrap_or(reach) } else { reach };
    ui.data_mut(|d| d.insert_temp(id, reach));
    let half = rect.size() * 0.5;
    paint.vline(rect.center().x, rect.y_range(), (1., theme::BORDER));
    paint.hline(rect.x_range(), rect.center().y, (1., theme::BORDER));
    for (i, sample) in blend.samples.iter_mut().enumerate() {
        let at = rect.center() + vec2(sample.x / reach * half.x, -sample.y / reach * half.y);
        let dot = ui.interact(Rect::from_center_size(at, Vec2::splat(14.)), id.with(i), Sense::drag());
        if dot.dragged() {
            let d = dot.drag_delta();
            sample.x = (sample.x + d.x / half.x * reach).clamp(-reach, reach);
            sample.y = (sample.y - d.y / half.y * reach).clamp(-reach, reach);
        }
        paint.circle_filled(at, 5., if dot.hovered() || dot.dragged() { theme::ACCENT } else { theme::INFO });
        let name = sample.state.as_ref().unwrap_or(&sample.clip);
        paint.text(at + vec2(8., 0.), Align2::LEFT_CENTER, name, FontId::proportional(10.5), theme::TEXT_DIM);
    }
}

fn arrow(paint: &egui::Painter, a: Pos2, b: Pos2, color: egui::Color32, zoom: f32) {
    paint.line_segment([a, b], (1.5, color));
    let d = (b - a).normalized() * 9. * zoom;
    // In the middle, where it does not hide behind a box.
    let tip = a + (b - a) * 0.5 + d * 0.5;
    paint.add(egui::Shape::convex_polygon(vec![tip, tip - d + d.rot90() * 0.55, tip - d - d.rot90() * 0.55], color, egui::Stroke::NONE));
}

//! Run the authored Animator on the studio's private model. No game, callbacks,
//! speculative scene edits or second implementation of transition conditions.
use std::collections::VecDeque;

use eframe::egui::{self, RichText, Ui, vec2};
use engine::{ObjectId, World, anim_graph::Machine, animation};

use super::{AnimationPreview, Blocked, SceneDocument, SceneEvent, markers, sample_at};
use crate::i18n::{t, tf};
use crate::theme;

const STEP: f32 = 1.0 / 60.0;
const HISTORY: usize = 24;

#[derive(Default)]
pub(super) struct Runner {
    frame: u64,
    playing: bool,
    remainder: f32,
    events: VecDeque<(u64, animation::AnimationEvent)>,
}

fn machine(world: &World, root: ObjectId) -> Option<&Machine> {
    world.animator.instance(root)?.machine.as_ref()
}

impl Runner {
    fn step(&mut self, world: &mut World, root: ObjectId) {
        animation::update(world, STEP);
        self.frame += 1;
        for event in world.animator.take_events().into_iter().filter(|e| e.object == root) {
            if self.events.len() == HISTORY {
                self.events.pop_front();
            }
            self.events.push_back((self.frame, event));
        }
    }

    pub(super) fn history(&self, ui: &mut Ui) {
        ui.strong(t("anim_probe.events"));
        egui::ScrollArea::vertical().id_salt("transition-events").show(ui, |ui| {
            if self.events.is_empty() {
                ui.weak(t("anim_probe.none"));
            }
            for (frame, e) in self.events.iter().rev() {
                let text = format!("#{frame} · {} · {} · {:.3} {}", e.clip, e.name, e.time, t("anim_track.seconds"));
                ui.add(egui::Label::new(&text).truncate()).on_hover_text(text);
            }
        });
    }

    fn parameters(ui: &mut Ui, world: &mut World, root: ObjectId) -> Result<(), String> {
        let m = machine(world, root).ok_or(t("anim_track.root_required"))?;
        let mut changes = Vec::new();
        if m.params.is_empty() {
            ui.weak(t("anim_probe.no_params"));
        }
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().id_salt("transition-parameters").show_rows(ui, row_height, m.params.len(), |ui, rows| {
            for (param, &prev) in m.params.iter().skip(rows.start).take(rows.len()) {
                ui.push_id(param, |ui| {
                    ui.horizontal(|ui| {
                        let mut value = prev;
                        if ui.add(egui::DragValue::new(&mut value).speed(0.01).max_decimals(4)).changed() {
                            changes.push((param.clone(), value));
                        }
                        if m.triggers.contains(param) && ui.button(t("anim_probe.fire")).clicked() {
                            changes.push((param.clone(), 1.0));
                        }
                        ui.add(egui::Label::new(param).truncate()).on_hover_text(param);
                    })
                });
            }
        });
        for (name, value) in changes {
            animation::set_param(world, root, &name, value)?;
        }
        Ok(())
    }
}

impl AnimationPreview {
    pub(super) fn start_probe(&mut self, doc: &SceneDocument) -> Result<(), String> {
        if self.track.editing() || !markers::can_author(doc) {
            return Err(t("anim_track.root_required").into());
        }
        let authored = markers::machine(doc).ok_or(t("anim_track.root_required"))?;
        self.playing = false;
        self.last_event = None;
        self.probe = None;
        // An explicit reset starts from bind pose, not from a scrubbed clip or
        // a running blend with leftover masks, speed, triggers or marker times.
        self.loaded.refresh(doc);
        let (Some(world), Some(root)) = (&mut self.loaded.world, self.loaded.root) else {
            return Err(self.loaded.blocked.as_ref().unwrap_or(&Blocked::NoModel).text());
        };
        world.scene[root].animator = Some(authored.clone());
        // This is the scene-instantiation path. Do not advance a "frame zero":
        // an unconditional transition must wait for the user's very first input.
        animation::sync(world);
        if machine(world, root).is_none() {
            let error = animation::apply_animator(world, root).err().unwrap_or_else(|| t("anim_track.root_required").into());
            self.end_probe(doc);
            return Err(error);
        }
        self.probe = Some(Runner::default());
        Ok(())
    }

    fn end_probe(&mut self, doc: &SceneDocument) {
        self.probe = None;
        self.loaded.refresh(doc);
        if let (Some(world), Some(root), Some(clip)) = (&mut self.loaded.world, self.loaded.root, self.presented.as_ref())
            && sample_at(world, root, clip, self.time).is_err()
        {
            self.presented = None;
        }
    }

    pub(super) fn probe_panel(
        &mut self,
        ui: &mut Ui,
        doc: &SceneDocument,
        events: &mut Vec<SceneEvent>,
        frame: (f32, f32),
        inspector: bool,
    ) {
        let Some(probe) = &mut self.probe else { return };
        let (height, dt) = frame;
        let y = ui.cursor().min.y;
        let (mut close, mut restart, mut step) = (false, false, false);
        ui.horizontal_wrapped(|ui| {
            close = ui.button(t("anim_probe.back")).clicked();
            if ui.button(if probe.playing { t("preview.pause") } else { t("preview.play") }).clicked() {
                probe.playing = !probe.playing;
                probe.remainder = 0.0;
            }
            step = ui.button(t("anim_probe.step")).on_hover_text(t("anim_probe.hint")).clicked();
            restart = ui.button(t("preview.reset")).clicked();
            if !inspector {
                ui.menu_button(t("anim_probe.events"), |ui| {
                    ui.set_width(245.0);
                    ui.set_max_height(180.0);
                    probe.history(ui);
                });
            }
        });
        if close || restart {
            if close {
                self.end_probe(doc);
            } else if let Err(e) = self.start_probe(doc) {
                events.push(SceneEvent::Error(e));
            }
            ui.ctx().request_repaint();
            return;
        }
        let (Some(world), Some(root)) = (&mut self.loaded.world, self.loaded.root) else { return };
        let top = ui.cursor().min.y - y;
        let view = ((height - top) * 0.55).min(height - top - 69.0).max(44.0);
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), view), egui::Sense::click_and_drag());
        if step {
            probe.playing = false;
            probe.remainder = 0.0;
            probe.step(world, root);
        } else if probe.playing {
            // The caller caps dt at 100 ms. Never catch up an idle tab by skipping events.
            probe.remainder += dt;
            while probe.remainder >= STEP {
                probe.remainder -= STEP;
                probe.step(world, root);
            }
            ui.ctx().request_repaint();
        }
        if let Some(m) = machine(world, root) {
            let status = tf("anim_probe.frame", &[("n", &probe.frame), ("state", &m.states[m.current].name)]);
            ui.add(egui::Label::new(RichText::new(&status).strong().color(theme::TEXT)).truncate()).on_hover_text(status);
        }
        if let Err(e) = Runner::parameters(ui, world, root) {
            probe.playing = false;
            events.push(SceneEvent::Error(e));
        }
        self.orbit.interact(ui, &response);
        self.draw_stage(ui, rect, &response);
    }
}

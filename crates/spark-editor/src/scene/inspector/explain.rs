//! Explanations from the open scene, including unsaved edits. Do not infer
//! camera visibility, occlusion or simulated motion from authoring data.

use super::{InspectorPanel, NodeId, SceneDocument, SceneEvent, card, egui, t, tf, theme};
use engine::BodyKind;

/// Keep a discoverable text label on normal docks and a named icon in
/// narrow ones. The returned space includes the toolbar's two-point gap.
pub(super) fn space(available: f32, count: usize) -> f32 {
    if count != 1 {
        0.
    } else if available < 202. {
        22.
    } else {
        62.
    }
}

pub(super) fn button(ui: &mut egui::Ui, space: f32, on: bool) -> bool {
    let hint = t("inspect_why.hint");
    if space > 22. {
        let why = egui::Button::selectable(on, egui::RichText::new(t("inspect_why.ask")).size(12.)).truncate();
        ui.add_sized([space - 2., 20.], why).on_hover_text(hint).clicked()
    } else {
        theme::icon_button_sized(ui, theme::icon::BUG, on, hint, 20.).clicked()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Jump {
    Visibility,
    Field(&'static str, &'static str),
    Frame(NodeId),
}

struct Note {
    message: String,
    link: Option<Jump>,
}

impl Note {
    fn show(self, ui: &mut egui::Ui) -> Option<Jump> {
        ui.add(egui::Label::new(self.message).wrap());
        let link = self.link?;
        let caption = match &link {
            Jump::Visibility => t("inspect_why.visibility"),
            Jump::Field(_, "scale") => t("inspect_why.scale"),
            Jump::Field(_, "gravity_scale") => t("inspect_why.gravity"),
            Jump::Field(..) => t("inspect_why.kind"),
            Jump::Frame(_) => t("inspect_why.frame"),
        };
        ui.link(caption).clicked().then_some(link)
    }
}

/// Report the object and the nearest blocking ancestor independently. A
/// hidden parent does not explain physics, and negative scale is valid.
fn appearance(doc: &SceneDocument, id: &NodeId) -> Vec<Note> {
    let mut notes = Vec::new();
    let scene = &doc.world.scene;
    let Some(target) = doc.object(id) else { return notes };
    let (mut hidden_above, mut flat_above) = (false, false);
    for oid in std::iter::successors(Some(target), |&o| scene[o].parent()) {
        let own = oid == target;
        let object = &scene[oid];
        let node = || doc.id_of(oid);
        let name = || node().map_or_else(|| object.name.clone(), |id| doc.display_name(&id));
        let frame = || node().filter(|_| scene.world_matrix(oid).is_finite()).map(Jump::Frame);
        if !object.visible && !hidden_above {
            notes.push(if own {
                Note { message: t("inspect_why.hidden").into(), link: Some(Jump::Visibility) }
            } else {
                hidden_above = true;
                Note { message: tf("inspect_why.hidden_parent", &[("name", &name())]), link: frame() }
            });
        }
        let scale = object.transform.scale;
        if !flat_above && (scale.to_array().contains(&0.) || !scale.is_finite()) {
            let axes = ["X", "Y", "Z"]
                .into_iter()
                .zip(scale.to_array())
                .filter_map(|(axis, value)| (value == 0. || !value.is_finite()).then_some(axis))
                .collect::<Vec<_>>()
                .join(", ");
            let reason = if !scale.is_finite() { t("inspect_why.invalid_scale") } else { t("inspect_why.zero_scale") };
            notes.push(if own {
                Note {
                    message: tf("inspect_why.own_scale", &[("reason", &reason), ("axes", &axes)]),
                    link: Some(Jump::Field("transform", "scale")),
                }
            } else {
                flat_above = true;
                Note { message: tf("inspect_why.parent_scale", &[("reason", &reason), ("axes", &axes), ("name", &name())]), link: frame() }
            });
        }
        if hidden_above && flat_above {
            break;
        }
    }
    if notes.is_empty() {
        notes.push(Note { message: t("inspect_why.flags").into(), link: None });
    }
    notes
}

fn motion(doc: &SceneDocument, id: &NodeId) -> Option<Note> {
    let object = &doc.world.scene[doc.object(id)?];
    let (component, label, kind, gravity) = if let Some(body) = &object.body {
        ("body", t("inspect_ui.name_body"), body.kind, body.gravity_scale)
    } else if let Some(body) = &object.body2d {
        ("body2d", t("inspect_ui.name_body2d"), body.kind, body.gravity_scale)
    } else {
        return Some(Note { message: t("inspect_why.no_body").into(), link: None });
    };
    let (why, field) = match kind {
        BodyKind::Static => (t("inspect_why.static"), "kind"),
        BodyKind::Kinematic => (t("inspect_why.kinematic"), "kind"),
        BodyKind::Dynamic if gravity == 0. => (t("inspect_why.no_gravity"), "gravity_scale"),
        BodyKind::Dynamic => (t("inspect_why.dynamic"), "kind"),
    };
    Some(Note { message: format!("{label} · {why}"), link: Some(Jump::Field(component, field)) })
}

impl InspectorPanel {
    pub(super) fn explain(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, id: &NodeId, events: &mut Vec<SceneEvent>, compact: bool) {
        let mut jump = None;
        card(ui, |ui| {
            ui.strong(tf("inspect_why.title", &[("name", &doc.display_name(id))]));
            for note in appearance(doc, id) {
                if let Some(link) = note.show(ui) {
                    jump = Some(link);
                }
            }
            ui.separator();
            if let Some(link) = motion(doc, id).and_then(|note| note.show(ui)) {
                jump = Some(link);
            }
            ui.add(egui::Label::new(egui::RichText::new(t("inspect_why.scope")).small().color(theme::TEXT_DIM)).wrap());
        });
        let Some(link) = jump else {
            return;
        };
        self.explaining = false;
        match link {
            Jump::Field(component, field) => {
                self.filter = format!("{component}.{field}");
                self.compact_filter = compact;
                self.reveal = Some(component);
            }
            Jump::Visibility => {
                self.compact_details = true;
                ui.scroll_to_rect(egui::Rect::from_min_size(ui.min_rect().min, egui::Vec2::ZERO), Some(egui::Align::Min));
            }
            Jump::Frame(owner) => events.push(SceneEvent::Focus(owner)),
        }
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests;

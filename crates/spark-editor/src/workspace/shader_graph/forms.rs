//! The panels at the side of a material graph: the selected node, the parameters, and the list of nodes.

use eframe::egui::{self, RichText};
use engine::shader_graph::{Graph, GraphParam, Input, SettingKind, Width, valid_name};

use super::{GraphEditor, group_color, kind_hint, kind_title};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};

/// A text that counts when it is left: half a name is no name.
fn name_field(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, now: &str, width: f32) -> Option<String> {
    let id = ui.id().with(salt);
    let mut draft = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| now.to_owned());
    let field = ui.add(egui::TextEdit::singleline(&mut draft).id(id).desired_width(width));
    if field.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, draft));
        return None;
    }
    ui.data_mut(|d| d.remove::<String>(id));
    (field.lost_focus() && draft != now && valid_name(&draft)).then_some(draft)
}

/// Linear numbers as a color button with the numbers beside it: light may be brighter than white.
fn color_field(ui: &mut egui::Ui, value: &mut Vec<f32>) -> bool {
    value.resize(value.len().clamp(3, 4), 1.0);
    let mut rgb = [value[0], value[1], value[2]];
    let mut changed = ui.color_edit_button_rgb(&mut rgb).changed();
    if changed {
        value[..3].copy_from_slice(&rgb);
    }
    changed |= numbers(ui, value, true);
    changed
}

fn numbers(ui: &mut egui::Ui, value: &mut [f32], color: bool) -> bool {
    ui.spacing_mut().item_spacing.x = 3.0;
    let mut changed = false;
    for v in value {
        let drag = egui::DragValue::new(v).speed(0.01).max_decimals(3).range(if color { 0.0..=1000.0 } else { -1e6..=1e6 });
        changed |= ui.add(drag).changed();
    }
    changed
}

/// 1 to 4 numbers.
fn width_field(ui: &mut egui::Ui, value: &mut Vec<f32>) -> bool {
    let before = value.len();
    let mut width = before;
    egui::ComboBox::from_id_salt("width").width(38.0).selected_text(format!("×{width}")).show_ui(ui, |ui| {
        for n in 1..=4 {
            ui.selectable_value(&mut width, n, format!("×{n}"));
        }
    });
    let last = value.last().copied().unwrap_or_default();
    value.resize(width, last);
    width != before
}

/// Gives a node another id, and tells the wires.
fn rename_node(graph: &mut Graph, from: &str, to: &str) {
    for node in &mut graph.nodes {
        if node.id == from {
            node.id = to.to_owned();
        }
        for input in node.inputs.values_mut() {
            if let Input::Wire { node, .. } = input
                && node == from
            {
                *node = to.to_owned();
            }
        }
    }
}

fn rename_param(graph: &mut Graph, from: &str, to: &str) {
    for param in graph.params.iter_mut().filter(|p| p.name == from) {
        param.name = to.to_owned();
    }
    for node in graph.nodes.iter_mut().filter(|n| n.kind == "param" && n.setting("param") == from) {
        node.settings.insert("param".into(), to.to_owned());
    }
}

/// `tint_2` after `tint`.
pub(super) fn free_name(like: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = like.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('_');
    let base = if valid_name(base) { base } else { "node" };
    let named = (1..).map(|n| if n == 1 { base.to_owned() } else { format!("{base}_{n}") });
    named.into_iter().find(|name| !taken(name)).unwrap_or_default()
}

impl GraphEditor {
    pub(super) fn node_form(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some(index) = self.file.nodes.iter().position(|n| n.id == id) else { return };
        let Some(kind) = self.file.nodes[index].kind() else { return };
        theme::panel_header(ui, icon::SHADER, kind_title(kind.name), kind.name, group_color(kind.group));
        ui.add(egui::Label::new(RichText::new(kind_hint(kind.name)).color(theme::TEXT_DIM)).wrap());
        if let Some(problem) = self.problem.as_ref().filter(|p| p.node.as_deref() == Some(id)) {
            ui.add(egui::Label::new(RichText::new(&problem.message).color(theme::ERROR)).wrap());
        }
        ui.add_space(4.0);
        theme::form_row(ui, t("graph.id"), |ui| {
            if let Some(name) = name_field(ui, ("id", id), id, 150.0).filter(|n| self.file.node(n).is_none()) {
                rename_node(&mut self.file, id, &name);
                self.picked = [name.clone()].into();
                if self.show.as_deref() == Some(id) {
                    self.show = Some(name);
                }
            }
        });
        for setting in kind.settings {
            theme::form_row(ui, setting.name, |ui| self.setting(ui, index, setting.name, setting.kind));
        }
        if !kind.inputs.is_empty() {
            ui.add_space(4.0);
            theme::subsection(ui, t("graph.inputs"));
        }
        for socket in kind.inputs {
            theme::form_row(ui, socket.name, |ui| {
                let node = &mut self.file.nodes[index];
                match node.inputs.get(socket.name).cloned() {
                    Some(Input::Wire { node: from, output }) => {
                        if ui.link(format!("{from}.{output}")).on_hover_text(t("graph.go")).clicked() {
                            self.picked = [from].into();
                            self.reveal = true;
                        }
                        if theme::icon_button_sized(ui, icon::CLOSE, false, t("graph.disconnect"), 20.0).clicked() {
                            node.inputs.remove(socket.name);
                        }
                    }
                    held => {
                        let own = matches!(held, Some(Input::Value(_)));
                        let mut value = match held {
                            Some(Input::Value(v)) => v,
                            _ if socket.from.is_some() => {
                                // Nothing typed in means the surface's own value: its coordinates, its normal.
                                if ui.weak(t("graph.own")).interact(egui::Sense::click()).on_hover_text(t("graph.own_hint")).clicked() {
                                    let width = if let Width::Of(n) = socket.width { n } else { 1 };
                                    node.inputs.insert(socket.name.into(), Input::Value(vec![0.0; width]));
                                }
                                return;
                            }
                            _ => socket.default.to_vec(),
                        };
                        let mut changed = if socket.color { color_field(ui, &mut value) } else { numbers(ui, &mut value, false) };
                        if socket.width == Width::Any {
                            changed |= width_field(ui, &mut value);
                        }
                        if changed {
                            node.inputs.insert(socket.name.into(), Input::Value(value));
                            self.touch = Some(format!("{id}.{}", socket.name));
                            self.heat(id, socket.name);
                        } else if own && theme::icon_button_sized(ui, icon::UNDO, false, t("graph.default"), 20.0).clicked() {
                            node.inputs.remove(socket.name);
                        }
                    }
                }
            });
        }
    }

    fn setting(&mut self, ui: &mut egui::Ui, index: usize, name: &str, kind: SettingKind) {
        let names: Vec<String> = self.file.params.iter().map(|p| p.name.clone()).collect();
        let node = &mut self.file.nodes[index];
        let mut value = node.setting(name).to_owned();
        let changed = match kind {
            SettingKind::Switch => {
                let mut on = value == "true";
                let changed = ui.checkbox(&mut on, "").changed();
                value = on.to_string();
                changed
            }
            SettingKind::Code => {
                let field = egui::TextEdit::multiline(&mut value).code_editor().desired_rows(3).desired_width(f32::INFINITY);
                let changed = ui.add(field).on_hover_text(t("graph.code_hint")).changed();
                if changed {
                    self.touch = Some(format!("{}.{name}", node.id));
                }
                changed
            }
            SettingKind::Param | SettingKind::Choice(_) => {
                let before = value.clone();
                egui::ComboBox::from_id_salt(name).selected_text(value.clone()).show_ui(ui, |ui| {
                    let options: Vec<&str> = match kind {
                        SettingKind::Choice(names) => names.to_vec(),
                        _ => names.iter().map(String::as_str).collect(),
                    };
                    for option in options {
                        ui.selectable_value(&mut value, option.to_owned(), option);
                    }
                });
                value != before
            }
        };
        if changed {
            node.settings.insert(name.to_owned(), value);
        }
    }

    /// The parameters: what a game changes with `material:set_param`.
    pub(super) fn params_form(&mut self, ui: &mut egui::Ui) {
        theme::section_bar(ui, icon::SETTINGS, t("graph.params"));
        ui.add(egui::Label::new(RichText::new(t("graph.params_hint")).color(theme::TEXT_DIM)).wrap());
        let mut gone = None;
        for i in 0..self.file.params.len() {
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    let now = self.file.params[i].name.clone();
                    let taken = |n: &str| self.file.params.iter().any(|p| p.name == n);
                    if let Some(name) = name_field(ui, "name", &now, 110.0).filter(|n| !taken(n)) {
                        rename_param(&mut self.file, &now, &name);
                    }
                    let param = &mut self.file.params[i];
                    let before = (param.color, param.value.len());
                    let kinds = [t("graph.number"), "×2", "×3", "×4", t("graph.color")];
                    let mut kind = if param.color { 5 } else { param.value.len() };
                    egui::ComboBox::from_id_salt("kind").width(66.0).selected_text(kinds[kind.clamp(1, 5) - 1]).show_ui(ui, |ui| {
                        for (n, name) in kinds.iter().enumerate() {
                            ui.selectable_value(&mut kind, n + 1, *name);
                        }
                    });
                    param.color = kind == 5;
                    let last = param.value.last().copied().unwrap_or_default();
                    param.value.resize(if kind == 5 { param.value.len().clamp(3, 4) } else { kind }, last);
                    if before != (param.color, param.value.len()) {
                        self.touch = None;
                    }
                    if theme::icon_button_sized(ui, icon::TRASH, false, t("graph.remove"), 20.0).clicked() {
                        gone = Some(i);
                    }
                });
                ui.horizontal(|ui| {
                    let param = &mut self.file.params[i];
                    let changed = if param.color { color_field(ui, &mut param.value) } else { numbers(ui, &mut param.value, false) };
                    if changed {
                        self.touch = Some(format!("params.{}", param.name));
                    }
                });
            });
            ui.add_space(3.0);
        }
        if let Some(i) = gone {
            self.file.params.remove(i);
        }
        if ui.button(format!("{}  {}", icon::PLUS, t("graph.add_param"))).clicked() {
            let name = free_name("value", |n| self.file.params.iter().any(|p| p.name == n));
            self.file.params.push(GraphParam { name, value: vec![0.5], color: false });
        }
    }

    pub(super) fn node_list(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for node in &self.file.nodes {
                let Some(kind) = node.kind() else { continue };
                let broken = self.problem.as_ref().is_some_and(|p| p.node.as_ref() == Some(&node.id));
                let color = if broken { theme::ERROR } else { theme::TEXT };
                let on = self.picked.contains(&node.id);
                let row = ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 18.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, group_color(kind.group));
                    let hit = ui.selectable_label(on, RichText::new(&node.id).color(color));
                    ui.weak(kind_title(kind.name));
                    hit
                });
                if row.inner.clicked() {
                    if ui.input(|i| i.modifiers.command) {
                        if !self.picked.remove(&node.id) {
                            self.picked.insert(node.id.clone());
                        }
                    } else {
                        self.picked = [node.id.clone()].into();
                        self.reveal = true;
                    }
                }
            }
            if self.file.nodes.is_empty() {
                theme::empty_state(ui, icon::SHADER, t("graph.empty"));
            }
        });
    }

    pub(super) fn picked_form(&mut self, ui: &mut egui::Ui) {
        match self.picked.len() {
            0 => {}
            1 => {
                let id = self.picked.first().cloned().unwrap_or_default();
                self.node_form(ui, &id);
                ui.add_space(8.0);
            }
            n => {
                ui.strong(tf("graph.picked", &[("n", &n)]));
                ui.add_space(8.0);
            }
        }
        self.params_form(ui);
    }
}

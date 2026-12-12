//! The registry decides what exists and the document decides what can be attached.
//! Only the presentation belongs here. Never use a Rust type's documentation as a row of UI.
use eframe::egui::{self, Align, Key, Layout, Modifiers, RichText};
use engine::{MeshSource, NodeId};
use spark_reflect::Value;

use super::{SceneDocument, checked_script, project_files, registry, t, tf, theme};
use crate::theme::icon;

pub(super) struct Description {
    rank: u8,
    group: &'static str,
    pub(super) title: &'static str,
    pub(super) summary: &'static str,
}

pub(super) fn describe(name: &'static str) -> Description {
    let (rank, group, title, summary) = match name {
        "transform" => (0, t("inspect_ui.object"), t("inspector.transform"), t("inspect_ui.about_transform")),
        "script" => (1, t("inspect_ui.object"), t("inspect_ui.name_script"), t("inspect_ui.about_script")),
        "camera" => (2, t("inspect_ui.object"), t("inspect_ui.name_camera"), t("inspect_ui.about_camera")),
        "camera_rig" => (3, t("inspect_ui.object"), t("inspect_ui.name_camera_rig"), t("inspect_ui.about_camera_rig")),
        "material" => (4, t("inspect_ui.graphics"), t("inspect_ui.name_material"), t("inspect_ui.about_material")),
        "mesh" => (5, t("inspect_ui.graphics"), t("inspect_ui.name_mesh"), t("inspect_ui.about_mesh")),
        "light" => (6, t("inspect_ui.graphics"), t("inspect_ui.name_light"), t("inspect_ui.about_light")),
        "decal" => (7, t("inspect_ui.graphics"), t("inspect_ui.name_decal"), t("inspect_ui.about_decal")),
        "reflection_probe" => (8, t("inspect_ui.graphics"), t("inspect_ui.name_reflection_probe"), t("inspect_ui.about_reflection_probe")),
        "terrain" => (9, t("inspect_ui.graphics"), t("inspect_ui.name_terrain"), t("inspect_ui.about_terrain")),
        "body" => (10, t("inspect_ui.physics"), t("inspect_ui.name_body"), t("inspect_ui.about_body")),
        "body2d" => (11, t("inspect_ui.physics"), t("inspect_ui.name_body2d"), t("inspect_ui.about_body2d")),
        "vehicle" => (12, t("inspect_ui.physics"), t("inspect_ui.name_vehicle"), t("inspect_ui.about_vehicle")),
        "cloth" => (13, t("inspect_ui.physics"), t("inspect_ui.name_cloth"), t("inspect_ui.about_cloth")),
        "destructible" => (14, t("inspect_ui.physics"), t("inspect_ui.name_destructible"), t("inspect_ui.about_destructible")),
        "animator" => (15, t("inspect_ui.motion"), t("inspect_ui.name_animator"), t("inspect_ui.about_animator")),
        "particles" => (16, t("inspect_ui.motion"), t("inspect_ui.name_particles"), t("inspect_ui.about_particles")),
        "trail" => (17, t("inspect_ui.motion"), t("inspect_ui.name_trail"), t("inspect_ui.about_trail")),
        "spline" => (18, t("inspect_ui.motion"), t("inspect_ui.name_spline"), t("inspect_ui.about_spline")),
        "nav_agent" => (19, t("inspect_ui.navigation"), t("inspect_ui.name_nav_agent"), t("inspect_ui.about_nav_agent")),
        "nav_obstacle" => (20, t("inspect_ui.navigation"), t("inspect_ui.name_nav_obstacle"), t("inspect_ui.about_nav_obstacle")),
        _ => (u8::MAX, t("inspect_ui.other"), name, t("inspect_ui.generic")),
    };
    Description { rank, group, title, summary }
}

struct Entry {
    name: &'static str,
    info: Description,
}

impl Entry {
    fn matches(&self, query: &str) -> bool {
        let searchable =
            format!("{} {} {} {}", self.name.replace('_', " "), self.info.group, self.info.title, self.info.summary).to_lowercase();
        query.split_whitespace().all(|word| searchable.contains(word) || self.name.contains(word))
    }

    /// The button owns the complete text layout, including line breaks and keyboard focus.
    /// No fixed row height or independent painting of the second line.
    fn show(&self, ui: &mut egui::Ui, selected: bool) -> egui::Response {
        let mut job = egui::text::LayoutJob::default();
        for part in [
            RichText::new(format!("{}  ", theme::component_icon(self.name))).size(16.0).color(theme::component_color(self.name)),
            RichText::new(self.info.title).strong().color(theme::TEXT),
            RichText::new(format!("\n{}", self.info.summary)).size(12.0).color(theme::TEXT_DIM),
        ] {
            part.append_to(&mut job, ui.style(), egui::FontSelection::Default, Align::Center);
        }
        let size = egui::vec2(ui.available_width(), 46.0);
        ui.add(egui::Button::selectable(selected, job).right_text("").wrap().min_size(size))
    }
}

/// All mutations go through the normal command path. A batch fills missing slots without
/// replacing an existing component on the primary node or any of its selected siblings.
pub(super) fn attach(doc: &mut SceneDocument, selection: &[NodeId], name: &str, script: &str) -> Result<(), String> {
    match name {
        "script" => {
            let path = checked_script(doc.root(), script)?;
            doc.add_component(selection, name, Some(Value::Map(vec![("path".to_owned(), Value::Str(path))])))
        }
        "mesh" => {
            let targets: Vec<_> = selection.iter().filter(|n| doc.mesh_source(n).is_none()).cloned().collect();
            if targets.is_empty() {
                return Ok(());
            }
            doc.set_mesh(&targets, &MeshSource::Cube { size: 1.0 })
        }
        _ => {
            let conflict = match name {
                "body" => Some("body2d"),
                "body2d" => Some("body"),
                _ => None,
            };
            if let Some(other) = conflict.and_then(|key| registry().component(key))
                && selection.iter().filter_map(|id| doc.object(id)).any(|o| (other.get)(&doc.world.scene[o]).is_some())
            {
                return Err(t("inspect_ui.incompatible").to_owned());
            }
            doc.add_component(selection, name, None)
        }
    }
}

pub(super) enum Outcome {
    Waiting,
    Cancelled,
    Attached(&'static str),
}

pub(super) struct Picker {
    options: Vec<Entry>,
    query: String,
    scripts: Option<Vec<String>>,
    path: String,
    selected: usize,
    focus: bool,
    error: Option<String>,
}

impl Picker {
    pub(super) fn filter(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        self.selected = 0;
    }

    pub(super) fn new(missing: Vec<&'static str>, query: &str) -> Self {
        let mut options: Vec<_> = missing.into_iter().map(|name| Entry { name, info: describe(name) }).collect();
        options.sort_by_key(|e| e.info.rank);
        let needle = query.to_lowercase();
        let query = if options.iter().any(|e| e.matches(&needle)) { query.to_owned() } else { String::new() };
        Self { options, query, scripts: None, path: String::new(), selected: 0, focus: true, error: None }
    }

    pub(super) fn show(&mut self, ui: &egui::Ui, doc: &mut SceneDocument, selection: &[NodeId]) -> Outcome {
        let id = ui.make_persistent_id("inspector-add-component");
        let ctx = ui.ctx();
        let size = ctx.content_rect().size();
        let mut close = false;
        let mut choice = None;
        let mut back = false;
        let target = match selection {
            [one] => doc.display_name(one),
            _ => tf("inspector.selected", &[("count", &selection.len())]),
        };
        let frame = egui::Frame::new()
            .fill(theme::PANEL)
            .stroke(egui::Stroke::new(1.0, theme::BORDER))
            .corner_radius(egui::CornerRadius::same(10))
            .inner_margin(12);
        // Consume Escape here, before a focused single-line edit surrenders it to the scene.
        let escape = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let modal = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
            ui.set_width((size.x - 56.0).clamp(110.0, 480.0));
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                let title = if self.scripts.is_some() {
                    back = theme::icon_button(ui, icon::ARROW_LEFT, false, t("inspect_ui.go_back")).clicked();
                    t("inspect_ui.name_script")
                } else {
                    ui.label(RichText::new(icon::PLUS).color(theme::ACCENT));
                    t("inspector.add_component")
                };
                let width = (ui.available_width() - 32.0).max(1.0);
                ui.add_sized([width, 24.0], egui::Label::new(RichText::new(title).size(16.0).strong()).truncate());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = theme::icon_button_sized(ui, icon::CLOSE, false, t("inspect_ui.close"), 22.0).clicked();
                });
            });
            ui.add(egui::Label::new(RichText::new(tf("inspect_ui.choose_for", &[("name", &target)])).color(theme::TEXT_DIM)).truncate())
                .on_hover_text(&target);
            if selection.len() > 1 {
                ui.label(RichText::new(t("inspect_ui.add_missing")).small().color(theme::TEXT_DIM));
            }
            if let Some(error) = &self.error {
                ui.add(egui::Label::new(RichText::new(error).color(theme::WARN)).truncate()).on_hover_text(error);
            }
            let height = (size.y - 190.0 - if selection.len() > 1 { 36.0 } else { 0.0 } - if self.error.is_some() { 22.0 } else { 0.0 })
                .clamp(42.0, 410.0);
            if self.scripts.is_some() {
                if self.scripts_ui(ui, height) {
                    choice = Some("script");
                }
            } else {
                choice = self.component_ui(ui, height);
            }
        });
        if close || escape || modal.should_close() {
            return Outcome::Cancelled;
        }
        if back {
            self.scripts = None;
            self.error = None;
            self.focus = true;
        } else if let Some(name) = choice {
            if name == "script" && self.scripts.is_none() {
                // Script browsing is opt-in. Enumerate once, not once per egui frame.
                self.scripts = Some(project_files(doc.root(), &["luau", "lua"]));
                self.error = None;
                self.focus = true;
            } else {
                match attach(doc, selection, name, &self.path) {
                    Ok(()) => return Outcome::Attached(name),
                    Err(error) => {
                        self.error = Some(error);
                        self.focus = true;
                    }
                }
            }
        }
        Outcome::Waiting
    }

    fn component_ui(&mut self, ui: &mut egui::Ui, height: f32) -> Option<&'static str> {
        let opening = self.focus;
        let before = self.query.clone();
        let search = theme::search_field(ui, &mut self.query, t("inspector.component_search"), ui.available_width());
        let mut reveal = self.focus || self.query != before;
        if self.focus {
            search.request_focus();
            self.focus = false;
        }
        if self.query != before {
            self.selected = 0;
            self.error = None;
        }
        let query = self.query.trim().to_lowercase();
        let results: Vec<_> = self.options.iter().filter(|e| e.matches(&query)).collect();
        if results.is_empty() {
            ui.label(
                RichText::new(if self.options.is_empty() { t("inspect_ui.all_added") } else { t("inspect_ui.empty_search") })
                    .color(theme::TEXT_DIM),
            );
            return None;
        }
        self.selected = self.selected.min(results.len() - 1);
        let mut choice = None;
        if !opening && (search.has_focus() || search.lost_focus()) {
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.selected = (self.selected + 1) % results.len();
                    reveal = true;
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.selected = (self.selected + results.len() - 1) % results.len();
                    reveal = true;
                }
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    choice = Some(results[self.selected].name);
                }
            });
        }
        egui::ScrollArea::vertical().id_salt("components").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let mut last_group = None;
            for (index, entry) in results.into_iter().enumerate() {
                if query.is_empty() && last_group != Some(entry.info.group) {
                    ui.label(RichText::new(entry.info.group).strong().small().color(theme::TEXT_DIM));
                    last_group = Some(entry.info.group);
                }
                let response = ui.push_id(entry.name, |ui| entry.show(ui, self.selected == index)).inner;
                if response.clicked() {
                    choice = Some(entry.name);
                }
                if reveal && self.selected == index {
                    response.scroll_to_me(Some(Align::Center));
                }
            }
        });
        if ui.available_width() >= 265.0 {
            ui.horizontal(|ui| {
                theme::key_chip(ui, t("inspect_ui.arrow_keys"));
                theme::key_chip(ui, "Enter");
                ui.label(t("inspector.add"));
                theme::key_chip(ui, "Esc");
                ui.label(t("inspect_ui.cancel"));
            });
        }
        choice
    }

    fn scripts_ui(&mut self, ui: &mut egui::Ui, height: f32) -> bool {
        ui.label(RichText::new(t("inspect_ui.pick_script")).small().color(theme::TEXT_DIM));
        let mut add = false;
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.path)
                    .desired_width((ui.available_width() - 100.0).max(32.0))
                    .hint_text(t("inspector.new_script_hint")),
            );
            if self.focus {
                edit.request_focus();
                self.focus = false;
            }
            if edit.changed() {
                self.error = None;
            }
            add = ui.add_enabled(!self.path.trim().is_empty(), theme::primary_button(t("inspector.add"))).clicked()
                || (edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
        });
        let needle = self.path.trim().to_lowercase().replace('\\', "/");
        egui::ScrollArea::vertical().id_salt("scripts").max_height((height - 34.0).max(36.0)).show(ui, |ui| {
            let mut files = self.scripts.iter().flatten().filter(|f| f.to_lowercase().contains(&needle));
            for file in files.by_ref().take(200) {
                let button = egui::Button::selectable(false, format!("{}  {file}", icon::SCRIPT))
                    .right_text("")
                    .truncate()
                    .min_size(egui::vec2(ui.available_width(), 26.0));
                if ui.add(button).on_hover_text(file).clicked() {
                    self.path.clone_from(file);
                    add = true;
                }
            }
            if files.next().is_some() {
                ui.weak(t("inspect_ui.too_many"));
            }
        });
        add
    }
}

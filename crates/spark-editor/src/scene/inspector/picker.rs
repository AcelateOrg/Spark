//! The registry decides what exists and the document decides what can be attached.
//! Only the presentation belongs here. Never use a Rust type's documentation as a row of UI.
use eframe::egui::{self, Align, Key, Modifiers, RichText};
use engine::{MeshSource, NodeId};
use spark_reflect::Value;

use super::{SceneDocument, checked_script, project_files, registry, t, tf, theme};
use crate::theme::dialog::{self, Actions, Choice, Sheet};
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
        query.split_whitespace().all(|word| searchable.contains(word) || self.name.contains(word) || super::physics::query(self.name, word))
    }

    /// Keep a predictable target at every scale. The full description is
    /// available on hover and in the fixed area for the current choice.
    fn show(&self, ui: &mut egui::Ui, selected: bool) -> egui::Response {
        let mut job = egui::text::LayoutJob::default();
        for part in [
            RichText::new(format!("{}  ", theme::component_icon(self.name))).size(16.0).color(theme::component_color(self.name)),
            RichText::new(self.info.title).strong().color(theme::TEXT),
        ] {
            part.append_to(&mut job, ui.style(), egui::FontSelection::Default, Align::Center);
        }
        let size = egui::vec2(ui.available_width(), 28.0);
        ui.add(egui::Button::selectable(selected, job).right_text("").truncate().min_size(size))
            .on_hover_text(format!("{}\n{}", self.info.title, self.info.summary))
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
        let mut close = false;
        let mut choice = None;
        let mut back = false;
        let target = match selection {
            [one] => doc.display_name(one),
            _ => tf("inspector.selected", &[("count", &selection.len())]),
        };
        let (glyph, title) =
            if self.scripts.is_some() { (icon::SCRIPT, t("inspect_ui.name_script")) } else { (icon::PLUS, t("inspector.add_component")) };
        let modal = Sheet::new(glyph, title, 496.0).context(tf("inspect_ui.choose_for", &[("name", &target)])).show(ctx, id, |ui| {
            if self.scripts.is_some() {
                back = ui.button(format!("{}  {}", icon::ARROW_LEFT, t("inspect_ui.go_back"))).clicked();
            }
            if selection.len() > 1 {
                ui.label(RichText::new(t("inspect_ui.add_missing")).small().color(theme::TEXT_DIM));
            }
            if let Some(error) = &self.error {
                ui.add(egui::Label::new(RichText::new(error).color(theme::WARN)).truncate()).on_hover_text(error);
            }
            if self.scripts.is_some() {
                let enter = self.scripts_ui(ui);
                let enabled = !self.path.trim().is_empty();
                match Actions::new(t("inspector.add")).enabled(enabled).show(ui) {
                    Choice::Primary => choice = Some("script"),
                    Choice::Cancel => close = true,
                    Choice::None if enabled && enter => choice = Some("script"),
                    _ => {}
                }
            } else {
                let (picked, current) = self.component_ui(ui);
                // Luau opens the script chooser first; all other rows attach now.
                let label = if current == Some("script") { format!("{}…", t("inspector.add")) } else { t("inspector.add").to_owned() };
                match Actions::new(&label).enabled(current.is_some()).navigation().show(ui) {
                    Choice::Primary => choice = current,
                    Choice::Cancel => close = true,
                    _ => choice = picked,
                }
            }
        });
        if close || modal.is_none() {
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

    fn component_ui(&mut self, ui: &mut egui::Ui) -> (Option<&'static str>, Option<&'static str>) {
        let opening = self.focus;
        let before = self.query.clone();
        let (search, counter) = ui
            .horizontal(|ui| {
                let width = ui.available_width();
                let show_count = width >= 240.;
                let search_width = if show_count { width - 64. - ui.spacing().item_spacing.x } else { width };
                let search = theme::search_field(ui, &mut self.query, t("inspector.component_search"), search_width);
                let counter = show_count.then(|| ui.allocate_exact_size(egui::vec2(64., 26.), egui::Sense::hover()).0);
                (search, counter)
            })
            .inner;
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
        // The list can be taller than a short screen even with no visible
        // scrollbar. Show the *filtered* position after keyboard navigation.
        let position = |ui: &mut egui::Ui, index: usize| {
            if let Some(rect) = counter {
                let text = if results.is_empty() { "0".to_owned() } else { format!("{} / {}", index + 1, results.len()) };
                ui.place(rect, egui::Label::new(RichText::new(text).color(theme::TEXT_DIM)).halign(Align::Max).selectable(false));
            }
        };
        let height = dialog::body_height(ui, 380.0);
        if results.is_empty() {
            position(ui, 0);
            ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                // A centred modal would otherwise shrink to the one-line
                // message and move the search field out from under the pointer.
                ui.set_min_height(height);
                ui.label(
                    RichText::new(if self.options.is_empty() { t("inspect_ui.all_added") } else { t("inspect_ui.empty_search") })
                        .color(theme::TEXT_DIM),
                );
            });
            return (None, None);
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
        let detail = if height >= 136.0 { 44.0 } else { 0. };
        let list = (height - detail - ui.spacing().item_spacing.y).max(0.);
        egui::ScrollArea::vertical().id_salt("components").max_height(list).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let mut last_group = None;
            for (index, entry) in results.iter().enumerate() {
                if query.is_empty() && last_group != Some(entry.info.group) {
                    ui.label(RichText::new(entry.info.group).strong().small().color(theme::TEXT_DIM));
                    last_group = Some(entry.info.group);
                }
                let response = ui.push_id(entry.name, |ui| entry.show(ui, self.selected == index)).inner;
                if response.has_focus() && !search.has_focus() {
                    self.selected = index;
                }
                if response.clicked() {
                    choice = Some(entry.name);
                }
                if reveal && self.selected == index {
                    response.scroll_to_me(Some(Align::Center));
                }
            }
        });
        if detail > 0. {
            let text = results[self.selected].info.summary;
            ui.add_sized([ui.available_width(), detail], egui::Label::new(RichText::new(text).size(12.).color(theme::TEXT_DIM)).wrap());
        }
        position(ui, self.selected);
        (choice, Some(results[self.selected].name))
    }

    fn scripts_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let label = ui.label(RichText::new(t("inspect_ui.pick_script")).small().color(theme::TEXT_DIM));
        let edit = ui
            .add(egui::TextEdit::singleline(&mut self.path).desired_width(f32::INFINITY).hint_text(t("inspector.new_script_hint")))
            .labelled_by(label.id);
        let opening = std::mem::take(&mut self.focus);
        if opening {
            edit.request_focus();
        }
        if edit.changed() {
            self.error = None;
        }
        let mut add = !opening && edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let needle = self.path.trim().to_lowercase().replace('\\', "/");
        egui::ScrollArea::vertical().id_salt("scripts").max_height(dialog::body_height(ui, 340.0)).auto_shrink([false, false]).show(
            ui,
            |ui| {
                let mut files = self.scripts.iter().flatten().filter(|f| f.to_lowercase().contains(&needle));
                let mut shown = false;
                for file in files.by_ref().take(200) {
                    shown = true;
                    let button = egui::Button::selectable(false, format!("{}  {file}", icon::SCRIPT))
                        .right_text("")
                        .truncate()
                        .min_size(egui::vec2(ui.available_width(), 26.0));
                    if ui.add(button).on_hover_text(file).clicked() {
                        self.path.clone_from(file);
                        add = true;
                    }
                }
                if !shown {
                    ui.weak(t("inspect_ui.empty_search"));
                }
                if files.next().is_some() {
                    ui.weak(t("inspect_ui.too_many"));
                }
            },
        );
        add
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_result_keeps_search_stationary_and_enter_attaches_the_highlighted_row() {
        use crate::scene::document::NewNode;
        use egui::Event;
        let root = std::env::temp_dir();
        let mut doc = SceneDocument::new_scene(&root, &root.join("picker.scene"));
        let target = [doc.create(&NewNode::Empty, None, engine::Vec3::ZERO).unwrap()];
        let missing = super::super::missing_components(&doc, &target);
        let mut picker = Picker::new(missing.into_iter().take(18).collect(), "");
        assert_eq!(picker.options.len(), 18);
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let mut draw = |events| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1366., 768.) / 1.5);
            let mut attached = None;
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                match picker.show(ui, &mut doc, &target) {
                    Outcome::Attached(name) => attached = Some(name),
                    Outcome::Cancelled => panic!("unexpected dismissal"),
                    Outcome::Waiting => {}
                }
            });
            out.textures_delta.clear();
            let labels = out
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(txt) => Some(txt.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let field = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|r| r.rect.left_center());
            (field, labels, attached)
        };
        let key = |key, modifiers| {
            [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec()
        };
        for _ in 0..3 {
            draw(vec![]);
        }
        let (start, labels, _) = draw(vec![]);
        assert!(labels.iter().any(|s| s == "1 / 18"));
        let start = start.unwrap();
        draw(vec![Event::Text("xyz-no-match".into())]);
        let (empty, labels, _) = draw(vec![]);
        assert!(labels.iter().any(|s| s == t("inspect_ui.empty_search")));
        assert!((empty.unwrap() - start).length() < 1., "{start:?} vs {empty:?}");
        draw(key(Key::A, Modifiers::COMMAND));
        draw(vec![Event::Text("collider".into())]);
        let (_, labels, _) = draw(key(Key::ArrowDown, Modifiers::NONE));
        assert!(labels.iter().any(|s| s == "2 / 2"));
        let (_, _, choice) = draw(key(Key::Enter, Modifiers::NONE));
        assert_eq!(choice, Some("body2d"));
    }

    #[test]
    fn both_locales_find_colliders_without_confusing_dimensions() {
        for query in ["коллайдер", "Колайдер", "collider", "rigidbody", "collision", "триггер"] {
            let picker = Picker::new(vec!["body2d", "body", "camera"], query);
            assert_eq!(picker.query, query);
            let needle = query.to_lowercase();
            let results = picker.options.iter().filter(|e| e.matches(&needle)).map(|e| e.name).collect::<Vec<_>>();
            assert_eq!(results, ["body", "body2d"], "{query}");
        }
        for (query, expected) in [("тело 3d", "body"), ("3д collider", "body"), ("2д коллайдер", "body2d"), ("trigger 2d", "body2d")]
        {
            for name in ["body", "body2d"] {
                // A translation may mention none of these aliases.
                let info = Description { rank: 0, group: "", title: "", summary: "" };
                assert_eq!(Entry { name, info }.matches(query), name == expected, "{query}");
            }
        }
    }
}

//! The registry decides what exists and the document decides what can be attached.
//! Only the presentation belongs here. Never use a Rust type's documentation as a row of UI.
use eframe::egui::{self, Align, Key, Modifiers, RichText};
use engine::{MeshSource, NodeId};
use spark_reflect::Value;

use super::{ProjectFiles, SceneDocument, checked_script, registry, t, tf, theme};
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
        "water" => (9, t("inspect_ui.graphics"), t("inspect_ui.name_water"), t("inspect_ui.about_water")),
        "foliage" => (10, t("inspect_ui.graphics"), t("inspect_ui.name_foliage"), t("inspect_ui.about_foliage")),
        "hair" => (10, t("inspect_ui.graphics"), t("inspect_ui.name_hair"), t("inspect_ui.about_hair")),
        "terrain" => (11, t("inspect_ui.graphics"), t("inspect_ui.name_terrain"), t("inspect_ui.about_terrain")),
        "body" => (12, t("inspect_ui.physics"), t("inspect_ui.name_body"), t("inspect_ui.about_body")),
        "body2d" => (13, t("inspect_ui.physics"), t("inspect_ui.name_body2d"), t("inspect_ui.about_body2d")),
        "vehicle" => (14, t("inspect_ui.physics"), t("inspect_ui.name_vehicle"), t("inspect_ui.about_vehicle")),
        "cloth" => (15, t("inspect_ui.physics"), t("inspect_ui.name_cloth"), t("inspect_ui.about_cloth")),
        "soft_body" => (15, t("inspect_ui.physics"), t("inspect_ui.name_soft_body"), t("inspect_ui.about_soft_body")),
        "destructible" => (16, t("inspect_ui.physics"), t("inspect_ui.name_destructible"), t("inspect_ui.about_destructible")),
        "animator" => (17, t("inspect_ui.motion"), t("inspect_ui.name_animator"), t("inspect_ui.about_animator")),
        "particles" => (18, t("inspect_ui.motion"), t("inspect_ui.name_particles"), t("inspect_ui.about_particles")),
        "trail" => (19, t("inspect_ui.motion"), t("inspect_ui.name_trail"), t("inspect_ui.about_trail")),
        "spline" => (20, t("inspect_ui.motion"), t("inspect_ui.name_spline"), t("inspect_ui.about_spline")),
        "sequence" => (21, t("inspect_ui.motion"), t("inspect_ui.name_sequence"), t("inspect_ui.about_sequence")),
        "blocks" => (12, t("inspect_ui.graphics"), t("inspect_ui.name_blocks"), t("inspect_ui.about_blocks")),
        "solid" => (12, t("inspect_ui.graphics"), t("inspect_ui.name_solid"), t("inspect_ui.about_solid")),
        "sound" => (24, t("inspect_ui.motion"), t("inspect_ui.name_sound"), t("inspect_ui.about_sound")),
        "nav_agent" => (22, t("inspect_ui.navigation"), t("inspect_ui.name_nav_agent"), t("inspect_ui.about_nav_agent")),
        "nav_obstacle" => (23, t("inspect_ui.navigation"), t("inspect_ui.name_nav_obstacle"), t("inspect_ui.about_nav_obstacle")),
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

    /// Keep the description next to its target while scrolling or using the keyboard.
    fn show(&self, ui: &mut egui::Ui, selected: bool) -> egui::Response {
        let width = ui.available_width();
        let detail = width >= 340.;
        let (rect, hit) = ui.allocate_exact_size(egui::vec2(width, if detail { 44. } else { 27. }), egui::Sense::click());
        hit.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, self.info.title));
        let p = ui.painter_at(rect);
        if selected || hit.hovered() {
            p.rect_filled(rect, 2., if selected { theme::SELECT } else { theme::RAISED });
        }
        if selected {
            p.vline(rect.left() + 1., rect.shrink(5.).y_range(), (2., theme::ACCENT));
        }
        theme::symbol(
            &p,
            rect.left_center() + egui::vec2(17., 0.),
            theme::component_icon(self.name),
            17.,
            theme::component_color(self.name),
        );
        let line = |text: &str, y: f32, size: f32, color| {
            let mut job = egui::text::LayoutJob::simple_singleline(text.into(), egui::FontId::proportional(size), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width((width - 42.).max(1.));
            let g = p.layout_job(job);
            p.galley(rect.left_center() + egui::vec2(34., y - g.size().y * 0.5), g, color);
        };
        line(self.info.title, if detail { -9. } else { 0. }, 13., theme::TEXT);
        if detail {
            line(self.info.summary, 9., 12., theme::TEXT_DIM);
        }
        if hit.has_focus() {
            theme::focus_ring(ui, rect);
        }
        hit.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{}\n{}", self.info.title, self.info.summary))
    }
}

fn conflict(doc: &SceneDocument, selection: &[NodeId], name: &str) -> Option<String> {
    let other = registry().component(match name {
        "body" => "body2d",
        "body2d" => "body",
        _ => return None,
    })?;
    let names = selection.iter().filter(|id| super::has_component(doc, id, other)).map(|id| doc.display_name(id)).collect::<Vec<_>>();
    (!names.is_empty()).then(|| format!("{} · {} · {}", t("studio.body_conflict"), describe(other.name).title, names.join(", ")))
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
            if let Some(message) = conflict(doc, selection, name) {
                return Err(message);
            }
            doc.add_component(selection, name, None)
        }
    }
}

pub(super) enum Outcome {
    Waiting,
    Cancelled,
    Attached(&'static str),
    Inspect(&'static str),
}

pub(super) struct Picker {
    options: Vec<Entry>,
    category: Option<&'static str>,
    query: String,
    scripts: Option<ProjectFiles>,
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
        Self { options, category: None, query, scripts: None, path: String::new(), selected: 0, focus: true, error: None }
    }

    pub(super) fn show(&mut self, ui: &egui::Ui, doc: &mut SceneDocument, selection: &[NodeId]) -> Outcome {
        let id = ui.make_persistent_id("inspector-add-component");
        let ctx = ui.ctx();
        let mut close = false;
        let mut choice = None;
        let mut inspect = None;
        let mut back = false;
        let target = match selection {
            [one] => doc.display_name(one),
            _ => tf("inspector.selected", &[("count", &selection.len())]),
        };
        let (glyph, title) =
            if self.scripts.is_some() { (icon::SCRIPT, t("inspect_ui.name_script")) } else { (icon::PLUS, t("inspector.add_component")) };
        let modal = Sheet::new(glyph, title, 570.0).context(tf("inspect_ui.choose_for", &[("name", &target)])).show(ctx, id, |ui| {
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
                let problem = current.and_then(|name| conflict(doc, selection, name));
                if let Some(message) = &problem {
                    ui.horizontal(|ui| {
                        if selection.len() == 1 {
                            let name = if current == Some("body") { "body2d" } else { "body" };
                            if ui.link(t("studio.show_body")).clicked() {
                                inspect = Some(name);
                            }
                        }
                        ui.add(egui::Label::new(RichText::new(message).color(theme::WARN)).truncate()).on_hover_text(message);
                    });
                }
                let label = if current == Some("script") { format!("{}…", t("inspector.add")) } else { t("inspector.add").to_owned() };
                match Actions::new(&label).enabled(current.is_some() && problem.is_none()).navigation().show(ui) {
                    Choice::Primary => choice = current,
                    Choice::Cancel => close = true,
                    _ if problem.is_none() => choice = picked,
                    _ => {}
                }
            }
        });
        if let Some(name) = inspect {
            return Outcome::Inspect(name);
        }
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
                self.scripts = Some(ProjectFiles::start(doc.root(), &["luau", "lua"]));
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
                let search_width = if show_count { width - 112. - ui.spacing().item_spacing.x } else { width };
                let search = theme::search_field(ui, &mut self.query, t("inspector.component_search"), search_width);
                let counter = show_count.then(|| ui.allocate_exact_size(egui::vec2(112., 26.), egui::Sense::hover()).0);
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
        let show_categories = ui.available_width() >= 410. && ui.ctx().content_rect().height() >= 485.;
        if show_categories {
            let old = self.category;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(3., 2.);
                ui.selectable_value(&mut self.category, None, t("sections.all_groups"));
                let mut groups = Vec::new();
                for entry in &self.options {
                    let group = entry.info.group;
                    if !groups.contains(&group) {
                        groups.push(group);
                        ui.selectable_value(&mut self.category, Some(group), group);
                    }
                }
            });
            if old != self.category {
                self.selected = 0;
                self.error = None;
                reveal = true;
            }
        } else {
            self.category = None;
        }
        let results: Vec<_> =
            self.options.iter().filter(|e| self.category.is_none_or(|group| group == e.info.group) && e.matches(&query)).collect();
        // The list can be taller than a short screen even with no visible
        // scrollbar. Show the *filtered* position after keyboard navigation.
        let position = |ui: &mut egui::Ui, index: usize| {
            if let Some(rect) = counter {
                let text = if results.len() <= 1 {
                    format!("{} {}", t("studio.found"), results.len())
                } else {
                    format!("{} / {}", index + 1, results.len())
                };
                ui.place(rect, egui::Label::new(RichText::new(text).color(theme::TEXT_DIM)).halign(Align::Max).selectable(false));
            }
        };
        let height = dialog::body_height(ui, if show_categories { 346. } else { 380. });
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
        let detail = if height >= 108.0 && ui.available_width() < 340. { 44.0 } else { 0. };
        let list = (height - detail - ui.spacing().item_spacing.y).max(0.);
        egui::ScrollArea::vertical().id_salt("components").max_height(list).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let mut last_group = None;
            for (index, entry) in results.iter().enumerate() {
                if self.category.is_none() && query.is_empty() && last_group != Some(entry.info.group) {
                    theme::section_bar(ui, icon::LIST, entry.info.group);
                    last_group = Some(entry.info.group);
                }
                let response = ui.push_id(entry.name, |ui| entry.show(ui, self.selected == index)).inner;
                if response.has_focus() && !search.has_focus() {
                    self.selected = index;
                }
                if response.clicked() {
                    self.selected = index;
                }
                if response.double_clicked() {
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
        let height = dialog::body_height(ui, 340.);
        if let Some(index) = &mut self.scripts
            && let Some(file) = index.choose(ui, &self.path, height, icon::SCRIPT, false)
        {
            self.path = file;
            self.error = None;
            add = false;
        }
        add
    }
}

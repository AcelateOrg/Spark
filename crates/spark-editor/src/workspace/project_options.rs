//! Project Settings edits a validated snapshot, never a parallel copy of an
//! open text buffer. Commit happens in command dispatch, not while painting UI.

use std::path::Path;

use eframe::egui::{self, RichText};
use engine::file_tx::Revision;
use spark_project::{Manifest, Project, import_profile, manifest};

use super::Action;
use super::documents::{Document, Documents};
use crate::drafts::Drafts;
use crate::i18n::{t, tf};
use crate::theme::{self, icon};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Window,
    Package,
    Extensions,
}

struct StarterChoice {
    path: &'static str,
    revision: Revision,
    omit: bool,
}

fn starter_choices(root: &Path, original: &Manifest, docs: &Documents, drafts: &Drafts) -> Vec<StarterChoice> {
    spark_project::template::starter_export_hints(root, original)
        .into_iter()
        .filter_map(|(path, revision)| {
            let full = root.join(path);
            if docs.get(&full).is_some_and(|open| open.import_source_pending() || open.disk_version() != Some(revision)) {
                return None;
            }
            let mut disk = Document::load(&full).ok()?;
            disk.offer_draft(drafts);
            (disk.disk_version() == Some(revision) && !disk.import_source_pending()).then_some(StarterChoice {
                path,
                revision,
                omit: false,
            })
        })
        .collect()
}

struct WindowForm {
    choices: Vec<StarterChoice>,
    revision: Option<Revision>,
    original: Manifest,
    draft: Manifest,
    title: String,
}

struct Profile {
    exists: bool,
    textures: usize,
    models: usize,
    required: bool,
}

pub(super) struct ProjectOptions {
    form: Result<WindowForm, String>,
    profile: Result<Profile, String>,
    section: Section,
    search: String,
    error: Option<String>,
}

/// Reading a separate clean Document serves two purposes: for a closed tab we
/// still see recovery drafts, and an external write is visible before a watcher
/// event is processed. The final save also checks the exact byte revision.
fn clean_manifest(root: &Path, docs: &Documents, drafts: &Drafts) -> Result<Document, String> {
    let path = root.join(manifest::FILE);
    let open = docs.get(&path);
    if open.is_some_and(Document::import_source_pending) {
        return Err(t("project_options.pending").into());
    }
    let mut doc = Document::open_requested(&path)?;
    if open.is_some_and(|tab| tab.disk_version() != doc.disk_version()) {
        return Err(t("project_options.stale").into());
    }
    doc.offer_draft(drafts);
    if doc.import_source_pending() {
        return Err(t("project_options.pending").into());
    }
    Ok(doc)
}

impl WindowForm {
    fn load(root: &Path, docs: &Documents, drafts: &Drafts) -> Result<Self, String> {
        let doc = clean_manifest(root, docs, drafts)?;
        let original = Manifest::parse(&doc.text)?;
        let choices = starter_choices(root, &original, docs, drafts);
        Ok(Self {
            choices,
            revision: doc.disk_version(),
            title: original.title.clone().unwrap_or_default(),
            draft: original.clone(),
            original,
        })
    }

    fn changed(&self) -> bool {
        self.original != self.draft
            || self.original.title.as_deref().unwrap_or_default() != self.title
            || self.choices.iter().any(|choice| choice.omit)
    }

    fn write(&self, project: &mut Project, docs: &mut Documents, drafts: &Drafts) -> Result<(), String> {
        if !self.changed() {
            return Ok(());
        }
        let mut current = clean_manifest(&project.root, docs, drafts)?;
        if self.revision != current.disk_version() {
            return Err(t("project_options.stale").into());
        }
        let mut next = self.draft.clone();
        if self.original.title.as_deref().unwrap_or_default() != self.title {
            let title = self.title.trim();
            if title.is_empty() {
                return Err(t("project_options.empty_title").into());
            }
            next.title = Some(title.to_owned());
        }
        current.text = manifest::with_window_settings(&current.text, &next)?;
        if self.choices.iter().any(|file| file.omit) {
            let fresh = starter_choices(&project.root, &self.original, docs, drafts);
            let mut selected = Vec::new();
            for choice in self.choices.iter().filter(|file| file.omit) {
                if !fresh.iter().any(|f| f.path == choice.path && f.revision == choice.revision) {
                    return Err(tf("project_options.changed_source", &[("path", &choice.path)]));
                }
                selected.push(choice.path);
            }
            current.text = manifest::with_added_exclusions(&current.text, &selected)?;
        }
        let parsed = Manifest::parse(&current.text)?;
        // A failed save keeps the form and the original tab intact. No draft
        // belongs to this transient document, and no other tab may be saved.
        current.save()?;
        if let Some(tab) = docs.get_mut(&current.path) {
            tab.replace_from_disk(current);
        }
        project.title = parsed.display_title(&project.root);
        project.manifest = parsed;
        Ok(())
    }

    fn window(&mut self, ui: &mut egui::Ui, project: &Project) {
        let draft = &mut self.draft;
        theme::section_bar(ui, crate::theme::icon::VIEWPORT, t("project_options.window"));
        theme::form_row(ui, t("project_options.game_title"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.title).hint_text(&project.title).desired_width(f32::INFINITY));
        });
        if self.original.title.as_deref().unwrap_or_default() != self.title && draft.save_name.is_none() {
            ui.label(RichText::new(t("project_options.save_warning")).small().color(theme::WARN));
        }
        ui.add_space(6.0);
        theme::form_row(ui, t("project_options.resolution"), |ui| {
            ui.add(egui::DragValue::new(&mut draft.width).range(1..=manifest::MAX_SIZE).suffix(" px"));
            ui.label("×");
            ui.add(egui::DragValue::new(&mut draft.height).range(1..=manifest::MAX_SIZE).suffix(" px"));
            ui.menu_button(t("project_options.presets"), |ui| {
                for (width, height) in [(960, 540), (1280, 720), (1366, 768), (1920, 1080), (2560, 1440), (3840, 2160)] {
                    if ui.button(format!("{width} × {height}")).clicked() {
                        draft.width = width;
                        draft.height = height;
                        ui.close();
                    }
                }
            });
        });
        theme::subsection(ui, t("sections.frame_settings"));
        let mut options = |ui: &mut egui::Ui| {
            theme::setting_switch(ui, &mut draft.fullscreen, t("project_options.fullscreen"));
            theme::setting_switch(ui, &mut draft.vsync, t("project_options.vsync"));
            theme::setting_switch(ui, &mut draft.splash, t("project_options.splash"));
            theme::setting_switch(ui, &mut draft.mods, t("project_options.mods"));
            let mut fps = draft.show_fps.unwrap_or(self.title.trim().is_empty());
            if theme::setting_switch(ui, &mut fps, t("project_options.fps")).changed() {
                draft.show_fps = Some(fps);
            }
        };
        if ui.available_width() >= 490. {
            ui.horizontal_top(|ui| {
                let available = ui.available_width();
                ui.allocate_ui_with_layout(egui::vec2(available - 200., 104.), egui::Layout::top_down(egui::Align::Min), &mut options);
                let (area, _) = ui.allocate_exact_size(egui::vec2(184., 116.), egui::Sense::hover());
                let size = egui::vec2(draft.width.max(1) as f32, draft.height.max(1) as f32);
                let scale = (158. / size.x).min(80. / size.y);
                let screen = egui::Rect::from_center_size(area.center() - egui::vec2(0., 11.), (size * scale).max(egui::Vec2::splat(1.)));
                let p = ui.painter_at(area);
                p.rect_filled(area, 2., theme::INPUT_BG);
                p.rect_filled(screen, 1., theme::SURFACE);
                p.rect_stroke(screen, 1., (1., theme::TEXT_FAINT), egui::StrokeKind::Inside);
                let (mut x, mut y) = (draft.width.max(1), draft.height.max(1));
                while y != 0 {
                    (x, y) = (y, x % y);
                }
                let info = format!("{} × {}   ·   {}:{}", draft.width, draft.height, draft.width / x, draft.height / x);
                p.text(
                    area.center_bottom() - egui::vec2(0., 12.),
                    egui::Align2::CENTER_CENTER,
                    info,
                    egui::FontId::proportional(12.),
                    theme::TEXT_DIM,
                );
            });
        } else {
            options(ui);
        }
        if self.revision.is_none() {
            ui.label(RichText::new(t("project_options.creates")).small().color(theme::INFO));
        }
    }

    fn package(&mut self, ui: &mut egui::Ui, project: &Project) {
        let m = &self.original;
        let title = m.display_title(&project.root);
        theme::section_bar(ui, crate::theme::icon::BUILD, t("project_options.package"));
        ui.label(RichText::new(t("project_options.on_disk")).color(theme::TEXT_DIM).small());
        for (label, value) in [
            (t("project_options.executable"), m.build_name.as_deref().unwrap_or(&title)),
            (t("project_options.saves"), m.save_name.as_deref().unwrap_or(&title)),
            (t("project_options.icon"), m.icon.as_deref().unwrap_or(t("project_options.default"))),
            (t("project_options.version"), m.spark.as_deref().unwrap_or(t("project_options.default"))),
        ] {
            theme::form_row(ui, label, |ui| {
                ui.add(egui::Label::new(RichText::new(value).monospace()).truncate()).on_hover_text(value);
            });
        }
        if let Some(limit) = m.asset_memory_limit_kib {
            ui.label(tf("project_options.budget", &[("n", &limit)]));
        }
        if let Some(warning) = m.version_warning(crate::VERSION) {
            ui.colored_label(theme::WARN, warning);
        }
        if !m.exclude.is_empty() {
            theme::panel_header(ui, icon::FOLDER, t("project_options.exclude"), &m.exclude.len().to_string(), theme::TEXT_DIM);
            for path in &m.exclude {
                ui.horizontal(|ui| {
                    let (glyph, tint) = super::explorer::path_icon(Path::new(path));
                    theme::symbol_label(ui, glyph, 15., tint);
                    ui.add(egui::Label::new(RichText::new(path).monospace()).truncate()).on_hover_text(path);
                });
            }
        }
        if !self.choices.is_empty() {
            ui.separator();
            theme::subsection(ui, t("project_options.optional_files"));
            ui.label(RichText::new(t("project_options.keep_files")).small().color(theme::TEXT_DIM));
            for choice in &mut self.choices {
                ui.checkbox(&mut choice.omit, RichText::new(choice.path).monospace());
            }
        }
        ui.label(RichText::new(t("project_options.advanced")).small().color(theme::TEXT_DIM));
    }
}

impl Profile {
    fn load(root: &Path, docs: &Documents, drafts: &Drafts) -> Result<Self, String> {
        let path = root.join(import_profile::FILE);
        if docs.get(&path).is_some_and(Document::import_source_pending) {
            return Err(t("project_options.pending_profile").into());
        }
        let mut doc = Document::load(&path)?;
        doc.offer_draft(drafts);
        if doc.import_source_pending() {
            return Err(t("project_options.pending_profile").into());
        }
        let profile = import_profile::ImportProfile::parse(&doc.text)?;
        Ok(Self {
            exists: doc.disk_version().is_some(),
            textures: profile.textures().count(),
            models: profile.models().count(),
            required: profile.require_on_export(),
        })
    }

    fn details(&self, ui: &mut egui::Ui) {
        if !self.exists {
            ui.label(RichText::new(t("project_options.inherited")).color(theme::TEXT_DIM));
        }
        ui.label(tf("project_options.profile_stats", &[("textures", &self.textures), ("models", &self.models)]));
        ui.label(if self.required { t("project_options.required") } else { t("project_options.optional") });
    }
}

impl ProjectOptions {
    pub(super) fn show_package(&mut self) {
        self.section = Section::Package;
    }

    pub(super) fn new(root: &Path, docs: &Documents, drafts: &Drafts) -> Self {
        Self {
            form: WindowForm::load(root, docs, drafts),
            profile: Profile::load(root, docs, drafts),
            section: Section::Window,
            search: String::new(),
            error: None,
        }
    }

    pub(super) fn apply(&mut self, project: &mut Project, docs: &mut Documents, drafts: &Drafts, blocker: Option<&str>) -> bool {
        if let Some(reason) = blocker {
            self.error = Some(reason.into());
            return false;
        }
        let Ok(form) = &self.form else {
            return false;
        };
        match form.write(project, docs, drafts) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    /// Returns true only for Cancel or a deliberate hand-off. Apply keeps the
    /// form alive until the workspace has checked locks and saved successfully.
    pub(super) fn ui(&mut self, ui: &mut egui::Ui, project: &Project, blocker: Option<&str>, actions: &mut Vec<Action>) -> bool {
        use crate::theme::dialog::{self, Actions, Choice};
        let width = ui.available_width();
        theme::search_field(ui, &mut self.search, t("preferences.search"), width);
        ui.horizontal_wrapped(|ui| {
            for (section, label) in [
                (Section::Window, t("project_options.window")),
                (Section::Package, t("project_options.package")),
                (Section::Extensions, t("project_options.extensions")),
            ] {
                if ui.selectable_label(self.section == section && self.search.is_empty(), label).clicked() {
                    self.section = section;
                    self.search.clear();
                }
            }
        });
        let query = self.search.trim().to_lowercase();
        let show = |section, keywords: &[&str]| {
            if query.is_empty() { self.section == section } else { keywords.iter().any(|label| label.to_lowercase().contains(&query)) }
        };
        let window = show(
            Section::Window,
            &[
                t("project_options.window"),
                t("project_options.game_title"),
                t("project_options.fullscreen"),
                t("project_options.resolution"),
                t("project_options.vsync"),
                t("project_options.splash"),
                t("project_options.fps"),
                t("project_options.mods"),
                "title width height fullscreen vsync splash show_fps mods game.toml",
            ],
        );
        let package = show(
            Section::Package,
            &[
                t("project_options.package"),
                t("project_options.executable"),
                t("project_options.saves"),
                t("project_options.icon"),
                t("project_options.version"),
                t("project_options.exclude"),
                t("project_options.optional_files"),
                "build_name save_name exclude spark icon asset_memory_limit_kib export game.toml tests agents.md claude.md llms.txt readme.md",
            ],
        );
        let imports = show(
            Section::Extensions,
            &[
                t("project_options.extensions"),
                t("project_options.safe"),
                "spark.import.toml model texture lod plugin плагины текстуры модели",
            ],
        );
        let mut close = false;
        let mut changed = self.form.as_ref().is_ok_and(WindowForm::changed);
        let height = (dialog::body_height(ui, if window && query.is_empty() { 340. } else { 436. }) - 28.0).max(38.0);
        egui::ScrollArea::vertical()
            .id_salt(("project-form", self.section as usize, &query))
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if !window && !package && !imports {
                    ui.label(t("preferences.no_match"));
                }
                if window || package {
                    match &mut self.form {
                        Ok(form) => {
                            if window {
                                ui.add_space(4.0);
                                form.window(ui, project);
                                changed = form.changed();
                            }
                            if package {
                                ui.separator();
                                form.package(ui, project);
                                changed = form.changed();
                            }
                        }
                        Err(error) => {
                            ui.colored_label(theme::WARN, error.as_str());
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(!changed, egui::Button::new(format!("{}  game.toml", icon::CODE)))
                            .on_hover_text(t("project_options.edit"))
                            .clicked()
                        {
                            actions.push(Action::OpenText(project.root.join(manifest::FILE)));
                            close = true;
                        }
                        if package
                            && ui.add_enabled(!changed && blocker.is_none(), egui::Button::new(t("project_options.preview"))).clicked()
                        {
                            actions.push(Action::PreviewExport);
                            close = true;
                        }
                    });
                }
                if imports {
                    ui.separator();
                    theme::section_bar(ui, icon::IMPORT, &tf("project_options.profile", &[("version", &import_profile::FORMAT_VERSION)]));
                    ui.label(t("project_options.safe"));
                    ui.weak(t("studio.profile"));
                    match &self.profile {
                        Ok(profile) => profile.details(ui),
                        Err(error) => {
                            ui.colored_label(theme::WARN, error);
                        }
                    }
                    if ui
                        .add_enabled(!changed, egui::Button::new(format!("{}  {}", icon::CODE, import_profile::FILE)))
                        .on_hover_text(t("project_options.edit"))
                        .clicked()
                    {
                        actions.push(Action::OpenText(project.root.join(import_profile::FILE)));
                        close = true;
                    }
                }
            });
        let status = blocker.or(self.error.as_deref());
        let message = status.unwrap_or_else(|| if changed { t("project_options.changed") } else { "" });
        let path = project.root.display().to_string();
        let text = if message.is_empty() { path.as_str() } else { message };
        let color = if status.is_some() {
            theme::WARN
        } else if changed {
            theme::INFO
        } else {
            theme::TEXT_DIM
        };
        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).truncate()).on_hover_text(text);
        match Actions::new(t("project_options.apply")).enabled(!close && changed && blocker.is_none()).show(ui) {
            Choice::Primary => actions.push(Action::ApplyProjectSettings),
            Choice::Cancel => close = true,
            _ => {}
        }
        close
    }
}

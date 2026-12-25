//! Local-only editor preferences. The two entry points use one modal and one
//! working copy: moving a scale slider cannot move the dialog under the pointer.

use eframe::egui::{self, RichText};

use crate::i18n::{t, tf};
use crate::process;
use crate::settings::Settings;
use crate::theme::{self, icon};

pub(crate) struct Preferences {
    draft: Settings,
    search: String,
    preview: bool,
    section: usize,
    keys: super::keyboard::KeyPage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Editing,
    Applied,
    Cancelled,
}

impl Preferences {
    pub(crate) fn new(settings: &Settings) -> Self {
        Self { draft: settings.clone(), search: String::new(), preview: false, section: 0, keys: Default::default() }
    }

    /// Opens on the list of commands and their keys.
    pub(crate) fn keyboard(settings: &Settings) -> Self {
        Self { section: 3, ..Self::new(settings) }
    }

    /// The rest of Settings also holds live session state. Applying a preference
    /// must never replace a newly opened tab, changed layout or AI endpoint.
    fn apply(&self, settings: &mut Settings) {
        let form = &self.draft;
        settings.language = form.language;
        settings.ui_scale = form.ui_scale;
        settings.play_key = form.play_key;
        settings.keymap.clone_from(&form.keymap);
        settings.editor_font_size = form.editor_font_size;
        settings.save_before_run = form.save_before_run;
        settings.check_on_save = form.check_on_save;
        settings.show_hidden_files = form.show_hidden_files;
        settings.spark_path.clone_from(&form.spark_path);
        settings.blender_path.clone_from(&form.blender_path);
        engine::blend::choose(form.blender_path.clone());
        settings.projects_dir.clone_from(&form.projects_dir);
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings) -> Decision {
        use crate::theme::dialog::{self, Actions, Choice};
        ui.label(RichText::new(t("preferences.scope")).small().color(theme::TEXT_DIM));
        let width = ui.available_width();
        theme::search_field(ui, &mut self.search, t("preferences.search"), width);
        let height = dialog::body_height(ui, 332.0);
        let query = self.search.trim().to_lowercase();
        let pages = [
            (icon::TEXT_T, t("preferences.appearance")),
            (icon::FOLDER, t("settings.explorer")),
            (icon::RUN, t("settings.run")),
            (icon::KEYBOARD, t("keys.nav")),
            (icon::INFO, t("preferences.unknown")),
        ];
        let count = if self.draft.unrecognized.is_empty() { 4 } else { 5 };
        let mut body = |ui: &mut egui::Ui| {
            if query.is_empty() && width < 560. {
                ui.horizontal_wrapped(|ui| {
                    for (idx, (_, title)) in pages[..count].iter().enumerate() {
                        ui.selectable_value(&mut self.section, idx, *title);
                    }
                });
            }
            if width >= 560. && query.is_empty() {
                ui.allocate_ui_with_layout(egui::vec2(156., height), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(156.);
                    for (idx, (glyph, title)) in pages[..count].iter().enumerate() {
                        let item = egui::Button::selectable(self.section == idx, format!("{glyph}   {title}")).right_text("").truncate();
                        if ui.add_sized([156., 30.], item).on_hover_text(*title).clicked() {
                            self.section = idx;
                        }
                    }
                });
            }
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt(("preferences", self.section, &query))
                    .min_scrolled_height(20.)
                    .max_height(height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.fields(ui, &query);
                    });
            });
        };
        if width >= 560. && query.is_empty() {
            ui.horizontal_top(body);
        } else {
            body(ui);
        }
        if let Some(path) = Settings::file() {
            let storage = tf("settings.stored_in", &[("path", &path.display())]);
            ui.add(egui::Label::new(RichText::new(&storage).small().color(theme::TEXT_DIM)).truncate()).on_hover_text(storage);
        }
        if ui.input(|i| {
            i.raw.events.iter().any(|e| matches!(e,egui::Event::Key { key:egui::Key::Num0,modifiers,pressed:true,.. } if modifiers.command))
        }) {
            self.draft.ui_scale = 1.;
            self.preview = false;
        }
        if self.preview && !ui.input(|i| i.pointer.any_down()) {
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("scale-preview"), self.draft.ui_scale));
        }
        match Actions::new(t("preferences.apply")).show(ui) {
            Choice::Primary => {
                self.apply(settings);
                Decision::Applied
            }
            Choice::Cancel => Decision::Cancelled,
            _ => Decision::Editing,
        }
    }

    fn fields(&mut self, ui: &mut egui::Ui, query: &str) {
        let mut any = false;
        let mut section = |index: usize, labels: &[&str]| {
            let show =
                if query.is_empty() { index == self.section } else { labels.iter().any(|label| label.to_lowercase().contains(query)) };
            any |= show;
            show
        };
        let draft = &mut self.draft;
        if section(
            0,
            &[
                t("preferences.appearance"),
                t("settings.language"),
                t("settings.system"),
                t("settings.ui_scale"),
                t("settings.font_size"),
                "language english русский ui_scale scale zoom editor_font_size font",
            ],
        ) {
            section_heading(ui, icon::TEXT_T, t("preferences.appearance"));
            theme::form_row(ui, t("settings.language"), |ui| {
                super::language_picker(ui, draft);
            });
            theme::form_row(ui, t("settings.ui_scale"), |ui| {
                ui.add(egui::Slider::new(&mut draft.ui_scale, 0.75..=2.5).step_by(0.05).fixed_decimals(2).suffix("×"));
                if theme::icon_button(ui, icon::UNDO, false, t("preferences.reset_scale")).clicked() {
                    draft.ui_scale = 1.0;
                }
            });
            theme::setting_switch(ui, &mut self.preview, t("studio.preview_scale")).on_hover_text(t("studio.reset_zoom"));
            ui.add(egui::Label::new(RichText::new(t("studio.reset_zoom")).small().color(theme::TEXT_DIM)).wrap());
            let width = ui.ctx().content_rect().width() * ui.ctx().zoom_factor();
            if (width / draft.ui_scale < 700.) != (ui.ctx().content_rect().width() < 700.) {
                ui.colored_label(theme::WARN, t("studio.scale_warning"));
            }
            ui.add_space(4.);
            theme::panel_header(ui, icon::CODE, t("sections.code_font"), "Luau", theme::INFO);
            theme::form_row(ui, t("settings.font_size"), |ui| {
                ui.add(egui::Slider::new(&mut draft.editor_font_size, 8.0..=32.0).step_by(1.0).suffix(" px"));
                if theme::icon_button(ui, icon::UNDO, false, t("preferences.reset_font")).clicked() {
                    draft.editor_font_size = Settings::default().editor_font_size;
                }
            });
            egui::Frame::new().fill(theme::INPUT_BG).corner_radius(theme::RADIUS).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                use crate::syntax::Token;
                let mut sample = egui::text::LayoutJob::default();
                for (text, kind) in [
                    ("local ", Token::Keyword),
                    ("speed = ", Token::Text),
                    ("8", Token::Number),
                    ("\nprint", Token::Builtin),
                    ("(", Token::Punct),
                    ("\"Spark\"", Token::String),
                    (", speed)", Token::Text),
                ] {
                    sample.append(
                        text,
                        0.,
                        egui::TextFormat::simple(egui::FontId::monospace(draft.editor_font_size), theme::token_color(kind)),
                    );
                }
                ui.add(egui::Label::new(sample).wrap());
            });
        }
        if section(
            1,
            &[t("settings.explorer"), t("preferences.folder"), t("settings.show_hidden"), "projects_dir show_hidden_files folder"],
        ) {
            section_heading(ui, icon::FOLDER, t("settings.explorer"));
            ui.label(t("preferences.folder"));
            let dir = draft.projects_dir();
            path_line(ui, &dir);
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("common.browse")).clicked()
                    && let Some(path) = rfd::FileDialog::new().set_directory(&dir).pick_folder()
                {
                    draft.projects_dir = Some(path);
                }
                if ui.add_enabled(draft.projects_dir.is_some(), egui::Button::new(t("preferences.default_folder"))).clicked() {
                    draft.projects_dir = None;
                }
            });
            theme::setting_switch(ui, &mut draft.show_hidden_files, t("settings.show_hidden"));
        }
        if section(
            2,
            &[
                t("settings.run"),
                t("studio.play_key"),
                "F5 F9 F10 play",
                t("settings.save_before_run"),
                t("settings.check_on_save"),
                t("settings.spark_path"),
                "save_before_run check_on_save spark_path spark.exe cli",
                t("blender.path"),
                "blender_path .blend",
            ],
        ) {
            section_heading(ui, icon::RUN, t("settings.run"));
            ui.horizontal_wrapped(|ui| {
                use crate::settings::PlayKey;
                ui.label(t("studio.play_key"));
                for key in [PlayKey::F5, PlayKey::F9, PlayKey::F10] {
                    ui.selectable_value(&mut draft.play_key, key, key.label());
                }
            });
            theme::setting_switch(ui, &mut draft.save_before_run, t("settings.save_before_run"));
            theme::setting_switch(ui, &mut draft.check_on_save, t("settings.check_on_save"));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                theme::section_bar(ui, icon::CONSOLE, t("settings.spark_path"));
                if ui.button(t("common.browse")).clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    draft.spark_path = Some(path);
                }
                if ui.add_enabled(draft.spark_path.is_some(), egui::Button::new(t("preferences.detect"))).clicked() {
                    draft.spark_path = None;
                }
            });
            if let Some(path) = draft.spark_path.as_ref().filter(|path| !path.is_file()) {
                ui.colored_label(theme::WARN, t("preferences.invalid_path"));
                path_line(ui, path);
            }
            if let Some(found) = process::find_spark(draft.spark_path.as_deref()) {
                let label = tf("settings.spark_found", &[("path", &found.display())]);
                ui.add(egui::Label::new(RichText::new(&label).small().color(theme::OK)).truncate()).on_hover_text(label);
            } else {
                ui.colored_label(theme::WARN, t("settings.spark_missing"));
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                theme::section_bar(ui, icon::MODEL, t("blender.path"));
                if ui.button(t("common.browse")).clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    draft.blender_path = Some(path);
                }
                if ui.add_enabled(draft.blender_path.is_some(), egui::Button::new(t("preferences.detect"))).clicked() {
                    draft.blender_path = None;
                }
            });
            if let Some(path) = &draft.blender_path {
                if !path.exists() {
                    ui.colored_label(theme::WARN, t("preferences.invalid_path"));
                }
                path_line(ui, path);
            }
            ui.label(RichText::new(t("blender.hint")).small().color(theme::TEXT_DIM));
        }
        let keys = if query.is_empty() { self.section == 3 } else { super::keyboard::KeyPage::matches(query) };
        if keys {
            any = true;
            self.keys.ui(ui, draft, query);
        }
        if !draft.unrecognized.is_empty()
            && ((query.is_empty() && self.section == 4)
                || (!query.is_empty() && draft.unrecognized.keys().any(|name| name.to_lowercase().contains(query))))
        {
            any = true;
            section_heading(ui, icon::INFO, t("preferences.unknown"));
            ui.label(t("preferences.untouched"));
            for key in draft.unrecognized.keys() {
                ui.add(egui::Label::new(RichText::new(key).monospace()).truncate());
            }
        }
        if !any {
            ui.label(t("preferences.no_match"));
        }
    }
}

fn section_heading(ui: &mut egui::Ui, glyph: &str, text: &str) {
    ui.add_space(8.0);
    theme::section_bar(ui, glyph, text);
    ui.add_space(2.0);
}

fn path_line(ui: &mut egui::Ui, path: &std::path::Path) {
    let label = path.display().to_string();
    ui.add(egui::Label::new(RichText::new(&label).monospace().small().color(theme::TEXT_DIM)).truncate()).on_hover_text(label);
}

//! The page of a new project: what kind on the left, its name and folder on the right.
//! Projects are made by the same generators as `spark new`.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Layout, Margin, RichText, vec2};
use spark_project::template::Template;

use super::{rail_entry, split};
use crate::app::AppAction;
use crate::i18n::{t, tf};
use crate::settings::Settings;
use crate::theme::{self, icon};

const TEMPLATES: [Template; 4] = [Template::D3, Template::D2, Template::App, Template::Empty];
/// Width of the names beside the fields.
const LABELS: f32 = 116.;

fn info(template: Template) -> (&'static str, &'static str, &'static str) {
    match template {
        Template::D3 => (icon::SCENE, t("hub.scene"), t("hub.scene_detail")),
        Template::D2 => (icon::SQUARES, t("hub.d2"), t("hub.d2_detail")),
        Template::App => (icon::LAYOUT, t("hub.app"), t("hub.app_detail")),
        Template::Empty => (icon::SCRIPT, t("hub.empty"), t("hub.empty_detail")),
    }
}

pub(super) enum Step {
    Editing,
    Cancel,
    Create(AppAction),
}

pub(super) struct NewProject {
    name: String,
    location: String,
    template: Template,
    /// Make a Git repository of it; `None` = there is no Git on this computer.
    git: Option<bool>,
    error: Option<String>,
    focus: bool,
}

impl NewProject {
    pub(super) fn new(settings: &Settings) -> Self {
        Self {
            name: unique_name(settings),
            location: settings.projects_dir().display().to_string(),
            template: Template::D3,
            git: crate::os::has_git().then_some(true),
            error: None,
            focus: true,
        }
    }

    fn target(&self) -> Result<PathBuf, String> {
        if !spark_project::valid_name(&self.name) {
            return Err(t("welcome.bad_name").into());
        }
        let parent = Path::new(self.location.trim());
        if self.location.trim().is_empty() || parent.is_file() {
            return Err(t("hub.bad_location").into());
        }
        let target = parent.join(self.name.trim());
        match target.try_exists() {
            Ok(false) => {}
            Ok(true) if std::fs::read_dir(&target).is_ok_and(|mut dir| dir.next().is_none()) => {}
            Ok(true) => return Err(tf("welcome.exists", &[("path", &target.display())])),
            Err(error) => return Err(error.to_string()),
        }
        Ok(target)
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui) -> Step {
        let popup = egui::Popup::is_any_open(ui.ctx());
        let mut cancel = !popup && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let mut create = !popup && ui.input(|i| i.key_pressed(egui::Key::Enter));
        egui::Panel::bottom("new-project-actions")
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(16, 11)))
            .show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().button_padding = vec2(16., 5.);
                    let no = ui.button(t("common.cancel"));
                    let ready = !self.name.trim().is_empty() && !self.location.trim().is_empty();
                    let yes = ui.add_enabled(ready, theme::primary_button(t("welcome.create")));
                    cancel |= no.clicked();
                    // Enter on a focused button already clicks it.
                    create = yes.clicked() || (create && ready && !no.has_focus());
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ui, |ui| {
            let (mut rail, body) = split(ui, 212.);
            rail.spacing_mut().item_spacing.y = 2.;
            for template in TEMPLATES {
                let (glyph, title, _) = info(template);
                if rail_entry(&mut rail, Some(glyph), title, template == self.template) {
                    self.template = template;
                    create = false;
                }
            }
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(body.shrink(20.)).layout(Layout::top_down(Align::Min)));
            egui::ScrollArea::vertical().show(&mut content, |ui| create &= !self.fields(ui));
        });
        if cancel {
            return Step::Cancel;
        }
        if create {
            match self.target() {
                Ok(dir) => {
                    return Step::Create(AppAction::CreateProject {
                        dir,
                        title: self.name.trim().to_owned(),
                        template: self.template,
                        git: self.git == Some(true),
                    });
                }
                Err(error) => self.error = Some(error),
            }
        }
        Step::Editing
    }

    /// True when a control here has the keyboard and takes Enter for itself.
    fn fields(&mut self, ui: &mut egui::Ui) -> bool {
        let (_, title, hint) = info(self.template);
        ui.spacing_mut().item_spacing.y = 10.;
        ui.spacing_mut().interact_size.y = 28.;
        ui.label(RichText::new(title).size(15.).strong());
        ui.add(egui::Label::new(RichText::new(hint).color(theme::TEXT_FAINT)).wrap());
        ui.add_space(8.);
        let name = row(ui, t("welcome.name"), |ui| {
            let edit = egui::TextEdit::singleline(&mut self.name).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6));
            ui.add(edit)
        });
        if std::mem::take(&mut self.focus) {
            name.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), name.id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(self.name.chars().count()),
            )));
            state.store(ui.ctx(), name.id);
        }
        let mut takes_enter = false;
        let location = row(ui, t("welcome.location"), |ui| {
            let width = (ui.available_width() - 36.).max(50.);
            let edit = egui::TextEdit::singleline(&mut self.location).desired_width(width).margin(Margin::symmetric(8, 6));
            let response = ui.add(edit);
            let browse = theme::icon_button(ui, icon::FOLDER_OPEN, false, t("common.browse"));
            takes_enter |= browse.has_focus();
            if browse.clicked()
                && let Some(dir) = rfd::FileDialog::new().set_directory(&self.location).pick_folder()
            {
                self.location = dir.display().to_string();
                self.error = None;
            }
            response
        });
        if name.changed() || location.changed() {
            self.error = None;
        }
        ui.horizontal(|ui| {
            ui.add_space(LABELS + ui.spacing().item_spacing.x);
            let target = PathBuf::from(self.location.trim()).join(self.name.trim());
            let (text, color) = match &self.error {
                Some(error) => (error.clone(), theme::ERROR),
                None => (tf("welcome.will_create", &[("path", &target.display())]), theme::TEXT_FAINT),
            };
            ui.add(egui::Label::new(RichText::new(text).size(12.).color(color)).wrap());
        });
        if let Some(error) = &self.error {
            let field = if error == t("hub.bad_location") { &location } else { &name };
            ui.painter().rect_stroke(field.rect, 4., (1.5, theme::ERROR), egui::StrokeKind::Inside);
        }
        ui.horizontal(|ui| {
            ui.add_space(LABELS + ui.spacing().item_spacing.x);
            let mut on = self.git == Some(true);
            let check = ui.add_enabled(self.git.is_some(), egui::Checkbox::new(&mut on, t("welcome.git")));
            takes_enter |= check.has_focus();
            if check.on_disabled_hover_text(t("welcome.git_missing")).changed() {
                self.git = Some(on);
            }
        });
        takes_enter
    }
}

fn row(ui: &mut egui::Ui, label: &str, field: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    ui.horizontal(|ui| {
        let label = ui
            .allocate_ui_with_layout(vec2(LABELS, 28.), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(LABELS);
                ui.label(label)
            })
            .inner;
        field(ui).labelled_by(label.id)
    })
    .inner
}

fn unique_name(settings: &Settings) -> String {
    let base = t("welcome.default_name");
    let dir = settings.projects_dir();
    (1..100)
        .map(|i| if i == 1 { base.to_string() } else { format!("{base} {i}") })
        .find(|n| !dir.join(n).exists())
        .unwrap_or_else(|| base.into())
}

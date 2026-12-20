//! Project Hub. Recent paths are cached for display, never deleted from disk.
//! Templates dispatch to the same generators as spark new.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Margin, RichText, Sense, Stroke, vec2};
use spark_project::template::Template;

use crate::app::AppAction;
use crate::i18n::{Lang, t, tf};
mod preferences;
mod starters;
use crate::settings::{Settings, now_unix};
use crate::theme::{self, icon};
pub(crate) use preferences::{Decision, Preferences};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Projects,
    Templates,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Availability {
    Ready,
    Missing,
    NoEntry,
    Inaccessible,
}

impl Availability {
    fn check(path: &Path) -> Self {
        match std::fs::metadata(path.join(spark_project::ENTRY)) {
            Ok(meta) if meta.is_file() => Self::Ready,
            Ok(_) => Self::NoEntry,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => match path.try_exists() {
                Ok(true) => Self::NoEntry,
                Ok(false) => Self::Missing,
                Err(_) => Self::Inaccessible,
            },
            Err(_) => Self::Inaccessible,
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Ready => "",
            Self::Missing => t("welcome.missing"),
            Self::NoEntry => t("hub.no_entry"),
            Self::Inaccessible => t("hub.unavailable"),
        }
    }
}

struct RecentRow {
    path: PathBuf,
    title: String,
    status: Availability,
    last_opened: u64,
    preview: std::cell::OnceCell<Option<egui::TextureHandle>>,
}

impl RecentRow {
    fn matches(&self, query: &str) -> bool {
        query.is_empty() || self.title.to_lowercase().contains(query) || self.path.to_string_lossy().to_lowercase().contains(query)
    }
}

struct NewProject {
    name: String,
    location: String,
    template: Template,
    error: Option<String>,
    focus: bool,
}

impl NewProject {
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
}

pub struct WelcomeScreen {
    page: Page,
    by_name: bool,
    search: String,
    rows: Vec<RecentRow>,
    show_unavailable: bool,
    notice: Option<String>,
    genre: Genre,
    new_project: Option<NewProject>,
    preferences: Option<Box<Preferences>>,
}

impl WelcomeScreen {
    pub fn new(settings: &Settings) -> Self {
        let mut hub = Self {
            page: Page::Projects,
            by_name: false,
            search: String::new(),
            rows: Vec::new(),
            show_unavailable: false,
            notice: None,
            genre: Genre::All,
            new_project: None,
            preferences: None,
        };
        hub.refresh(settings);
        hub
    }

    pub fn refresh(&mut self, settings: &Settings) {
        if settings.recent.is_empty() && self.page == Page::Templates {
            self.page = Page::Projects;
        }
        self.rows = settings
            .recent
            .iter()
            .map(|r| RecentRow {
                path: r.path.clone(),
                title: r.title.clone(),
                status: Availability::check(&r.path),
                last_opened: r.last_opened,
                preview: Default::default(),
            })
            .collect();
    }

    /// Prepare a preview for the screenshot driver, without submitting the form.
    pub(crate) fn prepare_shot(&mut self, step: &str, settings: &Settings) {
        match step {
            "new_project" => self.start(settings, Template::Scene),
            "preferences" => self.preferences = Some(Box::new(Preferences::new(settings))),
            _ => {}
        }
    }
    fn start(&mut self, settings: &Settings, template: Template) {
        self.new_project = Some(NewProject {
            name: unique_name(settings),
            location: settings.projects_dir().display().to_string(),
            template,
            error: None,
            focus: true,
        });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings) -> Option<AppAction> {
        let mut action = None;
        let shortcuts = self.new_project.is_none() && self.preferences.is_none() && self.page != Page::About;
        if shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.preferences = Some(Box::new(Preferences::new(settings)));
        }
        if shortcuts && let Some(path) = ui.ctx().input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            action = Some(AppAction::OpenProject(path));
        }
        let mut new = shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::N));
        let mut open = shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O));

        let mut import = false;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::PANEL)).show(ui, |ui| {
            let bounds = ui.available_rect_before_wrap();
            let mut body = bounds;
            let side = if bounds.width() > 700. { 208. } else { 54. };
            let full = side > 60.;
            body.min.x += side;
            let mut rail = bounds;
            rail.max.x = body.left();
            ui.painter().rect_filled(rail, 0., theme::BG);
            let mut nav = ui.new_child(egui::UiBuilder::new().max_rect(rail.shrink(12.)).layout(Layout::top_down(Align::Min)));
            nav.add_space(10.);
            nav.horizontal(|ui| {
                crate::brand::mark(ui, 30., theme::ACCENT);
                if full {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.label(RichText::new(t("app.name")).size(18.).strong());
                        ui.label(RichText::new(crate::VERSION).small().color(theme::TEXT_DIM));
                    });
                }
            });
            nav.add_space(24.);
            let entry = |ui: &mut egui::Ui, glyph: &str, label: &str, on: bool| {
                let (rect, hit) = ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::click());
                hit.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, label));
                let paint = ui.painter();
                if on || hit.hovered() {
                    paint.rect_filled(rect, 2., if hit.hovered() { theme::RAISED } else { theme::SURFACE });
                }
                if on {
                    paint.vline(rect.left(), rect.shrink(5.).y_range(), (2., theme::ACCENT));
                }
                theme::symbol(paint, rect.left_center() + vec2(16., 0.), glyph, 17., if on { theme::ACCENT } else { theme::TEXT_DIM });
                if full {
                    paint.text(rect.left_center() + vec2(34., 0.), Align2::LEFT_CENTER, label, FontId::proportional(13.), theme::TEXT);
                }
                if hit.has_focus() {
                    theme::focus_ring(ui, rect);
                }
                hit.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label).clicked()
            };
            for (page, glyph, label) in
                [(Page::Projects, icon::FOLDER, t("welcome.projects")), (Page::Templates, icon::GRID, t("editor_ui.welcome_templates"))]
            {
                if self.rows.is_empty() && page == Page::Templates {
                    continue;
                }
                if entry(&mut nav, glyph, label, self.page == page) {
                    self.page = page;
                }
            }
            nav.separator();
            import = entry(&mut nav, icon::IMPORT, t("hub.import_file"), false);
            nav.add_space((nav.available_height() - if full { 112. } else { 76. }).max(0.));
            if entry(&mut nav, icon::SETTINGS, t("welcome.customize"), false) {
                self.preferences = Some(Box::new(Preferences::new(settings)));
            }
            if entry(&mut nav, icon::INFO, t("welcome.about"), self.page == Page::About) {
                self.page = Page::About;
            }
            if full && language_picker(&mut nav, settings) {
                action = Some(AppAction::SettingsChanged);
            }
            let area = body.shrink(if full { 24. } else { 10. });
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::Min)));
            let ui = &mut content;
            ui.shrink_clip_rect(area);
            let empty = self.rows.is_empty() && self.page == Page::Projects;
            ui.horizontal_wrapped(|ui| {
                let title = match self.page {
                    Page::About => t("welcome.about"),
                    Page::Templates => t("editor_ui.welcome_templates"),
                    Page::Projects if empty => t("welcome.empty_title"),
                    Page::Projects => t("welcome.projects"),
                };
                ui.label(RichText::new(title).size(21.).strong());
                if self.page != Page::About {
                    let free = ui.available_size_before_wrap().x;
                    if free > 262. {
                        ui.add_space(free - 262.);
                    }
                    open |= ui
                        .add_sized([104., 30.], egui::Button::new(format!("{}  {}", icon::FOLDER_OPEN, t("welcome.open"))))
                        .on_hover_text(t("welcome.open_hint"))
                        .clicked();
                    new |= ui
                        .add_sized([144., 30.], theme::primary_button(format!("{}  {}", icon::PLUS, t("welcome.new_project"))))
                        .on_hover_text("Ctrl+N")
                        .clicked();
                }
            });
            if let Some(message) = &self.notice {
                ui.colored_label(theme::WARN, message);
            }
            if empty {
                ui.label(RichText::new(t("welcome.empty_body")).color(theme::TEXT_DIM));
            }
            ui.add_space(13.);
            ui.separator();
            ui.add_space(8.);
            match self.page {
                Page::About => {
                    egui::ScrollArea::vertical().show(ui, about_page);
                }
                Page::Projects if !empty => self.recent(ui, settings, &mut action),
                _ => {
                    ui.horizontal_wrapped(|ui| {
                        if empty {
                            ui.label(RichText::new(t("editor_ui.welcome_templates")).strong());
                            ui.add_space(10.);
                        }
                        for (genre, title) in
                            [(Genre::All, t("hub.all")), (Genre::D3, "3D"), (Genre::D2, "2D"), (Genre::Other, t("hub.other"))]
                        {
                            ui.selectable_value(&mut self.genre, genre, title);
                        }
                    });
                    ui.add_space(10.);
                    if let Some(template) = starters::gallery(ui, self.genre) {
                        self.start(settings, template);
                    }
                }
            }
        });
        if import && let Some(file) = rfd::FileDialog::new().add_filter("game.toml", &["toml"]).pick_file() {
            if file.file_name().is_some_and(|n| n.eq_ignore_ascii_case("game.toml")) {
                action = Some(AppAction::OpenProject(file.parent().unwrap_or(&file).to_owned()));
            } else {
                self.notice = Some(t("hub.import_file").to_owned());
            }
        }
        if new {
            self.start(settings, Template::Scene);
        } else if open
            && let Some(dir) =
                rfd::FileDialog::new().set_title(t("welcome.open_title")).set_directory(settings.projects_dir()).pick_folder()
        {
            action = Some(AppAction::OpenProject(dir));
        }
        if let Some(form) = self.preferences.as_mut() {
            let modal = theme::dialog::Sheet::new(icon::SETTINGS, t("preferences.title"), 620.0).show(
                ui.ctx(),
                egui::Id::new("hub-preferences"),
                |ui| form.ui(ui, settings),
            );
            if modal == Some(Decision::Applied) {
                action = Some(AppAction::SettingsChanged);
            }
            if modal != Some(Decision::Editing) {
                self.preferences = None;
            }
        }
        if let Some(a) = self.new_project_dialog(ui.ctx()) {
            action = Some(a);
        }
        if matches!(action, Some(AppAction::SettingsChanged)) {
            self.refresh(settings);
        }
        action
    }

    fn recent(&mut self, ui: &mut egui::Ui, settings: &mut Settings, action: &mut Option<AppAction>) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.by_name, false, t("editor_ui.welcome_recent"));
            ui.selectable_value(&mut self.by_name, true, t("hub.sort_name"));
            if theme::icon_button(ui, icon::RELOAD, false, t("hub.refresh")).clicked() {
                self.notice = None;
                self.refresh(settings);
            }
        });
        ui.add_space(6.0);
        let available = ui.available_width();
        let search = theme::search_field(ui, &mut self.search, t("welcome.search"), available);
        if self.new_project.is_none()
            && self.preferences.is_none()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        {
            search.request_focus();
        }

        ui.add_space(4.0);
        let query = self.search.trim().to_lowercase();
        let mut pending = None;
        let mut sorted: Vec<_> = self.rows.iter().collect();
        if self.by_name {
            sorted.sort_by_cached_key(|r| r.title.to_lowercase());
        }
        let rows = |ui: &mut egui::Ui| {
            let mut found = 0;
            let mut missed = 0;
            for row in sorted {
                if !row.matches(&query) {
                    continue;
                }
                if row.status != Availability::Ready {
                    missed += 1;
                    continue;
                }
                if let Some(cmd) = recent_row(ui, row, !self.by_name && found == 0 && query.is_empty()) {
                    pending = Some((row.path.clone(), cmd));
                }
                found += 1;
            }
            if found == 0 {
                if query.is_empty() && missed == 0 {
                    ui.add_space(12.0);
                    ui.add(egui::Label::new(RichText::new(t("welcome.empty_title")).strong().size(16.0)).wrap());
                    ui.add(egui::Label::new(RichText::new(t("welcome.empty_body")).color(theme::TEXT_DIM)).wrap());
                    ui.add_space(8.0);
                } else if missed == 0 {
                    ui.label(t("hub.no_match"));
                } else if query.is_empty() {
                    ui.label(t("hub.only_missing"));
                }
            }
            if missed > 0 {
                ui.add_space(6.0);
                ui.separator();
                let expanded = self.show_unavailable || !query.is_empty();
                let caret = if expanded { icon::CARET_DOWN } else { icon::CARET_RIGHT };
                let title = tf("hub.missing_group", &[("n", &missed)]);
                if ui
                    .add_enabled(query.is_empty(), egui::Button::new(format!("{caret}  {title}")).frame(false))
                    .on_hover_text(t("hub.keep_history"))
                    .clicked()
                {
                    self.show_unavailable = !expanded;
                }
                if expanded {
                    ui.label(RichText::new(t("hub.keep_history")).small().color(theme::TEXT_DIM));
                    for row in self.rows.iter().filter(|row| row.status != Availability::Ready && row.matches(&query)) {
                        if let Some(cmd) = recent_row(ui, row, false) {
                            pending = Some((row.path.clone(), cmd));
                        }
                    }
                }
            }
        };
        egui::ScrollArea::vertical().id_salt("hub-recent").auto_shrink([false, false]).show(ui, rows);
        if let Some((path, cmd)) = pending {
            self.notice = None;
            match cmd {
                RowAction::Open => *action = Some(AppAction::OpenProject(path)),
                RowAction::Reveal => crate::os::reveal(&path),
                RowAction::Remove => {
                    settings.remove_recent(&path);
                    *action = Some(AppAction::SettingsChanged);
                }
                RowAction::Locate => {
                    let Some(dir) = rfd::FileDialog::new().set_title(t("hub.locate")).set_directory(settings.projects_dir()).pick_folder()
                    else {
                        return;
                    };
                    match spark_project::detect(&dir) {
                        Ok(project) if relocate(settings, &path, &project.root, &project.title) => {
                            *action = Some(AppAction::OpenProject(project.root));
                        }
                        Ok(_) => self.notice = Some(t("hub.already_listed").into()),
                        Err(e) => self.notice = Some(tf("hub.locate_error", &[("reason", &crate::app::describe(&e))])),
                    }
                }
            }
        }
    }

    fn new_project_dialog(&mut self, ctx: &egui::Context) -> Option<AppAction> {
        let np = self.new_project.as_mut()?;
        use crate::theme::dialog::{self, Actions, Choice, Sheet};
        let decision = Sheet::new(icon::FOLDER_PLUS, t("welcome.new_project"), 660.0).show(ctx, egui::Id::new("new-project"), |ui| {
            let height = (dialog::body_height(ui, 530.0) - 30.0).max(38.0);
            let submit = dialog::body(ui, height, |ui| {
                let wide = ui.available_width() >= 575. && height >= 360.;
                ui.horizontal_top(|ui| {
                    if wide {
                        ui.allocate_ui_with_layout(vec2(216., 392.), Layout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            ui.set_width(216.);
                            ui.label(RichText::new(t("hub.template")).small().color(theme::TEXT_DIM));
                            for template in TEMPLATES {
                                let (_, glyph, title, hint) = template_info(template);
                                let button = egui::Button::selectable(template == np.template, format!("{glyph}   {title}"))
                                    .right_text("")
                                    .truncate();
                                if ui.add_sized([216., 29.], button).on_hover_text(hint).clicked() {
                                    np.template = template;
                                }
                            }
                        });
                        let top = ui.next_widget_position();
                        ui.painter().vline(top.x, top.y..=top.y + 390., (1., theme::BORDER));
                        ui.add_space(6.);
                    }
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        if !wide {
                            egui::ComboBox::from_id_salt("template")
                                .width(ui.available_width())
                                .selected_text(template_info(np.template).2)
                                .height((ctx.content_rect().height() * 0.45).max(100.))
                                .show_ui(ui, |ui| {
                                    for template in TEMPLATES {
                                        let (_, glyph, title, hint) = template_info(template);
                                        ui.selectable_value(&mut np.template, template, format!("{glyph}   {title}")).on_hover_text(hint);
                                    }
                                });
                        }
                        let w = ui.available_width();
                        let (rect, _) = ui.allocate_exact_size(vec2(w, if wide { 196. } else { (w * 0.4).min(110.) }), Sense::hover());
                        starters::preview(ui, rect, np.template);
                        ui.add(egui::Label::new(RichText::new(template_info(np.template).3).small().color(theme::TEXT_DIM)).wrap());
                        ui.separator();
                        let name_label = ui.label(t("welcome.name"));
                        let name = ui.add(egui::TextEdit::singleline(&mut np.name).desired_width(f32::INFINITY)).labelled_by(name_label.id);
                        if std::mem::take(&mut np.focus) {
                            name.request_focus();
                            let mut state = egui::TextEdit::load_state(ui.ctx(), name.id).unwrap_or_default();
                            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(np.name.chars().count()),
                            )));
                            state.store(ui.ctx(), name.id);
                        }
                        let location_label = ui.label(t("welcome.location"));
                        let location = ui
                            .horizontal(|ui| {
                                let width = (ui.available_width() - 42.0).max(50.0);
                                let response = ui
                                    .add(egui::TextEdit::singleline(&mut np.location).desired_width(width))
                                    .labelled_by(location_label.id);
                                if theme::icon_button(ui, icon::FOLDER_OPEN, false, t("common.browse")).clicked()
                                    && let Some(dir) = rfd::FileDialog::new().set_directory(&np.location).pick_folder()
                                {
                                    np.location = dir.display().to_string();
                                    np.error = None;
                                }
                                response
                            })
                            .inner;
                        if let Some(error) = &np.error {
                            let field = if error == t("hub.bad_location") { &location } else { &name };
                            ui.painter().rect_stroke(field.rect, 4., (1.5, theme::ERROR), egui::StrokeKind::Inside);
                        }
                        if location.changed() || name.changed() {
                            np.error = None;
                        }
                        (name.lost_focus() || location.lost_focus())
                            && !egui::Popup::is_any_open(ui.ctx())
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    })
                    .inner
                })
                .inner
            });
            let target = PathBuf::from(np.location.trim()).join(np.name.trim());
            let preview = if ui.available_width() < 410. {
                let parent = Path::new(np.location.trim()).file_name().unwrap_or_default().to_string_lossy();
                format!("… / {parent} / {}", np.name.trim())
            } else {
                tf("welcome.will_create", &[("path", &target.display())])
            };
            let (text, color) = if let Some(error) = &np.error { (error, theme::ERROR) } else { (&preview, theme::TEXT_DIM) };
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).truncate()).on_hover_text(target.display().to_string());
            let enabled = !np.name.trim().is_empty() && !np.location.trim().is_empty();
            match Actions::new(t("welcome.create")).enabled(enabled).show(ui) {
                Choice::None if enabled && submit => Choice::Primary,
                choice => choice,
            }
        });
        let result = match decision {
            None | Some(Choice::Cancel) => None,
            Some(Choice::Primary) => match np.target() {
                Err(error) => {
                    np.error = Some(error);
                    return None;
                }
                Ok(dir) => Some(AppAction::CreateProject { dir, title: np.name.trim().to_owned(), template: np.template }),
            },
            _ => return None,
        };
        self.new_project = None;
        result
    }
}

/// Update only the location and title of a validated project. Preserve tabs,
/// selection and workspace layout, including fields added by future versions.
fn relocate(settings: &mut Settings, from: &Path, to: &Path, title: &str) -> bool {
    if from != to && settings.recent(to).is_some() {
        return false;
    }
    let Some(recent) = settings.recent.iter_mut().find(|r| r.path == from) else { return false };
    recent.path = to.to_owned();
    recent.title = title.to_owned();
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Genre {
    All,
    D3,
    D2,
    Other,
}

const TEMPLATES: [Template; 12] = [
    Template::Scene,
    Template::Platformer,
    Template::Racing,
    Template::ThirdPerson,
    Template::D3,
    Template::Puzzle,
    Template::Fps,
    Template::TopDown,
    Template::D2,
    Template::Multiplayer,
    Template::App,
    Template::Empty,
];

fn template_info(template: Template) -> (Genre, &'static str, &'static str, &'static str) {
    match template {
        Template::Scene => (Genre::D3, icon::SCENE, t("hub.scene"), t("hub.scene_detail")),
        Template::D3 => (Genre::D3, icon::CUBE, t("hub.d3"), t("hub.d3_detail")),
        Template::D2 => (Genre::D2, icon::SQUARES, t("hub.d2"), t("hub.d2_detail")),
        Template::Empty => (Genre::Other, icon::SCRIPT, t("hub.empty"), t("hub.empty_detail")),
        Template::Platformer => (Genre::D2, icon::GRID, t("hub.platformer"), t("hub.platformer_detail")),
        Template::ThirdPerson => (Genre::D3, icon::CAMERA, t("hub.thirdperson"), t("hub.thirdperson_detail")),
        Template::Racing => (Genre::D3, icon::VEHICLE, t("hub.race"), t("hub.race_detail")),
        Template::Puzzle => (Genre::D2, icon::MOVE, t("hub.puzzle"), t("hub.puzzle_detail")),
        Template::TopDown => (Genre::D2, icon::QUAD, t("hub.topdown"), t("hub.topdown_detail")),
        Template::Fps => (Genre::D3, icon::VIEWPORT, t("hub.fps"), t("hub.fps_detail")),
        Template::Multiplayer => (Genre::D3, icon::WORLD, t("hub.multiplayer"), t("hub.multiplayer_detail")),
        Template::App => (Genre::Other, icon::LAYOUT, t("hub.app"), t("hub.app_detail")),
    }
}

enum RowAction {
    Open,
    Locate,
    Remove,
    Reveal,
}

/// Read the conventional project icon once per visible entry and refresh.
fn project_preview(ctx: &egui::Context, root: &Path) -> Option<egui::TextureHandle> {
    let path = root.join("assets/icon.png");
    if path.metadata().ok()?.len() > 4 * 1024 * 1024 {
        return None;
    }
    let mut reader = image::ImageReader::open(path).ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    reader.limits(limits);
    let img = reader.decode().ok()?.resize_to_fill(68, 68, image::imageops::FilterType::Triangle).into_rgba8();
    Some(ctx.load_texture("project-icon", egui::ColorImage::from_rgba_unmultiplied([68, 68], img.as_raw()), egui::TextureOptions::LINEAR))
}

fn recent_row(ui: &mut egui::Ui, row: &RecentRow, first: bool) -> Option<RowAction> {
    let ready = row.status == Availability::Ready;
    let mut cmd = None;
    let id = ui.make_persistent_id(("recent", &row.path));
    let hot = ui.ctx().read_response(id).is_some_and(|r| r.hovered() || r.has_focus());
    let fill = if hot {
        theme::RAISED
    } else if first {
        theme::SURFACE
    } else {
        theme::BG
    };
    let frame = egui::Frame::new().fill(fill).inner_margin(Margin::symmetric(10, 6));
    let label = if ready { t("hub.resume") } else { t("hub.locate") };
    let path = row.path.display().to_string();
    let mut body = None;
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            let wide = ui.available_width() > 400.0;
            let show_action = (first || !ready) && wide;
            let width = (ui.available_width()
                - if show_action {
                    160.0
                } else if wide {
                    135.0
                } else {
                    48.0
                })
            .max(98.0);
            let region = ui.allocate_ui_with_layout(vec2(width, 42.0), Layout::left_to_right(Align::Center), |ui| {
                if ui.available_width() > 165.0 {
                    let (avatar, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                    if ready
                        && ui.is_rect_visible(avatar)
                        && let Some(tex) = row.preview.get_or_init(|| project_preview(ui.ctx(), &row.path))
                    {
                        ui.painter().image(
                            tex.id(),
                            avatar,
                            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                            Color32::WHITE,
                        );
                    } else {
                        let color = if ready { theme::avatar_color(&row.title) } else { theme::RAISED };
                        ui.painter().rect_filled(avatar, theme::RADIUS, color);
                        ui.painter().text(
                            avatar.center(),
                            Align2::CENTER_CENTER,
                            if ready { theme::initials(&row.title) } else { icon::FOLDER_OPEN.to_owned() },
                            FontId::proportional(14.0),
                            if ready { Color32::WHITE } else { theme::WARN },
                        );
                    }
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.set_width(ui.available_width().max(1.0));
                    let title = RichText::new(&row.title).strong().color(if ready { theme::TEXT } else { theme::TEXT_DIM });
                    ui.add(egui::Label::new(title).truncate());
                    let sub = if ready { path.as_str() } else { row.status.reason() };
                    ui.add(egui::Label::new(RichText::new(sub).color(theme::TEXT_DIM).small()).truncate());
                });
            });
            let resp = ui
                .interact(region.response.rect, id, Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("{}\n{}\n{}", row.title, path, if ready { t("welcome.open") } else { t("hub.locate") }));
            if resp.clicked() {
                cmd = Some(if ready { RowAction::Open } else { RowAction::Locate });
            }
            body = Some(resp);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let menu = theme::icon_button(ui, icon::MENU, false, t("hub.options"));
                egui::Popup::menu(&menu).show(|ui| row_menu(ui, ready, &mut cmd));
                if show_action {
                    let click = if first { ui.add(theme::primary_button(label)) } else { ui.button(label) };
                    if click.clicked() {
                        cmd = Some(if ready { RowAction::Open } else { RowAction::Locate });
                    }
                } else if ready && wide && row.last_opened > 0 {
                    ui.add(egui::Label::new(RichText::new(ago(row.last_opened)).small().color(theme::TEXT_DIM)).truncate());
                }
            });
        });
    });
    if let Some(response) = body {
        response.context_menu(|ui| row_menu(ui, ready, &mut cmd));
    }
    cmd
}

fn row_menu(ui: &mut egui::Ui, ready: bool, cmd: &mut Option<RowAction>) {
    if ready {
        if ui.button(t("welcome.open_project")).clicked() {
            *cmd = Some(RowAction::Open);
        }
        if ui.button(t("welcome.reveal")).clicked() {
            *cmd = Some(RowAction::Reveal);
        }
    } else if ui.button(t("hub.locate")).clicked() {
        *cmd = Some(RowAction::Locate);
    }
    ui.separator();
    if ui.button(t("welcome.remove_recent")).on_hover_text(t("hub.remove_hint")).clicked() {
        *cmd = Some(RowAction::Remove);
    }
}

/// "5 min ago", "yesterday" ...
fn ago(unix: u64) -> String {
    let s = now_unix().saturating_sub(unix);
    match s {
        0..60 => t("time.just_now").into(),
        60..3600 => tf("time.minutes", &[("n", &(s / 60))]),
        3600..86400 => tf("time.hours", &[("n", &(s / 3600))]),
        86400..172800 => t("time.yesterday").into(),
        _ => tf("time.days", &[("n", &(s / 86400))]),
    }
}

fn unique_name(settings: &Settings) -> String {
    let base = t("welcome.default_name");
    let dir = settings.projects_dir();
    (1..100)
        .map(|i| if i == 1 { base.to_string() } else { format!("{base} {i}") })
        .find(|n| !dir.join(n).exists())
        .unwrap_or_else(|| base.into())
}

/// Language combo box. Returns true when changed.
pub fn language_picker(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let before = settings.language;
    let current = match settings.language {
        None => format!("{} ({})", t("settings.system"), Lang::system().native_name()),
        Some(l) => l.native_name().to_string(),
    };
    egui::ComboBox::from_id_salt("language")
        .selected_text(format!("{} {current}", crate::theme::icon::WORLD))
        .width(ui.available_width().min(200.0))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut settings.language, None, t("settings.system"));
            for l in Lang::ALL {
                ui.selectable_value(&mut settings.language, Some(l), l.native_name());
            }
        });
    before != settings.language
}

fn about_page(ui: &mut egui::Ui) {
    crate::brand::wordmark(ui, 34.0, Color32::WHITE);
    ui.add_space(6.0);
    ui.label(RichText::new(tf("about.version", &[("version", &crate::VERSION)])).color(theme::TEXT_DIM));
    ui.add_space(12.0);
    ui.label(t("about.body"));
    ui.add_space(12.0);
    ui.hyperlink_to("acelate.com/spark", "https://acelate.com/spark");
    ui.hyperlink_to("github.com/dimskoff/Spark", "https://github.com/dimskoff/Spark");
    ui.add_space(20.0);
    egui::Frame::new().fill(theme::SURFACE).corner_radius(3).inner_margin(Margin::same(12)).stroke(Stroke::new(1.0, theme::BORDER)).show(ui, |ui| {
        ui.label(RichText::new(t("about.cli_title")).strong());
        ui.monospace("spark editor              # → this screen\nspark editor .            # open the game in this folder\nspark new mygame          # new game from the terminal");
    });
}

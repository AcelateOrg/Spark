//! Project Hub: recent projects, and the page that makes a new one (`create`).
//! Recent paths are cached for display, never deleted from disk.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Margin, RichText, Sense, Stroke, vec2};

use crate::app::AppAction;
use crate::i18n::{Lang, t, tf};
mod create;
mod keyboard;
mod preferences;
use crate::settings::{Settings, now_unix};
use crate::theme::{self, icon};
use crate::toasts::Toasts;
pub(crate) use preferences::{Decision, Preferences};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Projects,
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

pub struct WelcomeScreen {
    page: Page,
    search: String,
    rows: Vec<RecentRow>,
    show_unavailable: bool,
    notice: Option<String>,
    new_project: Option<create::NewProject>,
    preferences: Option<Box<Preferences>>,
    /// Receiving a project from other people.
    joining: Option<Box<crate::collab::Collab>>,
}

impl WelcomeScreen {
    pub fn new(settings: &Settings) -> Self {
        let mut hub = Self {
            page: Page::Projects,
            search: String::new(),
            rows: Vec::new(),
            show_unavailable: false,
            notice: None,
            new_project: None,
            preferences: None,
            joining: None,
        };
        hub.refresh(settings);
        hub
    }

    pub fn refresh(&mut self, settings: &Settings) {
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
            "new_project" => self.start(settings),
            "join" => self.joining = Some(Box::default()),
            // `join:<folder>|<name>|<invite>` receives a project.
            step if step.starts_with("join:") => {
                let mut fields = step["join:".len()..].split('|');
                let mut next = || fields.next().unwrap_or_default();
                let (folder, name, invite) = (next(), next(), next());
                let mut collab = crate::collab::Collab::default();
                collab.prepare(name, "", "", Some(invite), settings);
                collab.receive_into(folder, &mut settings.clone(), &egui::Context::default());
                self.joining = Some(Box::new(collab));
            }
            "preferences" => self.preferences = Some(Box::new(Preferences::new(settings))),
            _ => {}
        }
    }
    fn start(&mut self, settings: &Settings) {
        self.new_project = Some(create::NewProject::new(settings));
    }

    /// A project is on its way, for the screenshot mode.
    pub(crate) fn shot_waiting(&self) -> bool {
        self.joining.as_ref().is_some_and(|collab| collab.is_on())
    }

    pub(crate) fn take_collab(&mut self) -> Option<crate::collab::Collab> {
        self.joining.take().map(|collab| *collab)
    }

    /// The form to join people who already work, until their project is here.
    fn join_ui(&mut self, ctx: &egui::Context, settings: &mut Settings, toasts: &mut Toasts) -> Option<AppAction> {
        let collab = self.joining.as_mut()?;
        if collab.listen(toasts) {
            collab.leave();
        }
        if collab.has_project() {
            return Some(AppAction::OpenShared(collab.folder()));
        }
        use theme::dialog::Sheet;
        if let Some(question) = collab.questions.front_mut() {
            let sheet = question.sheet().mandatory(true);
            if let Some(Some(answer)) = sheet.show(ctx, egui::Id::new("hub-collab-question"), |ui| question.ui(ui)) {
                collab.questions.pop_front();
                match answer {
                    crate::collab::Answer::Files(list) => collab.ask(spark_collab::Ask::Decide(list)),
                    crate::collab::Answer::Leave => collab.leave(),
                    crate::collab::Answer::Offline(_) => {}
                }
            }
            return None;
        }
        let sheet = Sheet::new(icon::PEOPLE, t("collab.join_title"), 560.0);
        let choice = sheet.show(ctx, egui::Id::new("hub-collab"), |ui| collab.receive_ui(ui, settings))?;
        match choice {
            Some(true) => {
                collab.receive(settings, ctx);
                return Some(AppAction::SettingsChanged);
            }
            Some(false) => self.joining = None,
            None => {}
        }
        None
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings, toasts: &mut Toasts) -> Option<AppAction> {
        let mut action = None;
        // Folders may have moved while another window was in front.
        if ui.input(|i| i.raw.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true)))) {
            self.refresh(settings);
        }
        if let Some(form) = self.new_project.as_mut() {
            match form.ui(ui) {
                create::Step::Editing => {}
                create::Step::Cancel => self.new_project = None,
                create::Step::Create(create) => {
                    self.new_project = None;
                    action = Some(create);
                }
            }
            return action;
        }
        let shortcuts = self.preferences.is_none() && self.joining.is_none();
        let key = |ui: &mut egui::Ui, key| shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key));
        let mut customize = key(ui, egui::Key::Comma);
        let mut new = key(ui, egui::Key::N);
        let mut open = key(ui, egui::Key::O);
        if shortcuts && let Some(path) = ui.ctx().input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            action = Some(AppAction::OpenProject(path));
        }

        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ui, |ui| {
            let (mut rail, body) = split(ui, 212.);
            rail.add_space(8.);
            rail.horizontal(|ui| {
                ui.add_space(6.);
                crate::brand::mark(ui, 34., theme::ACCENT);
                ui.add_space(2.);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.;
                    ui.label(RichText::new(t("app.name")).size(14.));
                    ui.label(RichText::new(crate::VERSION).size(12.).color(theme::TEXT_FAINT));
                });
            });
            rail.add_space(18.);
            rail.spacing_mut().item_spacing.y = 2.;
            if rail_entry(&mut rail, None, t("welcome.projects"), self.page == Page::Projects) {
                self.page = Page::Projects;
            }
            customize |= rail_entry(&mut rail, None, t("welcome.customize"), false);
            if rail_entry(&mut rail, None, t("collab.join_title"), false) {
                self.joining = Some(Box::default());
            }
            if rail_entry(&mut rail, None, t("welcome.about"), self.page == Page::About) {
                self.page = Page::About;
            }
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::Min)));
            let ui = &mut content;
            ui.shrink_clip_rect(body);
            match self.page {
                Page::About => {
                    egui::Frame::new().inner_margin(Margin::same(28)).show(ui, |ui| egui::ScrollArea::vertical().show(ui, about_page));
                }
                Page::Projects if self.rows.is_empty() => greeting(ui, self.notice.as_deref(), &mut new, &mut open),
                Page::Projects => {
                    egui::Frame::new().inner_margin(Margin { left: 16, right: 16, top: 14, bottom: 8 }).show(ui, |ui| {
                        self.recent(ui, settings, &mut action, &mut new, &mut open);
                    });
                }
            }
        });
        if customize {
            self.preferences = Some(Box::new(Preferences::new(settings)));
        }
        if new {
            self.start(settings);
        } else if open
            && let Some(dir) =
                rfd::FileDialog::new().set_title(t("welcome.open_title")).set_directory(settings.projects_dir()).pick_folder()
        {
            action = Some(AppAction::OpenProject(dir));
        }
        if let Some(done) = self.join_ui(ui.ctx(), settings, toasts) {
            action = Some(done);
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
        if matches!(action, Some(AppAction::SettingsChanged)) {
            self.refresh(settings);
        }
        action
    }

    fn recent(&mut self, ui: &mut egui::Ui, settings: &mut Settings, action: &mut Option<AppAction>, new: &mut bool, open: &mut bool) {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().button_padding = vec2(12., 5.);
                *open |= ui.button(t("welcome.open")).on_hover_text(t("welcome.open_hint")).clicked();
                *new |= ui.button(t("welcome.new_project")).on_hover_text("Ctrl+N").clicked();
                ui.add_space(8.);
                let width = ui.available_width();
                let search = theme::search_field(ui, &mut self.search, t("welcome.search"), width);
                if self.preferences.is_none() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                    search.request_focus();
                }
            });
        });
        if let Some(message) = &self.notice {
            ui.colored_label(theme::WARN, message);
        }
        ui.add_space(8.0);
        let query = self.search.trim().to_lowercase();
        let mut pending = None;
        let rows = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.y = 2.;
            let mut found = 0;
            let mut missed = 0;
            for row in &self.rows {
                if !row.matches(&query) {
                    continue;
                }
                if row.status != Availability::Ready {
                    missed += 1;
                    continue;
                }
                if let Some(cmd) = recent_row(ui, row) {
                    pending = Some((row.path.clone(), cmd));
                }
                found += 1;
            }
            if found == 0 {
                if missed == 0 {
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
                        if let Some(cmd) = recent_row(ui, row) {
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

/// The column on the left and the rest of the window beside it.
fn split(ui: &mut egui::Ui, side: f32) -> (egui::Ui, egui::Rect) {
    let mut body = ui.available_rect_before_wrap();
    let mut rail = body;
    rail.max.x = rail.left() + side.min(rail.width() * 0.4);
    body.min.x = rail.right();
    ui.painter().rect_filled(rail, 0., theme::PANEL);
    (ui.new_child(egui::UiBuilder::new().max_rect(rail.shrink(10.)).layout(Layout::top_down(Align::Min))), body)
}

/// A line of the left column. True when it was clicked.
fn rail_entry(ui: &mut egui::Ui, glyph: Option<&str>, label: &str, on: bool) -> bool {
    let (rect, hit) = ui.allocate_exact_size(vec2(ui.available_width(), 30.), Sense::click());
    hit.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, label));
    let paint = ui.painter_at(rect);
    if on || hit.hovered() {
        paint.rect_filled(rect, 4., if on { theme::SELECT } else { theme::SURFACE });
    }
    let mut at = rect.left_center() + vec2(12., 0.);
    if let Some(glyph) = glyph {
        theme::symbol(&paint, at + vec2(6., 0.), glyph, 16., if on { theme::ACCENT } else { theme::TEXT_DIM });
        at.x += 24.;
    }
    paint.text(at, Align2::LEFT_CENTER, label, FontId::proportional(13.), theme::TEXT);
    if hit.has_focus() {
        theme::focus_ring(ui, rect);
    }
    hit.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// What stands in place of the list before the first project.
fn greeting(ui: &mut egui::Ui, notice: Option<&str>, new: &mut bool, open: &mut bool) {
    ui.add_space((ui.available_height() * 0.5 - 150.).max(16.));
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(t("app.welcome_title")).size(24.));
        ui.add_space(10.);
        for line in [t("welcome.empty_new"), t("welcome.empty_open")] {
            ui.label(RichText::new(line).color(theme::TEXT_FAINT));
        }
        if let Some(notice) = notice {
            ui.colored_label(theme::WARN, notice);
        }
    });
    ui.add_space(30.);
    const TILE: egui::Vec2 = vec2(130., 92.);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.;
        ui.add_space(((ui.available_width() - TILE.x * 2.) * 0.5).max(0.));
        let mut tile = |glyph: &str, label: &str, hint: &str| {
            let (rect, hit) = ui.allocate_exact_size(TILE, Sense::click());
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
            let hot = hit.hovered() || hit.has_focus();
            let square = egui::Rect::from_center_size(rect.center_top() + vec2(0., 30.), vec2(56., 56.));
            let paint = ui.painter();
            paint.rect(
                square,
                6.,
                if hot { theme::SURFACE } else { theme::PANEL },
                Stroke::new(1.5, if hot { theme::ACCENT } else { theme::PANEL }),
                egui::StrokeKind::Inside,
            );
            theme::symbol(paint, square.center(), glyph, 24., theme::ACCENT);
            paint.text(rect.center_bottom() - vec2(0., 10.), Align2::CENTER_CENTER, label, FontId::proportional(13.), theme::TEXT);
            hit.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hint).clicked()
        };
        *new |= tile(icon::PLUS, t("welcome.new_project"), "Ctrl+N");
        *open |= tile(icon::FOLDER_OPEN, t("welcome.open"), t("welcome.open_hint"));
    });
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

fn recent_row(ui: &mut egui::Ui, row: &RecentRow) -> Option<RowAction> {
    let ready = row.status == Availability::Ready;
    let mut cmd = None;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let path = row.path.display().to_string();
    let hit = ui.interact(rect, ui.make_persistent_id(("recent", &row.path)), Sense::click());
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &row.title));
    let menu_at = egui::Rect::from_center_size(rect.right_center() - vec2(24., 0.), vec2(26., 26.));
    let menu_id = ui.make_persistent_id(("recent-menu", &row.path));
    let menu_open = egui::Popup::is_id_open(ui.ctx(), menu_id);
    let hot = ui.rect_contains_pointer(rect) || hit.has_focus() || menu_open;
    let paint = ui.painter_at(rect);
    if hot {
        paint.rect_filled(rect, 5., theme::SURFACE);
    }
    let avatar = egui::Rect::from_center_size(rect.left_center() + vec2(28., 0.), vec2(32., 32.));
    if ready && let Some(tex) = row.preview.get_or_init(|| project_preview(ui.ctx(), &row.path)) {
        paint.image(tex.id(), avatar, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)), Color32::WHITE);
    } else if ready {
        paint.rect_filled(avatar, 5., theme::avatar_color(&row.title));
        paint.text(avatar.center(), Align2::CENTER_CENTER, theme::initials(&row.title), FontId::proportional(13.), Color32::WHITE);
    } else {
        paint.rect_filled(avatar, 5., theme::RAISED);
        theme::symbol(&paint, avatar.center(), icon::FOLDER_OPEN, 16., theme::WARN);
    }
    let when = if ready && row.last_opened > 0 && !hot { ago(row.last_opened) } else { String::new() };
    let when = paint.text(rect.right_center() - vec2(14., 0.), Align2::RIGHT_CENTER, when, FontId::proportional(12.), theme::TEXT_FAINT);
    let left = avatar.right() + 12.;
    let line = |text: &str, size: f32, color: Color32, y: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((when.left().min(menu_at.left()) - left - 12.).max(20.));
        let galley = paint.layout_job(job);
        paint.galley(egui::pos2(left, y - galley.size().y * 0.5), galley, color);
    };
    line(&row.title, 13., if ready { theme::TEXT } else { theme::TEXT_DIM }, rect.top() + 17.);
    line(if ready { &path } else { row.status.reason() }, 12., theme::TEXT_FAINT, rect.top() + 34.);
    if hit.has_focus() {
        theme::focus_ring(ui, rect);
    }
    if hot {
        let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(menu_at).layout(Layout::left_to_right(Align::Center)));
        let menu = theme::icon_button(&mut corner, icon::MENU, menu_open, t("hub.options"));
        egui::Popup::menu(&menu).id(menu_id).show(|ui| row_menu(ui, ready, &mut cmd));
    }
    let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
    if hit.clicked() {
        cmd = Some(if ready { RowAction::Open } else { RowAction::Locate });
    }
    hit.context_menu(|ui| row_menu(ui, ready, &mut cmd));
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

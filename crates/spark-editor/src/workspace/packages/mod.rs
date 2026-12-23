//! The Packages panel: finds code and assets in the index of the game and adds, updates and removes them.

pub(super) mod work;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use eframe::egui::{self, Color32, RichText, TextureHandle};
use spark_project::about::About;
use spark_project::packages::{Health, Source};
use spark_project::registry::{Package, Version, VersionReq};

use self::work::{Answer, Installed, Shop, State, Task};
use super::{Action, Workspace};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use crate::toasts::Toasts;

const CARD: f32 = 58.0;

#[derive(Default)]
pub(super) struct PackagesPanel {
    state: Option<State>,
    /// The project itself cannot be read (an unfinished operation, a broken `game.toml`).
    broken: Option<String>,
    error: Option<String>,
    queue: Vec<Task>,
    answers: Option<(Sender<Task>, Receiver<Answer>)>,
    /// The change a person waits for, or the first load.
    busy: bool,
    /// `None` = asked for and not there.
    pictures: HashMap<String, Option<TextureHandle>>,
    search: String,
    tag: Option<String>,
    only_installed: bool,
    chosen: Option<String>,
    /// The version picked for the chosen package.
    version: Option<String>,
    address: Option<String>,
    from: String,
    removing: Option<String>,
}

/// One line of the list: from the index, from the project, or both.
struct Row<'a> {
    name: &'a str,
    about: Option<&'a About>,
    package: Option<&'a Package>,
    installed: Option<&'a Installed>,
    /// Newest version this engine can run.
    newest: Option<&'a str>,
}

impl Row<'_> {
    fn update(&self) -> Option<&str> {
        let (installed, newest) = (self.installed?, self.newest?);
        let newer = Version::parse(newest).ok()? > Version::parse(&installed.version).ok()?;
        (newer && installed.updates).then_some(newest)
    }
}

fn rows<'a>(state: &'a State) -> Vec<Row<'a>> {
    let index = state.index.as_ref().ok().map(|l| &l.index);
    let names: BTreeSet<&String> = index.iter().flat_map(|i| i.packages.keys()).chain(state.installed.keys()).collect();
    let row = |name: &'a String| {
        let package = index.and_then(|i| i.package(name));
        let installed = state.installed.get(name);
        let own = installed.and_then(|i| i.info.as_ref()).map(|i| &i.about);
        let newest = index.and_then(|i| i.newest_compatible(name, crate::VERSION)).map(|v| v.version.as_str());
        Row { name, about: package.map(|p| &p.about).or(own), package, installed, newest }
    };
    names.into_iter().map(row).collect()
}

impl PackagesPanel {
    pub fn ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if self.answers.is_none() && self.queue.is_empty() {
            self.queue.push(Task::Load);
            self.busy = true;
        }
        self.top(ui, actions);
        if let Some(error) = self.error.clone() {
            ui.horizontal(|ui| {
                if theme::icon_button_sized(ui, icon::CLOSE, false, t("git.hide"), 20.0).clicked() {
                    self.error = None;
                }
                let line = error.lines().next().unwrap_or_default();
                ui.add(egui::Label::new(RichText::new(line).color(theme::ERROR)).truncate()).on_hover_text(&error);
            });
        }
        ui.separator();
        if let Some(error) = &self.broken {
            theme::empty_state(ui, icon::WARN, error);
            return;
        }
        let Some(state) = self.state.take() else {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        };
        self.content(ui, &state, actions);
        self.state = Some(state);
        self.question(ui, actions);
    }

    fn top(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal_wrapped(|ui| {
            theme::search_field(ui, &mut self.search, t("packages.search"), (ui.available_width() * 0.3).clamp(140.0, 260.0));
            ui.toggle_value(&mut self.only_installed, t("packages.installed"));
            let updates = self.state.as_ref().map_or(0, |s| rows(s).iter().filter(|r| r.update().is_some()).count());
            ui.add_enabled_ui(!self.busy, |ui| {
                let label = if updates > 0 { tf("packages.update_all", &[("count", &updates)]) } else { t("packages.no_updates").into() };
                if ui.add_enabled(updates > 0, egui::Button::new(label)).clicked() {
                    actions.push(Action::Package(Task::Update(None)));
                }
                if theme::icon_button(ui, icon::RELOAD, false, t("packages.refresh")).clicked() {
                    actions.push(Action::Package(Task::Load));
                }
            });
            super::git::form_menu(ui, t("packages.add_from"), |ui| self.add_from(ui, actions));
            super::git::form_menu(ui, t("packages.address"), |ui| self.address(ui, actions));
            if self.busy {
                ui.spinner();
            }
            if let Some(State { index: Ok(loaded), .. }) = &self.state
                && loaded.cached
            {
                ui.label(RichText::new(t("packages.cached")).color(theme::WARN)).on_hover_text(&loaded.source);
            }
        });
    }

    fn add_from(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.set_width(360.0);
        ui.label(t("packages.add_from_hint"));
        ui.add(egui::TextEdit::singleline(&mut self.from).hint_text("https://github.com/name/package.git").desired_width(f32::INFINITY));
        ui.horizontal(|ui| {
            let from = self.from.trim().to_string();
            if ui.add_enabled(!from.is_empty() && !self.busy, egui::Button::new(t("packages.add"))).clicked() {
                actions.push(Action::Package(Task::AddFrom(Source::Git { url: from, rev: None })));
                ui.close();
            }
            if ui.button(t("packages.folder")).clicked() {
                actions.push(Action::PackageFolder);
                ui.close();
            }
        });
    }

    fn address(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.set_width(360.0);
        ui.label(t("packages.address_hint"));
        let current = self.state.as_ref().map(|s| s.source.clone()).filter(|s| s != spark_project::registry::DEFAULT_REGISTRY);
        let address = self.address.get_or_insert_with(|| current.unwrap_or_default());
        ui.add(egui::TextEdit::singleline(address).hint_text("https://github.com/name/index.git").desired_width(f32::INFINITY));
        if ui.add_enabled(!self.busy, egui::Button::new(t("packages.use"))).clicked() {
            actions.push(Action::Package(Task::Registry(address.trim().to_string())));
            self.address = None;
            ui.close();
        }
    }

    fn content(&mut self, ui: &mut egui::Ui, state: &State, actions: &mut Vec<Action>) {
        if let Err(error) = &state.index {
            let text = if error.is_empty() { t("packages.no_index").to_string() } else { tf("packages.index_failed", &[("error", error)]) };
            ui.horizontal_wrapped(|ui| ui.label(RichText::new(text).color(theme::TEXT_DIM)));
        }
        let all = rows(state);
        let tags: BTreeSet<&str> = all.iter().filter_map(|r| r.about).flat_map(|a| &a.tags).map(String::as_str).collect();
        if !tags.is_empty() {
            egui::ScrollArea::horizontal().id_salt("package-tags").show(ui, |ui| {
                ui.horizontal(|ui| {
                    for tag in tags {
                        let on = self.tag.as_deref() == Some(tag);
                        if ui.selectable_label(on, tag).clicked() {
                            self.tag = (!on).then(|| tag.to_string());
                        }
                    }
                });
            });
        }
        let word = self.search.trim().to_lowercase();
        let fits = |r: &&Row| {
            (!self.only_installed || r.installed.is_some())
                && (word.is_empty() || r.name.contains(&word) || r.about.is_some_and(|a| a.mentions(&word)))
                && self.tag.as_ref().is_none_or(|t| r.about.is_some_and(|a| a.tags.contains(t)))
        };
        let list: Vec<&Row> = all.iter().filter(fits).collect();
        let chosen = all.iter().find(|r| Some(r.name) == self.chosen.as_deref());
        if let Some(row) = chosen {
            let width = (ui.available_width() * 0.45).clamp(220.0, 460.0);
            egui::Panel::right("package-card")
                .default_size(width)
                .size_range(200.0..=700.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 8, ..Default::default() }))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.card(ui, row, actions));
                });
        }
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
            if list.is_empty() {
                theme::empty_state(ui, icon::PREFAB, t("packages.nothing"));
                return;
            }
            egui::ScrollArea::vertical().id_salt("package-list").auto_shrink([false, false]).show_rows(
                ui,
                CARD,
                list.len(),
                |ui, range| {
                    for row in &list[range] {
                        if self.line(ui, row) {
                            self.chosen = (self.chosen.as_deref() != Some(row.name)).then(|| row.name.to_string());
                            self.version = None;
                        }
                    }
                },
            );
        });
    }

    /// The picture of a package, asked for when it is first seen.
    fn picture(&mut self, about: Option<&About>) -> Option<TextureHandle> {
        let path = about?.preview.as_ref()?;
        if !self.pictures.contains_key(path) {
            self.pictures.insert(path.clone(), None);
            self.queue.push(Task::Picture(path.clone()));
        }
        self.pictures.get(path)?.clone()
    }

    fn line(&mut self, ui: &mut egui::Ui, row: &Row) -> bool {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), CARD), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, row.name));
        let chosen = self.chosen.as_deref() == Some(row.name);
        let paint = ui.painter_at(rect);
        let back = if chosen { theme::RAISED } else { Color32::TRANSPARENT };
        paint.rect_filled(rect.shrink(1.0), 4.0, if response.hovered() && !chosen { theme::RAISED.gamma_multiply(0.6) } else { back });
        let image = egui::Rect::from_min_size(rect.min + egui::vec2(6.0, 6.0), egui::vec2(76.0, CARD - 12.0));
        paint.rect_filled(image, 3.0, theme::INPUT_BG);
        match self.picture(row.about) {
            Some(texture) => cover(&paint, &texture, image),
            None => theme::symbol(&paint, image.center(), icon::PREFAB, 20.0, theme::TEXT_FAINT),
        }
        let text = egui::Rect::from_min_max(egui::pos2(image.right() + 10.0, rect.top() + 6.0), rect.max - egui::vec2(8.0, 6.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new(row.name).strong());
                let version = row.installed.map(|i| i.version.as_str()).filter(|v| !v.is_empty()).or(row.newest).unwrap_or("");
                ui.label(RichText::new(version).small().color(theme::TEXT_DIM));
                if let Some((label, color)) = badge(row) {
                    ui.label(RichText::new(label).small().color(color));
                }
            });
            let about = row.about.and_then(|a| a.description.as_deref()).unwrap_or("");
            ui.add(egui::Label::new(RichText::new(about).small().color(theme::TEXT_DIM)).truncate().selectable(false));
        });
        response.clicked()
    }

    fn card(&mut self, ui: &mut egui::Ui, row: &Row, actions: &mut Vec<Action>) {
        let texture = self.picture(row.about);
        let picture = |ui: &mut egui::Ui| {
            if let Some(texture) = &texture {
                let width = ui.available_width().min(420.0);
                let size = egui::vec2(width, (width * 9.0 / 16.0).min(200.0));
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                cover(&ui.painter_at(rect), texture, rect);
            }
        };
        // In a shallow panel the buttons matter more.
        let shallow = ui.clip_rect().height() < 340.0;
        if !shallow {
            picture(ui);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(row.name).size(17.0).strong());
            if let Some((label, color)) = badge(row) {
                ui.label(RichText::new(label).color(color));
            }
        });
        if let Some(text) = row.about.and_then(|a| a.description.as_ref()) {
            ui.label(text);
        }
        self.buttons(ui, row, actions);
        let about = row.about.cloned().unwrap_or_default();
        egui::Grid::new("package-facts").num_columns(2).show(ui, |ui| {
            let versions = row.installed.map(|i| i.version.clone()).unwrap_or_default();
            // A package without a license may not be used: say so instead of hiding the line.
            let license = about.license.clone().unwrap_or_else(|| t("packages.no_license").into());
            for (label, value) in [
                ("packages.author", about.author.clone().unwrap_or_default()),
                ("packages.license", license),
                ("packages.tags", about.tags.join(", ")),
                ("packages.in_game", versions),
            ] {
                if !value.is_empty() {
                    ui.label(RichText::new(t(label)).color(theme::TEXT_DIM));
                    ui.add(egui::Label::new(value).wrap());
                    ui.end_row();
                }
            }
        });
        if let Some(page) = &about.homepage {
            ui.hyperlink(page);
        }
        if row.installed.is_some_and(|i| i.info.is_some()) {
            ui.add_space(4.0);
            let code = format!("local kit = require(\"@pkg/{}\")", row.name);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&code).monospace().color(theme::TEXT_DIM));
                if theme::icon_button_sized(ui, icon::COPY, false, t("packages.copy"), 20.0).clicked() {
                    ui.ctx().copy_text(code.clone());
                }
            });
        }
        if shallow {
            picture(ui);
        }
    }

    fn buttons(&mut self, ui: &mut egui::Ui, row: &Row, actions: &mut Vec<Action>) {
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(newest) = row.update() {
                    let label = tf("packages.update", &[("version", &newest)]);
                    if ui.add(theme::primary_button(label)).clicked() {
                        // Past the range in `game.toml` too: the person asked for this version.
                        actions.push(Action::Package(Task::Add(format!("{}@^{newest}", row.name))));
                    }
                }
                if let Some(package) = row.package
                    && row.installed.is_none_or(|i| i.updates || i.health == Health::Unused)
                {
                    self.versions(ui, row, package, actions);
                }
                if let Some(installed) = row.installed {
                    if ui.button(t("packages.open_folder")).clicked() {
                        actions.push(Action::OpenPackage(row.name.to_string()));
                    }
                    if ui.button(t("packages.remove")).clicked() {
                        self.removing = Some(row.name.to_string());
                    }
                    if matches!(installed.health, Health::Changed | Health::Missing)
                        && installed.updates
                        && ui.button(t("packages.restore")).on_hover_text(t("packages.restore_hint")).clicked()
                    {
                        actions.push(Action::Package(Task::Add(format!("{}@={}", row.name, installed.version))));
                    }
                }
            });
        });
    }

    fn versions(&mut self, ui: &mut egui::Ui, row: &Row, package: &Package, actions: &mut Vec<Action>) {
        let mut versions: Vec<_> = package.versions.iter().collect();
        versions.sort_by_key(|v| std::cmp::Reverse(v.parsed().ok()));
        let runs = |range: &Option<String>| {
            let engine = Version::parse(crate::VERSION).ok();
            let range = range.as_ref().map(|r| VersionReq::parse(r));
            range.is_none_or(|r| r.ok().zip(engine).is_some_and(|(r, e)| r.matches(e)))
        };
        let current = row.installed.map(|i| i.version.clone());
        let picked = self.version.clone().or_else(|| current.clone().or(row.newest.map(str::to_string))).unwrap_or_default();
        egui::ComboBox::from_id_salt("package-version").selected_text(&picked).width(90.0).show_ui(ui, |ui| {
            for version in versions {
                let fits = runs(&version.spark);
                let button = ui.add_enabled(fits, egui::Button::selectable(version.version == picked, &version.version));
                let needs = version.spark.as_deref().unwrap_or("*");
                if button.on_disabled_hover_text(tf("packages.needs_spark", &[("range", &needs)])).clicked() {
                    self.version = Some(version.version.clone());
                }
            }
        });
        if current.as_ref() != Some(&picked) && !picked.is_empty() {
            let label = if current.is_some() { t("packages.switch") } else { t("packages.install") };
            let newest = row.newest == Some(picked.as_str());
            if ui.add(theme::primary_button(label)).clicked() {
                // An old version was picked on purpose: stay on it.
                let range = if newest { "^" } else { "=" };
                actions.push(Action::Package(Task::Add(format!("{}@{range}{picked}", row.name))));
                self.version = None;
            }
        }
    }

    fn question(&mut self, ui: &egui::Ui, actions: &mut Vec<Action>) {
        use crate::theme::dialog::{self, Actions, Choice, Sheet};
        let Some(name) = self.removing.clone() else { return };
        let sheet = Sheet::new(icon::WARN, t("packages.remove"), 440.0).warning();
        let answer = sheet.show(ui.ctx(), egui::Id::new("package-remove"), |ui| {
            dialog::body(ui, 160.0, |ui| {
                ui.add(egui::Label::new(tf("packages.remove_body", &[("name", &name)])).wrap());
            });
            Actions::new(t("packages.remove")).show(ui)
        });
        match answer {
            None | Some(Choice::None) => {}
            Some(choice) => {
                self.removing = None;
                if matches!(choice, Choice::Primary) {
                    actions.push(Action::Package(Task::Remove(name)));
                }
            }
        }
    }

    /// Screenshot step: chooses a package.
    pub fn choose(&mut self, name: &str) {
        self.chosen = Some(name.to_string());
    }
}

fn badge(row: &Row) -> Option<(&'static str, Color32)> {
    let installed = row.installed?;
    Some(match installed.health {
        Health::Changed => (t("packages.changed"), theme::WARN),
        Health::Missing => (t("packages.missing"), theme::ERROR),
        Health::Unused => (t("packages.unused"), theme::TEXT_DIM),
        Health::Ok if row.update().is_some() => (t("packages.has_update"), theme::ACCENT),
        Health::Ok => (t("packages.is_installed"), theme::OK),
    })
}

/// Fills the place with the picture, cut at the sides or at the top and bottom.
fn cover(paint: &egui::Painter, texture: &TextureHandle, rect: egui::Rect) {
    let (have, want) = (texture.aspect_ratio(), rect.aspect_ratio());
    let part = if have > want { egui::vec2(want / have, 1.0) } else { egui::vec2(1.0, have / want) };
    let uv = egui::Rect::from_center_size(egui::pos2(0.5, 0.5), part);
    paint.image(texture.id(), rect, uv, Color32::WHITE);
}

impl Workspace {
    pub(super) fn package_task(&mut self, task: Task, toasts: &mut Toasts) {
        if self.packages.busy || (task.changes() && self.has_unsaved() && !self.save_all(toasts)) {
            return;
        }
        self.packages.busy = true;
        self.packages.error = None;
        self.packages.queue.push(task);
    }

    /// A folder with a package, chosen in a dialog. A folder near the game is written as a relative path, so the game
    /// opens on other machines too.
    pub(super) fn package_folder(&mut self, toasts: &mut Toasts) {
        let Some(folder) = rfd::FileDialog::new().set_directory(&self.project.root).pick_folder() else { return };
        let near = self.project.root.parent().and_then(|parent| folder.strip_prefix(parent).ok());
        let path = near.map_or(folder.clone(), |rest| PathBuf::from("..").join(rest));
        self.package_task(Task::AddFrom(Source::Path(path.to_string_lossy().into_owned())), toasts);
    }

    /// Once per frame, before anything is drawn.
    pub(super) fn poll_packages(&mut self, ctx: &egui::Context, toasts: &mut Toasts) {
        let panel = &mut self.packages;
        let answers: Vec<Answer> = panel.answers.iter().flat_map(|(_, rx)| rx.try_iter()).collect();
        for answer in answers {
            if let Task::Picture(path) = &answer.task {
                let texture = answer.picture.map(|image| ctx.load_texture(format!("package:{path}"), image, egui::TextureOptions::LINEAR));
                panel.pictures.insert(path.clone(), texture);
                continue;
            }
            panel.busy = false;
            match answer.state {
                Some(Ok(state)) => {
                    panel.state = Some(state);
                    panel.broken = None;
                }
                Some(Err(error)) => panel.broken = Some(error),
                None => {}
            }
            if matches!(answer.task, Task::Load | Task::Registry(_)) {
                panel.pictures.clear();
            }
            match (answer.result, &answer.task) {
                (Err(error), _) => {
                    toasts.error(t("packages.failed"));
                    panel.error = Some(error);
                }
                (Ok(()), Task::Add(_) | Task::AddFrom(_)) => toasts.success(t("packages.done_add")),
                (Ok(()), Task::Update(_)) => toasts.success(t("packages.done_update")),
                (Ok(()), Task::Remove(_)) => toasts.success(t("packages.done_remove")),
                _ => {}
            }
        }
        if panel.queue.is_empty() {
            return;
        }
        let game = &self.project.root;
        let (sender, _) = panel.answers.get_or_insert_with(|| {
            let (task_tx, task_rx) = mpsc::channel::<Task>();
            let (tx, rx) = mpsc::channel();
            let mut shop = Shop { game: game.clone(), pictures: PathBuf::new() };
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                for task in task_rx {
                    if tx.send(shop.work(task)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
            (task_tx, rx)
        });
        for task in panel.queue.drain(..) {
            // The thread lives as long as the panel.
            let _ = sender.send(task);
        }
    }
}

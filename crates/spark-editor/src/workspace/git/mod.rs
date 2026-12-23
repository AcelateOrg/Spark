//! The Git panel: what changed since the last commit, commits, branches, the server, and conflicts of a merge.
//!
//! There is no staging area: the ticked files go into the commit. Scenes and prefabs are shown and merged object by
//! object instead of line by line.

pub(super) mod run;
mod work;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use spark_scene::merge::{Change, Side, shown};

use self::run::{Answer, Commit, Detail, Entry, Git, Kind, Stages, Status, Task};
use super::Action;
use crate::i18n::{t, tf};
use crate::theme::{self, icon};

/// How often an open panel looks for changes made by other programs.
const LOOK: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Changes,
    History,
}

#[derive(Default)]
pub(super) struct GitPanel {
    status: Option<Status>,
    /// The first answer has come.
    looked: bool,
    last_look: Option<Instant>,
    waiting: usize,
    /// The task a person waits for.
    busy: Option<Task>,
    /// Tasks for the next frame.
    queue: Vec<Task>,
    answers: Option<(Sender<Task>, Receiver<Answer>)>,
    page: Page,
    /// Files that stay out of the next commit.
    left_out: BTreeSet<String>,
    message: String,
    error: Option<String>,
    /// The file or commit on the right side.
    shown: Option<(String, Option<String>)>,
    detail: Option<Detail>,
    commits: Vec<Commit>,
    commit: Option<String>,
    commit_files: Vec<Entry>,
    choices: HashMap<String, Side>,
    asked: Option<Entry>,
    branch_name: String,
    name: String,
    email: String,
    remote: String,
}

impl GitPanel {
    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref()
    }

    /// The file behind a path of the repository, spelled like the other files of the project.
    pub fn file(&self, project: &Path, path: &str) -> Option<PathBuf> {
        let status = self.status.as_ref()?;
        Some(path.strip_prefix(&status.prefix).map_or_else(|| status.root.join(path), |inside| project.join(inside)))
    }

    /// Colors of the project files that are not as they were committed.
    fn marks(&self, project: &Path) -> HashMap<PathBuf, Color32> {
        let files = self.status.iter().flat_map(|s| &s.files);
        files.filter_map(|f| Some((self.file(project, &f.path)?, look(f.kind).1))).collect()
    }

    /// Hands the waiting tasks to the worker thread.
    fn start(&mut self, folder: &Path, ctx: &egui::Context) {
        for task in std::mem::take(&mut self.queue) {
            if task.spoken() {
                if self.busy.is_some() {
                    continue;
                }
                self.busy = Some(task.clone());
                self.error = None;
            }
            let (sender, _) = self.answers.get_or_insert_with(|| {
                let (task_tx, task_rx) = mpsc::channel::<Task>();
                let (tx, rx) = mpsc::channel();
                let git = Git { folder: folder.to_owned() };
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    for task in task_rx {
                        if tx.send(git.work(task)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                });
                (task_tx, rx)
            });
            if sender.send(task).is_ok() {
                self.waiting += 1;
                self.last_look = Some(Instant::now());
            }
        }
    }

    /// Takes the answers: the finished tasks a person waited for, and whether files changed their state.
    fn poll(&mut self) -> (Vec<Answer>, bool) {
        let answers: Vec<Answer> = self.answers.iter().flat_map(|(_, rx)| rx.try_iter()).collect();
        let (mut done, mut changed) = (Vec::new(), false);
        for answer in answers {
            self.waiting = self.waiting.saturating_sub(1);
            self.looked |= answer.status.is_some();
            changed |= answer.status.as_ref().is_some_and(|s| *s != self.status);
            self.take(&answer);
            if answer.task.spoken() {
                self.busy = None;
                done.push(answer);
            }
        }
        (done, changed)
    }

    fn take(&mut self, answer: &Answer) {
        if let Some(status) = answer.status.as_ref().filter(|s| **s != self.status) {
            if let Some(text) = status.as_ref().and_then(|s| s.merging.clone())
                && self.message.trim().is_empty()
            {
                self.message = text;
            }
            self.status = status.clone();
        }
        let files = self.status.as_ref().map(|s| s.files.clone()).unwrap_or_default();
        self.left_out.retain(|p| files.iter().any(|f| f.path == *p));
        if let Err(e) = &answer.result {
            // A background look that fails says so only when there is nothing newer to say.
            if matches!(answer.task, Task::Pull | Task::Merge(_)) && files.iter().any(|f| f.kind == Kind::Conflict) {
                // Not a failure: the list shows what is left to decide.
                self.page = Page::Changes;
            } else if answer.task.spoken() || self.error.is_none() {
                self.error = Some(e.clone());
            }
        }
        if let Some(commits) = &answer.commits {
            self.commits = commits.clone();
        }
        match (&answer.task, &answer.detail) {
            (Task::Show { path, commit }, Some(Detail::Files(files))) if path.is_empty() && *commit == self.commit => {
                self.commit_files = files.clone();
            }
            (Task::Show { path, commit }, detail) if self.shown.as_ref() == Some(&(path.clone(), commit.clone())) => {
                self.detail = detail.clone();
            }
            (Task::Commit { .. }, _) if answer.result.is_ok() => {
                self.message.clear();
                self.left_out.clear();
                self.close();
            }
            (Task::Abort, _) => self.message.clear(),
            (Task::Resolve { .. } | Task::Take { .. } | Task::Settled(_), _) if answer.result.is_ok() => self.close(),
            _ => {}
        }
        if answer.task.spoken() && answer.result.is_ok() {
            let gone = |(path, commit): &(String, Option<String>)| commit.is_none() && !files.iter().any(|f| f.path == *path);
            if self.shown.as_ref().is_some_and(gone) {
                self.close();
            }
        }
    }

    fn close(&mut self) {
        self.shown = None;
        self.detail = None;
        self.choices.clear();
    }

    /// Files changed on the disk, or the window came back.
    pub fn touch(&mut self) {
        self.last_look = None;
    }

    /// Whether it is time to ask Git again.
    fn due(&self, visible: bool) -> bool {
        self.waiting == 0
            && self.queue.is_empty()
            && match self.last_look {
                None => true,
                Some(at) => visible && at.elapsed() > LOOK,
            }
    }

    fn open(&mut self, path: &str, commit: Option<String>, actions: &mut Vec<Action>) {
        let what = (path.to_owned(), commit.clone());
        if self.shown.as_ref() != Some(&what) {
            self.close();
            self.shown = Some(what);
        }
        actions.push(Action::Git(Task::Show { path: path.to_owned(), commit }));
    }

    /// Screenshot step: shows a file of the project.
    pub fn show_for_shot(&mut self, path: &str, actions: &mut Vec<Action>) {
        if path == "history" {
            self.page = Page::History;
            actions.push(Action::Git(Task::History));
        } else if !path.is_empty() {
            self.open(path, None, actions);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if !crate::os::has_git() {
            theme::empty_state(ui, icon::GIT, t("git.no_git"));
            return;
        }
        if !self.looked {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        }
        let Some(status) = self.status.clone() else {
            theme::empty_state(ui, icon::GIT, t("git.no_repository"));
            ui.vertical_centered(|ui| {
                if ui.add_enabled(self.busy.is_none(), theme::primary_button(t("git.init"))).clicked() {
                    actions.push(Action::Git(Task::Init));
                }
            });
            self.error_line(ui);
            return;
        };
        self.top(ui, &status, actions);
        self.error_line(ui);
        ui.separator();
        let left = (ui.available_width() * 0.36).clamp(180.0, 420.0);
        egui::Panel::left("git-list")
            .default_size(left)
            .size_range(180.0..=700.0)
            .frame(egui::Frame::new().inner_margin(egui::Margin { right: 6, ..Default::default() }))
            .show(ui, |ui| match self.page {
                Page::Changes => self.changes(ui, &status, actions),
                Page::History => self.history(ui, actions),
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 6, ..Default::default() }))
            .show(ui, |ui| self.right(ui, &status, actions));
        self.question(ui, actions);
    }

    fn error_line(&mut self, ui: &mut egui::Ui) {
        let Some(error) = self.error.clone() else { return };
        let mut close = false;
        ui.horizontal(|ui| {
            close = theme::icon_button_sized(ui, icon::CLOSE, false, t("git.hide"), 20.0).clicked();
            let line = error.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
            ui.add(egui::Label::new(RichText::new(line).color(theme::ERROR)).truncate()).on_hover_text(&error);
        });
        if close {
            self.error = None;
        }
    }

    fn top(&mut self, ui: &mut egui::Ui, status: &Status, actions: &mut Vec<Action>) {
        ui.horizontal_wrapped(|ui| {
            for (page, label) in [(Page::Changes, "git.changes"), (Page::History, "git.history")] {
                let count = status.files.len();
                let text = if page == Page::Changes && count > 0 { format!("{} ({count})", t(label)) } else { t(label).to_string() };
                if ui.selectable_label(self.page == page, text).clicked() && self.page != page {
                    self.page = page;
                    self.close();
                    if page == Page::History {
                        actions.push(Action::Git(Task::History));
                    }
                }
            }
            theme::divider(ui);
            self.branches(ui, status, actions);
            theme::divider(ui);
            let free = self.busy.is_none();
            let mut button = |ui: &mut egui::Ui, glyph, label: String, hint, enabled: bool, task| {
                ui.add_enabled_ui(free && enabled, |ui| {
                    if theme::command_button(ui, glyph, &label, false, hint).clicked() {
                        actions.push(Action::Git(task));
                    }
                });
            };
            let counted = |label: &str, n: u32| if n > 0 { format!("{label} ({n})") } else { label.to_string() };
            if status.has_remote {
                let merging = status.merging.is_some();
                let linked = !status.upstream.is_empty();
                button(ui, icon::IMPORT, counted(t("git.pull"), status.behind), t("git.pull_hint"), linked && !merging, Task::Pull);
                button(ui, icon::SEND, counted(t("git.push"), status.ahead), t("git.push_hint"), !status.branch.is_empty(), Task::Push);
                button(ui, icon::RELOAD, t("git.fetch").into(), t("git.fetch_hint"), true, Task::Fetch);
            } else {
                form_menu(ui, t("git.add_remote"), |ui| {
                    ui.label(t("git.remote_hint"));
                    ui.add(egui::TextEdit::singleline(&mut self.remote).hint_text("https://github.com/name/game.git").desired_width(300.0));
                    let url = self.remote.trim().to_string();
                    if ui.add_enabled(!url.is_empty() && !url.starts_with('-'), egui::Button::new(t("git.add"))).clicked() {
                        actions.push(Action::Git(Task::Remote(url)));
                        ui.close();
                    }
                });
            }
            if self.busy.is_some() {
                ui.spinner();
            }
        });
    }

    fn branches(&mut self, ui: &mut egui::Ui, status: &Status, actions: &mut Vec<Action>) {
        let name = if status.branch.is_empty() { t("git.detached") } else { &status.branch };
        ui.add_enabled_ui(self.busy.is_none(), |ui| {
            form_menu(ui, &format!("{}  {name}", icon::GIT), |ui| {
                ui.set_min_width(240.0);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for branch in status.branches.iter().chain(&status.remote_branches) {
                        let current = *branch == status.branch;
                        ui.horizontal(|ui| {
                            if ui.selectable_label(current, branch).clicked() && !current {
                                actions.push(Action::Git(Task::Switch(branch.clone())));
                                ui.close();
                            }
                            if !current && status.merging.is_none() {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let hint = tf("git.merge_hint", &[("from", branch), ("into", &name)]);
                                    if ui.small_button(t("git.merge")).on_hover_text(hint).clicked() {
                                        actions.push(Action::Git(Task::Merge(branch.clone())));
                                        ui.close();
                                    }
                                });
                            }
                        });
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.branch_name).hint_text(t("git.new_branch")).desired_width(160.0));
                    let name = self.branch_name.trim().replace(' ', "-");
                    if ui.add_enabled(!name.is_empty() && !name.starts_with('-'), egui::Button::new(t("git.create"))).clicked() {
                        actions.push(Action::Git(Task::Create(name)));
                        self.branch_name.clear();
                        ui.close();
                    }
                });
            });
        });
    }

    fn changes(&mut self, ui: &mut egui::Ui, status: &Status, actions: &mut Vec<Action>) {
        let conflicts = status.files.iter().filter(|f| f.kind == Kind::Conflict).count();
        // A shallow panel gives the room to the list.
        let rows = if ui.available_height() < 230.0 { 1 } else { 2 };
        let form = if status.anonymous { 112.0 } else { 70.0 } + rows as f32 * 16.0 - 16.0;
        let list = (ui.available_height() - form).max(40.0);
        egui::ScrollArea::vertical().id_salt("git-files").max_height(list).auto_shrink([false, false]).show(ui, |ui| {
            if status.files.is_empty() {
                theme::empty_state(ui, icon::CHECK, t("git.clean"));
            }
            for file in &status.files {
                self.file_row(ui, file, status.merging.is_some(), actions);
            }
        });
        if status.anonymous {
            ui.label(RichText::new(t("git.who")).small().color(theme::TEXT_DIM));
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 70.0) * 0.5;
                ui.add(egui::TextEdit::singleline(&mut self.name).hint_text(t("git.name")).desired_width(width));
                ui.add(egui::TextEdit::singleline(&mut self.email).hint_text(t("git.email")).desired_width(width));
                let (name, email) = (self.name.trim().to_string(), self.email.trim().to_string());
                if ui.add_enabled(!name.is_empty() && email.contains('@'), egui::Button::new(t("git.save"))).clicked() {
                    actions.push(Action::Git(Task::Identity { name, email }));
                }
            });
        }
        let hint = t("git.message");
        let height = 6.0 + rows as f32 * 16.0;
        egui::ScrollArea::vertical().id_salt("git-message").max_height(height).min_scrolled_height(height).show(ui, |ui| {
            ui.add(egui::TextEdit::multiline(&mut self.message).hint_text(hint).desired_rows(rows).desired_width(f32::INFINITY));
        });
        ui.horizontal(|ui| {
            let merging = status.merging.is_some();
            let chosen = |f: &&Entry| if merging { f.staged } else { !self.left_out.contains(&f.path) };
            let files: Vec<Entry> = status.files.iter().filter(chosen).cloned().collect();
            let ready = self.busy.is_none() && !status.anonymous && conflicts == 0 && !self.message.trim().is_empty();
            let label = if merging { t("git.finish_merge").to_string() } else { tf("git.commit", &[("count", &files.len())]) };
            let button = ui.add_enabled(ready && (merging || !files.is_empty()), theme::primary_button(label));
            let button = if conflicts > 0 { button.on_disabled_hover_text(t("git.conflicts_first")) } else { button };
            if button.clicked() {
                let message = self.message.trim().to_string();
                actions.push(Action::Git(Task::Commit { files, message, merging }));
            }
            if merging && ui.button(t("git.abort")).on_hover_text(t("git.abort_hint")).clicked() {
                actions.push(Action::Git(Task::Abort));
            }
        });
    }

    fn file_row(&mut self, ui: &mut egui::Ui, file: &Entry, merging: bool, actions: &mut Vec<Action>) {
        ui.push_id(&file.path, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                // A merge is committed as a whole, and without the edits that have nothing to do with it.
                let mut on = if merging { file.staged } else { !self.left_out.contains(&file.path) };
                let tick = ui.add_enabled(!merging, egui::Checkbox::without_text(&mut on));
                if tick.on_disabled_hover_text(t("git.merge_whole")).changed() {
                    if on {
                        self.left_out.remove(&file.path);
                    } else {
                        self.left_out.insert(file.path.clone());
                    }
                }
                let chosen = self.shown.as_ref().is_some_and(|(p, c)| *p == file.path && c.is_none());
                let row = entry_row(ui, file, chosen);
                if row.clicked() {
                    self.open(&file.path, None, actions);
                }
                row.context_menu(|ui| {
                    if ui.button(t("git.open_file")).clicked() {
                        actions.push(Action::GitOpen(file.path.clone()));
                        ui.close();
                    }
                    if !merging && ui.button(t("git.discard")).clicked() {
                        self.asked = Some(file.clone());
                        ui.close();
                    }
                });
            });
        });
    }

    fn history(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if self.commits.is_empty() {
            theme::empty_state(ui, icon::GIT, t("git.no_commits"));
            return;
        }
        let commits = std::mem::take(&mut self.commits);
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().id_salt("git-log").auto_shrink([false, false]).show_rows(ui, height, commits.len(), |ui, range| {
            for commit in &commits[range] {
                let chosen = self.commit.as_ref() == Some(&commit.hash);
                let button =
                    egui::Button::selectable(chosen, commit.text.as_str()).right_text(RichText::new(&commit.date).small()).truncate();
                let hint = format!("{}\n{}  ·  {}  ·  {}", commit.text, commit.author, commit.date, commit.short);
                if ui.add_sized([ui.available_width(), height], button).on_hover_text(hint).clicked() {
                    self.close();
                    self.commit = Some(commit.hash.clone());
                    self.commit_files.clear();
                    actions.push(Action::Git(Task::Show { path: String::new(), commit: self.commit.clone() }));
                }
            }
        });
        self.commits = commits;
    }

    fn right(&mut self, ui: &mut egui::Ui, status: &Status, actions: &mut Vec<Action>) {
        if self.page == Page::History {
            let Some(hash) = self.commit.clone() else {
                theme::empty_state(ui, icon::GIT, t("git.choose_commit"));
                return;
            };
            if self.shown.is_none() {
                if let Some(c) = self.commits.iter().find(|c| c.hash == hash) {
                    ui.label(RichText::new(&c.text).strong());
                    ui.label(RichText::new(format!("{}  ·  {}  ·  {}", c.author, c.date, c.short)).small().color(theme::TEXT_DIM));
                }
                let files = self.commit_files.clone();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for file in &files {
                        if entry_row(ui, file, false).clicked() {
                            self.open(&file.path, Some(hash.clone()), actions);
                        }
                    }
                });
                return;
            }
        }
        let Some((path, commit)) = self.shown.clone() else {
            theme::empty_state(ui, icon::FILE_TEXT, t("git.choose_file"));
            return;
        };
        let entry = status.files.iter().find(|f| f.path == path && commit.is_none()).cloned();
        ui.horizontal(|ui| {
            if commit.is_some() && theme::icon_button_sized(ui, icon::ARROW_LEFT, false, t("git.back"), 22.0).clicked() {
                self.close();
            }
            ui.add(egui::Label::new(RichText::new(&path).strong()).truncate());
            if let Some(entry) = entry.filter(|e| e.kind != Kind::Conflict) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // During a merge it would silently drop what the others did.
                    if status.merging.is_none() && ui.button(t("git.discard")).on_hover_text(t("git.discard_hint")).clicked() {
                        self.asked = Some(entry);
                    }
                    if ui.button(t("git.open_file")).clicked() {
                        actions.push(Action::GitOpen(path.clone()));
                    }
                });
            }
        });
        let Some(detail) = self.detail.clone() else {
            ui.spinner();
            return;
        };
        match detail {
            Detail::Text(text) => text_diff(ui, &text),
            Detail::Scene(changes) => scene_diff(ui, &changes),
            Detail::Binary(before, after) => {
                let size = |s: Option<u64>| s.map_or("-".to_string(), |s| format!("{:.1} KB", s as f64 / 1024.0));
                ui.label(tf("git.binary", &[("before", &size(before)), ("after", &size(after))]));
            }
            Detail::Conflict(stages) => self.conflict(ui, &path, &stages, actions),
            Detail::Files(_) => {}
        }
    }

    fn conflict(&mut self, ui: &mut egui::Ui, path: &str, stages: &Stages, actions: &mut Vec<Action>) {
        let free = self.busy.is_none();
        if run::scene(path)
            && let Some(merged) = run::joined(stages, &self.choices)
        {
            ui.label(tf("git.scene_conflict", &[("count", &merged.conflicts.len())]));
            let list = (ui.available_height() - 36.0).max(40.0);
            egui::ScrollArea::vertical().max_height(list).auto_shrink([false, true]).show(ui, |ui| {
                for c in &merged.conflicts {
                    let name = if c.node.is_some() { c.name.as_str() } else { t("git.whole_scene") };
                    ui.label(RichText::new(format!("{name}  ·  {}", place(&c.what))).strong()).on_hover_text(&c.what);
                    ui.horizontal_wrapped(|ui| {
                        let chosen = self.choices.get(&c.key).copied();
                        for (side, label, value) in [(Side::Ours, "git.ours", &c.ours), (Side::Theirs, "git.theirs", &c.theirs)] {
                            let text = match value {
                                None if c.what == "node" => t("git.deleted").to_string(),
                                Some(_) if c.what == "node" => t("git.kept").to_string(),
                                value => value.as_ref().map_or(t("git.nothing").to_string(), shown),
                            };
                            let mut short: String = text.chars().take(60).collect();
                            if short.len() < text.len() {
                                short.push('…');
                            }
                            if ui.selectable_label(chosen == Some(side), format!("{}: {short}", t(label))).on_hover_text(text).clicked() {
                                self.choices.insert(c.key.clone(), side);
                            }
                        }
                    });
                    ui.add_space(4.0);
                }
            });
            let open = merged.conflicts.iter().filter(|c| !self.choices.contains_key(&c.key)).count();
            ui.horizontal(|ui| {
                let button = ui.add_enabled(free && open == 0, theme::primary_button(t("git.apply")));
                if button.on_disabled_hover_text(tf("git.undecided", &[("count", &open)])).clicked() {
                    actions.push(Action::Git(Task::Resolve { path: path.into(), choices: self.choices.clone() }));
                }
                for (side, label) in [(Side::Ours, "git.all_ours"), (Side::Theirs, "git.all_theirs")] {
                    if ui.button(t(label)).clicked() {
                        self.choices = merged.conflicts.iter().map(|c| (c.key.clone(), side)).collect();
                    }
                }
            });
            return;
        }
        ui.label(t("git.text_conflict"));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(free, |ui| {
                for (side, label, there) in
                    [(Side::Ours, "git.take_ours", stages.ours.is_some()), (Side::Theirs, "git.take_theirs", stages.theirs.is_some())]
                {
                    let label = if there { t(label).to_string() } else { format!("{} ({})", t(label), t("git.deleted")) };
                    if ui.button(label).clicked() {
                        actions.push(Action::Git(Task::Take { path: path.into(), side }));
                    }
                }
                if ui.button(t("git.open_file")).clicked() {
                    actions.push(Action::GitOpen(path.into()));
                }
                if ui.button(t("git.settled")).on_hover_text(t("git.settled_hint")).clicked() {
                    actions.push(Action::Git(Task::Settled(path.into())));
                }
            });
        });
    }

    fn question(&mut self, ui: &egui::Ui, actions: &mut Vec<Action>) {
        use crate::theme::dialog::{self, Actions, Choice, Sheet};
        let Some(entry) = self.asked.clone() else { return };
        let text = if entry.kind == Kind::New { "git.discard_new" } else { "git.discard_body" };
        let sheet = Sheet::new(icon::WARN, t("git.discard"), 460.0).warning();
        let answer = sheet.show(ui.ctx(), egui::Id::new("git-discard"), |ui| {
            dialog::body(ui, 160.0, |ui| {
                ui.add(egui::Label::new(tf(text, &[("file", &entry.path)])).wrap());
            });
            Actions::new(t("git.discard")).show(ui)
        });
        match answer {
            None | Some(Choice::None) => {}
            Some(choice) => {
                self.asked = None;
                if matches!(choice, Choice::Primary) {
                    actions.push(Action::Git(Task::Discard(entry)));
                }
            }
        }
    }
}

/// A menu with a text field: a click into the field must not close it.
pub(super) fn form_menu(ui: &mut egui::Ui, label: &str, content: impl FnOnce(&mut egui::Ui)) {
    use egui::containers::menu::{MenuButton, MenuConfig};
    let config = MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    MenuButton::new(label).config(config).ui(ui, content);
}

/// Letter and color of a change.
fn look(kind: Kind) -> (&'static str, Color32) {
    match kind {
        Kind::New => ("+", theme::OK),
        Kind::Changed => ("M", theme::INFO),
        Kind::Renamed => ("R", theme::INFO),
        Kind::Deleted => ("−", theme::TEXT_DIM),
        Kind::Conflict => ("!", theme::ERROR),
    }
}

fn entry_row(ui: &mut egui::Ui, file: &Entry, chosen: bool) -> egui::Response {
    let (letter, color) = look(file.kind);
    ui.horizontal(|ui| {
        ui.allocate_ui(egui::vec2(12.0, 18.0), |ui| ui.label(RichText::new(letter).color(color).strong()));
        // A repository inside this one ends with a slash.
        let (folder, name) = file.path.trim_end_matches('/').rsplit_once('/').unwrap_or(("", &file.path));
        let button = egui::Button::selectable(chosen, RichText::new(name).color(color));
        let button = button.right_text(RichText::new(folder).small().color(theme::TEXT_FAINT)).truncate();
        let hint = file.from.as_ref().map_or(file.path.clone(), |from| format!("{from} -> {}", file.path));
        ui.add_sized([ui.available_width(), 20.0], button).on_hover_text(hint)
    })
    .inner
}

/// A field of a scene in the words of the inspector.
fn place(what: &str) -> String {
    match what {
        "node" => t("git.the_object").into(),
        "name" => t("property.name").into(),
        "parent" => t("git.parent").into(),
        "visible" => t("scene.visible").into(),
        "tags" => t("inspector.tags").into(),
        what => crate::scene::inspector::place_label(what),
    }
}

fn scene_diff(ui: &mut egui::Ui, changes: &[Change]) {
    if changes.is_empty() {
        ui.label(t("git.same_scene"));
        return;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let mut last: Option<&str> = None;
        for change in changes {
            match change {
                Change::Added { name, .. } => {
                    ui.label(RichText::new(format!("+  {name}")).color(theme::OK));
                    last = None;
                }
                Change::Removed { name, .. } => {
                    ui.label(RichText::new(format!("−  {name}")).color(theme::ERROR));
                    last = None;
                }
                Change::Changed { node, name, what, before, after } => {
                    let key = node.as_ref().map_or("", |n| n.as_str());
                    if last != Some(key) {
                        ui.label(RichText::new(if node.is_some() { name } else { t("git.whole_scene") }).strong());
                        last = Some(key);
                    }
                    let text = |v: &Option<_>| v.as_ref().map_or(t("git.nothing").to_string(), shown);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(14.0);
                        ui.label(RichText::new(place(what)).color(theme::TEXT_DIM)).on_hover_text(what);
                        ui.label(RichText::new(text(before)).color(theme::ERROR));
                        ui.label(RichText::new(icon::ARROW_RIGHT).color(theme::TEXT_FAINT));
                        ui.label(RichText::new(text(after)).color(theme::OK));
                    });
                }
            }
        }
    });
}

fn text_diff(ui: &mut egui::Ui, text: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, height, lines.len(), |ui, range| {
        for line in &lines[range] {
            let color = match line.as_bytes().first() {
                Some(b'+') => theme::OK,
                Some(b'-') => theme::ERROR,
                Some(b'@') => theme::INFO,
                _ => theme::TEXT_DIM,
            };
            ui.add(egui::Label::new(RichText::new(*line).monospace().color(color)).extend());
        }
    });
}

//! Moving and copying project files. A move is planned first: which references the engine's own asset rename will
//! rewrite, and which ones nothing can rewrite. The second kind is shown before anything happens. A failure half way
//! puts back what was already moved.

use std::path::{Component, Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui::{self, RichText};
use spark_project::assets::{kind_of, rename, validate::incoming_references};

use super::Action;
use super::dialogs::{moved, name_taken, rename_plain, valid_file_name};
use super::documents::Documents;
use crate::i18n::{t, tf};
use crate::theme::{self, icon};

/// `(file, line, what it names)`.
type Site = (String, u32, String);

#[derive(Default)]
struct Plan {
    /// References that will follow the file.
    follow: Vec<Site>,
    /// References that will not.
    broken: Vec<Site>,
    error: Option<String>,
}

pub(super) struct Item {
    from: PathBuf,
    to: PathBuf,
    /// Something with this name is there already.
    taken: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clash {
    Rename,
    Skip,
}

type Outcome = Result<Vec<(PathBuf, PathBuf)>, String>;

pub(super) struct Transfer {
    root: PathBuf,
    dir: PathBuf,
    copy: bool,
    items: Vec<Item>,
    clash: Clash,
    scan: Option<JoinHandle<Plan>>,
    plan: Option<Plan>,
    job: Option<JoinHandle<Outcome>>,
    done: Vec<(PathBuf, PathBuf)>,
    error: Option<String>,
    /// Move folders in one piece and leave every reference as it is.
    plain: bool,
}

fn game_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// Every file of a folder, without links.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", dir.display());
    for entry in std::fs::read_dir(dir).map_err(error)? {
        let entry = entry.map_err(error)?;
        let kind = entry.file_type().map_err(error)?;
        if kind.is_symlink() {
            return Err(tf("transfer.link", &[("name", &entry.path().display())]));
        }
        if kind.is_dir() {
            walk(&entry.path(), out)?;
        } else if !engine::file_tx::is_guard_name(&entry.file_name().to_string_lossy()) {
            out.push(entry.path());
        }
    }
    Ok(())
}

/// `sword.png` -> `sword 2.png`.
fn free_name(path: &Path) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let extension = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let base = match stem.rsplit_once(' ') {
        Some((left, n)) if !left.is_empty() && n.parse::<u32>().is_ok() => left.to_owned(),
        _ => stem,
    };
    (2..).map(|n| path.with_file_name(format!("{base} {n}{extension}"))).find(|p| p.symlink_metadata().is_err()).unwrap_or_default()
}

/// A script that loads its neighbours by relative paths stops finding them when it moves alone.
fn relative_loads(root: &Path, file: &Path, folder: Option<&Path>, out: &mut Vec<Site>) {
    let script = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("luau") || e.eq_ignore_ascii_case("lua"));
    let Some(text) = script.then(|| std::fs::read_to_string(file).ok()).flatten() else { return };
    for (n, line) in text.lines().enumerate() {
        for quote in ['"', '\''] {
            for part in line.split(quote).skip(1).step_by(2) {
                if !part.starts_with("./") && !part.starts_with("../") {
                    continue;
                }
                // Inside a folder that moves as a whole the neighbours come along.
                let target = file.parent().map(|dir| normal(&dir.join(part)));
                if folder.is_some_and(|folder| target.is_some_and(|t| t.starts_with(folder))) {
                    continue;
                }
                out.push((game_path(root, file), n as u32 + 1, part.to_owned()));
            }
        }
    }
}

fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            other => out.push(other),
        }
    }
    out
}

fn plan(root: &Path, items: &[(PathBuf, PathBuf)]) -> Plan {
    let mut plan = Plan::default();
    for (from, _) in items {
        let folder = from.is_dir().then_some(from.as_path());
        match incoming_references(root, Path::new(&game_path(root, from))) {
            Ok(rows) => {
                for row in rows {
                    let follows = kind_of(&row.2).is_some();
                    if follows { plan.follow.push(row) } else { plan.broken.push(row) }
                }
            }
            Err(e) => plan.error = Some(e),
        }
        let mut files = Vec::new();
        if folder.is_some() {
            if let Err(e) = walk(from, &mut files) {
                plan.error = Some(e);
            }
        } else {
            files.push(from.clone());
        }
        for file in &files {
            relative_loads(root, file, folder, &mut plan.broken);
        }
    }
    plan
}

/// One file, with the engine's own rename where the engine tracks references to such files.
fn move_file(root: &Path, from: &Path, to: &Path) -> Result<(), String> {
    let (old, new) = (game_path(root, from), game_path(root, to));
    if kind_of(&old).is_some() {
        return rename(root, &old, &new, false).map(|_| ());
    }
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    rename_plain(from, to)
}

/// Removes the folders that a file-by-file move emptied. A folder with anything left in it stays.
fn remove_empty(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|k| k.is_dir()) {
            remove_empty(&entry.path());
        }
    }
    // The engine's write locks are files too; alone they must not keep a folder alive.
    let rest: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    if rest.iter().all(|e| engine::file_tx::is_guard_name(&e.file_name().to_string_lossy())) {
        for guard in rest {
            let _ = std::fs::remove_file(guard.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

fn run_move(root: &Path, items: &[(PathBuf, PathBuf)], follow: &[Site], plain: bool) -> Outcome {
    let mut undo: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = (|| {
        for (from, to) in items {
            if name_taken(from, to) {
                return Err(tf("dialog.exists", &[("name", &game_path(root, to))]));
            }
            let linked = follow.iter().any(|(file, _, target)| {
                let inside = |p: &str| root.join(p).starts_with(from);
                // References within the folder stay right only when they are relative, and that is not known here.
                inside(target) || inside(file)
            });
            if from.is_dir() && linked && !plain {
                let mut files = Vec::new();
                walk(from, &mut files)?;
                files.sort();
                for file in files {
                    let target = moved(&file, from, to);
                    move_file(root, &file, &target)?;
                    undo.push((file, target));
                }
                remove_empty(from);
            } else if from.is_dir() {
                rename_plain(from, to)?;
                undo.push((from.clone(), to.clone()));
            } else {
                move_file(root, from, to)?;
                undo.push((from.clone(), to.clone()));
            }
        }
        Ok(())
    })();
    let Err(error) = result else { return Ok(items.to_vec()) };
    let mut left = Vec::new();
    for (from, to) in undo.into_iter().rev() {
        let back = if to.is_dir() { rename_plain(&to, &from) } else { move_file(root, &to, &from) };
        if back.is_err() {
            left.push(game_path(root, &to));
        }
    }
    for (_, to) in items {
        if to.is_dir() {
            remove_empty(to);
        }
    }
    Err(if left.is_empty() { error } else { format!("{error}\n{}", tf("transfer.not_restored", &[("files", &left.join(", "))])) })
}

fn run_copy(items: &[(PathBuf, PathBuf)]) -> Outcome {
    let copy = |from: &Path, to: &Path| -> Result<(), String> {
        if to.symlink_metadata().is_ok() {
            return Err(tf("dialog.exists", &[("name", &to.display())]));
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::copy(from, to).map(|_| ()).map_err(|e| format!("{}: {e}", from.display()))
    };
    let mut made = Vec::new();
    let result = (|| {
        for (from, to) in items {
            let mut files = Vec::new();
            if from.is_dir() {
                std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
                walk(from, &mut files)?;
            } else {
                files.push(from.clone());
            }
            for file in files {
                let target = moved(&file, from, to);
                copy(&file, &target)?;
                made.push(target);
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(items.to_vec()),
        Err(e) => {
            // Only files this copy created are taken away again.
            for file in made {
                let _ = std::fs::remove_file(file);
            }
            for (from, to) in items {
                if from.is_dir() {
                    remove_empty(to);
                }
            }
            Err(e)
        }
    }
}

impl Transfer {
    /// `None` when there is nothing to do (everything is already there).
    pub(super) fn new(root: &Path, files: Vec<PathBuf>, dir: PathBuf, copy: bool) -> Result<Option<Self>, String> {
        let mut items: Vec<Item> = Vec::new();
        // A folder and a file of it selected together: the folder already brings the file.
        let tops: Vec<&PathBuf> = files.iter().filter(|p| !files.iter().any(|other| other != *p && p.starts_with(other))).collect();
        if !dir.starts_with(root) {
            return Err(t("intake.destination").into());
        }
        for from in tops {
            if from == root || !from.starts_with(root) {
                return Err(t("transfer.outside").into());
            }
            if dir.starts_with(from) {
                return Err(t("transfer.into_itself").into());
            }
            let Some(name) = from.file_name() else { continue };
            if !copy && from.parent() == Some(root) && (name == spark_project::manifest::FILE || name == "main.luau") {
                return Err(tf("transfer.entry", &[("name", &name.to_string_lossy())]));
            }
            let to = dir.join(name);
            if to == *from && !copy {
                continue;
            }
            let taken = to.symlink_metadata().is_ok() || items.iter().any(|i| i.to == to);
            items.push(Item { from: from.clone(), to, taken });
        }
        if items.is_empty() {
            return Ok(None);
        }
        let mut out = Self {
            root: root.to_path_buf(),
            dir,
            copy,
            items,
            clash: Clash::Rename,
            scan: None,
            plan: copy.then(Plan::default),
            job: None,
            done: Vec::new(),
            error: None,
            plain: false,
        };
        if !copy {
            let (root, pairs) = (out.root.clone(), out.pairs());
            out.scan = std::thread::Builder::new().name("spark-move-plan".into()).spawn(move || plan(&root, &pairs)).ok();
        }
        Ok(Some(out))
    }

    pub(super) fn running(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn title(&self) -> &'static str {
        if self.copy { t("transfer.copy_title") } else { t("transfer.move_title") }
    }

    /// What was moved, once: the workspace follows with its open tabs.
    pub(super) fn take_moved(&mut self) -> Vec<(PathBuf, PathBuf)> {
        if self.copy { Vec::new() } else { std::mem::take(&mut self.done) }
    }

    fn pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut used: Vec<PathBuf> = Vec::new();
        let mut out = Vec::new();
        for item in &self.items {
            let mut to = item.to.clone();
            if item.taken {
                if self.clash == Clash::Skip {
                    continue;
                }
                to = free_name(&to);
                while used.contains(&to) {
                    let next = free_name(&to);
                    if next == to {
                        break;
                    }
                    to = next;
                }
            }
            used.push(to.clone());
            out.push((item.from.clone(), to));
        }
        out
    }

    /// Unsaved text of a moved file, or of a file whose references would be rewritten under the editor's feet.
    fn unsaved(&self, docs: &Documents, scene: Option<(&Path, bool)>) -> Option<String> {
        if self.copy {
            return None;
        }
        let touched = |path: &Path| {
            self.items.iter().any(|i| path.starts_with(&i.from))
                || self.plan.as_ref().is_some_and(|plan| plan.follow.iter().any(|(file, ..)| self.root.join(file) == path))
        };
        let doc = docs.iter().find(|doc| doc.requires_review() && touched(&doc.path)).map(|doc| doc.path.clone());
        let doc = doc.or_else(|| scene.filter(|(path, dirty)| *dirty && touched(path)).map(|(path, _)| path.to_owned()));
        doc.map(|path| game_path(&self.root, &path))
    }

    fn start(&mut self) {
        let (root, pairs, copy, plain) = (self.root.clone(), self.pairs(), self.copy, self.plain);
        let follow = self.plan.as_ref().map(|p| p.follow.clone()).unwrap_or_default();
        self.error = None;
        let work = move || if copy { run_copy(&pairs) } else { run_move(&root, &pairs, &follow, plain) };
        match std::thread::Builder::new().name("spark-move-files".into()).spawn(work) {
            Ok(job) => self.job = Some(job),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// `true` closes the sheet.
    pub(super) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        docs: &Documents,
        scene: Option<(&Path, bool)>,
        blocker: Option<&str>,
        actions: &mut Vec<Action>,
    ) -> bool {
        use crate::theme::dialog::{self, Actions, Choice};
        ui.label(
            RichText::new(tf("dialog.in_folder", &[("path", &format!("/{}", game_path(&self.root, &self.dir)))])).color(theme::TEXT_DIM),
        );
        if self.scan.as_ref().is_some_and(|job| !job.is_finished()) || self.job.as_ref().is_some_and(|job| !job.is_finished()) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if self.job.is_some() { t("transfer.working") } else { t("studio.scan") });
            });
            ui.ctx().request_repaint_after(Duration::from_millis(50));
            return false;
        }
        if let Some(scan) = self.scan.take() {
            self.plan = Some(scan.join().unwrap_or_else(|_| Plan { error: Some(t("studio.unreadable").into()), ..Default::default() }));
        }
        if let Some(job) = self.job.take() {
            match job.join().unwrap_or_else(|_| Err(t("intake.failed").into())) {
                Ok(done) => {
                    if let Some((_, to)) = done.first() {
                        actions.push(Action::Locate(to.clone()));
                    }
                    self.done = done;
                    return true;
                }
                Err(e) => self.error = Some(e),
            }
        }
        let clashes = self.items.iter().filter(|i| i.taken).count();
        let unsaved = self.unsaved(docs, scene);
        let quiet = self.plan.as_ref().is_some_and(|p| p.follow.is_empty() && p.broken.is_empty() && p.error.is_none());
        let ready = blocker.is_none() && unsaved.is_none();
        // Nothing to decide and nothing to warn about: do it.
        if quiet && ready && (clashes == 0 || self.copy && self.items.iter().all(|i| i.to == i.from)) && self.error.is_none() {
            self.start();
            ui.ctx().request_repaint();
            return false;
        }
        let empty = Plan::default();
        let plan = self.plan.as_ref().unwrap_or(&empty);
        dialog::body(ui, 340., |ui| {
            for item in self.items.iter().take(12) {
                let name = game_path(&self.root, &item.from);
                let color = if item.taken { theme::WARN } else { theme::TEXT };
                ui.add(egui::Label::new(RichText::new(format!("{}  {name}", icon::ARROW_RIGHT)).color(color)).truncate());
            }
            if self.items.len() > 12 {
                ui.weak(format!("… +{}", self.items.len() - 12));
            }
            if clashes > 0 {
                ui.add_space(6.);
                ui.colored_label(theme::WARN, tf("transfer.clash", &[("n", &clashes)]));
                ui.radio_value(&mut self.clash, Clash::Rename, t("transfer.keep_both"));
                ui.radio_value(&mut self.clash, Clash::Skip, t("transfer.skip"));
            }
            let mut list = |ui: &mut egui::Ui, rows: &[Site]| {
                for (file, line, target) in rows.iter().take(60) {
                    if ui.link(format!("{file}:{line}")).on_hover_text(target).clicked() {
                        actions.push(Action::OpenAt(file.into(), *line));
                    }
                }
                if rows.len() > 60 {
                    ui.weak(format!("… +{}", rows.len() - 60));
                }
            };
            if !plan.broken.is_empty() {
                ui.add_space(6.);
                ui.add(egui::Label::new(RichText::new(tf("transfer.broken", &[("n", &plan.broken.len())])).color(theme::WARN)).wrap());
                list(ui, &plan.broken);
            }
            if !plan.follow.is_empty() {
                ui.add_space(6.);
                let (key, color) = if self.plain { ("transfer.unfollowed", theme::WARN) } else { ("transfer.follow", theme::OK) };
                ui.add(egui::Label::new(RichText::new(tf(key, &[("n", &plan.follow.len())])).color(color)).wrap());
                list(ui, &plan.follow);
            }
            if let Some(e) = &plan.error {
                ui.add_space(6.);
                ui.add(egui::Label::new(RichText::new(format!("{}\n{e}", t("transfer.unknown"))).color(theme::WARN)).wrap());
            }
            if !self.copy {
                ui.weak(t("studio.incomplete"));
            }
            if let Some(name) = &unsaved {
                ui.add(egui::Label::new(RichText::new(tf("intake.dirty", &[("name", name)])).color(theme::ERROR)).wrap());
            }
            if let Some(e) = self.error.as_deref().or(blocker) {
                ui.add(egui::Label::new(RichText::new(e).color(theme::ERROR)).wrap());
            }
            if self.error.is_some() && self.items.iter().any(|i| i.from.is_dir()) {
                ui.checkbox(&mut self.plain, t("transfer.plain"));
            }
        });
        let label = if self.copy { t("transfer.copy_ok") } else { t("transfer.move_ok") };
        match Actions::new(label).enabled(ready && !self.pairs().is_empty()).show(ui) {
            Choice::Primary => {
                self.start();
                ui.ctx().request_repaint();
                false
            }
            Choice::Cancel => true,
            _ => false,
        }
    }
}

/// A script with the callbacks an object usually needs. The name of the file becomes the name of the module.
pub(super) fn script_template(name: &str) -> String {
    let mut module: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if module.is_empty() || module.starts_with(|c: char| c.is_ascii_digit()) {
        module.insert(0, 'M');
    }
    let module = module[..1].to_ascii_uppercase() + &module[1..];
    format!(
        "local {module} = {{}}\n\n{module}.props = {{\n    speed = 1,\n}}\n\nfunction {module}:start()\nend\n\n\
         function {module}:update(dt)\nend\n\nreturn {module}\n"
    )
}

pub(super) fn create_script(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let mut file = name.trim().to_owned();
    if !file.ends_with(".luau") && !file.ends_with(".lua") {
        file.push_str(".luau");
    }
    if !valid_file_name(&file) || file.starts_with('.') {
        return Err(t("dialog.bad_name").into());
    }
    let path = dir.join(&file);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    engine::file_tx::save(&path, None, script_template(&stem).as_bytes()).map_err(|e| e.to_string())?;
    Ok(path)
}

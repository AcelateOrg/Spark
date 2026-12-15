//! Explicit OS-file import. Nothing is written by a drop, a picker or a preview.
//! Check the complete batch first, and never infer and read a source file's siblings.
use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;
use spark_project::assets::{SKIP_DIRS, kind_of, standalone_model_source};

use super::Action;
use super::dialogs::valid_file_name;
use super::documents::Documents;
use crate::i18n::{t, tf};
use crate::theme::{self, icon};

const LIMIT_MIB: usize = 128;
const MAX_FILES: usize = 512;

struct Outcome {
    copied: usize,
    error: Option<String>,
}

pub(super) struct Batch {
    root: PathBuf,
    dir: PathBuf,
    files: Vec<PathBuf>,
    job: Option<JoinHandle<Outcome>>,
    error: Option<String>,
}

impl Batch {
    pub(super) fn new(root: &Path, dir: PathBuf, files: Vec<PathBuf>) -> Self {
        Self { root: root.into(), dir, files, job: None, error: None }
    }

    pub(super) fn running(&self) -> bool {
        self.job.is_some()
    }

    /// True closes the modal. A failed preflight keeps the list editable.
    pub(super) fn ui(&mut self, ui: &mut egui::Ui, docs: &Documents, blocker: Option<&str>, actions: &mut Vec<Action>) -> bool {
        use crate::theme::dialog::{self, Actions, Choice};
        let dest = self.dir.strip_prefix(&self.root).unwrap_or(&self.dir);
        let target = tf("dialog.in_folder", &[("path", &format!("/{}", dest.display()))]);
        ui.add(egui::Label::new(target).truncate()).on_hover_text(self.dir.display().to_string());
        if self.job.as_ref().is_some_and(|job| !job.is_finished()) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t("intake.copying"));
            });
            ui.ctx().request_repaint_after(Duration::from_millis(80));
            return false;
        }
        if let Some(job) = self.job.take() {
            let result = job.join().unwrap_or_else(|_| Outcome { copied: 0, error: Some(t("intake.failed").into()) });
            if result.copied > 0 {
                let Some(name) = self.files.first().and_then(|f| f.file_name()) else { return true };
                let first = self.dir.join(name);
                actions.push(Action::Locate(first.clone()));
                if self.files.len() == 1 && super::assets::kind(&first).is_some() {
                    actions.push(Action::OpenFile(first));
                }
                let done = tf("intake.done", &[("count", &result.copied), ("total", &self.files.len())]);
                if let Some(error) = result.error {
                    actions.push(Action::Toast(true, format!("{done} · {error}")));
                } else {
                    actions.push(Action::Toast(false, done));
                }
                return true;
            }
            self.error = result.error;
        }
        ui.add(egui::Label::new(tf("intake.limits", &[("count", &MAX_FILES), ("size", &LIMIT_MIB)])).wrap());
        if let Some(error) = blocker.or(self.error.as_deref()) {
            ui.add(egui::Label::new(egui::RichText::new(error).color(theme::ERROR)).truncate()).on_hover_text(error);
        }
        let mut remove = None;
        let row_height = ui.spacing().interact_size.y.max(ui.text_style_height(&egui::TextStyle::Body));
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            egui::ScrollArea::vertical()
                .id_salt("import-files")
                .max_height((dialog::body_height(ui, 424.0) - 76.0).max(row_height))
                .auto_shrink([false, true])
                .show_rows(ui, row_height, self.files.len(), |ui, rows| {
                    for i in rows {
                        let file = &self.files[i];
                        ui.push_id((i, file), |ui| {
                            ui.horizontal(|ui| {
                                if theme::icon_button_sized(ui, icon::CLOSE, false, t("intake.remove"), 24.0).clicked() {
                                    remove = Some(i);
                                }
                                let title = file.file_name().unwrap_or_default().to_string_lossy();
                                ui.add(egui::Label::new(title.as_ref()).truncate()).on_hover_text(file.display().to_string());
                            });
                        });
                    }
                });
        });
        ui.add(egui::Label::new(egui::RichText::new(t("intake.bundle")).small().color(theme::TEXT_DIM)).wrap());
        if let Some(i) = remove {
            self.files.remove(i);
            self.error = None;
            if self.files.is_empty() {
                return true;
            }
        }
        let label = tf("intake.confirm", &[("count", &self.files.len())]);
        let choice = Actions::new(&label).enabled(blocker.is_none() && !self.files.is_empty()).show(ui);
        if choice == Choice::Primary && blocker.is_none() {
            let root = self.root.clone();
            let dir = self.dir.clone();
            let files = self.files.clone();
            let opened: Vec<_> = docs.iter().map(|d| d.path.clone()).collect();
            self.error = None;
            match std::thread::Builder::new().name("spark-asset-copy".into()).spawn(move || {
                let mut copied = 0;
                let error = copy_files(&root, &dir, &files, &opened, &mut copied).err();
                Outcome { copied, error }
            }) {
                Ok(job) => {
                    self.job = Some(job);
                    ui.ctx().request_repaint();
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        choice == Choice::Cancel
    }
}

fn destination(root: &Path, dir: &Path) -> bool {
    let Ok(relative) = dir.strip_prefix(root) else { return false };
    if relative.components().any(|part| {
        let Component::Normal(name) = part else { return true };
        let Some(name) = name.to_str() else { return true };
        name.starts_with('.') || SKIP_DIRS.contains(&name)
    }) {
        return false;
    }
    dir.ancestors().take_while(|p| *p != root).all(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
        && dir.is_dir()
        && dir.canonicalize().is_ok_and(|p| root.canonicalize().is_ok_and(|r| p.starts_with(r)))
}

/// The exact bytes checked here are the bytes written. Don't parse a source twice or copy an
/// unbounded folder by accident. A late I/O conflict stops the batch and reports the committed prefix.
pub(super) fn copy_files(root: &Path, dir: &Path, files: &[PathBuf], opened: &[PathBuf], copied: &mut usize) -> Result<(), String> {
    if !destination(root, dir) {
        return Err(t("intake.destination").into());
    }
    if files.len() > MAX_FILES {
        return Err(t("intake.limit").into());
    }
    let mut names = HashSet::new();
    let mut staged = Vec::new();
    let mut room = LIMIT_MIB * 1024 * 1024;
    for file in files {
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| valid_file_name(n) && !n.starts_with('.'))
            .ok_or_else(|| t("dialog.bad_name").to_string())?;
        let unsupported = || tf("intake.unsupported", &[("name", &name)]);
        let kind = kind_of(name);
        let model =
            kind == Some("model") && file.extension().is_some_and(|e| e.eq_ignore_ascii_case("gltf") || e.eq_ignore_ascii_case("glb"));
        if !model && !matches!(kind, Some("texture" | "audio" | "font" | "video")) {
            return Err(unsupported());
        }
        let target = dir.join(name);
        if !names.insert(name.to_lowercase())
            || !matches!(target.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
            || opened.iter().any(|p| p == &target || cfg!(windows) && p.as_os_str().eq_ignore_ascii_case(target.as_os_str()))
        {
            return Err(tf("dialog.exists", &[("name", &name)]));
        }
        let read_error = |e: std::io::Error| format!("{name}: {e}");
        let meta = file.symlink_metadata().map_err(read_error)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(unsupported());
        }
        if meta.len() > room as u64 {
            return Err(t("intake.limit").into());
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        fs::File::open(file).map_err(read_error)?.take(room as u64 + 1).read_to_end(&mut bytes).map_err(read_error)?;
        if bytes.len() as u64 != meta.len() {
            return Err(tf("intake.changed", &[("name", &name)]));
        }
        if model && !standalone_model_source(&bytes) {
            return Err(unsupported());
        }
        room -= bytes.len();
        staged.push((target, bytes));
    }
    for (target, bytes) in staged {
        if !destination(root, dir) {
            return Err(t("intake.destination").into());
        }
        engine::file_tx::save(&target, None, &bytes).map_err(|e| e.to_string())?;
        *copied += 1;
    }
    Ok(())
}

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

struct Check {
    details: Vec<Result<u64, String>>,
}

pub(super) struct Batch {
    check: Option<JoinHandle<Check>>,
    details: Vec<Result<u64, String>>,
    copied: usize,
    root: PathBuf,
    dir: PathBuf,
    /// Source and its place below `dir`: a dropped folder keeps its structure.
    files: Vec<(PathBuf, PathBuf)>,
    /// Files inside dropped folders that the project cannot use.
    skipped: usize,
    job: Option<JoinHandle<Outcome>>,
    error: Option<String>,
}

fn supported(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let script = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("luau") || e.eq_ignore_ascii_case("lua"));
    script || kind_of(&name).is_some()
}

/// Files of a dropped folder, below a folder of the same name. Links and hidden folders are not followed.
fn expand(folder: &Path, below: &Path, depth: usize, out: &mut Vec<(PathBuf, PathBuf)>, skipped: &mut usize) {
    let mut entries: Vec<_> = fs::read_dir(folder).into_iter().flatten().flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let Ok(kind) = entry.file_type() else { continue };
        if out.len() > MAX_FILES || name.to_string_lossy().starts_with('.') || kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if depth < 12 {
                expand(&entry.path(), &below.join(&name), depth + 1, out, skipped);
            }
        } else if supported(&entry.path()) {
            out.push((entry.path(), below.join(&name)));
        } else {
            *skipped += 1;
        }
    }
}

impl Batch {
    pub(super) fn new(root: &Path, dir: PathBuf, sources: Vec<PathBuf>) -> Self {
        let mut files = Vec::new();
        let mut skipped = 0;
        for path in sources {
            let name = PathBuf::from(path.file_name().unwrap_or_default());
            if path.is_dir() {
                expand(&path, &name, 0, &mut files, &mut skipped);
            } else {
                files.push((path, name));
            }
        }
        Self { skipped, ..Self::checked(root, dir, files) }
    }

    fn checked(root: &Path, dir: PathBuf, files: Vec<(PathBuf, PathBuf)>) -> Self {
        let sources = files.clone();
        let target = dir.clone();
        let check = std::thread::Builder::new()
            .name("spark-import-check".into())
            .spawn(move || {
                let details = sources
                    .iter()
                    .take(MAX_FILES)
                    .map(|(p, place)| {
                        let mut room = LIMIT_MIB * 1024 * 1024;
                        let (_, bytes) = stage(p, place, &target, &mut HashSet::new(), &[], &mut room)?;
                        Ok(bytes.len() as u64)
                    })
                    .collect();
                Check { details }
            })
            .ok();
        Self { root: root.into(), dir, files, skipped: 0, job: None, error: None, check, details: Vec::new(), copied: 0 }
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
            self.copied = result.copied;
            self.error = result.error;
        }
        if self.copied > 0 {
            ui.strong(tf("intake.done", &[("count", &self.copied), ("total", &self.files.len())]));
            if let Some(error) = &self.error {
                ui.colored_label(theme::WARN, error);
            }
            let mut selected = None;
            dialog::body(ui, 300., |ui| {
                ui.weak(t("studio.import_result"));
                for (_, place) in self.files.iter().take(self.copied) {
                    let path = self.dir.join(place);
                    let label = path.strip_prefix(&self.root).unwrap_or(&path).display().to_string();
                    if ui.link(label).clicked() {
                        selected = Some(path);
                    }
                }
            });
            let choice = Actions::new(t("studio.inspect_import")).discard(t("dialog.done")).required().show(ui);
            if choice == Choice::Primary && selected.is_none() {
                selected = self.files.first().map(|(_, place)| self.dir.join(place));
            }
            if let Some(path) = selected {
                actions.push(Action::Locate(path.clone()));
                if super::assets::kind(&path).is_some() {
                    actions.push(Action::OpenFile(path));
                    actions.push(Action::ShowTab(super::Tab::Inspector));
                }
                return true;
            }
            return choice == Choice::Secondary;
        }
        if self.check.as_ref().is_some_and(|job| !job.is_finished()) {
            ui.spinner();
            ui.weak(t("studio.scan"));
            ui.ctx().request_repaint_after(Duration::from_millis(60));
            return false;
        }
        if let Some(job) = self.check.take()
            && let Ok(result) = job.join()
        {
            self.details = result.details;
        }
        let mut names = HashSet::new();
        let mut total = 0_u64;
        let issues = self
            .files
            .iter()
            .enumerate()
            .map(|(i, (_, name))| {
                if !names.insert(name.to_string_lossy().to_lowercase()) || docs.get(&self.dir.join(name)).is_some() {
                    return Some(tf("dialog.exists", &[("name", &name.to_string_lossy())]));
                }
                match self.details.get(i) {
                    Some(Ok(size)) => {
                        total += size;
                        None
                    }
                    Some(Err(message)) => Some(message.clone()),
                    None => Some(t("intake.limit").to_string()),
                }
            })
            .collect::<Vec<_>>();
        if self.skipped > 0 {
            ui.colored_label(theme::WARN, tf("intake.skipped", &[("n", &self.skipped)]));
        }
        let oversize = total > LIMIT_MIB as u64 * 1024 * 1024 || self.files.len() > MAX_FILES;
        if oversize {
            ui.colored_label(theme::WARN, t("intake.limit"));
        }
        theme::panel_header(
            ui,
            icon::IMPORT,
            t("sections.import"),
            &format!("{} / {MAX_FILES}", self.files.len()),
            if oversize { theme::WARN } else { theme::INFO },
        );
        let capacity = total as f32 / (LIMIT_MIB as f32 * 1024. * 1024.);
        ui.add(egui::ProgressBar::new(capacity.min(1.)).desired_width(ui.available_width()).desired_height(4.).fill(if oversize {
            theme::WARN
        } else {
            theme::INFO
        }));
        ui.add(
            egui::Label::new(
                egui::RichText::new(tf("intake.limits", &[("count", &MAX_FILES), ("size", &LIMIT_MIB)])).color(theme::TEXT_DIM).small(),
            )
            .wrap(),
        );
        if let Some(error) = blocker.or(self.error.as_deref()) {
            ui.add(egui::Label::new(egui::RichText::new(error).color(theme::ERROR)).truncate()).on_hover_text(error);
        }
        let mut remove = None;
        let row_height = ui.spacing().interact_size.y.max(ui.text_style_height(&egui::TextStyle::Body));
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            egui::ScrollArea::vertical()
                .id_salt("import-files")
                .max_height((dialog::body_height(ui, 424.0) - 114.0).max(row_height))
                .auto_shrink([false, true])
                .show_rows(ui, row_height, self.files.len(), |ui, rows| {
                    for i in rows {
                        let (file, place) = &self.files[i];
                        ui.push_id((i, file), |ui| {
                            ui.horizontal(|ui| {
                                if theme::icon_button_sized(ui, icon::CLOSE, false, t("intake.remove"), 24.0).clicked() {
                                    remove = Some(i);
                                }
                                let (glyph, ink) = super::explorer::path_icon(file);
                                theme::symbol_label(ui, glyph, 16., ink);
                                let title = place.to_string_lossy().replace('\\', "/");
                                if let Some(reason) = &issues[i] {
                                    if ui.small_button(t("studio.skip")).clicked() {
                                        remove = Some(i);
                                    }
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(format!("{title} · {reason}")).color(theme::WARN)).truncate(),
                                    )
                                    .on_hover_text(reason);
                                } else {
                                    let kb = self.details[i].as_ref().copied().unwrap_or_default().div_ceil(1024);
                                    ui.add(egui::Label::new(format!("{title}  ·  {kb} KiB")).truncate())
                                        .on_hover_text(file.display().to_string());
                                }
                            });
                        });
                    }
                });
        });
        ui.add(egui::Label::new(egui::RichText::new(t("intake.bundle")).small().color(theme::TEXT_DIM)).wrap());
        if let Some(i) = remove {
            self.files.remove(i);
            if i < self.details.len() {
                let _ = self.details.remove(i);
            }
            if self.files.len() == MAX_FILES && self.details.len() < self.files.len() {
                *self = Self::checked(&self.root, self.dir.clone(), std::mem::take(&mut self.files));
                return false;
            }
            self.error = None;
            if self.files.is_empty() {
                return true;
            }
        }
        let label = tf("intake.confirm", &[("count", &self.files.len())]);
        let ready = blocker.is_none() && !self.files.is_empty() && !oversize && !issues.iter().any(Option::is_some);
        let choice = Actions::new(&label).enabled(ready).show(ui);
        if choice == Choice::Primary && ready {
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
pub(super) fn copy_files(
    root: &Path,
    dir: &Path,
    files: &[(PathBuf, PathBuf)],
    opened: &[PathBuf],
    copied: &mut usize,
) -> Result<(), String> {
    if !destination(root, dir) {
        return Err(t("intake.destination").into());
    }
    if files.len() > MAX_FILES {
        return Err(t("intake.limit").into());
    }
    let mut names = HashSet::new();
    let mut staged = Vec::new();
    let mut room = LIMIT_MIB * 1024 * 1024;
    for (file, place) in files {
        let (target, bytes) = stage(file, place, dir, &mut names, opened, &mut room)?;
        staged.push((target, bytes));
    }
    for (target, bytes) in staged {
        if !destination(root, dir) {
            return Err(t("intake.destination").into());
        }
        if let Some(folder) = target.parent().filter(|p| *p != dir) {
            fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
            if !destination(root, folder) {
                return Err(t("intake.destination").into());
            }
        }
        engine::file_tx::save(&target, None, &bytes).map_err(|e| e.to_string())?;
        *copied += 1;
    }
    Ok(())
}

fn stage(
    file: &Path,
    place: &Path,
    dir: &Path,
    names: &mut HashSet<String>,
    opened: &[PathBuf],
    room: &mut usize,
) -> Result<(PathBuf, Vec<u8>), String> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| valid_file_name(n) && !n.starts_with('.'))
        .ok_or_else(|| t("dialog.bad_name").to_string())?;
    let unsupported = || tf("intake.unsupported", &[("name", &name)]);
    let kind = kind_of(name);
    let model = kind == Some("model") && file.extension().is_some_and(|e| e.eq_ignore_ascii_case("gltf") || e.eq_ignore_ascii_case("glb"));
    let script = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("luau") || e.eq_ignore_ascii_case("lua"));
    let plain =
        matches!(kind, Some("texture" | "audio" | "font" | "video" | "shader" | "scene" | "prefab" | "data" | "tilemap" | "tileset"));
    let fbx = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("fbx"));
    if !model && !script && !plain && !fbx && !engine::blend::is_blend(file) {
        return Err(unsupported());
    }
    if place.components().any(|c| !matches!(c, Component::Normal(part) if part.to_str().is_some_and(valid_file_name))) {
        return Err(t("dialog.bad_name").into());
    }
    let target = dir.join(place);
    if !names.insert(place.to_string_lossy().to_lowercase())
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
    if meta.len() > *room as u64 {
        return Err(t("intake.limit").into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(file).map_err(read_error)?.take(*room as u64 + 1).read_to_end(&mut bytes).map_err(read_error)?;
    if bytes.len() as u64 != meta.len() {
        return Err(tf("intake.changed", &[("name", &name)]));
    }
    if model && !standalone_model_source(&bytes) {
        return Err(unsupported());
    }
    *room -= bytes.len();
    Ok((target, bytes))
}

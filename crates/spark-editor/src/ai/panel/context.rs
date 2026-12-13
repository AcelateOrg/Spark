//! Spark Lens: the same explicit, editable context from Inspector, Script and Problems.
//! A click prepares a local draft. There is deliberately no transport or file access here.

use std::path::Path;

use crate::i18n::{t, tf};
use crate::scene::document::SceneDocument;
use eframe::egui;

#[derive(Default)]
pub(crate) struct Lens {
    pub scene: Option<Anchor>,
    pub script: Option<Anchor>,
    pub problems: usize,
    pub checking: bool,
    pub playing: bool,
    pub external: bool,
    pub blocked: Option<&'static str>,
    pub last_check: Option<(bool, u64, u64)>,
    pub dirty: bool,
    /// The composer targets another conversation, not the current provider's transcript.
    pub new_provider: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub label: String,
    pub draft: String,
    /// Checked only at send time, never in the per-frame UI.
    pub source: Option<String>,
}

fn inline(value: &str) -> String {
    value.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect()
}

pub(crate) fn scene_anchor(doc: &SceneDocument) -> Option<Anchor> {
    let path = inside(doc.root(), doc.path())?;
    if let Some(id) = doc.primary() {
        let name = inline(&doc.name(id));
        let label = if name.is_empty() { id.to_string() } else { name };
        let ids = inline(id.as_ref());
        let draft = tf("ai.object_ref", &[("name", &label), ("ids", &ids), ("scene", &path)]);
        Some(Anchor { label, draft, source: Some(path) })
    } else {
        let label = path.rsplit('/').next().unwrap_or(&path).to_string();
        Some(Anchor { label, draft: tf("ai.scene_ref", &[("scene", &path)]), source: Some(path) })
    }
}

fn inside(root: &Path, path: &Path) -> Option<String> {
    let relative = if path.is_absolute() { path.strip_prefix(root).ok()? } else { path };
    if !relative.components().all(|c| matches!(c, std::path::Component::Normal(p) if !p.to_string_lossy().starts_with('.'))) {
        return None;
    }
    let text = relative.to_str()?;
    if text.is_empty() || text.contains(':') || text.chars().any(char::is_control) || (!cfg!(windows) && text.contains('\\')) {
        return None;
    }
    Some(text.replace('\\', "/"))
}

pub(crate) fn script_anchor(root: &Path, file: &Path, line: usize) -> Option<Anchor> {
    let path = inside(root, file)?;
    let line = line.max(1);
    let label = format!("{}:{line}", path.rsplit('/').next()?);
    Some(Anchor { label, draft: tf("ai.script_ref", &[("path", &path), ("line", &line)]), source: Some(path) })
}

// One-frame, project-scoped mailbox: panel widgets do not own or borrow the workspace.
// temp is not persisted to settings. An old request can never appear in another project.
fn id(root: &Path) -> egui::Id {
    egui::Id::new(("spark-lens-request", root))
}

fn queue(ui: &egui::Ui, root: &Path, draft: Anchor) {
    ui.ctx().data_mut(|data| data.insert_temp(id(root), draft));
    ui.ctx().request_repaint();
}

pub(crate) fn take_request(ctx: &egui::Context, root: &Path) -> Option<Anchor> {
    ctx.data_mut(|data| data.remove_temp::<Anchor>(id(root))).filter(|value| !value.draft.is_empty())
}

pub(crate) fn ask_selection(ui: &egui::Ui, doc: &SceneDocument) {
    if let Some(anchor) = scene_anchor(doc) {
        queue(ui, doc.root(), anchor);
    }
}

pub(crate) fn ask_script(ui: &egui::Ui, root: &Path, file: &Path, line: usize) {
    if let Some(anchor) = script_anchor(root, file, line) {
        queue(ui, root, anchor);
    }
}

/// Only reached from the explicit selection menu. Queue an editable draft,
/// never a provider request, and keep the excerpt limited to the selected bytes.
pub(crate) fn ask_fragment(ui: &egui::Ui, root: &Path, file: &Path, line: usize, fragment: &str) {
    if fragment.is_empty() || fragment.len() > 16 * 1024 {
        return;
    }
    if let Some(anchor) = script_anchor(root, file, line) {
        let quoted = fragment.split('\n').map(|s| format!("    {s}")).collect::<Vec<_>>().join("\n");
        queue(ui, root, Anchor { draft: format!("{}\n\n{quoted}", anchor.draft), ..anchor });
    }
}

pub(crate) fn ask_problem(ui: &egui::Ui, root: &Path, file: Option<&str>, line: Option<u32>) {
    // Diagnostic text can contain third-party payloads, absolute paths and raw logs.
    // Send nothing; put only a project-relative source location in the user's draft.
    let source = file.and_then(|path| inside(root, Path::new(path)));
    let draft = if let Some(path) = &source {
        let place = line.map_or_else(|| path.clone(), |n| format!("{path}:{n}"));
        tf("ai.problem_ref", &[("place", &place)])
    } else {
        t("ai.example_3").to_string()
    };
    queue(ui, root, Anchor { label: t("tab.problems").to_string(), draft, source });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asking_about_a_line_is_local_project_scoped_and_consumed_once() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join("spark-lens-A");
        let other = std::env::temp_dir().join("spark-lens-B");
        let script = root.join("src").join("lever.luau");
        assert!(script_anchor(&other, &script, 9).is_none());
        assert!(script_anchor(&root, Path::new("../private"), 1).is_none());
        ctx.run_ui(egui::RawInput::default(), |ui| ask_script(ui, &root, &script, 9)).textures_delta.clear();
        assert!(take_request(&ctx, &other).is_none());
        let draft = take_request(&ctx, &root).unwrap().draft;
        assert!(draft.contains("src/lever.luau:9"));
        assert!(!draft.contains("spark-lens-A"));
        assert!(take_request(&ctx, &root).is_none());
        let text = "local idle = true\n-- Привет";
        ctx.run_ui(egui::RawInput::default(), |ui| ask_fragment(ui, &root, &script, 9, text)).textures_delta.clear();
        let draft = take_request(&ctx, &root).unwrap().draft;
        assert!(draft.contains("src/lever.luau:9") && draft.contains("    local idle = true\n    -- Привет"));
        assert!(take_request(&ctx, &root).is_none());
    }
}

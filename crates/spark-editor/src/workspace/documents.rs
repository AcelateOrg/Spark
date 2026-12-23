//! Open files and the code editor widget (syntax highlighting, line numbers, go-to-line).

mod api;
mod context;
mod index;
mod module_nav;
mod navigation;
mod picker;
mod text_layout;

pub(super) use context::inspector_ui;
pub(super) use navigation::{edit_menu, toolbar};

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, FontId, RichText, TextBuffer, text::LayoutJob};
use engine::file_tx::{self, Revision};
use spark_project::import_profile::{self, ImportProfile};

use super::ImportPin;
use super::debugger::{ScriptDebugger, expression_at, paint_mark};
use super::file_view::{FileView, view_of};
use super::tilemap::{TileEditor, is_map};
use crate::drafts::{Drafts, SceneDraft, SceneDraftKind};
use crate::i18n::{t, tf};
use crate::syntax::{self, Lang};
use crate::theme;

/// Files bigger than this are not opened as text.
const MAX_TEXT_FILE: u64 = 8 * 1024 * 1024;
const MAX_PROFILE: u64 = import_profile::MAX_PROFILE_BYTES;

fn is_profile(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == import_profile::FILE)
}

pub struct Document {
    pub path: PathBuf,
    pub text: String,
    /// Text and line endings of the accepted disk revision. A missing or binary
    /// file cannot match the editor buffer after an explicit "keep mine".
    saved: Option<(String, bool)>,
    pub lang: Lang,
    /// The file used `\r\n`: kept on save (the editor works with `\n`).
    crlf: bool,
    /// Exact bytes on which this edit is based, including a restored draft's original revision.
    disk_revision: Option<Revision>,
    /// Changed on disk while it had unsaved edits: ask what to keep.
    pub conflict: bool,
    /// Unsaved text of an earlier session that ended without saving: offered above the editor.
    draft: Option<SceneDraft>,
    /// Ownership lasts for one tab, not for every future editor of the same path.
    draft_slot: SceneDraftKind,
    /// Scroll to / put the cursor on this line (1-based) on the next frame.
    pub goto: Option<u32>,
    /// 1-based cursor line / column (status bar).
    pub cursor: (usize, usize),
    navigation: navigation::Navigation,
    highlight: Option<(u64, Arc<egui::Galley>)>,
    layout: text_layout::Cache,
    tiles: Option<Box<TileEditor>>,
    view: Option<Box<dyn FileView>>,
    json_history: JsonHistory,
}

/// egui retains whole-file undo points by path, including across reloads.
/// A read-only trip to the canvas preserves JSON undo; a stroke must not let
/// the next JSON undo put back the pre-paint copy of the entire map.
enum JsonHistory {
    Fresh,
    Editing,
    Canvas(Revision),
}

impl JsonHistory {
    fn leave_text(&mut self, text: &str) {
        if matches!(self, Self::Editing) {
            *self = Self::Canvas(Revision::of(text.as_bytes()));
        }
    }

    fn enter_text(&mut self, ctx: &egui::Context, id: egui::Id, text: &str) {
        let stale = match self {
            Self::Fresh => true,
            Self::Editing => false,
            Self::Canvas(snapshot) => *snapshot != Revision::of(text.as_bytes()),
        };
        if stale && let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
            state.clear_undoer();
            state.cursor.set_char_range(None);
            state.store(ctx, id);
        }
        *self = Self::Editing;
    }
}

fn editable_text(raw: String) -> (String, bool) {
    let crlf = raw.contains("\r\n");
    (if crlf { raw.replace("\r\n", "\n") } else { raw }, crlf)
}

impl Document {
    /// Older script-only games can create their first manifest from either
    /// the text editor or Project Settings. A watcher reload remains strict.
    pub(super) fn open_requested(path: &Path) -> Result<Self, String> {
        if path.file_name().is_some_and(|name| name == spark_project::manifest::FILE) {
            match std::fs::symlink_metadata(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::loaded(path, String::new(), None)),
                Err(error) => return Err(error.to_string()),
                Ok(metadata) if !metadata.is_file() => return Err(t("project_options.regular_file").into()),
                Ok(_) => {}
            }
        }
        Self::load(path)
    }

    pub(super) fn disk_version(&self) -> Option<Revision> {
        self.disk_revision
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let meta = if is_profile(path) {
            match std::fs::symlink_metadata(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // A clean in-memory starting point, not permission to replace a file
                    // another program may create before the user's first Save.
                    let header = format!("format_version = {}\n", import_profile::FORMAT_VERSION);
                    return Ok(Self::loaded(path, header, None));
                }
                Err(e) => return Err(e.to_string()),
                Ok(meta) if !meta.is_file() || meta.len() > MAX_PROFILE => return Err(t("asset.profile_invalid_file").into()),
                Ok(meta) => meta,
            }
        } else {
            std::fs::metadata(path).map_err(|e| e.to_string())?
        };
        if meta.len() > MAX_TEXT_FILE {
            return Err(tf("editor.too_big", &[("size", &(meta.len() / 1024 / 1024))]));
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let disk_revision = Some(Revision::of(&bytes));
        let raw = String::from_utf8(bytes).map_err(|_| t("editor.not_text").to_string())?;
        Ok(Self::loaded(path, raw, disk_revision))
    }

    fn loaded(path: &Path, raw: String, disk_revision: Option<Revision>) -> Self {
        let (text, crlf) = editable_text(raw);
        Self {
            path: path.to_path_buf(),
            saved: Some((text.clone(), crlf)),
            text,
            lang: Lang::from_path(path),
            crlf,
            disk_revision,
            conflict: false,
            draft: None,
            draft_slot: SceneDraftKind::text_tab(),
            goto: None,
            cursor: (1, 1),
            navigation: navigation::Navigation::default(),
            highlight: None,
            layout: Default::default(),
            tiles: is_map(path).then(Box::default),
            view: view_of(path),
            json_history: JsonHistory::Fresh,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.saved.as_ref().is_none_or(|(text, crlf)| &self.text != text || self.crlf != *crlf)
    }

    pub(super) fn has_recovery(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn requires_review(&self) -> bool {
        self.is_dirty() || self.conflict
    }

    /// A glTF preview and the editable JSON source may both be open.
    pub(super) fn import_source_pending(&self) -> bool {
        self.requires_review() || self.draft.is_some()
    }

    pub(super) fn profile_blocker(&self) -> Option<&'static str> {
        if self.conflict {
            Some(t("editor.conflict"))
        } else if self.draft.is_some() {
            Some(t("asset.profile_recovery"))
        } else if self.text.len() > MAX_PROFILE as usize {
            Some(t("asset.profile_invalid_file"))
        } else {
            None
        }
    }

    /// Merge just one rule into the current buffer, never a cached/disk copy.
    /// Even a same-frame change in another dock must not silently replace a new rule.
    pub(super) fn edit_import_rule(&mut self, key: &str, expected: ImportPin, next: ImportPin) -> Result<(), String> {
        debug_assert!(is_profile(&self.path));
        if let Some(reason) = self.profile_blocker() {
            return Err(reason.to_owned());
        }
        if !file_tx::read_revision(&self.path).is_ok_and(|current| current == self.disk_revision) {
            if self.is_dirty() || !self.reload() {
                self.conflict = true;
            }
            return Err(t("asset.profile_stale").into());
        }
        if !expected.matches(&ImportProfile::parse(&self.text)?, key) {
            return Err(t("asset.profile_stale").into());
        }
        let updated = match next {
            ImportPin::Texture(Some(rule)) => import_profile::with_texture_rule(&self.text, key, rule)?,
            ImportPin::Texture(None) => import_profile::without_texture_rule(&self.text, key)?,
            ImportPin::Model(Some(rule)) => import_profile::with_model_rule(&self.text, key, rule)?,
            ImportPin::Model(None) => import_profile::without_model_rule(&self.text, key)?,
        };
        let updated = editable_text(updated).0;
        let extra_cr = if self.crlf { updated.matches('\n').count() } else { 0 };
        if updated.len() + extra_cr > MAX_PROFILE as usize {
            return Err(t("asset.profile_invalid_file").into());
        }
        self.text = updated;
        self.json_history = JsonHistory::Fresh;
        Ok(())
    }

    pub(super) fn set_text_view(&mut self, as_text: bool) {
        if let Some(tiles) = &mut self.tiles {
            if !as_text {
                // A keyboard undo can run before the first canvas frame.
                self.json_history.leave_text(&self.text);
            }
            tiles.as_text = as_text;
        }
        if let Some(view) = &mut self.view {
            if !as_text {
                self.json_history.leave_text(&self.text);
            }
            view.set_as_text(as_text);
        }
    }

    pub(super) fn tiles_loading(&self) -> bool {
        self.tiles.as_deref().is_some_and(TileEditor::loading)
    }

    /// Shown as a picture to edit and not as text: a tile map, an interface or a data table.
    pub(super) fn is_visual(&self) -> bool {
        self.tiles.as_deref().is_some_and(|tiles| !tiles.as_text) || self.view_badge().is_some()
    }

    /// Icon and name of what the file is shown as.
    pub(super) fn view_badge(&self) -> Option<(&'static str, &'static str)> {
        self.view.as_deref().filter(|view| !view.as_text()).map(FileView::badge)
    }

    pub(super) fn select_element(&mut self, id: &str) {
        if let Some(view) = &mut self.view {
            view.select(id, &self.text);
        }
    }

    pub(super) fn files_changed(&mut self, changes: &std::collections::HashSet<PathBuf>) {
        if let Some(tiles) = &mut self.tiles {
            tiles.files_changed(changes);
        }
        if let Some(view) = &mut self.view {
            view.files_changed();
        }
    }

    pub(super) fn tile_panels(&mut self, ui: &mut egui::Ui, inspector: bool) {
        if let Some(tiles) = &mut self.tiles {
            tiles.panel(ui, inspector);
        }
        if let Some(view) = &mut self.view {
            view.panel(ui, inspector, &mut self.text);
        }
    }

    pub(super) fn tile_history(&mut self, redo: bool) {
        if let Some(tiles) = self.tiles.as_mut().filter(|v| !v.as_text) {
            tiles.history(redo, &mut self.text);
        }
        if let Some(view) = self.view.as_mut().filter(|v| !v.as_text()) {
            view.history(redo, &mut self.text);
        }
    }

    fn text_for_disk(&self) -> Cow<'_, str> {
        if self.crlf { Cow::Owned(self.text.replace('\n', "\r\n")) } else { Cow::Borrowed(&self.text) }
    }

    pub fn offer_draft(&mut self, drafts: &Drafts) {
        if !self.is_dirty() && self.draft.is_none() {
            self.draft = drafts.read_scene(&self.path, self.draft_slot, self.disk_revision);
        }
    }

    pub fn restore_draft(&mut self, drafts: &Drafts) {
        // The banner can stay open while the user paints a map or edits the source.
        if self.requires_review() {
            return;
        }
        let Some(draft) = self.draft.take() else { return };
        self.conflict = draft.base != self.disk_revision;
        self.disk_revision = draft.base;
        drafts.mark_restored(&self.path, self.draft_slot, &draft);
        if draft.is_legacy() {
            // Legacy drafts have no base revision or line-ending information.
            self.text = editable_text(draft.text).0;
        } else {
            (self.text, self.crlf) = editable_text(draft.text);
        }
        self.tiles = is_map(&self.path).then(Box::default);
        self.view = view_of(&self.path);
        self.json_history = JsonHistory::Fresh;
    }

    pub fn write_draft(&self, drafts: &Drafts, now: bool) -> Result<(), String> {
        drafts.write_scene(&self.path, self.draft_slot, &self.text_for_disk(), self.disk_revision, now)
    }

    pub fn remove_draft(&self, drafts: &Drafts) {
        drafts.remove_scene(&self.path, self.draft_slot);
    }

    pub fn save_with_recovery(&mut self, drafts: &Drafts) -> Result<(), String> {
        match self.save() {
            Ok(()) => {
                self.remove_draft(drafts);
                Ok(())
            }
            Err(error) => {
                if self.is_dirty()
                    && let Err(draft_error) = self.write_draft(drafts, true)
                {
                    return Err(format!("{error}; cannot keep a recovery draft: {draft_error}"));
                }
                Err(error)
            }
        }
    }

    /// Writes the file. A file that changed on disk since it was read is not replaced: `conflict` is set and the user
    /// decides ("keep mine" clears it).
    pub fn save(&mut self) -> Result<(), String> {
        if self.conflict {
            return Err(format!("{}: {}", self.path.display(), t("editor.conflict")));
        }
        self.disk_revision = match file_tx::save(&self.path, self.disk_revision, self.text_for_disk().as_bytes()) {
            Ok(revision) => Some(revision),
            Err(e) => {
                self.conflict = e.needs_review();
                return Err(e.to_string());
            }
        };
        self.saved = Some((self.text.clone(), self.crlf));
        Ok(())
    }

    /// Called when the file changed on disk: reloads clean documents, flags a conflict for dirty ones.
    /// Returns false when the file is gone.
    pub fn on_disk_change(&mut self) -> bool {
        let Ok(fresh) = Self::load(&self.path) else {
            let exists = self.path.exists();
            self.conflict |= exists || self.is_dirty();
            return exists;
        };
        if fresh.disk_revision == self.disk_revision {
            // Our own save must not wipe the undo history. Another writer can
            // also restore the original revision after a conflict.
            if self.conflict {
                self.saved = fresh.saved;
                self.conflict = false;
            }
        } else if self.is_dirty() {
            self.conflict = true;
        } else {
            self.replace_from_disk(fresh);
        }
        true
    }

    /// Someone else saved the file while it has unsaved edits here: both stay when they do not touch the same lines.
    /// `false` = nothing was merged, the usual way decides.
    pub(super) fn merge_disk_change(&mut self) -> bool {
        let Ok(fresh) = Self::load(&self.path) else { return false };
        let plain = self.tiles.is_none() && self.view.is_none() && !self.conflict;
        let (Some((base, _)), true) = (&self.saved, plain && self.is_dirty() && fresh.disk_revision != self.disk_revision) else {
            return false;
        };
        let name = self.path.to_string_lossy();
        let bytes = [base, &self.text, &fresh.text].map(String::as_bytes);
        let merged = spark_collab::merge::merge(&name, bytes[0], bytes[1], bytes[2], spark_collab::merge::Side::Ours);
        let Some(text) = merged.filter(|m| m.conflicts == 0).and_then(|m| String::from_utf8(m.bytes).ok()) else { return false };
        self.text = text;
        self.crlf = fresh.crlf;
        self.saved = fresh.saved;
        self.disk_revision = fresh.disk_revision;
        true
    }

    pub fn reload(&mut self) -> bool {
        let Ok(fresh) = Self::load(&self.path) else { return false };
        self.replace_from_disk(fresh);
        true
    }

    pub(super) fn replace_from_disk(&mut self, mut fresh: Self) {
        // A watcher reload isn't a decision about the recovery banner.
        fresh.draft = self.draft.take();
        fresh.draft_slot = self.draft_slot;
        fresh
            .set_text_view(self.tiles.as_deref().is_some_and(|tiles| tiles.as_text) || self.view.as_deref().is_some_and(FileView::as_text));
        // What is selected, and the steps to undo, outlive a save by another program.
        fresh.view = self.view.take();
        fresh.goto = self.goto;
        fresh.cursor = self.cursor;
        *self = fresh;
    }

    pub fn keep_mine(&mut self) -> std::io::Result<()> {
        // Save All and close use is_dirty(). Undoing back to the old disk
        // text is still an edit relative to the revision just accepted.
        let bytes = file_tx::read_optional(&self.path)?;
        self.disk_revision = bytes.as_deref().map(Revision::of);
        self.saved = bytes.and_then(|raw| String::from_utf8(raw).ok()).map(editable_text);
        self.conflict = false;
        Ok(())
    }
}

/// Every open document, by path.
#[derive(Default)]
pub struct Documents {
    docs: HashMap<PathBuf, Document>,
    visits: Vec<module_nav::Visit>,
}

impl Documents {
    pub fn get(&self, path: &Path) -> Option<&Document> {
        self.docs.get(path)
    }

    pub fn get_mut(&mut self, path: &Path) -> Option<&mut Document> {
        self.docs.get_mut(path)
    }

    /// Opens (or returns the already open) document.
    pub fn open(&mut self, path: &Path) -> Result<&mut Document, String> {
        if !self.docs.contains_key(path) {
            let doc = Document::open_requested(path)?;
            self.docs.insert(path.to_path_buf(), doc);
        }
        Ok(self.docs.get_mut(path).expect("just inserted"))
    }

    pub fn close(&mut self, path: &Path) {
        self.forget_visits(path);
        self.docs.remove(path);
    }

    pub fn iter(&self) -> impl Iterator<Item = &Document> {
        self.docs.values()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Document> {
        self.docs.values_mut()
    }

    pub fn any_dirty(&self) -> bool {
        self.docs.values().any(Document::is_dirty)
    }

    /// After a rename / move on disk.
    pub fn rename(&mut self, from: &Path, to: &Path) {
        self.forget_visits(from);
        self.forget_visits(to);
        let moved: Vec<PathBuf> = self.docs.keys().filter(|p| p.starts_with(from)).cloned().collect();
        for old in moved {
            if let Some(mut doc) = self.docs.remove(&old) {
                let new = to.join(old.strip_prefix(from).unwrap_or(Path::new("")));
                let new = if old == from { to.to_path_buf() } else { new };
                doc.path = new.clone();
                doc.lang = Lang::from_path(&new);
                doc.tiles = is_map(&new).then(Box::default);
                doc.view = view_of(&new);
                doc.json_history = JsonHistory::Fresh;
                doc.highlight = None;
                doc.navigation = navigation::Navigation::default();
                self.docs.insert(new, doc);
            }
        }
    }
}

pub enum EditorEvent {
    None,
    /// Ctrl+S inside the editor (handled globally too, but focus may swallow it).
    Save,
}

/// The code editor for one document.
pub fn editor_ui(
    ui: &mut egui::Ui,
    doc: &mut Document,
    root: &Path,
    drafts: &Drafts,
    debug: &mut ScriptDebugger,
    font_size: f32,
) -> EditorEvent {
    if doc.conflict {
        egui::Frame::new().fill(theme::WARN.gamma_multiply(0.13)).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{} {}", theme::icon::WARN, t("editor.conflict"))).color(theme::WARN));
                if ui.button(t("editor.reload_disk")).clicked() && doc.reload() {
                    doc.remove_draft(drafts);
                }
                if ui.button(t("editor.keep_mine")).clicked()
                    && let Err(e) = doc.keep_mine()
                {
                    log::warn!("cannot read '{}': {e}", doc.path.display());
                }
            });
        });
    }

    if doc.draft.is_some() {
        egui::Frame::new().fill(theme::INFO.gamma_multiply(0.13)).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(t("draft.found")).color(theme::TEXT));
                if ui
                    .add_enabled(!doc.requires_review(), egui::Button::new(t("draft.restore")))
                    .on_disabled_hover_text(t("draft.restore_blocked"))
                    .clicked()
                {
                    doc.restore_draft(drafts);
                }
                if ui.button(t("draft.discard")).clicked()
                    && let Some(draft) = doc.draft.take()
                {
                    drafts.discard_scene_draft(&draft);
                }
            });
        });
    }

    let id = egui::Id::new(("code-editor", &doc.path));
    if let Some(tiles) = &mut doc.tiles
        && ui.push_id(&doc.path, |ui| tiles.ui(ui, root, &doc.path, &mut doc.text)).inner
    {
        doc.json_history.leave_text(&doc.text);
        return EditorEvent::None;
    }
    if let Some(view) = &mut doc.view
        && ui.push_id(&doc.path, |ui| view.ui(ui, root, &mut doc.text)).inner
    {
        doc.json_history.leave_text(&doc.text);
        return EditorEvent::None;
    }
    doc.json_history.enter_text(ui.ctx(), id, &doc.text);

    // Only scripts of the game can have breakpoints.
    let script = ScriptDebugger::file_of(root, &doc.path);
    let stops = script.as_ref().map(|file| debug.line_in(file)).unwrap_or_default();
    if !stops.is_empty() {
        debug.strip(ui);
    }
    let strip = if script.is_some() { 14.0 } else { 0.0 };

    let font = FontId::monospace(font_size);
    let (row_height, char_width) = ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, '0')));
    let lines = doc.text.split('\n').count();
    let digits = lines.to_string().len().max(3);
    let gutter_width = char_width * digits as f32 + 22.0 + strip;
    let mut scroll = egui::ScrollArea::both().id_salt(("code-scroll", &doc.path)).auto_shrink([false, false]);
    let line = doc.goto.take();
    let target = doc.navigation.selection.take().or_else(|| line.map(|n| navigation::line_start(&doc.text, n)));
    if let Some(range) = target {
        let start = range.sorted_cursors()[0];
        let (x, y) = if let Some((_, galley)) = &doc.highlight {
            let rect = galley.pos_from_cursor(start);
            (rect.left(), rect.top())
        } else {
            (0.0, line.unwrap_or(1).saturating_sub(1).min(lines.saturating_sub(1) as u32) as f32 * row_height)
        };
        let left = (x - (ui.available_width() - gutter_width).max(0.0) * 0.25).max(0.0);
        let top = (y - ui.available_height() * 0.32).max(0.0);
        scroll = scroll.scroll_offset(egui::vec2(left, top));
        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(range));
        state.store(ui.ctx(), id);
    }

    let Document { path, text, lang, highlight, layout, cursor, tiles, navigation, .. } = doc;
    let lang = *lang;
    let mut event = EditorEvent::None;
    egui::Frame::new().fill(theme::BG).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (_, gutter) = ui.allocate_space(egui::vec2(gutter_width, ui.available_height().max(1.0)));
            let numbers = ui.painter_at(gutter);
            numbers.rect_filled(gutter, 0.0, theme::INPUT_BG);
            numbers.vline(gutter.right() - 1., gutter.y_range(), (1., theme::BORDER));
            let mut clicked = None;
            let gutter_click = ui.interact(gutter, id.with("gutter"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            ui.vertical(|ui| {
                scroll.show(ui, |ui| {
                    let active = ui.painter().add(egui::Shape::Noop);
                    let held: Vec<_> = stops.iter().map(|&(line, top)| (line, top, ui.painter().add(egui::Shape::Noop))).collect();
                    let mut layouter = |ui: &egui::Ui, buf: &dyn TextBuffer, _wrap: f32| {
                        let src = buf.as_str();
                        let previous = highlight.as_ref().map(|(_, galley)| galley);
                        if layout.unchanged_fonts(ui, &font, lang)
                            && let Some(galley) = previous
                            && galley.text() == src
                        {
                            return galley.clone();
                        }
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        src.hash(&mut h);
                        lang.hash(&mut h);
                        font_size.to_bits().hash(&mut h);
                        ui.ctx().pixels_per_point().to_bits().hash(&mut h);
                        let key = h.finish();
                        let spans = layout.tokenize(lang, previous.map(|galley| galley.text()), src);
                        navigation.index = index::Index::build(src, lang, spans, crate::extensions::is_extension(path));
                        let galley = layout.shape(ui, src, &font);
                        ui.ctx().request_repaint();
                        *highlight = Some((key, galley.clone()));
                        galley
                    };
                    // TextEdit starts a selection on *any* pointer press. Take the old
                    // range before the widget runs, not on the secondary release.
                    let before = ui.input(|i| i.pointer.secondary_pressed()).then(|| navigation::current_selection(ui, id));
                    let mut output = navigation::text_input(ui, id, navigation.input.take(), |ui| {
                        egui::TextEdit::multiline(text)
                            .id(id)
                            .font(font.clone())
                            .code_editor()
                            .frame(egui::Frame::NONE)
                            .margin(egui::Margin::ZERO)
                            .desired_width(f32::INFINITY)
                            .desired_rows(lines)
                            .lock_focus(true)
                            .layouter(&mut layouter)
                            .show(ui)
                    });
                    if let Some(drag) = output.response.response.dnd_hover_payload::<crate::scene::AssetDrag>()
                        && let Some(pointer) = ui.ctx().pointer_latest_pos()
                    {
                        let alone = ui.input(|i| i.modifiers.shift);
                        let snippet = path_snippet(root, &drag, lang, alone);
                        let at = output.galley.cursor_from_pos(pointer - output.galley_pos);
                        // Show where the text will go.
                        let caret = output.galley.pos_from_cursor(at).translate(output.galley_pos.to_vec2());
                        ui.painter().vline(caret.left(), caret.y_range(), (2., theme::ACCENT));
                        crate::dnd::hint(ui.ctx(), crate::dnd::Verb::Insert, snippet.lines().next().unwrap_or_default());
                        if output.response.response.dnd_release_payload::<crate::scene::AssetDrag>().is_some() {
                            output.state.cursor.set_char_range(Some(egui::text::CCursorRange::one(at)));
                            output.state.clone().store(ui.ctx(), id);
                            // The next frame types it, so it is one ordinary, undoable edit.
                            navigation.input = Some(egui::Event::Paste(snippet));
                            ui.ctx().request_repaint();
                        }
                    }
                    navigation::selection_menu::show(
                        ui,
                        &mut output,
                        before,
                        navigation,
                        navigation::selection_menu::Source { root, path, text, lang, revision: highlight.as_ref().map(|(key, _)| *key) },
                    );
                    if lang == Lang::Luau
                        && output.response.hovered()
                        && let Some(pos) = ui.ctx().pointer_hover_pos()
                    {
                        let point = pos - output.galley_pos;
                        let at = output.galley.cursor_from_pos(point);
                        let pos = output.galley.layout_from_cursor(at);
                        if output.galley.rows.get(pos.row).is_some_and(|r| r.rect().contains(point.to_pos2()))
                            && let Some(word) = navigation.index.word_at(text, pos.row, pos.column.0)
                        {
                            // The value of a name while the script is paused, and what the name is in the API.
                            let name = text.split('\n').nth(pos.row).and_then(|line| expression_at(line, pos.column.0));
                            let name = name.filter(|_| debug.paused());
                            let value = name.as_ref().and_then(|name| debug.hover(name)).and_then(Result::ok);
                            let entry = navigation.index.api().get(word).map(|(_, entry)| entry);
                            let shown = value.is_some() || entry.is_some();
                            let tip = |ui: &mut egui::Ui| {
                                ui.set_max_width((ui.ctx().content_rect().width() - 44.0).clamp(120.0, 430.0));
                                if let (Some(name), Some(value)) = (&name, &value) {
                                    debug.hover_ui(ui, name, value);
                                }
                                let Some(entry) = entry else { return };
                                ui.add(egui::Label::new(RichText::new(&entry.signature).monospace().size(13.0)).wrap());
                                if !entry.doc.is_empty() {
                                    ui.add(egui::Label::new(RichText::new(&entry.doc).color(theme::TEXT_DIM).size(12.0)).wrap());
                                }
                            };
                            if shown {
                                output.response.response.clone().on_hover_ui(tip);
                            }
                        }
                    }
                    if output.response.changed()
                        && let Some(view) = tiles
                    {
                        **view = TileEditor::default();
                        view.as_text = true;
                    }
                    if let Some(range) = target {
                        // Give focus back *after* code has processed this frame:
                        // Enter in Find or Go to Line must never insert a newline.
                        let mut state = output.state;
                        state.cursor.set_char_range(Some(range));
                        state.store(ui.ctx(), id);
                        ui.memory_mut(|m| m.request_focus(id));
                        ui.ctx().request_repaint();
                    }
                    if let Some(range) = target.or(output.cursor_range) {
                        let at = output.galley.layout_from_cursor(range.primary);
                        *cursor = (at.row + 1, at.column.0 + 1);
                    }

                    // The gutter stays put when scrolling sideways. Match actual
                    // galley rows (DPI rounding, font fallback) and paint only
                    // visible lines, rather than allocating a second document.
                    let clip = ui.clip_rect();
                    let origin = output.galley_pos.y;
                    let rows = &output.galley.rows;
                    let first = rows.partition_point(|row| origin + row.rect().bottom() < clip.top());
                    for (i, row) in rows.iter().enumerate().skip(first) {
                        let y = origin + row.rect().top();
                        if y > clip.bottom() {
                            break;
                        }
                        let n = i + 1;
                        let row_rect =
                            egui::Rect::from_min_size(egui::pos2(gutter.left(), y), egui::vec2(gutter.width(), row.rect().height()));
                        let current = n == cursor.0;
                        if current {
                            numbers.rect_filled(row_rect, 0.0, theme::SURFACE);
                            numbers.vline(gutter.left() + 1., row_rect.y_range(), (2., theme::ACCENT));
                            let full = egui::Rect::from_x_y_ranges(clip.x_range(), row_rect.y_range());
                            ui.painter().set(active, egui::Shape::rect_filled(full, 0.0, theme::PANEL));
                        }
                        let mark = script.as_ref().and_then(|file| debug.mark(file, n as u32));
                        let spot = egui::pos2(gutter.left() + 9.0, row_rect.center().y);
                        let pointed = gutter_click.hover_pos().is_some_and(|p| row_rect.contains(p));
                        if let Some((mark, hint)) = &mark {
                            paint_mark(&numbers, spot, *mark);
                            if pointed {
                                gutter_click.clone().on_hover_text(hint);
                            }
                        } else if script.is_some() && pointed {
                            // Where a click puts a breakpoint.
                            numbers.circle_filled(spot, 5.0, theme::ERROR.gamma_multiply(0.35));
                        }
                        if let Some((_, top, shape)) = held.iter().find(|(line, ..)| *line == n as u32) {
                            let ink = if *top { theme::WARN } else { theme::INFO };
                            let full = egui::Rect::from_x_y_ranges(clip.x_range(), row_rect.y_range());
                            ui.painter().set(*shape, egui::Shape::rect_filled(full, 0.0, ink.gamma_multiply(0.22)));
                            let arrow = [(-4.0, -5.0), (5.0, 0.0), (-4.0, 5.0)].map(|(x, y)| spot + egui::vec2(x, y)).to_vec();
                            numbers.add(egui::Shape::convex_polygon(arrow, ink, (1.0, theme::BG)));
                        }
                        // Follow shaped glyph positions so tabs and horizontal scrolling stay aligned.
                        let mut spaces = 0;
                        for glyph in row.glyphs.iter().take_while(|g| g.chr == ' ' || g.chr == '\t') {
                            if spaces == 0 {
                                let x = output.galley_pos.x + glyph.pos.x;
                                if clip.x_range().contains(x) {
                                    ui.painter().vline(x, row_rect.y_range(), (1., theme::BORDER));
                                }
                            }
                            spaces = if glyph.chr == '\t' { 0 } else { (spaces + 1) % 4 };
                        }
                        let issue = navigation.markers.binary_search_by_key(&(n as u32), |(line, _)| *line).ok();
                        if let Some(index) = issue {
                            numbers.circle_filled(egui::pos2(gutter.left() + strip + 6.0, row_rect.center().y), 3.0, theme::ERROR);
                            let message = &navigation.markers[index].1;
                            if gutter_click.hover_pos().is_some_and(|p| row_rect.contains(p)) {
                                gutter_click.clone().on_hover_text(message);
                            }
                            // Annotate blank space only, never cover source text.
                            let x = (output.galley_pos.x + row.rect().right() + 20.0).max(clip.left());
                            let width = clip.right() - x - 8.0;
                            if width >= 100.0 && !message.is_empty() {
                                let mut job =
                                    LayoutJob::simple_singleline(message.clone(), FontId::proportional(font_size.min(12.0)), theme::ERROR);
                                job.wrap.max_width = width;
                                job.wrap.max_rows = 1;
                                let hint = ui.fonts_mut(|f| f.layout_job(job));
                                let origin = egui::pos2(x, row_rect.center().y - hint.size().y * 0.5);
                                ui.painter().galley(origin, hint, theme::ERROR);
                            }
                        }
                        let color = if issue.is_some() {
                            theme::ERROR
                        } else if current {
                            theme::TEXT
                        } else {
                            theme::TEXT_DIM
                        };
                        numbers.text(
                            egui::pos2(gutter.right() - 6.0, row_rect.center().y),
                            egui::Align2::RIGHT_CENTER,
                            n.to_string(),
                            font.clone(),
                            color,
                        );
                        if let Some(p) = gutter_click.interact_pointer_pos().filter(|p| row_rect.contains(*p)) {
                            if gutter_click.clicked() {
                                // The number selects the line, the strip beside it holds the breakpoints.
                                match script.as_ref().filter(|_| p.x < gutter.left() + strip + 4.0) {
                                    Some(file) => debug.toggle(file, n as u32),
                                    None => clicked = Some(n as u32),
                                }
                            } else if gutter_click.secondary_clicked() {
                                ui.data_mut(|d| d.insert_temp(id.with("gutter-line"), n as u32));
                            }
                        }
                    }
                    if output.response.has_focus() && ui.input(|i| i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::S))
                    {
                        event = EditorEvent::Save;
                    }
                });
            });
            if let Some(file) = &script {
                gutter_click.context_menu(|ui| {
                    let line = ui.data(|d| d.get_temp(id.with("gutter-line"))).unwrap_or(1);
                    debug.line_menu(ui, file, line);
                });
            }
            if let Some(n) = clicked {
                navigation.selection = Some(navigation::line_start(text, n));
                ui.ctx().request_repaint();
            }
        });
    });
    event
}

/// A string literal Luau reads back as `text`.
pub(crate) fn luau_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What a dropped project file becomes in the text: the call that loads it in a script (Shift = only its path), the
/// path everywhere else. Always the game's own path, never one of this computer.
fn path_snippet(root: &Path, drag: &crate::scene::AssetDrag, lang: Lang, alone: bool) -> String {
    use crate::scene::view::AssetKind;
    let files: Vec<&PathBuf> = if drag.1.is_empty() { vec![&drag.0] } else { drag.1.iter().collect() };
    let one = |path: &Path| {
        let game = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        if lang != Lang::Luau {
            return game;
        }
        let text = luau_string(&game);
        if alone || path.is_dir() {
            return text;
        }
        match AssetKind::of(path) {
            AssetKind::Image => format!("Texture.load({text})"),
            AssetKind::Model => format!("Model.load({text})"),
            AssetKind::Shader => format!("Shader.load({text})"),
            AssetKind::Sound => format!("sound.play({text})"),
            AssetKind::Script => {
                // Modules are named from the game folder, without the extension.
                let module = game.trim_end_matches(".luau").trim_end_matches(".lua");
                format!("require({})", luau_string(&format!("@game/{module}")))
            }
            AssetKind::Prefab => format!("spawn({text})"),
            _ => text,
        }
    };
    files.into_iter().map(|p| one(p)).collect::<Vec<_>>().join(if lang == Lang::Luau { ", " } else { "\n" })
}

fn layout_job(text: &str, spans: Vec<syntax::Span>, font: &FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.text.reserve(text.len());
    job.sections.reserve(spans.len());
    for (range, token) in spans {
        job.append(&text[range], 0.0, egui::TextFormat::simple(font.clone(), theme::token_color(token)));
    }
    job.wrap.max_width = f32::INFINITY;
    job
}

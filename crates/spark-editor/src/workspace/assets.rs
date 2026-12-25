//! Asset previews: images (zoom / pan / pixel picker), sounds (waveform, play / seek / loop /
//! volume) and 3D models (drawn by the engine on egui's GPU device: orbit camera, animations,
//! stats). Each open preview is a tab; files saved on disk reload their preview.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Vec2};
use eframe::egui_wgpu::{self, wgpu};
use engine::file_tx::{self, Revision};
use engine::texture_import::Format;
use engine::{AnimParams, Color, ObjectId, Quat, Renderer, Vec3, World};
use kira::sound::static_sound::{StaticSoundData, StaticSoundHandle};
use kira::sound::{PlaybackState, Region};
use kira::{AudioManager, AudioManagerSettings, Decibels, DefaultBackend, Tween};
use spark_project::import_profile::{self, ImportProfile, ModelRule, TextureRole};

use super::documents::{Document, Documents};
use super::terrain_brush::Brush;
use super::{Action, ImportPin};
use crate::i18n::{t, tf};
use crate::preview::{Blocked, anim, asset};
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

const VIEW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Waveform resolution (min / max pairs over the whole sound).
const PEAKS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Sound,
    Model,
}

/// Files with a built-in preview. The extension table lives with the asset preview, so the panel, the explorer and
/// the headless resolution cannot disagree about what has one.
pub fn kind(path: &Path) -> Option<Kind> {
    Some(match crate::preview::asset::kind(path)? {
        crate::preview::asset::Kind::Image => Kind::Image,
        crate::preview::asset::Kind::Sound => Kind::Sound,
        crate::preview::asset::Kind::Model => Kind::Model,
    })
}

pub fn icon_for(path: &Path) -> &'static str {
    match kind(path) {
        Some(Kind::Image) => icon::IMAGE,
        Some(Kind::Sound) => icon::SOUND,
        Some(Kind::Model) => icon::MODEL,
        None => icon::FILE,
    }
}

// Boxing `ModelPreview` (it owns a renderer) would only add an indirection for a handful of open previews.
#[allow(clippy::large_enum_variant)]
enum Preview {
    Image(ImagePreview),
    Sound(SoundPreview),
    Model(ModelPreview),
}

/// Every open preview plus the shared audio output.
#[derive(Default)]
pub struct AssetPreviews {
    gpu: Option<egui_wgpu::RenderState>,
    previews: HashMap<PathBuf, Preview>,
    audio: Option<AudioManager<DefaultBackend>>,
    audio_error: Option<String>,
    registry: Option<(PathBuf, Option<std::time::SystemTime>, spark_project::assets::Registry)>,
    imports: Option<ProfileView>,
    pub(super) separate_inspector: bool,
}

impl AssetPreviews {
    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        if self.gpu.is_none() {
            self.gpu = gpu.cloned();
        }
    }

    pub fn open(&mut self, path: &Path) {
        if self.previews.contains_key(path) {
            return;
        }
        let Some(kind) = kind(path) else { return };
        let p = path.to_path_buf();
        let preview = match kind {
            Kind::Image => Preview::Image(ImagePreview::new(p)),
            Kind::Sound => Preview::Sound(SoundPreview::new(p)),
            Kind::Model => Preview::Model(ModelPreview::new(p, self.gpu.clone())),
        };
        self.previews.insert(path.to_path_buf(), preview);
    }

    pub fn close(&mut self, path: &Path) {
        if let Some(Preview::Sound(s)) = self.previews.get_mut(path) {
            s.stop();
        }
        self.previews.remove(path);
    }

    /// Files moved on disk (`from` may be a folder).
    pub fn rename(&mut self, from: &Path, to: &Path) {
        let moved: Vec<PathBuf> = self.previews.keys().filter(|p| p.starts_with(from)).cloned().collect();
        for old in moved {
            let suffix = old.strip_prefix(from).unwrap_or(Path::new(""));
            let new = if suffix.as_os_str().is_empty() { to.to_path_buf() } else { to.join(suffix) };
            self.close(&old);
            self.open(&new);
        }
    }

    pub(super) fn heightmap(&self, root: &Path, path: &Path) -> Result<Brush, String> {
        if let Some(Preview::Image(p)) = self.previews.get(path)
            && p.job.is_none()
            && p.error.is_none()
            && p.can_sculpt
            && let Some(image) = &p.image
        {
            return Brush::open(root, path, image);
        }
        Err(t("heightmap.unsupported").into())
    }

    /// Saved / replaced files reload their preview.
    pub fn files_changed(&mut self, changes: &HashSet<PathBuf>) {
        if self.imports.as_ref().is_some_and(|view| changes.contains(&view.path)) {
            self.imports = None;
        }
        for (path, preview) in &mut self.previews {
            if changes.contains(path) && (matches!(preview, Preview::Model(_)) || path.is_file()) {
                match preview {
                    Preview::Image(p) => p.reload(),
                    Preview::Sound(p) => p.reload(),
                    Preview::Model(p) => p.reload(),
                }
            }
        }
    }

    /// Use the open preview's decoded metadata. Inspecting a large model must not trigger another file read or import.
    pub(super) fn inspect(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        path: &Path,
        docs: &Documents,
        write_blocker: Option<&str>,
        actions: &mut Vec<Action>,
    ) {
        // The inspector can be visible even when the asset tab is not.
        if let Some(Preview::Model(model)) = self.previews.get_mut(path) {
            model.poll(ui.ctx());
        }
        let Some(preview) = self.previews.get(path) else { return };
        let dock_height = ui.available_height();
        egui::ScrollArea::vertical().id_salt(("asset-info", path)).show(ui, |ui| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let title = ui
                .horizontal(|ui| {
                    theme::symbol_label(ui, icon_for(path), 18., theme::INFO);
                    ui.add(egui::Label::new(RichText::new(name).size(15.).strong()).wrap());
                })
                .response;
            let summary = match preview {
                Preview::Image(p) if p.job.is_none() && p.error.is_none() => resolved_line(&p.info),
                Preview::Sound(p) if p.job.is_none() && p.error.is_none() => resolved_line(&p.info),
                Preview::Model(p) if p.job.is_none() && p.error.is_none() => Some(p.summary()),
                _ => None,
            };
            let Some(summary) = summary else {
                let error = match preview {
                    Preview::Image(p) => &p.error,
                    Preview::Sound(p) => &p.error,
                    Preview::Model(p) => &p.error,
                };
                if let Some(error) = error {
                    ui.colored_label(theme::ERROR, error);
                } else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak(t("asset.loading"));
                    });
                }
                return;
            };
            let Ok(relative) = path.strip_prefix(root) else { return };
            let Some(key) = relative.to_str().map(|s| s.replace(std::path::MAIN_SEPARATOR, "/")) else { return };
            // Keep the controls above potentially long model stats on a short dock.
            let model = matches!(preview, Preview::Model(_));
            if !model {
                ui.add(egui::Label::new(summary.as_str()).wrap());
            }
            if import_path(root, path).is_some() {
                ui.add_space(4.);
                theme::panel_header(
                    ui,
                    icon::IMPORT,
                    t("sections.import"),
                    path.extension().and_then(|e| e.to_str()).unwrap_or(""),
                    theme::INFO,
                );
                let file = root.join(import_profile::FILE);
                let doc = docs.get(&file);
                let profile = ProfileView::get(&mut self.imports, &file, doc);
                if model {
                    model_bar(ui, path, &file, &key, doc, profile, actions);
                } else if engine::ImageData::is_source(path) {
                    import_bar(ui, path, &file, &key, doc, profile, actions);
                    if let Some(draft) = doc.filter(|d| d.is_dirty()) {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(theme::WARN, t("asset.cache_save"));
                            if ui.button(t("menu.save")).clicked() {
                                actions.push(Action::Save(draft.path.clone()));
                            }
                        });
                    }
                }
                let reason = write_blocker.or_else(|| {
                    if profile.is_err() {
                        Some(t("asset.profile_review"))
                    } else if doc.is_some_and(Document::is_dirty) {
                        Some(t("asset.cache_save"))
                    } else if model && source_pending(docs, path) {
                        Some(t("asset.model_pending"))
                    } else {
                        None
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let hint = if model { t("asset.lod_refresh") } else { t("asset.cache_hint") };
                    let button = ui
                        .add_enabled(reason.is_none(), egui::Button::new(t("asset.cache_refresh")))
                        .on_hover_text(hint)
                        .on_disabled_hover_text(profile.err().or(reason).unwrap_or_default());
                    if let Some(reason) = reason {
                        ui.label(RichText::new(reason).small().color(theme::WARN));
                    } else if let Ok(profile) = profile {
                        let (expected, mode) = if model {
                            // The targeted job passes no --lod. Show the effective
                            // request next to the button, including explicit Off.
                            let pin = profile.model(&key);
                            let label = match pin {
                                None => t("asset.lod_default"),
                                Some(ModelRule { clusters: true, .. }) => t("asset.virtual_with"),
                                Some(ModelRule { lod: true, .. }) => t("asset.lod_with"),
                                Some(ModelRule { lod: false, .. }) => t("asset.lod_without"),
                            };
                            (ImportPin::Model(pin), Some(label))
                        } else {
                            let auto = profile.resolve(&key).codec.is_none().then(|| t("asset.cache_auto"));
                            (ImportPin::Texture(profile.get(&key)), auto)
                        };
                        if let Some(mode) = mode {
                            ui.small(mode).on_hover_text(hint);
                        }
                        if button.clicked() {
                            actions.push(Action::RefreshAsset { path: path.to_owned(), expected });
                        }
                    }
                });
            }
            ui.add_space(4.);
            theme::panel_header(ui, icon::CODE, "Luau", "", theme::OK);
            let code = luau_use(relative, &key);
            ui.horizontal_wrapped(|ui| {
                if ui.small_button(t("explorer.copy_path")).clicked() {
                    ui.ctx().copy_text(key.clone());
                }
                if let Some(code) = &code
                    && ui.small_button(t("asset.copy_luau")).on_hover_text(code).clicked()
                {
                    ui.ctx().copy_text(code.clone());
                }
            });
            if let Some(code) = code {
                egui::Frame::new().fill(theme::INPUT_BG).inner_margin(6).corner_radius(3).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(RichText::new(code).monospace().color(theme::TEXT_DIM).size(12.)).wrap().selectable(true));
                });
            } else {
                ui.weak(t("asset.preview_only"));
            }
            if let Preview::Model(p) = preview {
                if dock_height >= 360. && ui.available_width() >= 180. {
                    ui.add_space(4.);
                    theme::panel_header(ui, icon::MODEL, t("sections.geometry"), &crate::i18n::file_size(p.size_on_disk), theme::ACCENT);
                    let stats = &p.stats;
                    for (key, value) in [
                        ("sections.nodes", fmt_count(stats.nodes)),
                        ("sections.meshes", fmt_count(stats.meshes)),
                        ("sections.vertices", fmt_count(stats.vertices)),
                        ("sections.triangles", fmt_count(stats.triangles)),
                        ("sections.materials", fmt_count(stats.materials)),
                        ("sections.clips", p.clips.len().to_string()),
                        ("sections.skins", stats.skins.to_string()),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(t(key)).color(theme::TEXT_DIM));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.monospace(value);
                            });
                        });
                    }
                    ui.separator();
                    ui.label(tf(
                        "asset.size_m",
                        &[
                            ("x", &format!("{:.2}", stats.size.x)),
                            ("y", &format!("{:.2}", stats.size.y)),
                            ("z", &format!("{:.2}", stats.size.z)),
                        ],
                    ));
                } else {
                    // The preview already displays the geometry statistics. Never push copy actions below
                    // the fold to repeat them in a short Inspector; the full text is also on the file title.
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let stats = ui.painter().layout(summary.clone(), font, theme::TEXT, ui.available_width());
                    if ui.min_size().y + ui.spacing().item_spacing.y + stats.size().y <= dock_height {
                        ui.add(egui::Label::new(stats));
                    }
                }
                title.on_hover_text(summary);
            }
        });
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        path: &Path,
        docs: &Documents,
        target: Result<&SceneDocument, &'static str>,
        actions: &mut Vec<Action>,
    ) {
        if !self.previews.contains_key(path) {
            self.open(path);
        }
        if let Some(Preview::Model(model)) = self.previews.get_mut(path)
            && !model.poll(ui.ctx())
        {
            centered(ui, t("asset.loading"));
            return;
        }
        let stamp = engine::vfs::modified(&root.join(spark_project::assets::REGISTRY_FILE));
        if self.registry.as_ref().is_none_or(|(old, modified, _)| old != root || *modified != stamp) {
            self.registry = Some((root.to_path_buf(), stamp, spark_project::assets::Registry::load(root).unwrap_or_default()));
        }
        if let Ok(relative) = path.strip_prefix(root)
            && let Some((_, _, registry)) = &self.registry
            && let Some(id) = registry.id_of(&relative.to_string_lossy().replace('\\', "/"))
        {
            ui.horizontal_wrapped(|ui| {
                ui.monospace(id);
                if ui.small_button(t("asset.copy_id")).clicked() {
                    ui.ctx().copy_text(id.to_owned());
                }
            });
        }
        if engine::ImageData::is_source(path)
            && let Some(relative) = import_path(root, path)
        {
            let file = root.join(import_profile::FILE);
            let doc = docs.get(&file);
            let profile = ProfileView::get(&mut self.imports, &file, doc);
            ui.push_id(("texture-import", path), |ui| {
                if !self.separate_inspector {
                    import_bar(ui, path, &file, &relative, doc, profile, actions);
                }
                if let Ok(profile) = profile
                    && let Some(codec) = profile.resolve(&relative).codec
                    && let Some(Preview::Image(preview)) = self.previews.get(path)
                    && let Some(Ok(info)) = &preview.info
                    && let asset::AssetState::Image { size: [w, h], .. } = &info.state
                    && codec.effective(*w, *h) != codec
                {
                    ui.label(RichText::new(t("asset.codec_partial")).small().color(theme::WARN));
                }
            });
        }
        let Self { previews, audio, audio_error, .. } = self;
        match previews.get_mut(path) {
            Some(Preview::Image(p)) => p.ui(ui, actions),
            Some(Preview::Sound(p)) => p.ui(ui, audio, audio_error, actions),
            Some(Preview::Model(p)) => {
                let target = if source_pending(docs, path) { Err(t("asset.model_pending")) } else { target };
                p.ui(ui, target, actions);
            }
            None => {
                ui.label(RichText::new(t("editor.closed")).color(theme::TEXT_DIM));
            }
        }
    }
}

/// A path in the hierarchy opens the matching item inside Spark, never a native file browser.
pub(super) fn location(ui: &mut egui::Ui, root: &Path, path: &Path, actions: &mut Vec<Action>) {
    let Ok(relative) = path.strip_prefix(root) else { return };
    egui::ScrollArea::vertical().id_salt(("asset-location", path)).show(ui, |ui| {
        let mut target = root.to_path_buf();
        for component in relative {
            target.push(component);
            let selected = target == path;
            let glyph = if selected { icon_for(path) } else { icon::FOLDER };
            let label = format!("{glyph}  {}", component.to_string_lossy());
            let button = egui::Button::selectable(selected, label).truncate();
            if ui
                .add_sized([ui.available_width(), ui.spacing().interact_size.y], button)
                .on_hover_text(target.display().to_string())
                .clicked()
            {
                actions.push(Action::Locate(target.clone()));
            }
        }
    });
}

/// Return an expression, not a pasted statement with an invented local name. A preview decoder
/// accepting GIF, TGA or HDR does not mean Texture.load will work in the exported game.
fn luau_use(relative: &Path, key: &str) -> Option<String> {
    if key.contains('\\')
        || key.chars().any(char::is_control)
        || key.split('/').any(|p| p.starts_with('.') || spark_project::assets::SKIP_DIRS.contains(&p))
    {
        return None;
    }
    let call = match kind(relative)? {
        Kind::Image if engine::ImageData::is_source(relative) => "Texture.load",
        Kind::Image => return None,
        Kind::Sound => "sound.play",
        Kind::Model => "Model.load",
    };
    Some(format!("{call}(\"{}\")", key.replace('"', "\\\"")))
}

/// Match the importer and scanner, not every extension the editor knows how to preview.
pub(super) fn import_path(root: &Path, asset: &Path) -> Option<String> {
    let relative = asset.strip_prefix(root).ok()?;
    if !engine::ImageData::is_source(relative) && !engine::model_import::supported(relative) {
        return None;
    }
    let key = relative.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
    if key.contains(['\\', ':', '*', '?'])
        || key.chars().any(char::is_control)
        || key.split('/').any(|part| part.is_empty() || part.starts_with('.') || spark_project::assets::SKIP_DIRS.contains(&part))
    {
        return None;
    }
    Some(key)
}

pub(super) fn source_pending(docs: &Documents, asset: &Path) -> bool {
    docs.iter().any(|doc| {
        (doc.path == asset || cfg!(windows) && doc.path.as_os_str().eq_ignore_ascii_case(asset.as_os_str())) && doc.import_source_pending()
    })
}

impl ImportPin {
    pub(super) fn matches(self, profile: &ImportProfile, key: &str) -> bool {
        match self {
            Self::Texture(expected) => profile.get(key) == expected,
            Self::Model(expected) => profile.model(key) == expected,
        }
    }
}

/// Only a real project asset of the expected kind can reach the import job.
/// Recheck on dispatch: the file or an ancestor might have moved since the preview was drawn.
#[derive(Debug)]
pub(super) struct ImportSource(String);

impl ImportSource {
    pub(super) fn checked(root: &Path, asset: &Path, expected: ImportPin) -> Result<Self, String> {
        let missing = t("asset.profile_missing");
        let key = import_path(root, asset).ok_or(missing)?;
        if matches!(expected, ImportPin::Model(_)) != engine::model_import::supported(asset)
            || !asset.is_file()
            || asset.ancestors().take_while(|p| *p != root).any(|p| p.symlink_metadata().map_or(true, |m| m.is_symlink()))
            || !asset.canonicalize().is_ok_and(|path| root.canonicalize().is_ok_and(|root| path.starts_with(root)))
        {
            return Err(missing.into());
        }
        Ok(Self(key))
    }

    pub(super) fn key(&self) -> &str {
        &self.0
    }

    pub(super) fn args(&self) -> [String; 4] {
        // The explicit relative prefix also protects file names beginning with '-'.
        ["import".into(), ".".into(), "--asset".into(), format!("./{}", self.0)]
    }
}

/// One parsed profile shared by all asset tabs. Compare the open text directly:
/// typing, Undo and draft recovery do not necessarily touch the file timestamp.
struct ProfileView {
    path: PathBuf,
    text: Option<String>,
    modified: Option<std::time::SystemTime>,
    parsed: Result<ImportProfile, String>,
}

impl ProfileView {
    fn get<'a>(cache: &'a mut Option<Self>, file: &Path, doc: Option<&Document>) -> Result<&'a ImportProfile, &'a str> {
        if let Some(reason) = doc.and_then(Document::profile_blocker) {
            return Err(reason);
        }
        let text = doc.map(|d| d.text.as_str());
        let modified = if doc.is_none() { engine::vfs::modified(file) } else { None };
        if cache.as_ref().is_none_or(|v| v.path != file || v.text.as_deref() != text || v.modified != modified) {
            let parsed = match text {
                Some(buffer) => ImportProfile::parse(buffer),
                None => ImportProfile::load(file.parent().expect("project-local profile")),
            };
            *cache = Some(Self { path: file.to_path_buf(), text: text.map(str::to_owned), modified, parsed });
        }
        cache.as_ref().expect("profile loaded above").parsed.as_ref().map_err(String::as_str)
    }
}

fn role_label(role: TextureRole) -> &'static str {
    match role {
        TextureRole::Color => t("asset.role_color"),
        TextureRole::Normal => t("asset.role_normal"),
    }
}

fn codec_label(codec: Option<Format>) -> &'static str {
    match codec {
        None => t("asset.codec_auto"),
        Some(Format::None) => t("asset.codec_none"),
        Some(Format::Bc3) => "BC3",
        Some(Format::Bc5) => "BC5",
        Some(Format::Bc7) => "BC7",
    }
}

fn role_codecs(role: TextureRole) -> &'static [Option<Format>] {
    match role {
        TextureRole::Color => &[None, Some(Format::None), Some(Format::Bc3), Some(Format::Bc7)],
        TextureRole::Normal => &[None, Some(Format::None), Some(Format::Bc5)],
    }
}

fn import_bar(
    ui: &mut egui::Ui,
    image: &Path,
    file: &Path,
    relative: &str,
    doc: Option<&Document>,
    profile: Result<&ImportProfile, &str>,
    actions: &mut Vec<Action>,
) {
    let compact = ui.available_width() < 470.0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if !compact {
            ui.label(RichText::new(t("asset.import")).color(theme::TEXT_DIM));
        }
        match profile {
            Err(error) => {
                ui.label(RichText::new(t("asset.profile_review")).color(theme::WARN)).on_hover_text(error);
            }
            Ok(profile) => {
                let expected = profile.get(relative);
                let current = profile.resolve(relative);
                let mut next = current;
                let mut pinned = expected.is_some();
                let (glyph, state, hint) = if pinned {
                    (icon::LOCK, t("asset.pinned"), t("asset.unpin_hint"))
                } else {
                    (icon::LOCK_OPEN, t("asset.inferred"), t("asset.pin_hint"))
                };
                if ui.selectable_label(pinned, format!("{glyph} {state}")).on_hover_text(hint).clicked() {
                    pinned = !pinned;
                }
                // ComboBox starts its own horizontal layout at the current cursor;
                // move to the next row before the minimum button width clips.
                if ui.available_size_before_wrap().x < 100.0 {
                    ui.end_row();
                }
                egui::ComboBox::from_id_salt("role")
                    .width(94.0)
                    .selected_text(role_label(next.role))
                    .show_ui(ui, |ui| {
                        for role in [TextureRole::Color, TextureRole::Normal] {
                            ui.selectable_value(&mut next.role, role, role_label(role));
                        }
                    })
                    .response
                    .on_hover_text(t("asset.role_hint"));
                let codecs = role_codecs(next.role);
                if !codecs.contains(&next.codec) {
                    next.codec = None;
                }
                if ui.available_size_before_wrap().x < 124.0 {
                    ui.end_row();
                }
                egui::ComboBox::from_id_salt("codec")
                    .width(118.0)
                    .selected_text(codec_label(next.codec))
                    .show_ui(ui, |ui| {
                        for &codec in codecs {
                            ui.selectable_value(&mut next.codec, codec, codec_label(codec));
                        }
                    })
                    .response
                    .on_hover_text(format!("{}\n{}", t("asset.codec_hint"), t("studio.codec")));
                let rule = (pinned || next != current).then_some(next);
                if rule != expected {
                    actions.push(Action::TextureImport { image: image.to_path_buf(), expected, rule });
                }
            }
        }
        profile_button(ui, file, doc, t("asset.pin_hint"), actions);
    });
}

fn model_bar(
    ui: &mut egui::Ui,
    model: &Path,
    file: &Path,
    key: &str,
    doc: Option<&Document>,
    profile: Result<&ImportProfile, &str>,
    actions: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.label("LOD").on_hover_text(t("asset.lod_hint"));
        match profile {
            Ok(profile) => {
                let expected = profile.model(key);
                let clusters = expected.is_some_and(|rule| rule.clusters);
                for (rule, label) in [
                    (None, t("asset.lod_auto")),
                    (Some(ModelRule { lod: true, clusters }), t("asset.lod_on")),
                    (Some(ModelRule { lod: false, clusters }), t("asset.lod_off")),
                ] {
                    if ui.selectable_label(expected == rule, label).on_hover_text(t("asset.lod_hint")).clicked() && rule != expected {
                        actions.push(Action::ModelImport { model: model.to_owned(), expected, rule });
                    }
                }
                ui.separator();
                let mut on = clusters;
                if ui.checkbox(&mut on, t("asset.virtual")).on_hover_text(t("asset.virtual_hint")).changed() {
                    let rule = Some(ModelRule { lod: expected.is_some_and(|rule| rule.lod), clusters: on });
                    actions.push(Action::ModelImport { model: model.to_owned(), expected, rule });
                }
            }
            Err(error) => {
                ui.label(RichText::new(t("asset.profile_review")).color(theme::WARN)).on_hover_text(error);
            }
        }
        profile_button(ui, file, doc, t("asset.lod_hint"), actions);
    });
}

fn profile_button(ui: &mut egui::Ui, file: &Path, doc: Option<&Document>, hint: &str, actions: &mut Vec<Action>) {
    let dirty = doc.is_some_and(Document::is_dirty);
    let title = if dirty { t("asset.profile_dirty") } else { t("asset.profile") };
    if ui
        .add_enabled(doc.is_some() || file.is_file(), egui::Button::new(title))
        .on_hover_text(t("asset.profile_hint"))
        .on_disabled_hover_text(hint)
        .clicked()
    {
        actions.push(Action::OpenText(file.to_path_buf()));
    }
}

// ---------------------------------------------------------------------- shared bits

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// The line a preview shows instead of the picture. A file that is not there is not a decode failure: the panel says
/// the file is gone, not what the OS answered. A file that is there keeps the loader's own message, which is the
/// honest reason it cannot be read.
fn load_failure(path: &Path, error: impl Into<String>) -> String {
    if path.is_file() { tf("asset.error", &[("error", &error.into())]) } else { Blocked::Missing.text() }
}

/// What the headless asset preview resolved for an open file, or why it has nothing to say about it.
type Resolved = Option<Result<asset::AssetInfo, Blocked>>;

/// The toolbar's one line: what the file is, or the honest reason it cannot be previewed. `None` before the
/// resolution has run (the preview then keeps its own numbers).
fn resolved_line(resolved: &Resolved) -> Option<String> {
    match resolved {
        Some(Ok(info)) => Some(asset_summary(info)),
        Some(Err(blocked)) => Some(blocked.text()),
        None => None,
    }
}

/// One plain line about what the resolution found; matched so every field it can hold is used.
fn asset_summary(info: &asset::AssetInfo) -> String {
    let bytes = crate::i18n::file_size(info.bytes);
    match &info.state {
        asset::AssetState::Image { size: [w, h], format } => format!("{w} × {h} px · {format} · {bytes}"),
        asset::AssetState::Sound { duration, sample_rate, channels } => {
            format!("{} · {sample_rate} Hz · {channels} ch · {bytes}", fmt_time(*duration))
        }
        asset::AssetState::Model { triangles, vertices, materials, clips } => format!(
            "{} triangles · {} vertices · {} materials · {} clips · {bytes}",
            fmt_count(*triangles),
            fmt_count(*vertices),
            fmt_count(*materials),
            clips.len()
        ),
    }
}

fn fmt_time(secs: f64) -> String {
    let secs = secs.max(0.0);
    let m = (secs / 60.0).floor();
    format!("{}:{:04.1}", m as u64, secs - m * 60.0)
}

fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn wheel_steps(ui: &egui::Ui) -> f32 {
    ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                    egui::MouseWheelUnit::Line => delta.y,
                    egui::MouseWheelUnit::Page => delta.y * 3.0,
                    egui::MouseWheelUnit::Point => delta.y / 40.0,
                }),
                _ => None,
            })
            .sum()
    })
}

fn centered(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) {
    // Not `Ui::put`: its layout stretches the letters of every wrapped line over the whole width.
    let area = ui.available_rect_before_wrap();
    let text = text.into();
    let size = text.clone().into_galley(ui, Some(egui::TextWrapMode::Wrap), area.width(), egui::TextStyle::Body).size();
    let rect = Rect::from_center_size(area.center(), egui::vec2(area.width(), size.y.min(area.height())));
    let layout = egui::Layout::top_down(egui::Align::Center);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), |ui| ui.add(egui::Label::new(text).wrap()));
}

fn hint(painter: &egui::Painter, rect: Rect, text: &str) {
    let font = egui::FontId::proportional(12.0);
    let galley = painter.layout(text.to_string(), font, Color32::from_gray(220), (rect.width() - 24.0).max(40.0));
    let pos = rect.left_bottom() + egui::vec2(8.0, -8.0 - galley.size().y);
    let bg = Rect::from_min_size(pos - egui::vec2(4.0, 4.0), galley.size() + egui::vec2(8.0, 8.0));
    painter.rect_filled(bg, 4.0, Color32::from_black_alpha(150));
    painter.galley(pos, galley, Color32::WHITE);
}

fn toolbar_info(ui: &mut egui::Ui, line: String) {
    // Measure the row *after* translated controls and any optional text/animation buttons.
    let font = egui::TextStyle::Small.resolve(ui.style());
    let width = ui.fonts_mut(|fonts| fonts.layout_no_wrap(line.clone(), font, theme::TEXT_DIM).size().x);
    if ui.available_size_before_wrap().x < width {
        ui.end_row();
    }
    ui.add(egui::Label::new(RichText::new(&line).small().color(theme::TEXT_DIM)).truncate()).on_hover_text(line);
}

// ---------------------------------------------------------------------- image

struct ImagePreview {
    path: PathBuf,
    job: Option<JoinHandle<Result<egui::ColorImage, String>>>,
    image: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
    /// What the headless asset preview says the file is (its size and format come from the file, not from the
    /// decoded image, so the toolbar and the asset preview's own test assert the same numbers).
    info: Resolved,
    size_on_disk: u64,
    /// Image pixels per screen point; `None` = fit to the panel.
    zoom: Option<f32>,
    pan: Vec2,
    smooth: bool,
    checker: bool,
    can_sculpt: bool,
}

impl ImagePreview {
    fn new(path: PathBuf) -> Self {
        let mut p = Self {
            path,
            job: None,
            image: None,
            texture: None,
            error: None,
            info: None,
            size_on_disk: 0,
            zoom: None,
            pan: Vec2::ZERO,
            smooth: true,
            checker: true,
            can_sculpt: false,
        };
        p.reload();
        p
    }

    fn reload(&mut self) {
        let path = self.path.clone();
        self.size_on_disk = file_size(&path);
        // Reading an image's size is a header read: it needs no thread, and the toolbar has it immediately.
        self.info = Some(asset::inspect(&path));
        self.job = Some(std::thread::spawn(move || {
            let img = image::open(&path).map_err(|e| e.to_string())?.to_rgba8();
            let size = [img.width() as usize, img.height() as usize];
            Ok(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
        }));
    }

    fn options(&self) -> egui::TextureOptions {
        if self.smooth { egui::TextureOptions::LINEAR } else { egui::TextureOptions::NEAREST }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if self.job.as_ref().is_some_and(JoinHandle::is_finished) {
            match self.job.take().map(JoinHandle::join) {
                Some(Ok(Ok(image))) => {
                    let first = self.image.is_none();
                    // Small images are pixel art more often than not: sharp pixels.
                    if first && image.size[0].max(image.size[1]) <= 256 {
                        self.smooth = false;
                    }
                    let name = self.path.display().to_string();
                    let options = self.options();
                    match &mut self.texture {
                        Some(tex) => tex.set(image.clone(), options),
                        None => self.texture = Some(ctx.load_texture(name, image.clone(), options)),
                    }
                    self.can_sculpt = Brush::eligible(&image);
                    self.image = Some(image);
                    self.error = None;
                }
                Some(Ok(Err(e))) => self.error = Some(load_failure(&self.path, e)),
                _ => self.error = Some(load_failure(&self.path, "loader crashed")),
            }
        } else if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let ppp = ctx.pixels_per_point();
        let dims = self.image.as_ref().map(|i| i.size);

        let line = resolved_line(&self.info).unwrap_or_else(|| match dims {
            Some([w, h]) => format!("{w} × {h} px · {}", crate::i18n::file_size(self.size_on_disk)),
            None => crate::i18n::file_size(self.size_on_disk),
        });
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(self.zoom.is_none(), t("asset.fit")).on_hover_text(t("asset.fit_hint")).clicked() {
                self.zoom = None;
                self.pan = Vec2::ZERO;
            }
            if ui
                .selectable_label(self.zoom.is_some_and(|z| (z * ppp - 1.0).abs() < 1e-3), "1:1")
                .on_hover_text(t("asset.actual_hint"))
                .clicked()
            {
                self.zoom = Some(1.0 / ppp);
                self.pan = Vec2::ZERO;
            }
            ui.separator();
            let before = self.smooth;
            ui.checkbox(&mut self.smooth, t("asset.smooth")).on_hover_text(t("asset.smooth_hint"));
            if before != self.smooth {
                let options = self.options();
                if let (Some(tex), Some(img)) = (&mut self.texture, &self.image) {
                    tex.set(img.clone(), options);
                }
            }
            ui.checkbox(&mut self.checker, t("asset.checker")).on_hover_text(t("asset.checker_hint"));
            if self.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                && self.job.is_none()
                && self.error.is_none()
                && ui
                    .add_enabled(self.can_sculpt, egui::Button::new(format!("{}  {}", icon::TERRAIN, t("heightmap.title"))))
                    .on_hover_text(t("heightmap.hint"))
                    .on_disabled_hover_text(t("heightmap.unsupported"))
                    .clicked()
            {
                actions.push(Action::SculptHeightmap(self.path.clone()));
            }
            ui.separator();
            if ui.button(t("explorer.open_external")).clicked() {
                actions.push(Action::OpenExternal(self.path.clone()));
            }
            toolbar_info(ui, line);
        });

        if let Some(e) = &self.error {
            centered(ui, RichText::new(e).color(theme::ERROR));
            return;
        }
        let (Some(tex), Some([w, h])) = (&self.texture, dims) else {
            centered(ui, RichText::new(t("asset.loading")).color(theme::TEXT_DIM));
            return;
        };
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let img = Vec2::new(w as f32, h as f32);
        let fit = (rect.width() / img.x).min(rect.height() / img.y).max(1e-4);
        let mut scale = self.zoom.unwrap_or(fit);

        // Wheel: zoom around the cursor; drag: pan; double-click: fit.
        let wheel = if response.hovered() { wheel_steps(ui) } else { 0.0 };
        if wheel != 0.0 {
            let new = (scale * 1.15f32.powf(wheel)).clamp(fit.min(1.0) * 0.1, 64.0);
            if let Some(cursor) = response.hover_pos() {
                // Keep the image point under the cursor in place.
                let center = rect.center() + self.pan;
                let k = new / scale;
                self.pan += (cursor - center) * (1.0 - k);
            }
            scale = new;
            self.zoom = Some(scale);
        }
        if response.dragged() {
            self.pan += response.drag_delta();
            if self.zoom.is_none() {
                self.zoom = Some(scale);
            }
        }
        if response.double_clicked() {
            self.zoom = None;
            self.pan = Vec2::ZERO;
            scale = fit;
        }

        let painter = ui.painter_at(rect);
        let shown = Rect::from_center_size(rect.center() + self.pan, img * scale);
        if self.checker {
            let visible = shown.intersect(rect);
            painter.rect_filled(visible, 0.0, Color32::from_gray(0x9a));
            let cell = 10.0;
            let (x0, y0) = (((visible.left() - shown.left()) / cell).floor() as i64, ((visible.top() - shown.top()) / cell).floor() as i64);
            let (x1, y1) =
                (((visible.right() - shown.left()) / cell).ceil() as i64, ((visible.bottom() - shown.top()) / cell).ceil() as i64);
            for y in y0..y1 {
                for x in x0..x1 {
                    if (x + y) % 2 == 0 {
                        let min = shown.min + egui::vec2(x as f32 * cell, y as f32 * cell);
                        let r = Rect::from_min_size(min, egui::vec2(cell, cell)).intersect(visible);
                        painter.rect_filled(r, 0.0, Color32::from_gray(0x6a));
                    }
                }
            }
        } else {
            painter.rect_filled(shown.intersect(rect), 0.0, Color32::BLACK);
        }
        painter.image(tex.id(), shown, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        painter.rect_stroke(shown, 0.0, egui::Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Outside);

        // Pixel under the cursor.
        let mut status = format!("{:.0}%", scale * ppp * 100.0);
        if let (Some(cursor), Some(image)) = (response.hover_pos(), &self.image) {
            let p = (cursor - shown.min) / scale;
            if p.x >= 0.0 && p.y >= 0.0 && (p.x as usize) < w && (p.y as usize) < h {
                let (x, y) = (p.x as usize, p.y as usize);
                let [r, g, b, a] = image.pixels[y * w + x].to_srgba_unmultiplied();
                status = format!("{status} · {x}, {y} · RGBA {r} {g} {b} {a} · #{r:02x}{g:02x}{b:02x}{a:02x}");
            }
        }
        hint(&painter, rect, &format!("{status}\n{}", t("asset.image_hint")));
    }
}

// ---------------------------------------------------------------------- sound

struct LoadedSound {
    data: StaticSoundData,
    /// (min, max) of the mono mix per slice of the sound.
    peaks: Vec<(f32, f32)>,
    stereo: bool,
}

/// What a sound's loader thread found: the decoded sound (or the decoder's error) and the headless resolution of
/// the same file, so the toolbar's numbers and the waveform come from one read.
type SoundLoad = (Result<LoadedSound, String>, Resolved);

struct SoundPreview {
    path: PathBuf,
    job: Option<JoinHandle<SoundLoad>>,
    sound: Option<LoadedSound>,
    error: Option<String>,
    /// What the headless asset preview says the file is (duration, sample rate, channels).
    info: Resolved,
    size_on_disk: u64,
    handle: Option<StaticSoundHandle>,
    looping: bool,
    /// Linear amplitude 0..1.
    volume: f32,
    /// Where Play starts when nothing is playing (seconds).
    cursor: f64,
}

impl SoundPreview {
    fn new(path: PathBuf) -> Self {
        let mut p = Self {
            path,
            job: None,
            sound: None,
            error: None,
            info: None,
            size_on_disk: 0,
            handle: None,
            looping: false,
            volume: 0.8,
            cursor: 0.0,
        };
        p.reload();
        p
    }

    fn reload(&mut self) {
        self.stop();
        let path = self.path.clone();
        self.size_on_disk = file_size(&path);
        self.job = Some(std::thread::spawn(move || {
            // Decoding is off the UI thread; the resolution is the same read again, so it is done here too.
            let info = Some(asset::inspect(&path));
            let loaded = (|| {
                let data = StaticSoundData::from_file(&path).map_err(|e| e.to_string())?;
                let frames = &data.frames;
                let stereo = frames.iter().any(|f| (f.left - f.right).abs() > 1e-6);
                let n = frames.len();
                let buckets = PEAKS.min(n.max(1));
                let mut peaks = Vec::with_capacity(buckets);
                for b in 0..buckets {
                    let (s, e) = (b * n / buckets, ((b + 1) * n / buckets).max(b * n / buckets + 1).min(n));
                    let (mut lo, mut hi) = (0.0f32, 0.0f32);
                    for f in &frames[s.min(n)..e] {
                        let v = (f.left + f.right) * 0.5;
                        lo = lo.min(v);
                        hi = hi.max(v);
                    }
                    peaks.push((lo, hi));
                }
                Ok(LoadedSound { data, peaks, stereo })
            })();
            (loaded, info)
        }));
    }

    fn stop(&mut self) {
        if let Some(mut h) = self.handle.take() {
            h.stop(Tween::default());
        }
    }

    fn duration(&self) -> f64 {
        self.sound.as_ref().map_or(0.0, |s| s.data.duration().as_secs_f64())
    }

    fn playing(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !matches!(h.state(), PlaybackState::Stopped))
    }

    fn position(&self) -> f64 {
        match &self.handle {
            Some(h) if !matches!(h.state(), PlaybackState::Stopped) => h.position(),
            _ => self.cursor,
        }
    }

    fn decibels(&self) -> Decibels {
        if self.volume <= 0.001 { Decibels::SILENCE } else { Decibels(20.0 * self.volume.log10()) }
    }

    fn play(&mut self, audio: &mut Option<AudioManager<DefaultBackend>>, audio_error: &mut Option<String>, from: f64) {
        let Some(sound) = &self.sound else { return };
        if audio.is_none() {
            match AudioManager::<DefaultBackend>::new(AudioManagerSettings::default()) {
                Ok(m) => *audio = Some(m),
                Err(e) => {
                    *audio_error = Some(format!("{e:?}"));
                    return;
                }
            }
        }
        let Some(manager) = audio.as_mut() else { return };
        let mut data = sound.data.start_position(from).volume(self.decibels());
        if self.looping {
            data = data.loop_region(0.0..);
        }
        self.stop();
        match manager.play(data) {
            Ok(h) => {
                self.handle = Some(h);
                *audio_error = None;
            }
            Err(e) => *audio_error = Some(format!("{e:?}")),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if self.job.as_ref().is_some_and(JoinHandle::is_finished) {
            match self.job.take().map(JoinHandle::join) {
                Some(Ok((Ok(s), info))) => {
                    self.sound = Some(s);
                    self.info = info;
                    self.error = None;
                    self.cursor = self.cursor.min(self.duration());
                }
                Some(Ok((Err(e), info))) => {
                    self.info = info;
                    self.error = Some(load_failure(&self.path, e));
                }
                _ => self.error = Some(load_failure(&self.path, "loader crashed")),
            }
        } else if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        if self.handle.as_ref().is_some_and(|h| matches!(h.state(), PlaybackState::Stopped)) {
            self.handle = None;
            self.cursor = 0.0;
        }
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        audio: &mut Option<AudioManager<DefaultBackend>>,
        audio_error: &mut Option<String>,
        actions: &mut Vec<Action>,
    ) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let ready = self.sound.is_some();
        let duration = self.duration();

        ui.horizontal_wrapped(|ui| {
            let paused = self.handle.as_ref().is_some_and(|h| matches!(h.state(), PlaybackState::Paused | PlaybackState::Pausing));
            let playing = self.playing() && !paused;
            let (label, tip) = if playing { (icon::PAUSE, t("game.pause")) } else { (icon::RUN, t("asset.play")) };
            let space = ui.input(|i| i.key_pressed(egui::Key::Space)) && ui.memory(|m| m.focused().is_none());
            if ui.add_enabled(ready, theme::primary_button(label)).on_hover_text(format!("{tip} (Space)")).clicked() || (ready && space) {
                match &mut self.handle {
                    Some(h) if playing => h.pause(Tween::default()),
                    Some(h) if paused => h.resume(Tween::default()),
                    _ => {
                        let from = if self.cursor >= duration - 0.01 { 0.0 } else { self.cursor };
                        self.play(audio, audio_error, from);
                    }
                }
            }
            if ui.add_enabled(self.handle.is_some(), egui::Button::new(icon::STOP)).on_hover_text(t("viewport.stop")).clicked() {
                self.stop();
                self.cursor = 0.0;
            }
            if ui.selectable_label(self.looping, crate::theme::icon::LOOP).on_hover_text(t("asset.loop_hint")).clicked() {
                self.looping = !self.looping;
                if let Some(h) = &mut self.handle {
                    if self.looping { h.set_loop_region(0.0..) } else { h.set_loop_region(None::<Region>) }
                }
            }
            ui.label(if self.volume <= 0.001 { crate::theme::icon::MUTE } else { crate::theme::icon::VOLUME })
                .on_hover_text(t("asset.volume"));
            if ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false)).changed() {
                let db = self.decibels();
                if let Some(h) = &mut self.handle {
                    h.set_volume(db, Tween::default());
                }
            }
            ui.label(RichText::new(format!("{} / {}", fmt_time(self.position()), fmt_time(duration))).monospace());
            ui.separator();
            if ui.button(t("explorer.open_external")).clicked() {
                actions.push(Action::OpenExternal(self.path.clone()));
            }
            // The resolution answers with duration, sample rate and channels; while it has not run yet, the
            // decoded sound's own rate and its mono / stereo split stand in.
            let line = resolved_line(&self.info).or_else(|| {
                let s = self.sound.as_ref()?;
                let ch = if s.stereo { t("asset.stereo") } else { t("asset.mono") };
                Some(format!("{} Hz · {ch} · {}", s.data.sample_rate, crate::i18n::file_size(self.size_on_disk)))
            });
            if let Some(line) = line {
                toolbar_info(ui, line);
            }
        });
        if let Some(e) = audio_error.as_ref() {
            ui.colored_label(theme::ERROR, tf("asset.no_audio", &[("error", e)]));
        }

        if let Some(e) = &self.error {
            centered(ui, RichText::new(e).color(theme::ERROR));
            return;
        }
        let Some(sound) = &self.sound else {
            centered(ui, RichText::new(t("asset.loading")).color(theme::TEXT_DIM));
            return;
        };

        let rect = ui.available_rect_before_wrap().shrink2(egui::vec2(8.0, 8.0));
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect.expand(2.0));
        painter.rect_filled(rect, 4.0, theme::SURFACE);
        let mid = rect.center().y;
        painter.line_segment([Pos2::new(rect.left(), mid), Pos2::new(rect.right(), mid)], egui::Stroke::new(1.0, theme::BORDER));
        let pos = self.position();
        let played_x = if duration > 0.0 { rect.left() + (pos / duration) as f32 * rect.width() } else { rect.left() };
        let cols = rect.width().max(1.0) as usize;
        let n = sound.peaks.len();
        let half = rect.height() * 0.45;
        for c in 0..cols {
            let (s, e) = (c * n / cols, ((c + 1) * n / cols).max(c * n / cols + 1).min(n));
            let (mut lo, mut hi) = (0.0f32, 0.0f32);
            for &(a, b) in &sound.peaks[s.min(n)..e] {
                lo = lo.min(a);
                hi = hi.max(b);
            }
            let x = rect.left() + c as f32 + 0.5;
            let color = if x <= played_x { theme::ACCENT } else { Color32::from_rgb(0x6f, 0x8f, 0xb8) };
            let (top, bottom) = (mid - hi.clamp(-1.0, 1.0) * half, mid - lo.clamp(-1.0, 1.0) * half);
            painter.line_segment([Pos2::new(x, top.min(mid - 0.5)), Pos2::new(x, bottom.max(mid + 0.5))], egui::Stroke::new(1.0, color));
        }
        painter.line_segment([Pos2::new(played_x, rect.top()), Pos2::new(played_x, rect.bottom())], egui::Stroke::new(1.5, Color32::WHITE));

        // Click / drag on the waveform: seek.
        if let Some(p) = response.interact_pointer_pos().filter(|_| response.clicked() || response.dragged()) {
            let at = (((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64) * duration;
            match &mut self.handle {
                Some(h) => h.seek_to(at),
                None => self.cursor = at,
            }
        }
        if let Some(p) = response.hover_pos() {
            let at = (((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64) * duration;
            painter.line_segment(
                [Pos2::new(p.x, rect.top()), Pos2::new(p.x, rect.bottom())],
                egui::Stroke::new(1.0, Color32::from_white_alpha(60)),
            );
            response.clone().on_hover_text_at_pointer(fmt_time(at));
        }
        hint(&painter, rect, t("asset.sound_hint"));
        if self.playing() {
            ctx.request_repaint();
        }
    }
}

impl Drop for SoundPreview {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------- model

struct Target {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: egui::TextureId,
    size: (u32, u32),
}

#[derive(Default)]
struct ModelStats {
    nodes: usize,
    meshes: usize,
    vertices: usize,
    triangles: usize,
    /// The distinct materials the model's primitives use (the count the asset preview shows too).
    materials: usize,
    skins: usize,
    size: Vec3,
}

struct Orbit {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    dist: f32,
    /// Bounding radius (camera speeds and clip planes).
    radius: f32,
}

impl Orbit {
    fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }
}

/// The clip button is in an asset tab, where the normal scene shortcuts are deliberately disabled.
/// Check its separate, explicit destination both at draw time and just before editing the document.
pub(super) fn clip_target<'a>(
    scene: Option<&'a SceneDocument>,
    play: bool,
    game: &super::GameSession,
    animation: &anim::AnimationPreview,
    material: &crate::preview::material::MaterialPreview,
) -> Result<&'a SceneDocument, &'static str> {
    if play || game.is_running() {
        return Err(t("asset.clip_play"));
    }
    if let Some(reason) = game.write_blocker() {
        return Err(reason);
    }
    let scene = scene.ok_or_else(|| t("scene.none_open"))?;
    if !scene.edits_environment() {
        return Err(t("anim_track.scene_only"));
    }
    if scene.conflict {
        return Err(t("surface_study.conflict"));
    }
    if animation.editing_event() {
        return Err(t("asset.clip_draft"));
    }
    if material.pending() {
        return Err(t("surface_study.review"));
    }
    Ok(scene)
}

#[derive(Clone, Debug)]
pub struct ClipPlacement {
    model: PathBuf,
    source: Revision,
    clip: anim::Clip,
    scene: PathBuf,
    revision: u64,
    disk: Option<Revision>,
}

impl ClipPlacement {
    pub(super) fn apply(&self, ws: &mut super::Workspace) -> Result<engine::NodeId, String> {
        let stale = t("asset.clip_changed");
        if ws.dialog.is_some() || ws.palette.mode().is_some() || ws.visible_asset() != Some(self.model.as_path()) {
            return Err(stale.into());
        }
        let doc = clip_target(ws.scene.as_ref(), ws.viewport.play_active(), &ws.game, &ws.animation_preview, &ws.material_preview)?;
        if doc.path() != self.scene || doc.revision() != self.revision || doc.disk_revision() != self.disk || doc.changed_on_disk() {
            return Err(stale.into());
        }
        ImportSource::checked(&ws.project.root, &self.model, ImportPin::Model(None))?;
        if source_pending(&ws.docs, &self.model)
            || (ws.docs.get(&self.model).is_none()
                && self.model.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"))
                && ws.drafts.read_scene(&self.model, crate::drafts::SceneDraftKind::Text, None).is_some())
        {
            return Err(t("asset.model_pending").into());
        }
        let Some(Preview::Model(preview)) = ws.assets.previews.get(&self.model) else { return Err(stale.into()) };
        if preview.source != Some(self.source)
            || !preview.clips.contains(&self.clip)
            || file_tx::read_revision(&self.model).ok().flatten() != Some(self.source)
        {
            return Err(stale.into());
        }
        anim::insert_clip(ws.scene.as_mut().ok_or(stale)?, &self.model, &self.clip)
    }
}

/// Only CPU data crosses threads. GPU targets, renderer and controls stay with the tab.
struct LoadedModel {
    world: World,
    root: Option<ObjectId>,
    stats: ModelStats,
    center: Vec3,
    source: Option<Revision>,
    clips: Vec<anim::Clip>,
    size: u64,
}

impl LoadedModel {
    fn read(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Self, String> {
        if cancelled() {
            return Err("model loading cancelled".into());
        }
        let mut world = World::new();
        // This tab reuses its renderer. A replacement model can reuse slot
        // zero for different geometry, so its upload identities must not.
        world.assets.isolate_renderer_cache();
        world.scene.sky = None;
        world.scene.background = Color::rgb(0.11, 0.115, 0.13);
        world.scene.ambient = Color::rgb(0.42, 0.44, 0.5);
        world.scene.sun.direction = Vec3::new(-0.45, -1.0, -0.6);
        world.scene.sun.intensity = 1.1;
        let key = path.to_string_lossy();
        let full = world.assets.resolve(&key)?;
        let stamp = engine::vfs::modified(&full);
        let bytes = engine::vfs::read(&full)?;
        let model = engine::model_import::load_with_streams(&world.assets.root, full, stamp, &bytes, cancelled)?;
        if cancelled() {
            return Err("model loading cancelled".into());
        }
        let id = world.assets.insert_prepared_model_with_streams(&key, model)?;
        let root = engine::animation::spawn_model(&mut world, id, None);
        let model = world.assets.model(id).ok_or("model unavailable after import")?;
        let mut stats = ModelStats { nodes: model.nodes.len(), skins: model.skins.len(), size: model.bounds.size(), ..Default::default() };
        for prims in &model.meshes {
            for p in prims {
                stats.meshes += 1;
                if let Some(m) = world.assets.mesh(p.mesh) {
                    stats.vertices += m.vertices.len();
                    stats.triangles += m.indices.len() / 3;
                }
            }
        }
        // Counted by the asset preview's own measurement, so the two panels cannot report different numbers.
        stats.materials = crate::preview::asset::model_counts(&world, id).map_or(0, |counts| counts.materials);
        // Clip identity refers to the bytes just decoded, never a later reread.
        let source = (!model.clips.is_empty()).then(|| Revision::of(&bytes));
        let clips = model.clips.iter().map(|c| anim::Clip { name: c.name.clone(), duration: c.duration }).collect();
        let center = model.bounds.center();
        Ok(Self { world, root, stats, center, source, clips, size: bytes.len() as u64 })
    }
}

/// Each tab and each revision gets a separate reply channel. Start on first
/// display, not when a workspace restores a stack of hidden tabs.
#[derive(Default)]
struct ModelJob {
    rx: Option<mpsc::Receiver<Result<LoadedModel, Blocked>>>,
    cancelled: Arc<AtomicBool>,
}

impl ModelJob {
    fn poll(&mut self, path: &Path) -> Option<Result<LoadedModel, Blocked>> {
        if self.rx.is_none() {
            let path = path.to_owned();
            let cancel = self.cancelled.clone();
            let (tx, rx) = mpsc::channel();
            let start = std::thread::Builder::new().name("spark-model-preview".into()).spawn(move || {
                let cancelled = || cancel.load(Ordering::Relaxed);
                let result = super::run_guarded(|| LoadedModel::read(&path, &cancelled)).and_then(|result| result);
                if !cancelled() {
                    let _ = tx.send(result.map_err(|detail| if path.is_file() { Blocked::Unreadable(detail) } else { Blocked::Missing }));
                }
            });
            if let Err(e) = start {
                return Some(Err(Blocked::Unreadable(e.to_string())));
            }
            self.rx = Some(rx);
        }
        match self.rx.as_ref()?.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(Blocked::Unreadable("loader crashed".into()))),
        }
    }
}

impl Drop for ModelJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct ModelPreview {
    path: PathBuf,
    job: Option<ModelJob>,
    gpu: Option<egui_wgpu::RenderState>,
    renderer: Option<Renderer>,
    target: Option<Target>,
    world: Option<World>,
    root: Option<ObjectId>,
    error: Option<String>,
    gpu_error: Option<String>,
    stats: ModelStats,
    source: Option<Revision>,
    clips: Vec<anim::Clip>,
    /// Playing clip (index into `clips`).
    clip: Option<usize>,
    paused: bool,
    speed: f32,
    spin: bool,
    orbit: Orbit,
    size_on_disk: u64,
    last_frame: Instant,
}

impl ModelPreview {
    fn new(path: PathBuf, gpu: Option<egui_wgpu::RenderState>) -> Self {
        Self {
            path,
            job: Some(ModelJob::default()),
            gpu,
            renderer: None,
            target: None,
            world: None,
            root: None,
            error: None,
            gpu_error: None,
            stats: ModelStats::default(),
            source: None,
            clips: Vec::new(),
            clip: None,
            paused: false,
            speed: 1.0,
            spin: false,
            orbit: Orbit { target: Vec3::ZERO, yaw: 0.6, pitch: -0.35, dist: 4.0, radius: 1.0 },
            size_on_disk: 0,
            last_frame: Instant::now(),
        }
    }

    fn reload(&mut self) {
        // Old clip actions must become unusable before a new file is even read.
        self.source = None;
        self.error = None;
        self.job = Some(ModelJob::default());
    }

    /// Never wait for the filesystem, decoder or worker teardown on the UI thread.
    fn poll(&mut self, ctx: &egui::Context) -> bool {
        let Some(job) = &mut self.job else { return true };
        let Some(result) = job.poll(&self.path) else {
            ctx.request_repaint_after(Duration::from_millis(30));
            return false;
        };
        self.job = None;
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(error) => {
                self.error = Some(error.text());
                self.source = None;
                self.clip = None;
                self.clips.clear();
                self.world = None;
                self.root = None;
                self.size_on_disk = 0;
                return true;
            }
        };
        let first = self.world.is_none();
        let playing = self.clip.and_then(|i| self.clips.get(i).cloned());
        self.source = loaded.source;
        self.clips = loaded.clips;
        self.stats = loaded.stats;
        self.world = Some(loaded.world);
        self.root = loaded.root;
        self.size_on_disk = loaded.size;
        self.last_frame = Instant::now();
        // Keep the camera on reloads of the same file; frame it the first time.
        let radius = (self.stats.size.length() * 0.5).max(0.01);
        let center = loaded.center;
        if first || (self.orbit.radius - radius).abs() > radius * 0.5 {
            self.orbit.target = if center.is_finite() { center } else { Vec3::ZERO };
            self.orbit.radius = if radius.is_finite() { radius } else { 1.0 };
            self.frame();
        }
        match playing.and_then(|clip| self.clips.iter().position(|c| *c == clip)) {
            Some(c) => self.play_clip(Some(c)),
            None => self.clip = None,
        }
        true
    }

    /// Camera distance that shows the whole model.
    fn frame(&mut self) {
        let fov = 45f32.to_radians();
        self.orbit.dist = self.orbit.radius / (fov * 0.5).sin() * 1.1;
    }

    fn reset_view(&mut self) {
        self.orbit.yaw = 0.6;
        self.orbit.pitch = -0.35;
        self.frame();
    }

    fn play_clip(&mut self, clip: Option<usize>) {
        self.clip = clip;
        self.paused = false;
        let (Some(world), Some(root)) = (&mut self.world, self.root) else { return };
        match clip.and_then(|c| self.clips.get(c)) {
            Some(anim::Clip { name, .. }) => {
                let p = AnimParams { looping: true, speed: self.speed, fade: 0.0, restart: true, inertial: false };
                if let Err(e) = engine::animation::play(world, root, name, p) {
                    log::warn!("{e}");
                }
            }
            None => engine::animation::stop(world, root, 0.0),
        }
    }

    fn ensure_gpu(&mut self, size: (u32, u32)) -> bool {
        let Some(rs) = &self.gpu else { return false };
        if self.renderer.is_none() {
            match Renderer::from_device(rs.instance.clone(), &rs.adapter, rs.device.clone(), rs.queue.clone(), size.0, size.1) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    log::error!("model preview: {e}");
                    self.gpu_error = Some(e);
                    return false;
                }
            }
        }
        let Some(renderer) = &mut self.renderer else { return false };
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return true;
        }
        renderer.resize(size.0, size.1);
        let texture = rs.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark model preview"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[VIEW_FORMAT],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor { format: Some(VIEW_FORMAT), ..Default::default() });
        let egui_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut egui_renderer = rs.renderer.write();
        let id = match &self.target {
            Some(old) => {
                egui_renderer.update_egui_texture_from_wgpu_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear, old.id);
                old.id
            }
            None => egui_renderer.register_native_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear),
        };
        self.target = Some(Target { _texture: texture, view, id, size });
        true
    }

    fn render(&mut self) {
        let (Some(r), Some(target), Some(world)) = (&mut self.renderer, &self.target, &mut self.world) else { return };
        let (w, h) = target.size;
        world.canvas.set_output_size(w, h);
        let internal = world.render.internal_size(w, h);
        world.canvas.begin_frame(internal);
        let o = &self.orbit;
        let cam = &mut world.scene.camera;
        cam.rotation = o.rotation();
        cam.position = o.target + cam.rotation * Vec3::new(0.0, 0.0, o.dist);
        cam.fov = 45.0;
        cam.near = (o.dist * 0.01).max(0.001);
        cam.far = o.dist * 4.0 + o.radius * 4.0;
        self.gpu_error = r.render_to_view(world, &target.view, VIEW_FORMAT).err().map(|e| e.to_string());
    }

    fn clip_menu(&mut self, ui: &mut egui::Ui, target: Result<&SceneDocument, &'static str>, actions: &mut Vec<Action>) {
        let count = tf("asset.clips", &[("n", &self.clips.len())]);
        let selected = self.clip.and_then(|i| self.clips.get(i)).map_or_else(|| t("asset.rest_pose"), |c| c.name.as_str());
        let mut pick = self.clip;
        ui.add_enabled_ui(!self.clips.is_empty(), |ui| {
            let destination = target.ok().map(|doc| (doc.path(), doc.revision()));
            egui::ComboBox::from_id_salt(("model-clip", &self.path, destination))
                .selected_text(format!("{count} · {selected}"))
                .width(200.0)
                .truncate()
                .show_ui(ui, |ui| {
                    ui.set_width(265.0);
                    ui.selectable_value(&mut pick, None, t("asset.rest_pose"));
                    if let Err(reason) = target {
                        ui.add(egui::Label::new(RichText::new(reason).small().color(theme::WARN)).wrap());
                    }
                    let mut occurrences = HashMap::new();
                    for c in &self.clips {
                        *occurrences.entry(c.name.as_str()).or_insert(0_u32) += 1;
                    }
                    for (i, clip) in self.clips.iter().enumerate() {
                        let name = clip.name.as_str();
                        let valid = !name.trim().is_empty() && occurrences[name] == 1 && clip.duration.is_finite() && clip.duration > 0.0;
                        ui.push_id(i, |ui| {
                            ui.horizontal(|ui| {
                                let available = if valid { target } else { Err(t("anim_track.bad_clip")) };
                                let add = ui.add_enabled(available.is_ok(), egui::Button::new(t("asset.place_clip")));
                                if let (Ok(doc), Some(source)) = (available, self.source) {
                                    if add
                                        .on_hover_text_at_pointer(tf(
                                            "asset.place_clip_tip",
                                            &[("scene", &doc.file_name()), ("clip", &name)],
                                        ))
                                        .clicked()
                                    {
                                        actions.push(Action::PlaceClip(Box::new(ClipPlacement {
                                            model: self.path.clone(),
                                            source,
                                            clip: clip.clone(),
                                            scene: doc.path().to_owned(),
                                            revision: doc.revision(),
                                            disk: doc.disk_revision(),
                                        })));
                                        ui.close();
                                    }
                                } else if let Err(reason) = available {
                                    add.on_disabled_hover_text(reason);
                                }
                                let label = format!("{name} ({:.1} {})", clip.duration, t("anim_track.seconds"));
                                if ui
                                    .add_enabled(valid, egui::Button::selectable(pick == Some(i), &label).truncate())
                                    .on_hover_text(label)
                                    .clicked()
                                {
                                    pick = Some(i);
                                }
                            })
                        });
                    }
                })
                .response
                .on_hover_text(t("asset.animation"));
        });
        if pick != self.clip {
            self.play_clip(pick);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, target: Result<&SceneDocument, &'static str>, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;

        ui.horizontal_wrapped(|ui| {
            self.clip_menu(ui, target, actions);
            if self.clip.is_some() {
                let (label, tip) = if self.paused { (icon::RUN, t("game.resume")) } else { (icon::PAUSE, t("game.pause")) };
                if ui.button(label).on_hover_text(tip).clicked() {
                    self.paused = !self.paused;
                }
                ui.label(t("asset.speed"));
                if ui.add(egui::DragValue::new(&mut self.speed).speed(0.02).range(0.0..=5.0).suffix("×")).changed()
                    && let (Some(world), Some(root)) = (&mut self.world, self.root)
                {
                    engine::animation::set_speed(world, root, self.speed);
                }
            }
            ui.separator();
            if theme::icon_button(ui, icon::SPIN, self.spin, t("asset.spin_hint")).clicked() {
                self.spin = !self.spin;
            }
            if theme::icon_button(ui, icon::CAMERA_RESET, false, t("asset.frame_hint")).clicked() {
                self.reset_view();
            }
            if theme::icon_button(ui, icon::RELOAD, false, t("asset.reload_hint")).clicked() {
                self.reload();
            }
            ui.separator();
            if self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gltf")) && ui.button(t("asset.open_text")).clicked() {
                actions.push(Action::OpenText(self.path.clone()));
            }
            if ui.button(t("explorer.open_external")).clicked() {
                actions.push(Action::OpenExternal(self.path.clone()));
            }
            toolbar_info(ui, crate::i18n::file_size(self.size_on_disk));
        });

        if self.job.is_some() {
            ctx.request_repaint();
            centered(ui, t("asset.loading"));
            return;
        }
        if let (Some(clip), Some(world), Some(root)) = (self.clip, &mut self.world, self.root)
            && let Some(anim::Clip { duration, .. }) = self.clips.get(clip)
            && *duration > 0.0
        {
            let mut time = engine::animation::time(world, root).clamp(0.0, *duration);
            ui.horizontal(|ui| {
                ui.label(t("asset.animation_time"));
                if ui.add(egui::Slider::new(&mut time, 0.0..=*duration).suffix(format!(" {}", crate::i18n::t("units.s")))).changed() {
                    self.paused = true;
                    if let Err(e) = engine::animation::seek(world, root, time) {
                        log::warn!("cannot seek animation preview: {e}");
                    }
                }
            });
        }

        if let Some(e) = &self.error {
            centered(ui, RichText::new(e).color(theme::ERROR));
            return;
        }
        if self.gpu.is_none() {
            centered(ui, RichText::new(t("asset.no_gpu")).color(theme::TEXT_DIM));
            return;
        }
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let ppp = ctx.pixels_per_point();
        let size = ((rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32);
        if rect.width() < 2.0 || rect.height() < 2.0 || !self.ensure_gpu(size) {
            // A refused device (`SPK-1501`) builds no renderer, so the preview shows the reason instead of nothing.
            if let Some(e) = &self.gpu_error {
                ui.put(rect, egui::Label::new(RichText::new(e).color(theme::ERROR)).wrap());
            }
            return;
        }

        // LMB: orbit; RMB / MMB / Shift+LMB: pan; wheel: zoom; double-click: frame.
        let shift = ui.input(|i| i.modifiers.shift);
        let d = response.drag_delta();
        let pan = response.dragged_by(egui::PointerButton::Middle)
            || response.dragged_by(egui::PointerButton::Secondary)
            || (shift && response.dragged_by(egui::PointerButton::Primary));
        if pan {
            let rot = self.orbit.rotation();
            let k = self.orbit.dist * 0.0018;
            self.orbit.target += (rot * Vec3::X * -d.x + rot * Vec3::Y * d.y) * k;
        } else if response.dragged_by(egui::PointerButton::Primary) {
            self.orbit.yaw -= d.x * 0.01;
            self.orbit.pitch = (self.orbit.pitch - d.y * 0.01).clamp(-1.55, 1.55);
        }
        let wheel = if response.hovered() { wheel_steps(ui) } else { 0.0 };
        if wheel != 0.0 {
            self.orbit.dist = (self.orbit.dist * 0.88f32.powf(wheel)).clamp(self.orbit.radius * 0.05, self.orbit.radius * 200.0);
        }
        if response.double_clicked() {
            self.reset_view();
        }

        let animating = self.clip.is_some() && !self.paused;
        if let Some(world) = &mut self.world
            && animating
        {
            engine::animation::update(world, dt);
        }
        if self.spin && !response.dragged() {
            self.orbit.yaw += dt * 0.6;
        }
        if animating || self.spin {
            ctx.request_repaint();
        }
        self.render();
        if let Some(target) = &self.target {
            ui.painter().image(target.id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        let painter = ui.painter_at(rect);
        if let Some(e) = &self.gpu_error {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, e, egui::FontId::proportional(12.0), theme::ERROR);
        }
        hint(&painter, rect, t("asset.model_hint"));
        let info = egui::Rect::from_center_size(rect.right_top() + egui::vec2(-18., 18.), egui::vec2(24., 24.));
        if rect.contains_rect(info) {
            painter.circle_filled(info.center(), 12., Color32::from_black_alpha(155));
            theme::symbol(&painter, info.center(), icon::INFO, 16., theme::TEXT);
            ui.interact(info, ui.id().with("model-stats"), egui::Sense::hover()).on_hover_text(self.summary());
        }
    }

    fn summary(&self) -> String {
        let s = &self.stats;
        let mut text = tf(
            "asset.stats",
            &[
                ("nodes", &fmt_count(s.nodes)),
                ("meshes", &fmt_count(s.meshes)),
                ("vertices", &fmt_count(s.vertices)),
                ("triangles", &fmt_count(s.triangles)),
                ("materials", &fmt_count(s.materials)),
            ],
        );
        text.push_str(&format!(
            "\n{}",
            tf(
                "asset.size_m",
                &[("x", &format!("{:.2}", s.size.x)), ("y", &format!("{:.2}", s.size.y)), ("z", &format!("{:.2}", s.size.z))]
            )
        ));
        if !self.clips.is_empty() || s.skins > 0 {
            text.push_str(&format!("\n{}", tf("asset.anim_stats", &[("clips", &self.clips.len()), ("skins", &s.skins)])));
        }
        text
    }
}

impl Drop for ModelPreview {
    fn drop(&mut self) {
        if let (Some(rs), Some(target)) = (&self.gpu, &self.target) {
            rs.renderer.write().free_texture(&target.id);
        }
    }
}

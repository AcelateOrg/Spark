//! A surface study is local to this tab until Apply. The scene (including
//! ordinary undo, prefab overrides and save conflicts) stays the only author.
use eframe::egui;
use engine::{Color, Command, Material, NodeId, ObjectId, file_tx};
use spark_reflect::Value;

use super::stage::Stage;
use crate::i18n::t;
use crate::scene::{
    AssetDrag, SceneEvent,
    document::SceneDocument,
    inspector::{self, material::Files},
};
use crate::theme::{self, icon};

#[derive(Clone, PartialEq)]
pub(super) struct Texture {
    pub(super) path: String,
    revision: file_tx::Revision,
}

impl Texture {
    fn pick(doc: &SceneDocument, path: &str) -> Result<Self, String> {
        let path = inspector::checked_file(doc.root(), path, engine::ImageData::SOURCE_EXTENSIONS)
            .ok_or_else(|| t("surface_study.bad_image").to_owned())?;
        let revision = file_tx::read_revision(&doc.root().join(&path))
            .map_err(|e| e.to_string())?
            .ok_or_else(|| t("surface_study.bad_image").to_owned())?;
        Ok(Self { path, revision })
    }
}

/// Only compare handles within their own material slot and scene.
fn slot(m: &Material, field: &str) -> Option<u32> {
    match field {
        "shader" => m.shader.map(|id| id.0),
        "texture" => m.texture.map(|id| id.0),
        "normal_map" => m.normal_map.map(|id| id.0),
        "orm_map" => m.orm_map.map(|id| id.0),
        "emissive_map" => m.emissive_map.map(|id| id.0),
        _ => None,
    }
}

pub(super) struct Study {
    generation: u64,
    target: NodeId,
    object: ObjectId,
    name: String,
    before: Material,
    pub(super) edit: Material,
    pub(super) replacement: Option<Texture>,
}

impl Study {
    fn selected(doc: &SceneDocument) -> Option<Self> {
        let [id] = doc.selection() else { return None };
        let object = doc.object(id)?;
        doc.world.scene[object].mesh?;
        let before = doc.world.scene[object].material;
        Some(Self {
            generation: doc.world.assets.generation(),
            target: id.clone(),
            object,
            name: doc.display_name(id),
            before,
            edit: before,
            replacement: None,
        })
    }

    fn pending(&self) -> bool {
        self.edit != self.before || self.replacement.is_some()
    }

    fn here(&self, doc: &SceneDocument) -> bool {
        self.generation == doc.world.assets.generation()
            && doc.object(&self.target) == Some(self.object)
            && doc.world.scene[self.object].mesh.is_some()
    }

    fn check(&self, doc: &SceneDocument) -> Result<(), &'static str> {
        if !self.here(doc) {
            return Err("surface_study.another_scene");
        }
        if doc.selection() != std::slice::from_ref(&self.target) {
            return Err("surface_study.another_target");
        }
        if doc.world.scene[self.object].material != self.before {
            return Err("surface_study.changed");
        }
        if doc.conflict {
            return Err("surface_study.conflict");
        }
        Ok(())
    }

    fn pick_texture(&mut self, doc: &SceneDocument, path: &str) -> Result<(), String> {
        let file = Texture::pick(doc, path)?;
        self.edit.texture = None;
        self.replacement = Some(file);
        Ok(())
    }

    /// Build a *field diff*, not a replacement of the object or material. In
    /// particular a change to roughness must not detach inherited prefab maps.
    fn apply(&self, doc: &mut SceneDocument, preview: &Stage) -> Result<(), String> {
        self.check(doc).map_err(|key| t(key).to_owned())?;
        let before = doc.world.material_value(&self.before);
        let Value::Map(fields) = doc.world.material_value(&self.edit) else { return Err(t("surface_study.changed").to_owned()) };
        let mut batch = Vec::new();
        for (field, value) in fields {
            if !engine::MATERIAL_ASSETS.contains(&field.as_str()) && before.field(&field) != Some(&value) {
                batch.push(Command::SetProperty { node: self.target.clone(), path: format!("material.{field}"), value });
            }
        }
        // The inverse for an outgoing generated map is Command::Restore. A
        // *new* generated map from another object has no file to serialize.
        for field in engine::MATERIAL_ASSETS {
            let previous = slot(&self.before, field);
            let next = slot(&self.edit, field);
            let value = if field == "texture"
                && let Some(file) = &self.replacement
            {
                if Texture::pick(doc, &file.path)? != *file {
                    return Err(t("surface_study.file_changed").to_owned());
                }
                // The preview decodes from disk. A document can still have
                // yesterday's pixels cached under the same path until the
                // watcher catches up. Do not silently commit a different map.
                let current = doc.world.assets.load_texture_ref(&file.path)?;
                let shown = preview.world.scene[preview.object].material.texture.and_then(|id| preview.world.assets.texture(id));
                if shown.is_none() || shown != doc.world.assets.texture(current) {
                    return Err(t("surface_study.stale_cache").to_owned());
                }
                if self.before.texture == Some(current) {
                    continue;
                }
                Value::Asset(file.path.clone())
            } else if previous == next {
                continue;
            } else if next.is_none() {
                Value::None
            } else if let Some(path) = doc.world.material_asset_ref(&self.edit, field) {
                Value::Asset(path)
            } else {
                return Err(format!("{}: {field}", t("surface_study.generated")));
            };
            batch.push(Command::SetProperty { node: self.target.clone(), path: format!("material.{field}"), value });
        }
        if !batch.is_empty() {
            doc.apply(Command::Batch(batch))?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Workbench {
    pub(super) study: Option<Study>,
    pub(super) original: bool,
    files: Files,
    lookup: String,
    pub(super) error: Option<String>,
    last_apply: Option<(u64, u64, NodeId)>,
}

impl Workbench {
    pub(super) fn pending(&self) -> bool {
        self.study.as_ref().is_some_and(Study::pending)
    }

    fn sync(&mut self, doc: &SceneDocument) {
        self.study = Study::selected(doc);
        self.error = None;
        self.original = false;
        self.files = Files::default();
        self.lookup.clear();
    }

    /// Tab switching, Play, selection changes and reloads never silently rebind
    /// an unsaved material to another node, even when node IDs are reused.
    pub(super) fn prepare(&mut self, ui: &mut egui::Ui, doc: Option<&mut SceneDocument>) -> bool {
        let Some(doc) = doc else {
            ui.label(t("surface_study.pick"));
            if self.pending() {
                ui.colored_label(theme::WARN, t("surface_study.kept"));
                if ui.button(t("surface_study.discard")).clicked() {
                    *self = Self::default();
                }
            }
            return false;
        };
        if !self.pending()
            && self.study.as_ref().is_none_or(|s| {
                !s.here(doc) || doc.selection() != std::slice::from_ref(&s.target) || s.before != doc.world.scene[s.object].material
            })
        {
            self.sync(doc);
        }
        let Some(study) = &mut self.study else {
            ui.weak(t("surface_study.pick"));
            return false;
        };
        if let Err(key) = study.check(doc) {
            ui.add(egui::Label::new(egui::RichText::new(study.name.as_str()).strong()).truncate()).on_hover_text(study.name.as_str());
            ui.colored_label(theme::WARN, t(key));
            if study.here(doc) && doc.selection() != std::slice::from_ref(&study.target) && ui.button(t("surface_study.return")).clicked() {
                doc.select(study.target.clone());
            }
            if study.pending() && ui.button(t("surface_study.discard")).clicked() {
                self.sync(doc);
            }
            return false;
        }
        study.name = doc.display_name(&study.target);
        true
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui, doc: &SceneDocument) {
        let Some(study) = &mut self.study else { return };
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("surface_study.new")).on_hover_text(t("surface_study.local")).clicked() {
                study.edit = Material::pbr(Color::WHITE, 0., 0.55);
                study.replacement = None;
                self.original = false;
                self.error = None;
            }
            let copy = ui.menu_button(t("surface_study.copy"), |ui| material_source(ui, doc, &study.target, &mut self.lookup));
            if copy.inner.is_none() {
                self.lookup.clear();
            }
            if let Some(m) = copy.inner.flatten() {
                study.edit = m;
                study.replacement = None;
                self.original = false;
                self.error = None;
            }
        });
        let previous = study.edit;
        ui.horizontal_wrapped(|ui| {
            let c = study.edit.color;
            let mut srgb = inspector::color_to_u8([c.r, c.g, c.b, c.a]);
            if ui.color_edit_button_srgba_unmultiplied(&mut srgb).changed() {
                let [r, g, b, a] = inspector::color_from_u8(srgb);
                study.edit.color = Color::rgba(r, g, b, a);
            }
            ui.label(t("surface_study.base"));
        });
        let active = study.replacement.as_ref().map(|f| f.path.clone()).or_else(|| doc.world.material_asset(&study.edit, "texture"));
        let mut picked = None;
        let row = ui.horizontal_wrapped(|ui| {
            let menu = ui
                .menu_button(t("surface_study.texture"), |ui| self.files.choose(ui, doc, "texture", engine::ImageData::SOURCE_EXTENSIONS));
            if menu.inner.is_none() {
                self.files = Files::default();
            }
            picked = menu.inner.flatten();
            if (study.replacement.is_some() || study.edit.texture.is_some())
                && theme::icon_button_sized(ui, icon::CLOSE, false, t("inspect_ui.clear_asset"), 22.).clicked()
            {
                study.replacement = None;
                study.edit.texture = None;
                self.original = false;
                self.error = None;
            }
        });
        let path = active.as_deref().unwrap_or_else(|| t("surface_study.drop"));
        let file_label = ui.add(egui::Label::new(egui::RichText::new(path).small().color(theme::TEXT_DIM)).truncate()).on_hover_text(path);
        if let Some(payload) = row.response.union(file_label).dnd_release_payload::<AssetDrag>() {
            picked = Some(payload.0.strip_prefix(doc.root()).ok().and_then(|p| p.to_str()).unwrap_or_default().replace('\\', "/"));
        }
        if let Some(path) = picked {
            self.error = study.pick_texture(doc, &path).err();
            self.original = false;
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut study.edit.pbr, "PBR");
            ui.checkbox(&mut study.edit.unlit, t("surface_study.unlit"));
        });
        if study.edit.shader.is_some() {
            ui.colored_label(theme::WARN, t("surface_study.shader"));
        }
        if study.edit.orm_map.is_some() {
            ui.weak(t("surface_study.orm"));
        }
        ui.add_enabled_ui(study.edit.pbr && !study.edit.unlit, |ui| {
            finish_pad(ui, &mut study.edit);
            for (key, n) in [("surface_study.rough", &mut study.edit.roughness), ("surface_study.metal", &mut study.edit.metallic)] {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::DragValue::new(n).range(0.0..=1.0).speed(0.005).fixed_decimals(2));
                    ui.label(t(key));
                });
            }
        });
        if previous != study.edit {
            self.original = false;
            self.error = None;
        }
        ui.weak(t("surface_study.local"));
    }

    pub(super) fn header(&mut self, ui: &mut egui::Ui) {
        let Some(study) = &self.study else { return };
        ui.add(egui::Label::new(egui::RichText::new(study.name.as_str()).strong()).truncate()).on_hover_text(study.name.as_str());
        if let Some(error) = &self.error {
            ui.add(egui::Label::new(egui::RichText::new(error.as_str()).color(theme::ERROR)).truncate()).on_hover_text(error.as_str());
        }
        if study.pending() {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.original, true, t("surface_study.before"));
                ui.selectable_value(&mut self.original, false, t("surface_study.after"));
            });
        } else {
            self.original = false;
        }
    }

    pub(super) fn footer(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>, preview: Option<&Stage>) {
        let Some(study) = &self.study else { return };
        if study.pending() {
            ui.horizontal_wrapped(|ui| {
                let apply = ui
                    .add_enabled(preview.is_some() && !self.original, theme::primary_button(t("surface_study.apply")))
                    .on_disabled_hover_text(if self.original { t("surface_study.edit_draft") } else { t("surface_study.invalid") });
                if apply.clicked()
                    && let (Some(study), Some(preview)) = (self.study.as_ref(), preview)
                {
                    let old = doc.revision();
                    match study.apply(doc, preview) {
                        Ok(()) => {
                            if doc.revision() != old {
                                self.last_apply = Some((doc.world.assets.generation(), doc.revision(), study.target.clone()));
                            }
                            self.sync(doc);
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                if ui.button(t("surface_study.discard")).clicked() {
                    self.sync(doc);
                }
            });
        } else {
            let recent = self.last_apply.as_ref().is_some_and(|(generation, revision, id)| {
                *generation == study.generation && *revision == doc.revision() && *id == study.target
            });
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(doc.is_dirty(), theme::primary_button(t("surface_study.save"))).clicked() {
                    events.push(SceneEvent::SaveScene);
                }
                if recent && theme::icon_button(ui, icon::UNDO, false, t("surface_study.undo")).clicked() {
                    match doc.undo() {
                        Ok(_) => self.sync(doc),
                        Err(e) => self.error = Some(e),
                    }
                }
            });
        }
    }
}

fn material_source(ui: &mut egui::Ui, doc: &SceneDocument, target: &NodeId, lookup: &mut String) -> Option<Material> {
    let size = ui.ctx().content_rect().size();
    ui.set_width((size.x - 52.).clamp(128., 300.));
    theme::search_field(ui, lookup, t("surface_study.find"), ui.available_width());
    let needle = lookup.trim().to_lowercase();
    let mut selected = None;
    egui::ScrollArea::vertical().max_height((size.y * 0.42).min(300.)).show(ui, |ui| {
        let mut count = 0;
        for (oid, object) in doc.world.scene.iter() {
            if object.mesh.is_none() {
                continue;
            }
            let Some(id) = doc.id_of(oid) else { continue };
            if id == *target {
                continue;
            }
            let name = doc.display_name(&id);
            if !needle.is_empty() && !name.to_lowercase().contains(&needle) {
                continue;
            }
            if count == 200 {
                ui.weak(t("inspect_ui.too_many"));
                break;
            }
            count += 1;
            let response = ui.horizontal(|ui| {
                let color = object.material.color;
                let [r, g, b, _] = inspector::color_to_u8([color.r, color.g, color.b, 1.]);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(16., 16.), egui::Sense::hover());
                ui.painter().rect_filled(rect, 4., egui::Color32::from_rgb(r, g, b));
                ui.add(egui::Button::selectable(false, name.as_str()).truncate().min_size(egui::vec2(ui.available_width(), 24.)))
                    .on_hover_text(format!("{name} · {id}"))
            });
            if response.inner.clicked() {
                selected = Some(object.material);
                ui.close();
            }
        }
        if count == 0 {
            ui.weak(t("surface_study.empty"));
        }
    });
    selected
}

/// A two-axis finish control, not a second renderer: the adjacent preview is
/// drawn by Spark. Keyboard arrows move by .01; the number fields allow entry.
fn finish_pad(ui: &mut egui::Ui, m: &mut Material) {
    let size = egui::vec2(ui.available_width().max(48.), 84.);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let response = response.on_hover_text(t("surface_study.pad"));
    let area = rect.shrink(8.);
    if (response.clicked() || response.dragged())
        && let Some(p) = response.interact_pointer_pos()
    {
        response.request_focus();
        m.roughness = ((p.x - area.left()) / area.width()).clamp(0., 1.);
        m.metallic = ((area.bottom() - p.y) / area.height()).clamp(0., 1.);
    }
    if response.has_focus() && ui.is_enabled() {
        ui.input_mut(|input| {
            for (key, dx, dy) in [
                (egui::Key::ArrowRight, 1., 0.),
                (egui::Key::ArrowLeft, -1., 0.),
                (egui::Key::ArrowUp, 0., 1.),
                (egui::Key::ArrowDown, 0., -1.),
            ] {
                if input.consume_key(egui::Modifiers::NONE, key) {
                    m.roughness = (m.roughness + 0.01 * dx).clamp(0., 1.);
                    m.metallic = (m.metallic + 0.01 * dy).clamp(0., 1.);
                }
            }
        });
    }
    let p = egui::pos2(area.left() + area.width() * m.roughness.clamp(0., 1.), area.bottom() - area.height() * m.metallic.clamp(0., 1.));
    let paint = ui.painter();
    paint.rect_filled(rect, theme::RADIUS, theme::SURFACE);
    for step in 0..=4 {
        let q = step as f32 / 4.;
        paint.vline(area.left() + area.width() * q, area.y_range(), egui::Stroke::new(1., theme::BORDER));
        paint.hline(area.x_range(), area.top() + area.height() * q, egui::Stroke::new(1., theme::BORDER));
    }
    let ink = egui::Stroke::new(1., theme::ACCENT);
    paint.hline(area.x_range(), p.y, ink);
    paint.vline(p.x, area.y_range(), ink);
    paint.circle_filled(p, 5., theme::PANEL);
    paint.circle_stroke(p, 5., egui::Stroke::new(2., theme::ACCENT));
    if response.has_focus() {
        theme::focus_ring(ui, rect);
    }
    ui.small(t("surface_study.axes"));
}

#[cfg(test)]
mod tests {
    use super::super::{resolve, stage::Key};
    use super::*;
    use crate::scene::document::NewNode;
    use engine::{ImageData, Vec3};

    #[test]
    fn texture_and_finish_are_local_until_a_checked_single_undoable_apply() {
        let root = crate::preview::fixtures::temp_dir("material-study");
        let scene = root.join("one.scene");
        let file = root.join("tile.png");
        let red = ImageData::solid(Color::RED);
        let blue = ImageData::solid(Color::BLUE);
        red.save_png(&file).unwrap();
        let mut doc = SceneDocument::new_scene(&root, &scene);
        let a = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        let b = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        doc.select(a.clone());
        doc.save().unwrap();
        let mut study = Study::selected(&doc).unwrap();
        study.edit = Material::pbr(Color::WHITE, 0.8, 0.15);
        study.pick_texture(&doc, "tile.png").unwrap();
        let mut proposed = resolve(&doc).unwrap();
        proposed.material = study.edit;
        let preview = Stage::build(&doc, &proposed, study.replacement.as_ref()).unwrap();
        let pixels = |stage: &Stage| {
            let map = stage.world.scene[stage.object].material.texture.unwrap();
            stage.world.assets.texture(map).unwrap().clone()
        };
        assert_eq!(pixels(&preview), red);
        assert!(!doc.is_dirty());
        doc.select(b);
        assert!(study.apply(&mut doc, &preview).is_err(), "selection changed");
        doc.select(a.clone());
        // The document has cached an earlier version of this same path.
        doc.world.assets.load_texture_ref("tile.png").unwrap();
        blue.save_png(&file).unwrap();
        assert!(study.apply(&mut doc, &preview).is_err(), "image changed");
        assert!(!doc.is_dirty());
        study.pick_texture(&doc, "tile.png").unwrap();
        let preview = Stage::build(&doc, &proposed, study.replacement.as_ref()).unwrap();
        assert_eq!(pixels(&preview), blue);
        assert!(study.apply(&mut doc, &preview).is_err(), "stale upload in scene cache");
        assert!(!doc.is_dirty());
        assert!(doc.refresh_render_assets(&[file.clone()].into()).is_empty());
        study.apply(&mut doc, &preview).unwrap();
        let applied = resolve(&doc).unwrap();
        assert_eq!(applied.material.roughness, study.edit.roughness);
        assert_eq!(pixels(&Stage::build(&doc, &applied, None).unwrap()), blue);
        doc.undo().unwrap();
        assert_eq!(resolve(&doc).unwrap().material, study.before);
        doc.redo().unwrap();
        doc.save().unwrap();
        let mut reopened = SceneDocument::open(&root, &scene).unwrap();
        reopened.select(a);
        let shown = resolve(&reopened).unwrap();
        assert_eq!(shown.material.metallic, study.edit.metallic);
        let key = Key::of(&reopened, &shown, None);
        red.save_png(&file).unwrap();
        assert!(reopened.refresh_render_assets(&[file].into()).is_empty());
        assert!(key != Key::of(&reopened, &shown, None), "same slot, new pixels");
        assert_eq!(pixels(&Stage::build(&reopened, &shown, None).unwrap()), red);
        assert!(study.apply(&mut reopened, &preview).is_err(), "document changed");

        // Existing runtime-only maps have a restore command. New ones cannot
        // be imported by numerical slot or substituted with another image.
        let generated = reopened.world.assets.add_texture(blue);
        let mut runtime = Study::selected(&reopened).unwrap();
        runtime.edit.texture = Some(generated);
        assert!(runtime.apply(&mut reopened, &preview).is_err());
        let target = runtime.object;
        reopened.world.scene[target].material.texture = Some(generated);
        let mut clear = Study::selected(&reopened).unwrap();
        clear.edit.texture = None;
        clear.apply(&mut reopened, &preview).unwrap();
        assert!(reopened.world.scene[target].material.texture.is_none());
        reopened.undo().unwrap();
        assert_eq!(reopened.world.scene[target].material.texture, Some(generated));
    }
}

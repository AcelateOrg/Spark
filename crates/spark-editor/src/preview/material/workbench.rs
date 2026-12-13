//! A surface study is local to this tab until Apply. The scene (including
//! ordinary undo, prefab overrides and save conflicts) stays the only author.
use eframe::egui;
use engine::material::BlendMode;
use std::collections::BTreeMap;

use engine::{Color, Command, Material, NodeId, ObjectId, file_tx};
use spark_reflect::Value;

use super::stage::Stage;
use crate::i18n::t;
use crate::scene::{
    AssetDrag, SceneEvent,
    document::SceneDocument,
    inspector::{
        self,
        material::{Files, Shading},
    },
};
use crate::theme::{self, icon};

pub(super) type Maps = BTreeMap<&'static str, Texture>;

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
fn map(m: &Material, field: &str) -> Option<engine::TextureId> {
    match field {
        "texture" => m.texture,
        "normal_map" => m.normal_map,
        "orm_map" => m.orm_map,
        "emissive_map" => m.emissive_map,
        "sheen_color_map" => m.sheen_color_map,
        "sheen_roughness_map" => m.sheen_roughness_map,
        _ => None,
    }
}

fn slot(m: &Material, field: &str) -> Option<u32> {
    if field == "shader" { m.shader.map(|id| id.0) } else { map(m, field).map(|id| id.0) }
}

pub(super) struct Study {
    generation: u64,
    target: NodeId,
    object: ObjectId,
    name: String,
    before: Material,
    pub(super) edit: Material,
    pub(super) maps: Maps,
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
            maps: Maps::new(),
        })
    }

    pub(super) fn pending(&self) -> bool {
        self.edit != self.before || !self.maps.is_empty()
    }

    fn here(&self, doc: &SceneDocument) -> bool {
        self.generation == doc.world.assets.generation()
            && doc.object(&self.target) == Some(self.object)
            && doc.world.scene[self.object].mesh.is_some()
    }

    pub(super) fn check(&self, doc: &SceneDocument) -> Result<(), &'static str> {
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

    fn remove_map(&mut self, field: &'static str) {
        self.maps.remove(field);
        match field {
            "texture" => self.edit.texture = None,
            "normal_map" => self.edit.normal_map = None,
            "orm_map" => self.edit.orm_map = None,
            "emissive_map" => self.edit.emissive_map = None,
            "sheen_color_map" => self.edit.sheen_color_map = None,
            "sheen_roughness_map" => self.edit.sheen_roughness_map = None,
            _ => {}
        }
    }

    fn pick_map(&mut self, doc: &SceneDocument, field: &'static str, path: &str) -> Result<(), String> {
        let file = Texture::pick(doc, path)?;
        self.remove_map(field);
        self.maps.insert(field, file);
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
            let value = if let Some(file) = self.maps.get(field) {
                if Texture::pick(doc, &file.path)? != *file {
                    return Err(t("surface_study.file_changed").to_owned());
                }
                // The preview decodes from disk. A document can still have
                // yesterday's pixels cached under the same path until the
                // watcher catches up. Do not silently commit a different map.
                let current = doc.world.assets.load_texture_ref(&file.path)?;
                let shown = map(&preview.world.scene[preview.object].material, field).and_then(|id| preview.world.assets.texture(id));
                if shown.is_none() || shown != doc.world.assets.texture(current) {
                    return Err(t("surface_study.stale_cache").to_owned());
                }
                if map(&self.before, field) == Some(current) {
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

    pub(super) fn refresh(&mut self, doc: &SceneDocument) {
        if !self.pending()
            && self.study.as_ref().is_none_or(|s| {
                !s.here(doc) || doc.selection() != std::slice::from_ref(&s.target) || s.before != doc.world.scene[s.object].material
            })
        {
            self.sync(doc);
        }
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
        self.refresh(doc);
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

    fn recent(&self, doc: &SceneDocument) -> bool {
        self.last_apply.as_ref().is_some_and(|(generation, revision, id)| {
            self.study.as_ref().is_some_and(|study| *generation == study.generation && *revision == doc.revision() && *id == study.target)
        })
    }

    pub(super) fn header(&mut self, ui: &mut egui::Ui, doc: &SceneDocument) {
        let Some(study) = &self.study else { return };
        let applied = self.recent(doc);
        let mut source = None;
        ui.horizontal(|ui| {
            theme::symbol_label(ui, icon::MATERIAL, 16., theme::TEXT_DIM);
            let name = egui::Label::new(egui::RichText::new(&study.name).size(13.).strong()).halign(egui::Align::Min).truncate();
            ui.add_sized([(ui.available_width() - 34.).max(32.), 26.], name).on_hover_text(&study.name);
            let menu = theme::icon_button(ui, icon::MENU, false, t("mat_studio.sources"));
            let popup = egui::Popup::menu(&menu).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                if ui.button(t("surface_study.new")).on_hover_text(t("surface_study.local")).clicked() {
                    source = Some(Material::pbr(Color::WHITE, 0., 0.55));
                    ui.close();
                }
                ui.separator();
                ui.label(egui::RichText::new(t("surface_study.copy")).size(12.).color(theme::TEXT_DIM));
                if let Some(material) = material_source(ui, doc, &study.target, &mut self.lookup) {
                    source = Some(material);
                }
            });
            if popup.is_none() {
                self.lookup.clear();
            }
        });
        if let Some(m) = source
            && let Some(s) = &mut self.study
        {
            s.edit = m;
            s.maps.clear();
            self.original = false;
            self.error = None;
            ui.ctx().request_repaint();
        }
        let Some(study) = &self.study else { return };
        let (status, color) = if let Some(error) = &self.error {
            (error.clone(), theme::ERROR)
        } else if study.pending() {
            (t("mat_studio.pending").to_owned(), theme::ACCENT_HOVER)
        } else if applied {
            (crate::i18n::tf("mat_studio.applied", &[("name", &study.name)]), theme::TEXT)
        } else {
            (t("mat_studio.local").to_owned(), theme::TEXT_DIM)
        };
        let detail = self.error.as_deref().unwrap_or_else(|| t("surface_study.local"));
        ui.add(egui::Label::new(egui::RichText::new(status).size(12.).color(color)).truncate()).on_hover_text(detail);
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui, doc: &SceneDocument) {
        let Some(study) = &mut self.study else { return };
        let old = study.edit;
        let mut slots = Slots { files: &mut self.files, opened: false, action: None };
        ui.push_id(("material-form", study.generation, study.target.clone()), |ui| {
            ui.spacing_mut().interact_size = egui::vec2(36., 26.);
            let mut mode = Shading::of(&study.edit);
            property(ui, t("inspector.env_lighting"), |ui, label| {
                let options = [
                    (Shading::Lit, t("mat_studio.diffuse")),
                    (Shading::Pbr, t("mat_studio.pbr")),
                    (Shading::Unlit, t("surface_study.unlit")),
                ];
                super::choice(ui, "lighting-model", &mut mode, &options, ui.available_width().min(200.)).labelled_by(label);
            });
            mode.select(&mut study.edit);
            color_field(ui, t("surface_study.base"), &mut study.edit.color);
            slots.show(ui, doc, study, "texture", t("inspect_ui.texture"));
            if study.edit.shader.is_some() {
                ui.label(egui::RichText::new(t("mat_studio.shader")).size(12.).color(theme::WARN)).on_hover_text(t("surface_study.shader"));
            }
            if mode == Shading::Pbr {
                level(ui, t("surface_study.metal"), &mut study.edit.metallic);
            }
            if mode == Shading::Pbr || study.edit.transmission > 0. {
                level(ui, t("surface_study.rough"), &mut study.edit.roughness);
                if study.edit.orm_map.is_some() || study.maps.contains_key("orm_map") {
                    ui.label(egui::RichText::new(t("surface_study.orm")).size(12.).color(theme::TEXT_DIM));
                }
            }
            ui.separator();
            group(ui, t("mat_studio.maps"), |ui| {
                if mode != Shading::Unlit || study.edit.transmission > 0. {
                    slots.show(ui, doc, study, "normal_map", t("inspect_ui.normal_map"));
                }
                if mode == Shading::Pbr || study.edit.transmission > 0. {
                    slots.show(ui, doc, study, "orm_map", t("inspect_ui.orm_map"));
                }
                property(ui, t("inspect_ui.tiling"), |ui, label| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::DragValue::new(&mut study.edit.tiling.x).speed(0.02).prefix("U ")).labelled_by(label);
                        ui.add(egui::DragValue::new(&mut study.edit.tiling.y).speed(0.02).prefix("V ")).labelled_by(label);
                    })
                    .response
                    .on_hover_text(t("inspect_ui.axis_uv"));
                });
            });
            group(ui, t("inspect_ui.emissive"), |ui| {
                color_field(ui, t("mat_studio.tint"), &mut study.edit.emissive);
                slots.show(ui, doc, study, "emissive_map", t("inspect_ui.texture"));
            });
            group(ui, t("mat_studio.alpha"), |ui| {
                let m = &mut study.edit;
                if m.transmission <= 0. {
                    property(ui, t("inspect_ui.blend"), |ui, label| {
                        let blends = [
                            (BlendMode::Auto, t("mat_studio.auto")),
                            (BlendMode::Opaque, t("mat_studio.opaque")),
                            (BlendMode::Alpha, t("mat_studio.blend_alpha")),
                            (BlendMode::Additive, t("mat_studio.add")),
                        ];
                        super::choice(ui, "blend", &mut m.blend, &blends, ui.available_width().min(200.)).labelled_by(label);
                    });
                    level(ui, t("mat_studio.opacity"), &mut m.color.a);
                    if !m.is_transparent() {
                        level(ui, t("inspect_ui.alpha_cutoff"), &mut m.alpha_cutoff);
                    }
                }
                if mode == Shading::Pbr || m.transmission > 0. {
                    level(ui, t("inspect_ui.transmission"), &mut m.transmission);
                    if m.transmission > 0. {
                        property(ui, t("inspect_ui.ior"), |ui, label| {
                            ui.add(egui::DragValue::new(&mut m.ior).range(1.0..=3.0).clamp_existing_to_range(false).speed(0.01))
                                .labelled_by(label);
                        });
                        property(ui, t("inspect_ui.thickness"), |ui, label| {
                            ui.add(
                                egui::DragValue::new(&mut m.thickness)
                                    .range(0.0..=10.0)
                                    .clamp_existing_to_range(false)
                                    .speed(0.005)
                                    .suffix(format!(" {}", t("inspect_ui.metres"))),
                            )
                            .labelled_by(label);
                        });
                        color_field(ui, t("inspect_ui.transmission_tint"), &mut m.transmission_tint);
                    }
                }
            });
            if mode == Shading::Pbr {
                group(ui, t("inspect_ui.coat"), |ui| {
                    let m = &mut study.edit;
                    level(ui, t("inspect_ui.clearcoat"), &mut m.clearcoat);
                    if m.clearcoat > 0. {
                        level(ui, t("inspect_ui.clearcoat_roughness"), &mut m.clearcoat_roughness);
                    }
                    level(ui, t("inspect_ui.sheen"), &mut m.sheen);
                    if m.sheen > 0. {
                        let mut custom = m.sheen_color.is_some();
                        if ui.checkbox(&mut custom, t("inspect_ui.custom_sheen")).changed() {
                            m.sheen_color = custom.then(|| Color::rgba(m.color.r, m.color.g, m.color.b, 1.));
                        }
                        if let Some(color) = &mut m.sheen_color {
                            property(ui, t("inspect_ui.sheen_color"), |ui, label| {
                                let [r, g, b, _] = color.to_rgba8();
                                let mut rgb = [r, g, b];
                                if ui.color_edit_button_srgb(&mut rgb).labelled_by(label).changed() {
                                    let [r, g, b, _] = inspector::color_from_u8([rgb[0], rgb[1], rgb[2], 255]);
                                    *color = Color::rgba(r, g, b, 1.);
                                }
                            });
                        }
                        level(ui, t("inspect_ui.sheen_roughness"), &mut m.sheen_roughness);
                    }
                    finish_pad(ui, m);
                    if study.edit.sheen > 0. {
                        slots.show(ui, doc, study, "sheen_color_map", t("inspect_ui.sheen_color_map"));
                        slots.show(ui, doc, study, "sheen_roughness_map", t("inspect_ui.sheen_roughness_map"));
                    }
                });
            }
            group(ui, t("inspect_ui.shadows"), |ui| {
                ui.checkbox(&mut study.edit.double_sided, t("inspect_ui.double_sided"));
                ui.checkbox(&mut study.edit.cast_shadow, t("inspect_ui.cast_shadow"));
            });
        });
        if !slots.opened {
            *slots.files = Files::default();
        }
        if old != study.edit || slots.action.is_some() {
            self.original = false;
            self.error = None;
            if let Some((field, path)) = slots.action {
                if let Some(path) = path {
                    self.error = study.pick_map(doc, field, &path).err();
                } else {
                    study.remove_map(field);
                }
            }
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn footer(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>, preview: Option<&Stage>) {
        if self.pending() {
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("surface_study.discard")).clicked() {
                    self.sync(doc);
                    ui.ctx().request_repaint();
                    return;
                }
                let response = ui
                    .add_enabled(preview.is_some() && !self.original, theme::primary_button(t("surface_study.apply")))
                    .on_disabled_hover_text(if self.original { t("surface_study.edit_draft") } else { t("surface_study.invalid") });
                if response.clicked()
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
                    ui.ctx().request_repaint();
                }
            });
        } else {
            let recent = self.recent(doc);
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(doc.is_dirty(), egui::Button::new(t("surface_study.save"))).clicked() {
                    events.push(SceneEvent::SaveScene);
                }
                if recent && theme::icon_button(ui, icon::UNDO, false, t("surface_study.undo")).clicked() {
                    match doc.undo() {
                        Ok(_) => self.sync(doc),
                        Err(e) => self.error = Some(e),
                    }
                    ui.ctx().request_repaint();
                }
            });
        }
    }
}

fn property(ui: &mut egui::Ui, title: &str, control: impl FnOnce(&mut egui::Ui, egui::Id)) {
    ui.push_id(title, |ui| {
        let width = ui.available_width();
        let measured = ui.painter().layout_no_wrap(title.to_owned(), egui::FontId::proportional(13.), theme::TEXT).size().x;
        let cell = (width * 0.41).clamp(104., 132.);
        let label = egui::Label::new(egui::RichText::new(title).size(13.).color(theme::TEXT)).halign(egui::Align::Min);
        if width - cell >= 120. && measured <= cell {
            ui.horizontal(|ui| {
                let caption = ui.add_sized([cell, 26.], label);
                control(ui, caption.id);
            });
        } else {
            let caption = ui.add(label);
            control(ui, caption.id);
        }
    });
}

fn group(ui: &mut egui::Ui, name: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(egui::RichText::new(name).size(13.).color(theme::TEXT)).show_unindented(ui, body);
}

fn level(ui: &mut egui::Ui, key: &str, v: &mut f32) {
    property(ui, key, |ui, label| {
        ui.spacing_mut().slider_width = (ui.available_width() - 56.).max(42.);
        ui.add(egui::Slider::new(v, 0.0..=1.0).clamping(egui::SliderClamping::Edits).fixed_decimals(2)).labelled_by(label);
    });
}

fn color_field(ui: &mut egui::Ui, key: &str, c: &mut Color) {
    property(ui, key, |ui, label| {
        let mut srgb = c.to_rgba8();
        ui.horizontal_wrapped(|ui| {
            if ui.color_edit_button_srgba_unmultiplied(&mut srgb).labelled_by(label).changed() {
                let [r, g, b, a] = inspector::color_from_u8(srgb);
                *c = Color::rgba(r, g, b, a);
            }
            let [r, g, b, _] = srgb;
            ui.label(egui::RichText::new(format!("#{r:02X}{g:02X}{b:02X}")).size(12.).monospace().color(theme::TEXT_DIM));
        });
    });
}

struct Slots<'a> {
    files: &'a mut Files,
    opened: bool,
    action: Option<(&'static str, Option<String>)>,
}
impl Slots<'_> {
    fn show(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, study: &Study, field: &'static str, title: &str) {
        let path = study.maps.get(field).map(|f| f.path.clone()).or_else(|| doc.world.material_asset(&study.edit, field));
        let present = path.is_some() || slot(&study.edit, field).is_some();
        let name = path
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or_else(|| if present { t("mat_studio.runtime") } else { t("mat_studio.choose") });
        property(ui, title, |ui, label| {
            let row = ui.horizontal(|ui| {
                let width = (ui.available_width() - if present { 30. } else { 0. }).max(48.);
                let button = ui
                    .add_sized([width, 26.], egui::Button::new(name).truncate())
                    .labelled_by(label)
                    .on_hover_text(path.as_deref().unwrap_or_else(|| t("surface_study.drop")));
                let menu = egui::Popup::menu(&button)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| self.files.choose(ui, doc, field, engine::ImageData::SOURCE_EXTENSIONS));
                self.opened |= menu.is_some();
                if let Some(selected) = menu.and_then(|m| m.inner) {
                    self.action = Some((field, Some(selected)));
                }
                if present && theme::icon_button_sized(ui, icon::CLOSE, false, t("inspect_ui.clear_asset"), 24.).clicked() {
                    self.action = Some((field, None));
                }
            });
            if let Some(payload) = row.response.dnd_release_payload::<AssetDrag>() {
                let path = payload.0.strip_prefix(doc.root()).ok().and_then(|p| p.to_str()).unwrap_or_default().replace('\\', "/");
                self.action = Some((field, Some(path)));
            }
        });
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
    ui.label(egui::RichText::new(t("surface_study.axes")).size(12.).color(theme::TEXT_DIM));
}

#[cfg(test)]
mod tests {
    use super::super::{resolve, stage::Key};
    use super::*;
    use crate::scene::document::NewNode;
    use engine::{ImageData, Vec3};

    #[test]
    fn choosing_a_finish_and_maps_is_one_edit_and_preserves_a_legacy_unlit_material() {
        use super::super::studio::{Key as StudioKey, Lighting, Sample, Turntable};
        let root = crate::preview::fixtures::temp_dir("studio-maps");
        let file = root.join("one.scene");
        let image = root.join("detail.png");
        ImageData::solid(Color::BLUE).save_png(&image).unwrap();
        let mut doc = SceneDocument::new_scene(&root, &file);
        let node = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        doc.select(node.clone());
        for path in ["material.pbr", "material.unlit"] {
            doc.set_property(std::slice::from_ref(&node), path, Value::Bool(true), false).unwrap();
        }
        doc.save().unwrap();
        let mut study = Study::selected(&doc).unwrap();
        let mode = Shading::of(&study.edit);
        assert_eq!(mode, Shading::Unlit);
        mode.select(&mut study.edit);
        assert!(!study.pending(), "opening a legacy material must not alter either flag");
        Shading::Pbr.select(&mut study.edit);
        study.edit.clearcoat = 0.45;
        study.edit.emissive = Color::WHITE;
        study.edit.sheen = 0.5;
        study.edit.sheen_color = Some(Color::RED);
        study.edit.sheen_color_uv.rotation = 0.76;
        study.edit.sheen_roughness_uv.scale.y = -1.0;
        let channels = ["normal_map", "emissive_map", "orm_map", "sheen_color_map", "sheen_roughness_map"];
        for channel in channels {
            study.pick_map(&doc, channel, "detail.png").unwrap();
        }
        let mut scene = resolve(&doc).unwrap();
        scene.material = study.edit;
        let key = StudioKey::new(&doc, &mut scene, Sample::Cylinder, Lighting::Studio, study.maps.clone());
        let preview = Turntable::build(&doc, &scene, &key).unwrap().stage;
        for channel in channels {
            assert!(map(&preview.world.scene[preview.object].material, channel).is_some());
        }
        ImageData::solid(Color::RED).save_png(&image).unwrap();
        assert!(study.apply(&mut doc, &preview).is_err());
        assert!(!doc.is_dirty());
        ImageData::solid(Color::BLUE).save_png(&image).unwrap();
        for channel in channels {
            study.pick_map(&doc, channel, "detail.png").unwrap();
        }
        let key = StudioKey::new(&doc, &mut scene, Sample::Cube, Lighting::Studio, study.maps.clone());
        let preview = Turntable::build(&doc, &scene, &key).unwrap().stage;
        study.apply(&mut doc, &preview).unwrap();
        let applied = resolve(&doc).unwrap().material;
        assert_eq!(Shading::of(&applied), Shading::Pbr);
        assert_eq!(applied.clearcoat, study.edit.clearcoat);
        assert_eq!(applied.sheen_color, Some(Color::RED));
        assert_eq!(applied.sheen, 0.5);
        assert_eq!(applied.sheen_uv(), study.edit.sheen_uv());
        // Reopening the same source as both sRGB and linear must keep independent
        // upload handles in the isolated preview, also after changing a scalar.
        let mut shown = resolve(&doc).unwrap();
        let mut isolated = Stage::build(&doc, &shown, None).unwrap();
        let local = isolated.world.scene[isolated.object].material;
        assert!(local.sheen_color_map.is_some() && local.sheen_roughness_map.is_some());
        assert_ne!(local.sheen_color_map, local.sheen_roughness_map);
        assert_eq!(local.sheen_color_map, local.emissive_map);
        assert_eq!(local.sheen_roughness_map, local.orm_map);
        shown.material.sheen = 0.25;
        isolated.update(&doc, &shown);
        let edited = isolated.world.scene[isolated.object].material;
        assert_eq!(edited.sheen, 0.25);
        assert_eq!(edited.sheen_uv(), study.edit.sheen_uv());
        assert_eq!(edited.sheen_color_map, local.sheen_color_map);
        assert_eq!(edited.sheen_roughness_map, local.sheen_roughness_map);
        for channel in channels {
            assert_eq!(doc.world.material_asset(&applied, channel).as_deref(), Some("detail.png"));
        }
        doc.undo().unwrap();
        assert_eq!(resolve(&doc).unwrap().material, study.before);
        doc.redo().unwrap();
        doc.save().unwrap();
        let mut reopened = SceneDocument::open(&root, &file).unwrap();
        reopened.select(node);
        assert_eq!(resolve(&reopened).unwrap().material.sheen_uv(), study.edit.sheen_uv());
    }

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
        study.pick_map(&doc, "texture", "tile.png").unwrap();
        let mut proposed = resolve(&doc).unwrap();
        proposed.material = study.edit;
        let preview = Stage::build(&doc, &proposed, study.maps.get("texture")).unwrap();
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
        study.pick_map(&doc, "texture", "tile.png").unwrap();
        let preview = Stage::build(&doc, &proposed, study.maps.get("texture")).unwrap();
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

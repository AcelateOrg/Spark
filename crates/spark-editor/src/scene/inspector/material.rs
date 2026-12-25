//! Presentation only: keep registry paths (including any future fields) and all writes intact.
use eframe::egui::{self, RichText};
use engine::{Command, Material, NodeId};
use spark_reflect::{FieldFlags, TypeInfo, Value};

use super::{Cx, InspectorPanel, ProjectFiles, SceneDocument, SceneEvent, checked_file, field_row, inspected_object, t, text_field, theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shading {
    Lit,
    Pbr,
    Unlit,
}
impl Shading {
    pub(crate) fn of(m: &Material) -> Self {
        if m.unlit {
            Self::Unlit
        } else if m.pbr {
            Self::Pbr
        } else {
            Self::Lit
        }
    }
    pub(crate) fn select(self, m: &mut Material) {
        // Old projects can legitimately have both flags set. Unlit wins in
        // the shader; the dormant PBR flag and all its parameters survive.
        m.unlit = self == Self::Unlit;
        if !m.unlit {
            m.pbr = self == Self::Pbr;
        }
    }
}

pub(super) fn label(name: &str) -> Option<&'static str> {
    Some(match name {
        "color" => t("inspect_ui.color"),
        "tiling" => t("inspect_ui.tiling"),
        "unlit" => t("inspect_ui.unlit"),
        "blend" => t("inspect_ui.blend"),
        "double_sided" => t("inspect_ui.double_sided"),
        "cast_shadow" => t("inspect_ui.cast_shadow"),
        "pbr" => t("inspect_ui.pbr"),
        "metallic" => t("inspect_ui.metallic"),
        "roughness" => t("inspect_ui.roughness"),
        "emissive" => t("inspect_ui.emissive"),
        "alpha_cutoff" => t("inspect_ui.alpha_cutoff"),
        "clearcoat" => t("inspect_ui.clearcoat"),
        "clearcoat_roughness" => t("inspect_ui.clearcoat_roughness"),
        "sheen" => t("inspect_ui.sheen"),
        "sheen_color" => t("inspect_ui.sheen_color"),
        "sheen_color_map" => t("inspect_ui.sheen_color_map"),
        "sheen_roughness_map" => t("inspect_ui.sheen_roughness_map"),
        "sheen_roughness" => t("inspect_ui.sheen_roughness"),
        "transmission" => t("inspect_ui.transmission"),
        "ior" => t("inspect_ui.ior"),
        "thickness" => t("inspect_ui.thickness"),
        "transmission_tint" => t("inspect_ui.transmission_tint"),
        "subsurface" => t("inspect_ui.subsurface"),
        "subsurface_color" => t("inspect_ui.subsurface_color"),
        "subsurface_radius" => t("inspect_ui.subsurface_radius"),
        "subsurface_thickness" => t("inspect_ui.subsurface_thickness"),
        "data" => t("inspect_ui.data"),
        "texture" => t("inspect_ui.texture"),
        "shader" => t("inspect_ui.shader"),
        "normal_map" => t("inspect_ui.normal_map"),
        "orm_map" => t("inspect_ui.orm_map"),
        "emissive_map" => t("inspect_ui.emissive_map"),
        "height_map" => t("inspect_ui.height_map"),
        "height_scale" => t("inspect_ui.height_scale"),
        "detail_map" => t("inspect_ui.detail_map"),
        "detail_normal_map" => t("inspect_ui.detail_normal_map"),
        "detail_tiling" => t("inspect_ui.detail_tiling"),
        "detail_strength" => t("inspect_ui.detail_strength"),
        "mirror" => t("inspect_ui.mirror"),
        "iridescence" => t("inspect_ui.iridescence"),
        "iridescence_thickness" => t("inspect_ui.iridescence_thickness"),
        "iridescence_ior" => t("inspect_ui.iridescence_ior"),
        "anisotropy" => t("inspect_ui.anisotropy"),
        "anisotropy_rotation" => t("inspect_ui.anisotropy_rotation"),
        "layers" => t("inspect_ui.layers"),
        "offset" => t("inspect_ui.offset"),
        "billboard" => t("inspect_ui.billboard"),
        "outline_width" => t("inspect_ui.outline_width"),
        "outline_color" => t("inspect_ui.outline_color"),
        "outline_through" => t("inspect_ui.outline_through"),
        "wind" => t("inspect_ui.wind"),
        _ => return None,
    })
}

pub(super) fn matches(name: &str, needle: &str) -> bool {
    name.contains(needle)
        || theme::pretty(name).to_lowercase().contains(needle)
        || label(name).is_some_and(|s| s.to_lowercase().contains(needle))
}

fn group(name: &str) -> usize {
    match name {
        "blend" | "cast_shadow" | "double_sided" | "alpha_cutoff" => 1,
        "clearcoat"
        | "clearcoat_roughness"
        | "sheen"
        | "sheen_color"
        | "sheen_roughness"
        | "mirror"
        | "iridescence"
        | "iridescence_thickness"
        | "iridescence_ior"
        | "anisotropy"
        | "anisotropy_rotation" => 2,
        "transmission"
        | "ior"
        | "thickness"
        | "transmission_tint"
        | "subsurface"
        | "subsurface_color"
        | "subsurface_radius"
        | "subsurface_thickness" => 3,
        "data" => 4,
        _ => 0,
    }
}

fn caption(mode: Shading) -> &'static str {
    match mode {
        Shading::Pbr => t("mat_studio.pbr"),
        Shading::Lit => t("mat_studio.diffuse"),
        Shading::Unlit => t("surface_study.unlit"),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Lighting {
    pub(super) mode: Option<Shading>,
    glass: bool,
}

impl Lighting {
    fn available(self, field: &str) -> bool {
        let pbr = self.mode == Some(Shading::Pbr);
        // Refraction is evaluated *after* lighting, including for unlit
        // materials. Keep its active values accessible after changing mode.
        match field {
            "normal_map" => self.glass || matches!(self.mode, Some(Shading::Lit | Shading::Pbr)),
            "height_map" | "height_scale" | "detail_map" | "detail_normal_map" | "detail_tiling" | "detail_strength" => {
                self.mode != Some(Shading::Unlit)
            }
            "roughness" | "orm_map" | "transmission" | "ior" | "thickness" | "transmission_tint" => self.glass || pbr,
            "metallic" | "sheen_color_map" | "sheen_roughness_map" => pbr,
            _ if matches!(group(field), 2 | 3) => pbr,
            _ => true,
        }
    }
}

pub(super) fn lighting(doc: &SceneDocument, selection: &[NodeId]) -> Lighting {
    let mut materials = selection.iter().filter_map(|id| doc.object(id)).map(|o| &doc.world.scene[o].material);
    let Some(first) = materials.next() else { return Lighting { mode: None, glass: false } };
    let mut style = Lighting { mode: Some(Shading::of(first)), glass: first.transmission > 0. };
    for material in materials {
        if style.mode != Some(Shading::of(material)) {
            style.mode = None;
        }
        style.glass &= material.transmission > 0.;
    }
    style
}

/// One mode change, one undo step. Only write the two flags that actually
/// differ; dormant PBR values, texture references and prefab overrides survive.
pub(super) fn set_mode(doc: &mut SceneDocument, selection: &[NodeId], mode: Shading) -> Result<(), String> {
    let mut changes = Vec::new();
    for node in selection {
        let Some(object) = doc.object(node) else { continue };
        let before = doc.world.scene[object].material;
        let mut after = before;
        mode.select(&mut after);
        for (path, old, new) in [("material.pbr", before.pbr, after.pbr), ("material.unlit", before.unlit, after.unlit)] {
            if old != new {
                changes.push(Command::SetProperty { node: node.clone(), path: path.into(), value: Value::Bool(new) });
            }
        }
    }
    if !changes.is_empty() {
        doc.apply(Command::Batch(changes))?;
    }
    Ok(())
}

pub(super) fn fields(
    ui: &mut egui::Ui,
    cx: &mut Cx,
    info: &'static TypeInfo,
    value: &Value,
    needle: &str,
    lighting: Lighting,
) -> Option<Shading> {
    let mode = lighting.mode;
    let mut chosen = None;
    super::row(ui, t("inspector.env_lighting"), "material.unlit · material.pbr", |ui| {
        egui::ComboBox::from_id_salt("material-shading")
            .width(ui.available_width().max(46.))
            .selected_text(mode.map_or(t("inspect_ui.mixed"), caption))
            .truncate()
            .show_ui(ui, |ui| {
                for option in [Shading::Unlit, Shading::Lit, Shading::Pbr] {
                    if ui.selectable_label(mode == Some(option), caption(option)).clicked() {
                        chosen = Some(option);
                    }
                }
            });
    });
    if mode != Some(Shading::Pbr) {
        let reason = if mode == Some(Shading::Unlit) { t("inspect_ui.inactive_pbr") } else { t("inspect_ui.enable_pbr") };
        super::row(ui, "PBR", reason, |ui| {
            if ui
                .add_sized([ui.available_width(), theme::CONTROL_HEIGHT], egui::Button::new(t("inspect_ui.activate_pbr")).truncate())
                .on_hover_text(reason)
                .clicked()
            {
                chosen = Some(Shading::Pbr);
            }
        });
    }
    let groups =
        [t("inspect_ui.surface"), t("inspect_ui.shadows"), t("inspect_ui.coat"), t("inspect_ui.translucency"), t("inspect_ui.extra")];
    let by_name = !needle.is_empty();
    for (index, title) in groups.into_iter().enumerate() {
        let show = |f: &&spark_reflect::FieldInfo| {
            group(f.name) == index
                && !matches!(f.name, "pbr" | "unlit")
                && !f.flags.contains(FieldFlags::HIDDEN)
                && !f.flags.contains(FieldFlags::TRANSIENT)
                && (by_name || lighting.available(f.name))
                && (!by_name || matches(f.name, needle))
        };
        let mut visible = info.fields.iter().filter(show).peekable();
        if visible.peek().is_none() {
            continue;
        }
        ui.add_space(2.);
        egui::CollapsingHeader::new(RichText::new(title).size(12.).color(theme::TEXT_DIM))
            .id_salt(("material-group", index))
            .default_open(index == 0)
            .open(by_name.then_some(true))
            .show_unindented(ui, |ui| {
                for f in visible {
                    let enabled = lighting.available(f.name);
                    ui.add_enabled_ui(enabled, |ui| {
                        field_row(ui, cx, f, !enabled, &format!("material.{}", f.name), value.field(f.name).unwrap_or(&Value::None));
                    })
                    .response
                    .on_disabled_hover_text(t("inspect_ui.enable_pbr"));
                }
            });
    }
    chosen
}

/// A menu takes one snapshot on open. Do not walk the whole project on every mouse move.
#[derive(Default)]
pub(crate) struct Files {
    field: &'static str,
    index: ProjectFiles,
    search: String,
}

impl Files {
    pub(crate) fn choose(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, field: &'static str, exts: &[&str]) -> Option<String> {
        if self.field != field {
            self.field = field;
            self.index = ProjectFiles::start(doc.root(), exts);
            self.search.clear();
        }
        let size = ui.ctx().content_rect().size();
        ui.set_width((size.x - 56.0).clamp(110.0, 320.0));
        let search = theme::search_field(ui, &mut self.search, t("inspect_ui.browse"), ui.available_width());
        if ui.is_sizing_pass() {
            search.request_focus();
        }
        let symbol = match field {
            "script.path" => theme::icon::SCRIPT,
            "shader" => theme::icon::CODE,
            _ => theme::icon::IMAGE,
        };
        let picked = self.index.choose(ui, &self.search, (size.y * 0.45).min(270.), symbol, search.has_focus() || search.lost_focus());
        if picked.is_some() {
            ui.close();
        }
        picked
    }
}

impl InspectorPanel {
    /// Every file slot is addressable, including in a dock too narrow for a label and four controls.
    pub(super) fn material_assets(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        selection: &[NodeId],
        events: &mut Vec<SceneEvent>,
        needle: &str,
    ) {
        let Some(oid) = inspected_object(doc, selection) else {
            return;
        };
        let material = doc.world.scene[oid].material;
        let lighting = lighting(doc, selection);
        let filtered = !needle.is_empty();
        if filtered && !engine::MATERIAL_ASSETS.iter().any(|f| matches(f, needle)) {
            self.files = Files::default();
            return;
        }
        let populated = engine::MATERIAL_ASSETS.iter().filter(|f| doc.world.material_asset(&material, f).is_some()).count();
        let title = format!("{}  ·  {populated}/{}", t("inspect_ui.maps"), engine::MATERIAL_ASSETS.len());
        let mut browsing = false;
        egui::CollapsingHeader::new(RichText::new(title).color(theme::TEXT))
            .id_salt("material-assets")
            .default_open(populated != 0)
            .open(filtered.then_some(true))
            .show_unindented(ui, |ui| {
                for field in engine::MATERIAL_ASSETS {
                    if filtered && !matches(field, needle) {
                        continue;
                    }
                    let extensions: &[&str] =
                        if field == "shader" { &["wgsl", "graph.toml"] } else { engine::ImageData::SOURCE_EXTENSIONS };
                    let current = doc.world.material_asset(&material, field);
                    let mixed = selection
                        .iter()
                        .filter_map(|id| doc.object(id))
                        .any(|o| doc.world.material_asset(&doc.world.scene[o].material, field) != current);
                    let shown = if mixed { "" } else { current.as_deref().unwrap_or_default() };
                    let path = format!("material.{field}");
                    let title = label(field).unwrap_or(field);
                    if !lighting.available(field) {
                        ui.add_enabled(false, egui::Label::new(format!("{title} · {shown}")).truncate())
                            .on_disabled_hover_text(t("inspect_ui.enable_pbr"));
                        continue;
                    }
                    let mut selected = None;
                    let row = ui.push_id(field, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(title).small().color(theme::TEXT_DIM))
                                .on_hover_text(format!("{path}\n{}", t("inspect_ui.asset_hint")));
                            if mixed {
                                ui.add(egui::Label::new(RichText::new(t("inspect_ui.mixed")).small().color(theme::WARN)).truncate());
                            } else if let Some(file) = current.as_deref() {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let symbol = if field == "shader" { theme::icon::CODE } else { theme::icon::IMAGE };
                                    let tip = format!("{}: {file}\n{}", t("inspect_ui.edit_asset"), t("references.locate"));
                                    let clicked = theme::icon_button_sized(ui, symbol, false, &tip, 20.0).clicked();
                                    if clicked && ui.input(|i| i.modifiers.command) {
                                        events.push(SceneEvent::Locate(doc.root().join(file)));
                                    } else if clicked {
                                        let checked = checked_file(doc.root(), file, extensions).map(|p| doc.root().join(p));
                                        if let Some(path) = checked
                                            && (field == "shader" || crate::preview::asset::kind(&path).is_some())
                                        {
                                            events.push(SceneEvent::OpenFile(path));
                                        } else {
                                            events.push(SceneEvent::Error(format!("{}: {file}", t("inspect_ui.bad_asset"))));
                                        }
                                    }
                                });
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let reserve = if mixed || current.is_some() { 62.0 } else { 36.0 };
                            selected = text_field(ui, &mut self.text, &path, shown, true, (ui.available_width() - reserve).max(16.0));
                            ui.menu_button(theme::icon::FOLDER_OPEN, |ui| {
                                browsing = true;
                                if let Some(file) = self.files.choose(ui, doc, field, extensions) {
                                    selected = Some(file);
                                }
                            })
                            .response
                            .on_hover_text(t("inspect_ui.browse"));
                            if (mixed || current.is_some())
                                && theme::icon_button_sized(ui, theme::icon::CLOSE, false, t("inspect_ui.clear_asset"), 20.0).clicked()
                            {
                                selected = Some(String::new());
                            }
                        });
                    });
                    if let Some(file) = super::favorites::file_slot(ui, &row.response, doc, title, extensions) {
                        selected = Some(file);
                    }
                    if let Some(file) = selected {
                        let result = if file.trim().is_empty() {
                            Ok(Value::None)
                        } else {
                            checked_file(doc.root(), &file, extensions)
                                .map(Value::Asset)
                                .ok_or_else(|| t("inspect_ui.bad_asset").to_owned())
                        };
                        if let Err(error) = result.and_then(|v| doc.set_property(selection, &path, v, false)) {
                            super::input::reject(ui, &mut self.text, &path, file, &error);
                            events.push(SceneEvent::Error(error));
                        }
                    }
                }
            });
        if !browsing {
            self.files = Files::default();
        }
    }
}

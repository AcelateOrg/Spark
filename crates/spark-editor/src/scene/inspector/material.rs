//! Presentation only: keep registry paths (including any future fields) and all writes intact.
use eframe::egui::{self, RichText};
use engine::NodeId;
use spark_reflect::{FieldFlags, TypeInfo, Value};

use super::super::AssetDrag;
use super::{
    Cx, InspectorPanel, SceneDocument, SceneEvent, checked_file, field_row, inspected_object, project_files, t, text_field, theme,
};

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
        "clearcoat" | "clearcoat_roughness" | "sheen" | "sheen_color" | "sheen_roughness" => 2,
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

pub(super) fn fields(ui: &mut egui::Ui, cx: &mut Cx, info: &'static TypeInfo, value: &Value, needle: &str) {
    let groups =
        [t("inspect_ui.surface"), t("inspect_ui.shadows"), t("inspect_ui.coat"), t("inspect_ui.translucency"), t("inspect_ui.extra")];
    let by_name = !needle.is_empty();
    for (index, title) in groups.into_iter().enumerate() {
        let show = |f: &&spark_reflect::FieldInfo| {
            group(f.name) == index
                && !f.flags.contains(FieldFlags::HIDDEN)
                && !f.flags.contains(FieldFlags::TRANSIENT)
                && (!by_name || matches(f.name, needle))
        };
        let mut visible = info.fields.iter().filter(show).peekable();
        if visible.peek().is_none() {
            continue;
        }
        egui::CollapsingHeader::new(RichText::new(title).color(theme::TEXT))
            .id_salt(("material-group", index))
            .default_open(index == 0)
            .open(by_name.then_some(true))
            .show_unindented(ui, |ui| {
                for f in visible {
                    field_row(ui, cx, f, false, &format!("material.{}", f.name), value.field(f.name).unwrap_or(&Value::None));
                    if f.name == "pbr" && !cx.mixed.contains("material.pbr") && !cx.mixed.contains("material.unlit") {
                        let tip = if value.field("unlit") == Some(&Value::Bool(true)) {
                            Some(t("inspect_ui.inactive_pbr"))
                        } else if value.field("pbr") == Some(&Value::Bool(false)) {
                            Some(t("inspect_ui.enable_pbr"))
                        } else {
                            None
                        };
                        if let Some(tip) = tip {
                            ui.label(RichText::new(tip).small().color(theme::TEXT_DIM));
                        }
                    }
                }
            });
    }
}

/// A menu takes one snapshot on open. Do not walk the whole project on every mouse move.
#[derive(Default)]
pub(crate) struct Files {
    field: &'static str,
    paths: Vec<String>,
    search: String,
}

impl Files {
    pub(crate) fn choose(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, field: &'static str, exts: &[&str]) -> Option<String> {
        if self.field != field {
            self.field = field;
            self.paths = project_files(doc.root(), exts);
            self.search.clear();
        }
        let size = ui.ctx().content_rect().size();
        ui.set_width((size.x - 56.0).clamp(110.0, 320.0));
        theme::search_field(ui, &mut self.search, t("inspect_ui.browse"), ui.available_width());
        let needle = self.search.trim().to_lowercase();
        let mut picked = None;
        egui::ScrollArea::vertical().max_height((size.y * 0.45).min(270.0)).show(ui, |ui| {
            let mut matching = self.paths.iter().filter(|p| p.to_lowercase().contains(&needle)).peekable();
            if matching.peek().is_none() {
                ui.weak(if self.paths.is_empty() { t("inspect_ui.no_files") } else { t("hierarchy.no_results") });
            }
            for path in matching.by_ref().take(200) {
                let button = egui::Button::selectable(false, path.as_str())
                    .right_text("")
                    .truncate()
                    .min_size(egui::vec2(ui.available_width(), 24.0));
                if ui.add(button).on_hover_text(path).clicked() {
                    picked = Some(path.clone());
                    ui.close();
                }
            }
            if matching.next().is_some() {
                ui.weak(t("inspect_ui.too_many"));
            }
        });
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
        let filtered = !needle.is_empty();
        if filtered && !engine::MATERIAL_ASSETS.iter().any(|f| matches(f, needle)) {
            self.files = Files::default();
            return;
        }
        // The studio follows the live scene selection, not a pinned Inspector.
        if !filtered
            && selection.len() == 1
            && doc.world.scene[oid].mesh.is_some()
            && self.matches_selection(doc)
            && ui
                .add(egui::Button::new(t("tab.material_preview")).min_size(egui::vec2(ui.available_width(), 26.)).truncate())
                .on_hover_text(t("surface_study.open"))
                .clicked()
        {
            events.push(SceneEvent::MaterialWorkbench);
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
                    let extensions: &[&str] = if field == "shader" { &["wgsl"] } else { engine::ImageData::SOURCE_EXTENSIONS };
                    let current = doc.world.material_asset(&material, field);
                    let mixed = selection
                        .iter()
                        .filter_map(|id| doc.object(id))
                        .any(|o| doc.world.material_asset(&doc.world.scene[o].material, field) != current);
                    let shown = if mixed { "" } else { current.as_deref().unwrap_or_default() };
                    let path = format!("material.{field}");
                    let title = label(field).unwrap_or(field);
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
                                    let tip = format!("{}: {file}", t("inspect_ui.edit_asset"));
                                    if theme::icon_button_sized(ui, symbol, false, &tip, 20.0).clicked() {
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
                    if let Some(dragged) = row.response.dnd_release_payload::<AssetDrag>() {
                        match dragged.0.strip_prefix(doc.root()) {
                            Ok(rel) => selected = Some(rel.to_string_lossy().replace('\\', "/")),
                            Err(_) => events.push(SceneEvent::Error(t("inspect_ui.bad_asset").to_owned())),
                        }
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

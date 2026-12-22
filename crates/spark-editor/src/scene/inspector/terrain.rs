//! Project files stay separate from the scene. The Inspector changes just the path, in one command.

use std::path::PathBuf;

use eframe::egui;
use engine::file_tx::{self, Revision};
use engine::{NodeId, TerrainComponent};
use spark_reflect::Value;

use super::{InspectorPanel, SceneDocument, SceneEvent, checked_file, material};
use crate::i18n::t;
use crate::scene::AssetDrag;
use crate::theme;

pub(super) fn label(field: &str) -> Option<&'static str> {
    Some(match field {
        "width" => t("terrain_slot.width"),
        "depth" => t("terrain_slot.depth"),
        "height_scale" => t("terrain_slot.height"),
        "chunk_size" => t("terrain_slot.chunk"),
        "heightmap" => t("terrain_slot.map"),
        "layer1" => t("terrain_slot.layer1"),
        "layer2" => t("terrain_slot.layer2"),
        "layer3" => t("terrain_slot.layer3"),
        "layer4" => t("terrain_slot.layer4"),
        "tiling" => t("terrain_slot.tiling"),
        "splat" => t("terrain_slot.splat"),
        _ => return None,
    })
}

/// Snapshot the actual Inspector target, not a future selection or the first terrain in the scene.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainTarget {
    scene: PathBuf,
    revision: u64,
    disk: Option<Revision>,
    node: NodeId,
    pinned: bool,
    pub(crate) name: String,
    pub(crate) spec: TerrainComponent,
}

impl TerrainTarget {
    pub(crate) fn current(&self, panel: &InspectorPanel, doc: &SceneDocument) -> bool {
        !doc.conflict
            && doc.path() == self.scene
            && doc.revision() == self.revision
            && doc.disk_revision() == self.disk
            && panel.scene == self.scene
            && panel.displayed == doc.selection()
            && panel.locked.is_some() == self.pinned
            && panel.matches_selection(doc)
            && doc.selection() == std::slice::from_ref(&self.node)
            && doc.object(&self.node).and_then(|o| doc.world.scene[o].terrain_spec.as_ref()) == Some(&self.spec)
    }

    pub(crate) fn assign(&self, panel: &InspectorPanel, doc: &mut SceneDocument, path: &str) -> Result<(), String> {
        if !self.current(panel, doc) || !file_tx::read_revision(doc.path()).is_ok_and(|rev| rev == self.disk) {
            return Err(t("terrain_slot.stale").into());
        }
        let key = if path.is_empty() {
            String::new()
        } else {
            checked_file(doc.root(), path, engine::ImageData::SOURCE_EXTENSIONS).ok_or(t("inspect_ui.bad_asset"))?
        };
        if key == self.spec.heightmap {
            return Ok(());
        }
        doc.set_property(std::slice::from_ref(&self.node), "terrain.heightmap", Value::Str(key), false)
    }
}

impl InspectorPanel {
    /// Screenshot setup only. Use the same filter as an artist typing “terrain”; never create a node.
    pub(crate) fn show_terrain(&mut self, doc: &SceneDocument) {
        self.prepare_scene(doc);
        self.locked = None;
        self.filter = "terrain".into();
    }

    pub(crate) fn brush_for_shot(&mut self, doc: &mut SceneDocument) -> Option<TerrainTarget> {
        self.show_terrain(doc);
        let selection = doc.selection().to_vec();
        self.synchronize(doc, &selection);
        self.terrain_target(doc)
    }

    fn terrain_target(&self, doc: &SceneDocument) -> Option<TerrainTarget> {
        let [node] = doc.selection() else { return None };
        if self.scene != doc.path() || self.displayed != doc.selection() || !self.matches_selection(doc) || doc.conflict {
            return None;
        }
        Some(TerrainTarget {
            scene: doc.path().into(),
            revision: doc.revision(),
            disk: doc.disk_revision(),
            node: node.clone(),
            name: doc.display_name(node),
            pinned: self.locked.is_some(),
            spec: doc.world.scene[doc.object(node)?].terrain_spec.clone()?,
        })
    }

    pub(super) fn terrain_asset(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let Some(target) = self.terrain_target(doc) else {
            ui.weak(t("terrain_slot.one"));
            return;
        };
        let map = target.spec.heightmap.as_str();
        let mut browsing = false;
        let mut picked = None;
        let mut sculpt = false;
        let slot = ui.push_id(("terrain.heightmap", target.revision, target.pinned), |ui| {
            let shown = if map.is_empty() { t("terrain_slot.flat") } else { map };
            super::row(ui, t("terrain_slot.map"), "terrain.heightmap", |ui| {
                ui.add(egui::Label::new(shown).truncate().selectable(true)).on_hover_text(shown);
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.menu_button(t("terrain_slot.choose"), |ui| {
                    browsing = true;
                    picked = self.terrain_files.choose(ui, doc, "terrain.heightmap", &["png"]);
                })
                .response
                .on_hover_text(t("terrain_slot.drop"));
                let flat = map.is_empty();
                let paint = (flat || map.to_ascii_lowercase().ends_with(".png")) && target.spec.height_scale > 0.;
                let (title, hint) = if flat {
                    (t("terrain_slot.create"), t("terrain_slot.flat_hint"))
                } else {
                    (t("terrain_slot.paint"), t("terrain_slot.hint"))
                };
                sculpt = ui
                    .add_enabled(paint, egui::Button::new(title))
                    .on_hover_text(hint)
                    .on_disabled_hover_text(t("terrain_slot.require"))
                    .clicked();
                if !flat && theme::icon_button_sized(ui, theme::icon::CLOSE, false, t("terrain_slot.clear"), 20.).clicked() {
                    picked = Some(String::new());
                }
            });
        });
        if !browsing {
            self.terrain_files = material::Files::default();
        }
        if let Some(file) = slot.response.dnd_release_payload::<AssetDrag>() {
            let Some(key) = file.0.strip_prefix(doc.root()).ok().and_then(|p| p.to_str()).filter(|p| !p.is_empty()) else {
                events.push(SceneEvent::Error(t("inspect_ui.bad_asset").into()));
                return;
            };
            picked = Some(key.replace('\\', "/"));
        }
        if let Some(path) = picked {
            if let Err(e) = target.assign(self, doc, &path) {
                events.push(SceneEvent::Error(e));
            }
        } else if sculpt {
            events.push(SceneEvent::SculptTerrain(Box::new(target)));
        }
    }
}

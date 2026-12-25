//! Project files dropped into the scene: models, prefabs and pictures become objects where the pointer is, textures,
//! shaders and scripts go to the object under it. The hierarchy and the inspector share the same rules through
//! [`AssetKind`], [`assign`] and [`attach_script`].

use std::path::{Path, PathBuf};

use super::{BOX_EDGES, SceneView, box_corners, clip_segment, place_prefab, root_position, surface_point};
use crate::dnd::{self, Verb};
use crate::i18n::{t, tf};
use crate::scene::document::SceneDocument;
use crate::scene::inspector::checked_file;
use crate::scene::{AssetDrag, SceneEvent};
use crate::theme;
use eframe::egui::{self, Pos2, Rect, Stroke};
use engine::{Aabb, NodeId, Vec2, Vec3};
use spark_reflect::Value;

const MODELS: &[&str] = &["glb", "gltf", "fbx", "blend"];
const SCRIPTS: &[&str] = &["luau", "lua"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AssetKind {
    Prefab,
    Model,
    Image,
    Shader,
    Script,
    Sound,
    Other,
}

impl AssetKind {
    pub(crate) fn of(path: &Path) -> Self {
        if engine::shader_graph::is_graph_file(path) {
            return Self::Shader;
        }
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        match ext.as_str() {
            "prefab" => Self::Prefab,
            "wgsl" => Self::Shader,
            "wav" | "ogg" | "mp3" | "flac" => Self::Sound,
            ext if MODELS.contains(&ext) => Self::Model,
            ext if SCRIPTS.contains(&ext) => Self::Script,
            ext if engine::ImageData::SOURCE_EXTENSIONS.contains(&ext) => Self::Image,
            _ => Self::Other,
        }
    }

    /// The material slot a file of this kind goes into when it is dropped on the object itself.
    fn slot(self) -> Option<&'static str> {
        match self {
            Self::Image => Some("texture"),
            Self::Shader => Some("shader"),
            _ => None,
        }
    }
}

/// The path of a project file as the scene stores it.
pub(crate) fn game_file(doc: &SceneDocument, path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?;
    let relative = path.strip_prefix(doc.root()).ok()?.to_str()?.replace('\\', "/");
    checked_file(doc.root(), &relative, &[extension])
}

/// Gives a picture or a shader to the material of the nodes.
pub(crate) fn assign(doc: &mut SceneDocument, ids: &[NodeId], file: &str, kind: AssetKind) -> Result<(), String> {
    let slot = kind.slot().ok_or_else(|| t("drop.incompatible").to_owned())?;
    doc.set_property(ids, &format!("material.{slot}"), Value::Asset(file.to_owned()), false)
}

/// Attaches the script, or hands the question back when another one would be replaced.
pub(crate) fn attach_script(doc: &mut SceneDocument, ids: &[NodeId], file: &str, replace: bool) -> Result<bool, String> {
    let script = |id: &NodeId| doc.object(id).and_then(|o| doc.world.scene[o].script().map(|s| s.path.clone()));
    let (with, without): (Vec<NodeId>, Vec<NodeId>) = ids.iter().cloned().partition(|id| script(id).is_some());
    if !replace && with.iter().any(|id| script(id).as_deref() != Some(file)) {
        return Ok(false);
    }
    doc.as_one("history.script", |doc| {
        if !with.is_empty() {
            doc.set_property(&with, "script.path", Value::Str(file.to_owned()), false)?;
        }
        if !without.is_empty() {
            let value = Value::Map(vec![("path".to_owned(), Value::Str(file.to_owned()))]);
            doc.add_component(&without, "script", Some(value))?;
        }
        Ok(true)
    })
}

/// Why a file of this kind has nothing to do with a node.
pub(crate) fn refusal(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Sound => t("drop.sound"),
        AssetKind::Script | AssetKind::Shader => t("drop.needs_object"),
        _ => t("studio.drop_file"),
    }
}

/// What a drop at the pointer would do, drawn over the scene.
pub(super) enum Ghost {
    Place { at: Vec3, bounds: Option<Aabb> },
    Target(NodeId),
}

enum Plan {
    Place(Vec<(String, AssetKind)>, Vec3),
    Assign(Vec<NodeId>, String, AssetKind),
    No(&'static str),
}

/// Bounds of the file under the pointer: loading a model on every frame of a drag would stall it.
fn file_bounds(doc: &mut SceneDocument, file: &str, kind: AssetKind) -> Option<Aabb> {
    match kind {
        AssetKind::Model => {
            // The asset store keeps the model: the drop itself loads nothing twice.
            let model = doc.world.assets.load_model(file).ok()?;
            Some(doc.world.assets.model(model)?.bounds).filter(|b| !b.is_empty())
        }
        AssetKind::Image => Some(Aabb { min: Vec3::new(-0.5, 0., 0.), max: Vec3::new(0.5, 1., 0.) }),
        _ => None,
    }
}

impl SceneView {
    pub(super) fn drop_assets(&mut self, response: &egui::Response, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        self.ghost = None;
        let Some(drag) = response.dnd_hover_payload::<AssetDrag>() else { return };
        let ctx = response.ctx.clone();
        let Some(plan) = self.plan_drop(response, doc, &drag) else { return };
        let released = response.dnd_release_payload::<AssetDrag>().is_some();
        if !released {
            match plan {
                Plan::Place(files, at) => {
                    let label = if files.len() == 1 { files[0].0.clone() } else { tf("drop.objects", &[("n", &files.len())]) };
                    let bounds = files.first().and_then(|(file, kind)| file_bounds(doc, file, *kind));
                    self.ghost = Some(Ghost::Place { at, bounds });
                    dnd::hint(&ctx, Verb::Create, label);
                }
                Plan::Assign(ids, _, kind) => {
                    let name = ids.last().map(|id| doc.display_name(id)).unwrap_or_default();
                    let what = match kind {
                        AssetKind::Script => tf("drop.script_to", &[("name", &name)]),
                        AssetKind::Shader => tf("drop.shader_to", &[("name", &name)]),
                        _ => tf("drop.texture_to", &[("name", &name)]),
                    };
                    self.ghost = ids.into_iter().next_back().map(Ghost::Target);
                    dnd::hint(&ctx, Verb::Assign, what);
                }
                Plan::No(reason) => dnd::hint(&ctx, Verb::No, reason),
            }
            return;
        }
        let result = match plan {
            Plan::No(reason) => {
                events.push(SceneEvent::Info(reason.to_owned()));
                return;
            }
            Plan::Place(files, at) => self.place_files(doc, &files, at),
            Plan::Assign(ids, file, AssetKind::Script) => match attach_script(doc, &ids, &file, false) {
                Ok(false) => {
                    events.push(SceneEvent::ReplaceScript(ids, file));
                    Ok(())
                }
                other => other.map(|_| ()),
            },
            Plan::Assign(ids, file, kind) => assign(doc, &ids, &file, kind),
        };
        match result {
            // The drag can start in a filtered Project view. A successful drop gives the scene (not the search box) the
            // next Undo.
            Ok(()) => response.request_focus(),
            Err(e) => events.push(SceneEvent::Error(e)),
        }
    }

    fn plan_drop(&self, response: &egui::Response, doc: &SceneDocument, drag: &AssetDrag) -> Option<Plan> {
        // A drag started in Project never hovers Scene in egui's sense. The payload check already used the pointer's
        // position; map it to this dock.
        let (pointer, modifiers) = response.ctx.input(|i| (i.pointer.latest_pos(), i.modifiers));
        let mut p = pointer?;
        if let Some(transform) = response.ctx.layer_transform_from_global(response.layer_id) {
            p = transform * p;
        }
        let rect = response.rect;
        let cam = self.camera(doc);
        let screen = Vec2::new(rect.width(), rect.height());
        let mouse = Vec2::new(p.x - rect.min.x, p.y - rect.min.y);
        let all: Vec<&PathBuf> = if drag.1.is_empty() { vec![&drag.0] } else { drag.1.iter().collect() };
        let kind = AssetKind::of(&drag.0);
        let file = |path: &Path| game_file(doc, path);
        let target = self.pick(doc, &cam, screen, mouse);
        // Alt on a picture makes an object of it even over a mesh.
        let assigns = matches!(kind, AssetKind::Shader | AssetKind::Script) || (kind == AssetKind::Image && !modifiers.alt);
        if assigns
            && all.len() == 1
            && let Some(id) = target
        {
            let has_mesh = doc.object(&id).is_some_and(|o| doc.world.scene[o].mesh.is_some());
            if kind == AssetKind::Script || has_mesh {
                let Some(file) = file(&drag.0) else { return Some(Plan::No(t("inspect_ui.bad_asset"))) };
                // On a selected object: on everything selected.
                let ids = if doc.is_selected(&id) {
                    let mut ids: Vec<_> = doc.selection().iter().filter(|other| **other != id).cloned().collect();
                    ids.push(id);
                    ids
                } else {
                    vec![id]
                };
                return Some(Plan::Assign(ids, file, kind));
            }
        }
        let places = |kind: AssetKind| matches!(kind, AssetKind::Prefab | AssetKind::Model | AssetKind::Image);
        if !places(kind) {
            return Some(Plan::No(refusal(kind)));
        }
        let files: Vec<_> = all
            .into_iter()
            .filter(|path| places(AssetKind::of(path)))
            .filter_map(|path| Some((file(path)?, AssetKind::of(path))))
            .collect();
        if files.is_empty() {
            return Some(Plan::No(t("inspect_ui.bad_asset")));
        }
        let (origin, ray) = cam.screen_to_ray(mouse, screen);
        let surface =
            if self.surface_drop != modifiers.shift { surface_point(doc, cam.position, origin, ray, cam.far.max(1000.)) } else { None };
        let mut at = surface
            .or_else(|| crate::scene::gizmo::plane_hit(Vec3::ZERO, Vec3::Y, origin, ray))
            .filter(|at| at.is_finite())
            .unwrap_or_else(|| self.spawn_point());
        if self.snap != modifiers.command {
            let step = self.move_step.max(0.001);
            at.x = (at.x / step).round() * step;
            at.z = (at.z / step).round() * step;
        }
        Some(Plan::Place(files, at))
    }

    /// Everything of one drop is one undo step; several files stand in a row.
    fn place_files(&self, doc: &mut SceneDocument, files: &[(String, AssetKind)], at: Vec3) -> Result<(), String> {
        let ids = doc.as_one("history.placed", |doc| {
            let mut ids = Vec::new();
            let mut x = 0.;
            for (file, kind) in files {
                let bounds = file_bounds(doc, file, *kind);
                let (left, right) = bounds.map_or((0.5, 0.5), |b| (-b.min.x, b.max.x));
                if !ids.is_empty() {
                    x += left.max(0.) + 0.25;
                }
                let point = at + Vec3::X * x;
                x += right.max(0.) + 0.25;
                let id = if *kind == AssetKind::Prefab {
                    // A prefab's own origin says where it stands.
                    place_prefab(doc, file, point)?
                } else {
                    let id = doc.place_asset(file, root_position(doc, point)?, *kind == AssetKind::Model)?;
                    doc.rest_on(&id, point)?;
                    id
                };
                ids.push(id);
            }
            Ok(ids)
        })?;
        doc.set_selection(ids);
        Ok(())
    }

    pub(super) fn paint_ghost(&self, ui: &egui::Ui, rect: Rect, doc: &SceneDocument) {
        let Some(ghost) = &self.ghost else { return };
        let cam = self.camera(doc);
        let screen = Vec2::new(rect.width(), rect.height());
        let paint = ui.painter_at(rect);
        let line = |a: Vec3, b: Vec3, stroke: Stroke| {
            if let Some((a, b)) = clip_segment(&cam, a, b)
                && let (Some((a, _)), Some((b, _))) = (cam.world_to_screen(a, screen), cam.world_to_screen(b, screen))
            {
                let at = |p: Vec2| Pos2::new(rect.min.x + p.x, rect.min.y + p.y);
                paint.line_segment([at(a), at(b)], stroke);
            }
        };
        let frame = |b: Aabb, stroke: Stroke| {
            let corners = box_corners(b.min, b.max);
            for (a, z) in BOX_EDGES {
                line(corners[a], corners[z], stroke);
            }
        };
        match ghost {
            Ghost::Target(id) => {
                if let Some(oid) = doc.object(id) {
                    frame(doc.branch_bounds(oid), Stroke::new(2.5, theme::ACCENT));
                }
            }
            Ghost::Place { at, bounds } => {
                let color = theme::OK;
                for i in 0..24 {
                    let angle = |n: i32| (n as f32 / 24. * std::f32::consts::TAU).sin_cos();
                    let ((s, c), (s2, c2)) = (angle(i), angle(i + 1));
                    line(*at + Vec3::new(c, 0., s) * 0.35, *at + Vec3::new(c2, 0., s2) * 0.35, Stroke::new(1.5, color));
                }
                line(*at, *at + Vec3::Y * 0.7, Stroke::new(1.5, color));
                if let Some(b) = bounds {
                    let lift = *at - Vec3::Y * b.min.y;
                    frame(Aabb { min: b.min + lift, max: b.max + lift }, Stroke::new(1.5, color));
                }
            }
        }
    }
}

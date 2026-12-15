//! The preview is a separate stage, not a second camera into the user's level.
//! All handles here belong to the loaded model's world, never the active document.
use std::collections::BTreeSet;

use eframe::egui::{self, Align2, Color32, FontId, Rect, vec2};
use engine::{Aabb, Color, Fog, ImageData, Material, MeshSource, ObjectId, Sky, TextureId, Vec2, Vec3, World};

use super::Orbit;
use crate::i18n::t;
use crate::theme::{self, icon};

/// The only persistent preview geometry. Rebuilt on model reload, not on camera or lighting changes.
pub(super) struct Stage {
    floor: ObjectId,
    tile: TextureId,
    joints: Vec<(ObjectId, Option<ObjectId>)>,
    radius: f32,
    bounds: Aabb,
}

impl Stage {
    pub fn new(world: &mut World, root: ObjectId, bounds: Aabb, radius: f32) -> Result<Self, String> {
        let mut joints = Vec::new();
        if let Some(instance) = world.animator.instance(root)
            && let Some(model) = world.assets.model(instance.model)
        {
            // Skin joint order need not match hierarchy order. A non-joint spacer
            // between two joints must not cut an otherwise connected skeleton.
            let ids: BTreeSet<_> = model.skins.iter().flat_map(|skin| skin.joints.iter().copied()).collect();
            for &id in &ids {
                let Some(&node) = instance.nodes.get(id) else { continue };
                let parent = std::iter::successors(model.nodes.get(id).and_then(|n| n.parent), |&i| model.nodes.get(i)?.parent)
                    .take(model.nodes.len())
                    .find(|i| ids.contains(i))
                    .and_then(|i| instance.nodes.get(i).copied());
                joints.push((node, parent));
            }
        }
        let source = MeshSource::Plane { width: 36.0 * radius, depth: 36.0 * radius, tile: None, cell: None, surface: false };
        let mesh = world.assets.add_mesh_from(&source)?;
        let floor = world.spawn(mesh, Material { cast_shadow: false, tiling: Vec2::splat(72.0), ..Default::default() });
        let mut origin = bounds.center();
        origin.y = if bounds.is_empty() { 0.0 } else { bounds.min.y - radius * 0.002 };
        world.scene[floor].transform.position = origin;
        // Put the grid on the floor, not over the model. The same geometry
        // receives the renderer's shadow and the grid disappears into the fog.
        let mut pixels = Vec::with_capacity(64 * 64 * 4);
        for y in 0..64 {
            for x in 0..64 {
                let value = if x == 0 || y == 0 { 182 } else { 255 };
                pixels.extend_from_slice(&[value, value, value, 255]);
            }
        }
        let tile = world.assets.add_texture(ImageData::try_new(64, 64, pixels)?);
        world.render.shadow_size = 1024;
        world.render.light_shadows = 0;
        world.render.contact_shadows = 0.55;
        world.render.contact_shadow_length = 0.14 * radius;
        Ok(Self { floor, tile, joints, radius, bounds })
    }

    /// Fit the projected box rather than the bounding sphere. It is common
    /// for the latter to leave half the viewport empty on a tall character.
    pub fn fit(&self, orbit: &mut Orbit, aspect: f32) {
        if self.bounds.is_empty() {
            orbit.frame();
            return;
        }
        let inverse = orbit.rotation().inverse();
        let focal = 1.12 / (45f32.to_radians() * 0.5).tan();
        let mut dist = self.radius * 0.25;
        for corner in self.bounds.corners() {
            let v = inverse * (corner - orbit.center);
            dist = dist.max(v.z + focal * v.y.abs().max(v.x.abs() / aspect.max(0.01)));
        }
        if dist.is_finite() {
            orbit.dist = dist;
        }
    }

    pub fn has_joints(&self) -> bool {
        !self.joints.is_empty()
    }

    pub fn light(&self, world: &mut World, orbit: &Orbit, studio: &Studio) {
        let scene = &mut world.scene;
        let (top, horizon, base, fill, key) = match studio.preset {
            Light::Studio => (0x282b30, 0x565960, 0x70737a, 0x999ca4, 0.92),
            Light::Soft => (0x555862, 0x898c92, 0x989ba0, 0xc3c6cc, 0.55),
            Light::Rim => (0x11151c, 0x30333b, 0x454954, 0x838794, 1.5),
        };
        let floor = &mut scene[self.floor];
        floor.visible = studio.floor;
        floor.material.color = Color::hex(base);
        floor.material.texture = studio.grid.then_some(self.tile);
        scene.background = Color::hex(horizon);
        scene.sky = Some(Sky::gradient(Color::hex(top), Color::hex(horizon)));
        scene.ambient = Color::hex(fill);
        let rim = studio.preset == Light::Rim;
        let angle = orbit.yaw + studio.angle.to_radians() + if rim { std::f32::consts::PI } else { 0.0 };
        scene.sun.direction = Vec3::new(-angle.sin(), if rim { -0.5 } else { -1.25 }, -angle.cos()).normalize();
        scene.sun.intensity = key * studio.intensity;
        scene.sun.color = Color::hex(if rim { 0xffe6ce } else { 0xfffaf5 });
        scene.fog = Some(Fog { color: Color::hex(horizon), near: orbit.dist + self.radius, far: orbit.dist + 8.0 * self.radius });
        world.render.shadow_distance = (orbit.dist + self.radius * 2.5).max(1.0);
    }

    pub fn overlay(&self, ui: &egui::Ui, rect: Rect, world: &World, studio: &Studio) {
        let cam = &world.scene.camera;
        let p = ui.painter_at(rect);
        if studio.skeleton {
            let project = |node| {
                let (v, depth) = cam.world_to_screen(world.scene.world_position(node), Vec2::new(rect.width(), rect.height()))?;
                (v.is_finite() && (0.0..=1.0).contains(&depth)).then_some(rect.min + vec2(v.x, v.y))
            };
            for &(node, parent) in &self.joints {
                if let (Some(a), Some(b)) = (project(node), parent.and_then(project)) {
                    p.line_segment([a, b], (4.0, Color32::from_black_alpha(185)));
                    p.line_segment([a, b], (2.0, theme::INFO));
                }
            }
            for &(node, _) in &self.joints {
                if let Some(pos) = project(node) {
                    p.circle(pos, 3.2, theme::TEXT, (1.0, theme::BG));
                }
            }
        }
        if rect.width() < 220.0 || rect.height() < 88.0 {
            return;
        }
        let center = rect.right_bottom() - vec2(37.0, 37.0);
        let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(|v| cam.rotation.inverse() * v);
        let mut order = [0usize, 1, 2];
        order.sort_by(|&a, &b| axes[a].z.total_cmp(&axes[b].z));
        for i in order {
            let v = axes[i];
            let end = center + vec2(v.x, -v.y) * 23.0;
            let ink = theme::AXES[i];
            p.line_segment([center, end], (2.0, ink));
            p.circle(end, 8.0, theme::PANEL, (1.0, ink));
            p.text(end, Align2::CENTER_CENTER, ["X", "Y", "Z"][i], FontId::proportional(12.0), theme::TEXT);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Light {
    Studio,
    Soft,
    Rim,
}

pub(super) struct Studio {
    pub fit: bool,
    skeleton: bool,
    grid: bool,
    floor: bool,
    preset: Light,
    angle: f32,
    intensity: f32,
}

impl Default for Studio {
    fn default() -> Self {
        Self { fit: true, skeleton: false, grid: false, floor: true, preset: Light::Studio, angle: -38.0, intensity: 1.0 }
    }
}

impl Studio {
    pub fn controls(&mut self, ui: &mut egui::Ui, stage: &Stage, orbit: &mut Orbit, spin: &mut bool) {
        let direct = ui.available_width() >= 158.0;
        let captions = ui.available_width() >= 315.0;
        if direct {
            let label = |key| if captions { t(key) } else { "" };
            if ui
                .add_enabled_ui(stage.has_joints(), |ui| {
                    theme::command_button(
                        ui,
                        icon::HIERARCHY,
                        label("anim_track.skeleton"),
                        self.skeleton && stage.has_joints(),
                        t("anim_track.skeleton"),
                    )
                })
                .inner
                .on_disabled_hover_text(t("anim_track.no_skin"))
                .clicked()
            {
                self.skeleton = !self.skeleton;
            }
            if theme::command_button(ui, icon::GRID, label("anim_track.grid"), self.grid, t("anim_track.grid")).clicked() {
                self.grid = !self.grid;
                self.floor = true;
            }
        }
        if theme::icon_button_sized(ui, icon::FRAME, false, t("anim_track.frame"), 26.0).clicked() {
            self.fit = true;
        }
        let view = theme::command_button(
            ui,
            icon::CAMERA,
            if ui.available_width() > 78.0 { t("anim_track.view") } else { "" },
            false,
            t("anim_track.view_hint"),
        );
        egui::Popup::menu(&view).width(232.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.spacing_mut().interact_size.y = 25.0;
            ui.horizontal(|ui| {
                for (key, yaw) in
                    [("anim_track.front", 0.0), ("anim_track.side", std::f32::consts::FRAC_PI_2), ("anim_track.back", std::f32::consts::PI)]
                {
                    if ui.button(t(key)).clicked() {
                        orbit.yaw = yaw;
                        orbit.pitch = 0.0;
                        self.fit = true;
                        *spin = false;
                        ui.close();
                    }
                }
            });
            if ui.button(t("anim_track.reverse")).clicked() {
                orbit.yaw += std::f32::consts::PI;
                self.fit = true;
                *spin = false;
                ui.close();
            }
            ui.checkbox(spin, t("anim_track.orbit"));
            if !direct {
                ui.add_enabled(stage.has_joints(), egui::Checkbox::new(&mut self.skeleton, t("anim_track.skeleton")))
                    .on_disabled_hover_text(t("anim_track.no_skin"));
                if ui.checkbox(&mut self.grid, t("anim_track.grid")).changed() && self.grid {
                    self.floor = true;
                }
            }
            if ui.checkbox(&mut self.floor, t("anim_track.floor")).changed() && !self.floor {
                self.grid = false;
            }
            ui.separator();
            ui.strong(t("anim_track.light"));
            ui.horizontal(|ui| {
                for (preset, key) in
                    [(Light::Studio, "anim_track.studio"), (Light::Soft, "anim_track.soft"), (Light::Rim, "anim_track.rim")]
                {
                    ui.selectable_value(&mut self.preset, preset, t(key));
                }
            });
            ui.horizontal(|ui| {
                ui.label(t("anim_track.angle"));
                ui.add(egui::DragValue::new(&mut self.angle).speed(1.0).range(-180.0..=180.0).suffix("°"));
            });
            ui.horizontal(|ui| {
                ui.label(t("anim_track.intensity"));
                ui.add(egui::DragValue::new(&mut self.intensity).speed(0.01).range(0.0..=3.0).fixed_decimals(2).suffix("×"));
            });
        });
    }
}

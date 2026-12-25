//! A real turntable in the preview's isolated World. Nothing here is inserted
//! into the authored scene. The floor, reflections and shadows use the same
//! material pipeline as the user's mesh, not a 2D overlay over the viewport.
use super::{MaterialScene, Shape, stage, workbench::Maps};
use crate::{i18n::t, scene::document::SceneDocument};
use engine::{Color, CubemapId, ImageData, Light, Material, MeshData, ObjectId, Quat, Sky, Sun, Vec3, Vertex, World};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Sample {
    #[default]
    Sphere,
    Cube,
    Plane,
    Cylinder,
    Model,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Lighting {
    #[default]
    Studio,
    Soft,
    Sunset,
    Dark,
    Scene,
}

/// A mesh uploaded under the same id can change in place too (skinning).
/// Changing the light direction or the finish never allocates a new mesh.
#[derive(PartialEq)]
pub(super) struct Key {
    assets: stage::Key,
    sample: Sample,
    model: Option<(u64, u64)>,
    studio: bool,
    maps: Maps,
}

impl Key {
    pub(super) fn new(doc: &SceneDocument, scene: &mut MaterialScene, sample: Sample, lighting: Lighting, maps: Maps) -> Self {
        scene.shape = if sample == Sample::Plane { Shape::Quad } else { Shape::Sphere };
        let studio = lighting != Lighting::Scene;
        // Never duplicate a project sky when only the studio cards are visible.
        if studio {
            scene.sky = None;
        }
        let model = selected_mesh(doc).filter(|_| sample == Sample::Model).map(|id| {
            let assets = &doc.world.assets;
            (assets.mesh_uid(id), assets.mesh_version(id))
        });
        Self { assets: stage::Key::of(doc, scene, maps.get("texture")), sample, model, studio, maps }
    }
}

fn selected_mesh(doc: &SceneDocument) -> Option<engine::MeshId> {
    doc.world.scene[doc.object(doc.primary()?)?].mesh
}

pub(super) struct Turntable {
    pub(super) stage: stage::Stage,
    center: Vec3,
    flat: bool,
    rig: Option<Rig>,
}

impl Turntable {
    pub(super) fn build(doc: &SceneDocument, scene: &MaterialScene, key: &Key) -> Result<Self, String> {
        let mut stage = stage::Stage::build(doc, scene, key.maps.get("texture"))?;
        let world = &mut stage.world;
        let object = stage.object;
        let mut material = world.scene[object].material;
        for (&field, texture) in &key.maps {
            if field != "texture" {
                world.set_material_asset(&mut material, field, Some(&texture.path))?;
            }
        }
        world.scene[object].material = material;

        let mesh = match key.sample {
            Sample::Cube => world.add_mesh(MeshData::cube(0.78)),
            Sample::Cylinder => world.add_mesh(MeshData::cylinder(0.4, 0.96, 64)),
            Sample::Model => {
                let mesh = selected_mesh(doc)
                    .and_then(|id| doc.world.assets.mesh(id))
                    .filter(|m| m.triangle_count() > 0)
                    .ok_or_else(|| t("mat_studio.no_mesh").to_owned())?;
                // This is the actual selected submesh, including authored UVs,
                // baked tangents and any live edits; never reload the whole glTF.
                world.add_mesh(mesh.clone())
            }
            Sample::Sphere | Sample::Plane => world.scene[object].mesh.ok_or_else(|| t("mat_studio.no_mesh").to_owned())?,
        };
        world.set_mesh(object, mesh);
        let bounds = world.assets.mesh_bounds(mesh);
        let extent = bounds.size();
        let scale = if key.sample == Sample::Model { 1.25 / extent.length() } else { 1. };
        let center = bounds.center() * scale;
        if bounds.is_empty() || !center.is_finite() || !(extent * scale).is_finite() || scale <= 0. {
            return Err(t("mat_studio.no_mesh").to_owned());
        }
        world.scene[object].transform.scale = Vec3::splat(scale);
        let height = if key.sample == Sample::Plane { 0. } else { extent.y * scale };
        let rig = key.studio.then(|| Rig::build(world, -height * 0.5 - 0.002)).transpose()?;
        Ok(Self { stage, center, flat: height < 0.08, rig })
    }

    pub(super) fn update(&mut self, doc: &SceneDocument, scene: &MaterialScene, view: &super::View, aspect: f32) {
        self.stage.update(doc, scene);
        let world = &mut self.stage.world;
        let mut turn = Quat::from_rotation_y(view.yaw);
        if view.sample == Sample::Plane {
            turn *= Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        }
        let transform = &mut world.scene[self.stage.object].transform;
        transform.rotation = turn;
        transform.position = -(turn * self.center);
        let pitch = if self.flat { (view.pitch - 0.68).clamp(-1.5, -0.05) } else { view.pitch };
        let distance = (view.distance * aspect.recip().max(1.)).min(12.);
        let camera = &mut world.scene.camera;
        camera.rotation = Quat::from_rotation_x(pitch);
        camera.position = camera.rotation * Vec3::new(0., 0., distance);
        camera.fov = super::FOV;
        camera.near = 0.005;
        camera.far = 32.;
        world.render.shadow_distance = (distance + 1.6).max(4.);
        world.render.shadow_size = 1024;
        if let Some(rig) = &self.rig {
            rig.light(world, view, pitch);
        }
    }
}

struct Rig {
    envelope: CubemapId,
    sweep: ObjectId,
    fill: ObjectId,
    rim: ObjectId,
}

impl Rig {
    fn build(world: &mut World, ground: f32) -> Result<Self, String> {
        let envelope = world.assets.add_cubemap(std::array::from_fn(light_box))?;
        let mesh = world.add_mesh(cyclorama());
        let sweep = world.spawn(mesh, Material { cast_shadow: false, ..Default::default() });
        world.scene[sweep].transform.position.y = ground;
        let fill = world.spawn_empty();
        let rim = world.spawn_empty();
        Ok(Self { envelope, sweep, fill, rim })
    }

    fn light(&self, world: &mut World, view: &super::View, pitch: f32) {
        // Key, fill, rim, reflected light, neutral background.
        let (key, fill, rim, ambient, grey) = match view.lighting {
            Lighting::Studio => (1.12, 0.88, 2.4, 0.92, 0x44464a),
            Lighting::Soft => (0.62, 0.75, 1.4, 1.7, 0x5b5e62),
            Lighting::Sunset => (1.45, 0.55, 2.8, 0.78, 0x514640),
            Lighting::Dark => (0.54, 0.24, 2.25, 0.34, 0x202126),
            Lighting::Scene => return,
        };
        let turn = Quat::from_rotation_y(view.azimuth.to_radians());
        let scene = &mut world.scene;
        scene.sky = Some(Sky::cubemap(self.envelope).with_lighting(ambient));
        let sunset = view.lighting == Lighting::Sunset;
        scene.sun = Sun {
            direction: turn * Vec3::new(0.68, if sunset { -0.4 } else { -1. }, -0.86).normalize(),
            color: if sunset { Color::hex(0xffbb81) } else { Color::WHITE },
            intensity: key,
            ..Default::default()
        };
        for (id, pos, tint, power) in [
            (self.fill, Vec3::new(1.7, 0.24, 1.3), Color::hex(0xe9efff), fill),
            (self.rim, Vec3::new(0.68, 1.1, -1.45), if sunset { Color::hex(0xffcc98) } else { Color::WHITE }, rim),
        ] {
            scene[id].transform.position = turn * pos;
            scene[id].light = Some(Light::point(tint, power, 3.8));
        }
        // The underside remains inspectable; the sweep is not a wall between
        // the eye and the surface. The sample's own culling remains intact.
        scene[self.sweep].visible = pitch <= 0.;
        scene[self.sweep].material.color = Color::hex(grey);
    }
}

/// A curved photographic sweep at the back of a real shadow-receiving floor.
/// Tangent joins avoid a hard horizon through the middle of the sample.
fn cyclorama() -> MeshData {
    let mut mesh = MeshData::default();
    let mut row = |y: f32, z: f32, n: Vec3| {
        let i = mesh.vertices.len() as u32;
        for x in [-24., 24.] {
            mesh.vertices.push(Vertex::new(Vec3::new(x, y, z), n, [0., 0.]));
        }
        if i >= 2 {
            mesh.indices.extend([i - 2, i - 1, i + 1, i - 2, i + 1, i]);
        }
    };
    row(0., 24., Vec3::Y);
    for step in 0..=24 {
        let (s, c) = (std::f32::consts::FRAC_PI_2 * step as f32 / 24.).sin_cos();
        row(1.8 * (1. - c), -1.0 - 1.8 * s, Vec3::new(0., c, s));
    }
    row(24., -2.8, Vec3::Z);
    mesh
}

/// Portable neutral reflection cards. The studio needs neither a project HDRI
/// nor a network download. Spark prefilters these for each roughness level.
pub(super) fn light_box(face: usize) -> ImageData {
    const SIDE: u32 = 32;
    let mut pixels = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let u = (x as f32 + 0.5) * 2. / SIDE as f32 - 1.;
            let v = (y as f32 + 0.5) * 2. / SIDE as f32 - 1.;
            let mask = match face {
                2 => (u.abs() / 0.85).max(v.abs() / 0.65),
                0 | 1 => ((u + 0.05).abs() / 0.25).max((v + 0.14).abs() / 0.72),
                4 => (u.abs() / 0.66).max((v + 0.52).abs() / 0.24),
                _ => 2.,
            };
            let base = if face == 3 { 46. } else { 92. };
            let level = (base + (252. - base) * ((1.1 - mask) * 5.).clamp(0., 1.)) as u8;
            pixels.extend([level, level, level, 255]);
        }
    }
    ImageData::new(SIDE, SIDE, pixels)
}

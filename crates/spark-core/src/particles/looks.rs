//! Drawing of particles that are more than pictures facing the camera: bands, models, light on and from particles.

use glam::{Affine3A, Quat, Vec3};

use super::{Emitter, MeshId, Particle, ParticleSpec, ParticleStyle, Vertex, retire_draw, spec};
use crate::color::Color;
use crate::instances::{Instance, InstanceOptions, PackedInstance};
use crate::material::Material;
use crate::mesh::MeshData;
use crate::scene::{Light, LightKind, Object, ObjectId};
use crate::shader::ShaderId;
use crate::world::World;

/// Copies are drawn up to here (m); models of particles are small.
const MODEL_DISTANCE: f32 = 400.0;

/// The colors of the plain shader under the lamps and the sun. A cloud has no surface, so the light falls on it from
/// the side of the camera and a little from above.
const LIT_SHADER: &str = "fn vertex(v: VertexInput) -> Fragment {
    var w = v;
    let a = floor(v.uv.x * 0.5);
    w.uv = vec2<f32>(v.uv.x - a * 2.0, v.uv.y);
    w.normal = vec3<f32>(0.0, 1.0, 0.0);
    var f = default_vertex(w);
    f.custom = vec4<f32>(v.normal, a / 255.0);
    return f;
}
fn fragment(f: Fragment) -> vec4<f32> {
    let t = textureSample(base_texture, base_sampler, f.uv);
    let a = t.a * f.custom.a;
    if (a < 0.004) {
        discard;
    }
    let to_eye = normalize(frame.camera_pos.xyz - f.world_pos);
    let n = normalize(to_eye + vec3<f32>(0.0, 0.6, 0.0));
    return vec4<f32>(pbr_lighting(f.world_pos, n, t.rgb * f.custom.rgb, 0.0, 1.0), a);
}
";

pub(super) fn lit_shader(world: &mut World) -> Option<ShaderId> {
    if world.particles.lit_shader.is_none() {
        world.particles.lit_shader =
            world.assets.add_shader("spark lit particles", LIT_SHADER).map_err(|e| log::error!("lit particles: {e}")).ok();
    }
    world.particles.lit_shader
}

/// What every particle of an emitter is a copy of.
#[derive(Clone, Debug)]
pub(super) struct Model {
    name: String,
    pub(super) root: ObjectId,
    /// The sets of its parts.
    parts: Vec<ObjectId>,
    /// Meshes made for it, not those of the asset.
    meshes: Vec<MeshId>,
}

/// Gives the objects of an emitter back.
pub(super) fn retire(world: &mut World, lamps: Vec<(ObjectId, u32)>, model: Option<Model>) {
    for (lamp, _) in lamps {
        world.destroy_object(lamp);
    }
    if let Some(model) = model {
        world.destroy_object(model.root);
        for mesh in model.meshes {
            world.assets.free_mesh(mesh);
        }
    }
}

/// A band through the particles, one per strand, turned to the camera. One quad joins two neighbours.
pub(super) fn ribbon(particles: &[Particle], spec: &ParticleSpec, place: &Affine3A, camera: &crate::Camera, vertices: &mut Vec<Vertex>) {
    let at = |p: &Particle| if spec.local { place.transform_point3(p.pos) } else { p.pos };
    let mut order: Vec<(u32, usize)> = particles.iter().enumerate().map(|(i, p)| (p.strand, i)).collect();
    order.sort_unstable();
    for strand in order.chunk_by(|a, b| a.0 == b.0) {
        let points: Vec<Vec3> = strand.iter().map(|&(_, i)| at(&particles[i])).collect();
        let edge = |i: usize| {
            let p = &particles[strand[i].1];
            let k = p.age / p.life;
            let way = points[(i + 1).min(points.len() - 1)] - points[i.saturating_sub(1)];
            let side = way.cross(points[i] - camera.position).normalize_or(camera.right()) * spec.size_at(k) * 0.5;
            let c = spec.color_at(k);
            let alpha = (c.a.clamp(0.0, 1.0) * 255.0).round() * 2.0;
            let rgb = c.to_linear();
            [(-1.0, 0.0), (1.0, 1.0)].map(|(s, u)| Vertex {
                position: (points[i] + side * s).to_array(),
                normal: [rgb[0], rgb[1], rgb[2]],
                uv: [u + alpha, k],
                ..Default::default()
            })
        };
        let mut last = edge(0);
        for i in 1..points.len() {
            let next = edge(i);
            vertices.extend([last[0], last[1], next[1], next[0]]);
            last = next;
        }
    }
}

/// Draws every particle as a model. Returns false when the emitter draws pictures.
pub(super) fn models(world: &mut World, owner: ObjectId, place: &Affine3A, shown: bool) -> bool {
    let Some(e) = world.particles.emitters.get_mut(&owner) else { return true };
    let wanted = match &e.spec.style {
        ParticleStyle::Mesh { model } => Some(model.clone()),
        _ => None,
    };
    if e.model.as_ref().map(|m| &m.name) != wanted.as_ref()
        && let Some(old) = e.model.take()
    {
        retire(world, Vec::new(), Some(old));
    }
    let Some(name) = wanted else { return false };
    let Some(e) = world.particles.emitters.get_mut(&owner) else { return true };
    if let Some(drawn) = e.drawn.take() {
        retire_draw(world, Some(drawn));
    }
    let Some(e) = world.particles.emitters.get(&owner) else { return true };
    if e.model.is_none() {
        let model = load(world, name);
        if let Some(e) = world.particles.emitters.get_mut(&owner) {
            e.model = Some(model);
        }
    }
    let Some(e) = world.particles.emitters.get(&owner) else { return true };
    let Some(model) = &e.model else { return true };
    let items = copies(e, place);
    let shown = shown && !items.is_empty();
    let (root, parts, reach) = (model.root, model.parts.clone(), e.spec.largest());
    if world.scene.get(root).is_none_or(|o| !o.visible && !shown) {
        return true;
    }
    world.scene[root].visible = shown;
    for part in parts {
        let mut bounds = world.instances.replace(part, items.clone());
        bounds.min -= Vec3::splat(reach);
        bounds.max += Vec3::splat(reach);
        if let Some(o) = world.scene.get_mut(part) {
            o.local_bounds = bounds;
        }
    }
    true
}

fn copies(e: &Emitter, place: &Affine3A) -> Vec<PackedInstance> {
    let turn = if e.spec.local { place.to_scale_rotation_translation().1 } else { Quat::IDENTITY };
    let each = |p: &Particle| {
        let k = p.age / p.life;
        // Every particle tumbles about its own axis and starts at its own angle.
        let [x, y, z] = [3, 5, 7].map(|salt| crate::instances::hash(p.serial, salt, e.spec.seed) as f32 / u32::MAX as f32);
        let axis = Vec3::new(x - 0.5, y - 0.5, z - 0.5).normalize_or(Vec3::Y);
        let copy = Instance {
            position: if e.spec.local { place.transform_point3(p.pos) } else { p.pos },
            rotation: turn * Quat::from_axis_angle(axis, p.angle + x * std::f32::consts::TAU),
            scale: e.spec.size_at(k),
            color: e.spec.color_at(k),
        };
        PackedInstance::new(&copy, 0.0)
    };
    crate::tasks::map(&e.alive, 1024, each)
}

/// The object every particle is a copy of.
fn load(world: &mut World, name: String) -> Model {
    let shape = match name.as_str() {
        "box" => Some(MeshData::cuboid(1.0, 1.0, 1.0)),
        "sphere" => Some(MeshData::sphere(0.5, 12)),
        "shard" => Some(spec::shard()),
        _ => None,
    };
    let loaded = match shape {
        Some(data) => {
            let mut o = Object::empty();
            o.material = Material { metallic: 0.0, roughness: 0.8, ..Material::color(Color::WHITE) };
            let mesh = world.assets.add_mesh(data);
            let id = world.scene.add(o);
            world.set_mesh(id, mesh);
            Some(id)
        }
        None => match world.assets.load_model_ref(&name) {
            Ok(model) => crate::animation::spawn_model(world, model, None),
            Err(e) => {
                log::error!("particles: the model of a particle: {e}");
                None
            }
        },
    };
    let root = loaded.unwrap_or_else(|| world.scene.add(Object::empty()));
    let shape = name == "box" || name == "sphere" || name == "shard";
    let shared = if shape { Vec::new() } else { meshes(world, root) };
    let options = InstanceOptions { distance: MODEL_DISTANCE, shadow_distance: 60.0, ..Default::default() };
    let parts = crate::instances::from_object(world, root, options, None);
    let mut queue = vec![root];
    while let Some(id) = queue.pop() {
        if let Some(o) = world.scene.get_mut(id) {
            o.transient = true;
            queue.extend_from_slice(o.child_ids());
        }
    }
    world.scene[root].name = "(particles)".into();
    let meshes = meshes(world, root).into_iter().filter(|m| !shared.contains(m)).collect();
    Model { name, root, parts, meshes }
}

fn meshes(world: &World, root: ObjectId) -> Vec<MeshId> {
    let mut queue = vec![root];
    let mut found = Vec::new();
    while let Some(o) = queue.pop().and_then(|id| world.scene.get(id)) {
        found.extend(o.mesh.into_iter().chain(o.lod.iter().map(|l| l.1)));
        queue.extend_from_slice(o.child_ids());
    }
    found
}

/// Keeps a few lamps with the particles that carry them.
pub(super) fn lamps(world: &mut World, owner: ObjectId, place: &Affine3A, shown: bool) {
    let Some(e) = world.particles.emitters.get_mut(&owner) else { return };
    let Some(light) = e.spec.light else {
        let old = std::mem::take(&mut e.lamps);
        retire(world, old, None);
        return;
    };
    let mut lamps = std::mem::take(&mut e.lamps);
    let wanted = (light.count as usize).min(32);
    let spare = lamps.split_off(wanted.min(lamps.len()));
    // Particles are in order of birth, so their serials ascend.
    let find = |serial: u32| e.alive.binary_search_by_key(&serial, |p| p.serial).ok();
    for lamp in &mut lamps {
        if find(lamp.1).is_none() {
            lamp.1 = 0;
        }
    }
    let missing = wanted.min(e.alive.len());
    let taken: Vec<u32> = lamps.iter().map(|l| l.1).collect();
    let mut young = e.alive.iter().rev().map(|p| p.serial).filter(|s| !taken.contains(s));
    let free = lamps.iter_mut().filter(|l| l.1 == 0);
    for lamp in free {
        lamp.1 = young.next().unwrap_or(0);
    }
    let more: Vec<u32> = young.take(missing.saturating_sub(lamps.len())).collect();
    let glow = |serial: u32| {
        let p = &e.alive[find(serial)?];
        let c = e.spec.color_at(p.age / p.life);
        Some((if e.spec.local { place.transform_point3(p.pos) } else { p.pos }, Color::rgb(c.r, c.g, c.b), c.a * light.intensity))
    };
    let glows: Vec<_> = lamps.iter().map(|l| l.1).chain(more.iter().copied()).map(glow).collect();
    retire(world, spare, None);
    for serial in more {
        let mut o = Object::empty();
        o.name = "(particle light)".into();
        o.transient = true;
        lamps.push((world.scene.add(o), serial));
    }
    for ((id, _), glow) in lamps.iter().zip(glows) {
        let Some(o) = world.scene.get_mut(*id) else { continue };
        o.visible = shown && glow.is_some();
        if let Some((at, color, intensity)) = glow {
            o.transform.position = at;
            o.light = Some(Light { kind: LightKind::Point, color, intensity, range: light.range, shadows: false, ..Default::default() });
        }
    }
    if let Some(e) = world.particles.emitters.get_mut(&owner) {
        e.lamps = lamps;
    }
}

//! The drawn surface of a [`Water`] volume: `physics.water({ ..., look = { ... } })`.
//!
//! The volume itself only pushes bodies. With a [`WaterLook`] it also gets a surface: one disc of triangles around the
//! camera, finer near it, moved by the same waves the bodies feel. The shader (`shaders/water.wgsl`) bends and dims what
//! lies under the surface by the depth of the water, mirrors the sky and the scene, and puts foam where it is shallow or
//! steep. The nearest volume also lights its floor with caustics and tints the view of a camera inside it
//! ([`nearest`], read by the renderer).

use std::collections::BTreeMap;

use crate::physics::Water;
use crate::scene::{Object, ObjectId};
use crate::world::World;
use crate::{Aabb, Color, Material, MeshData, MeshId, ShaderId, Vec3, Vertex};

const SHADER: &str = include_str!("shaders/water.wgsl");
/// Triangles of the disc: spokes, and rings that grow by this factor.
const SPOKES: u32 = 160;
const GROWTH: f32 = 1.04;
const FIRST_RING: f32 = 0.3;
/// Radius of the disc (m): past the far plane of most cameras.
const REACH: f32 = 6000.0;
/// A color channel is gone to `exp(-3)`, 5 %, at the clarity distance.
const HIDDEN: f32 = 3.0;

/// How a water volume looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterLook {
    /// The color deep water has.
    pub color: Color,
    /// How far one can see through the water (m).
    pub clarity: f32,
    /// Foam at the shore and on steep waves, 0..1.
    pub foam: f32,
    /// Strength of the small ripples that break up reflections (0 = a mirror).
    pub ripples: f32,
    /// Strength of the moving light on the floor (0 = off).
    pub caustics: f32,
    /// Show the shore and what floats exactly, also what the camera does not see (see `RenderSettings::mirrors`).
    pub mirror: bool,
}

impl Default for WaterLook {
    fn default() -> Self {
        Self { color: Color::rgb(0.09, 0.33, 0.38), clarity: 9.0, foam: 0.7, ripples: 1.0, caustics: 0.7, mirror: false }
    }
}

impl WaterLook {
    /// Light lost per metre in each channel: the color's own channels last longest.
    pub fn absorption(&self) -> Vec3 {
        let c = self.color.to_linear();
        let c = Vec3::new(c[0], c[1], c[2]).max(Vec3::ZERO);
        let share = c / c.max_element().max(1e-4);
        (Vec3::splat(1.5) - share) * (HIDDEN / self.clarity.max(0.01))
    }
}

/// The water nearest to the camera, as the shaders of everything else see it.
#[derive(Clone, Copy, Debug)]
pub struct WaterView {
    pub look: WaterLook,
    pub min: Vec3,
    /// `y` is the height of the surface over (or under) the camera.
    pub max: Vec3,
    /// The camera is in the water.
    pub under: bool,
    pub time: f32,
}

/// The drawn water volume closest to `eye`.
pub fn nearest(world: &World, eye: Vec3) -> Option<WaterView> {
    let time = shown_time(world);
    let view = |w: &Water| {
        let surface = w.height(eye.x, eye.z, time);
        Some(WaterView {
            look: w.look?,
            min: w.min,
            max: Vec3::new(w.max.x, surface, w.max.z),
            under: eye.cmpge(w.min).all() && eye.x <= w.max.x && eye.z <= w.max.z && eye.y < surface,
            time,
        })
    };
    let away = |v: &WaterView| (eye - eye.clamp(v.min, v.max.max(v.min))).length_squared();
    world.physics().waters().filter_map(|(_, w)| view(w)).min_by(|a, b| (!a.under).cmp(&!b.under).then(away(a).total_cmp(&away(b))))
}

/// The water clock between two fixed steps, where the drawn bodies are too.
fn shown_time(world: &World) -> f32 {
    let step = world.time.fixed_dt;
    (world.physics().water_time() - step * (1.0 - world.time.alpha())).max(0.0)
}

#[derive(Debug)]
struct Surface {
    object: ObjectId,
    shader: ShaderId,
    look: WaterLook,
}

/// The surfaces of the world.
#[derive(Debug, Default)]
pub struct Surfaces {
    live: BTreeMap<u64, Surface>,
    disc: Option<(MeshId, u64)>,
}

impl Surfaces {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The objects that draw water, for tools that list what the engine added.
    pub fn objects(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.live.values().map(|s| s.object)
    }
}

/// Makes, moves and removes the surfaces before a frame is drawn.
pub(crate) fn update(world: &mut World) {
    if world.waters.live.is_empty() && world.physics().waters().all(|(_, w)| w.look.is_none()) {
        return;
    }
    let mut old = std::mem::take(&mut world.waters);
    let wanted: Vec<(u64, Water, WaterLook)> = world.physics().waters().filter_map(|(id, w)| Some((id, *w, w.look?))).collect();
    old.live.retain(|id, s| {
        let keep = wanted.iter().any(|w| w.0 == *id) && world.scene.contains(s.object);
        if !keep {
            world.destroy_object(s.object);
        }
        keep
    });
    let time = shown_time(world);
    for (id, water, look) in wanted {
        if !old.live.contains_key(&id) {
            let used: Vec<ShaderId> = old.live.values().map(|s| s.shader).collect();
            let shader = match free_shader(world, &used) {
                Ok(shader) => shader,
                Err(e) => {
                    log::error!("water: {e}");
                    continue;
                }
            };
            let mesh = match old.disc.filter(|&(m, uid)| world.assets.mesh_uid(m) == uid) {
                Some((mesh, _)) => mesh,
                None => {
                    let mesh = world.assets.add_mesh(disc());
                    old.disc = Some((mesh, world.assets.mesh_uid(mesh)));
                    mesh
                }
            };
            let mut material = Material::color(Color::WHITE);
            material.shader = Some(shader);
            material.transmission = 1.0;
            material.ior = 1.333;
            material.double_sided = true;
            material.cast_shadow = false;
            let object =
                world.scene.add(Object { name: "Water surface".into(), transient: true, mesh: Some(mesh), material, ..Object::empty() });
            old.live.insert(id, Surface { object, shader, look });
        }
        let Some(surface) = old.live.get_mut(&id) else { continue };
        surface.look = look;
        let rise = water.waves.map_or(0.0, |w| w.amplitude.abs());
        if let Some(o) = world.scene.get_mut(surface.object) {
            let level = Vec3::Y * water.level;
            let flat = Vec3::new(1.0, 0.0, 1.0);
            o.material.mirror = look.mirror;
            o.local_bounds =
                Aabb::new(water.min * flat + level - Vec3::Y * (rise + 0.01), water.max * flat + level + Vec3::Y * (rise + 0.01));
        }
        if let Some(shader) = world.assets.shader_mut(surface.shader)
            && let Err(e) = set_params(shader, &water, &look, time)
        {
            log::error!("water: {e}");
        }
    }
    world.waters = old;
}

fn set_params(shader: &mut crate::shader::ShaderData, water: &Water, look: &WaterLook, time: f32) -> Result<(), String> {
    let (size, length, speed, heading) = water.wave_shape();
    let c = look.color.to_linear();
    let a = look.absorption();
    shader.set_param("area", &[water.min.x, water.min.z, water.max.x, water.max.z])?;
    shader.set_param("shape", &[water.level, size, length, speed])?;
    shader.set_param("heading", &[heading.x, heading.z, time, look.foam.clamp(0.0, 1.0)])?;
    shader.set_param("tint", &[c[0], c[1], c[2], look.ripples.max(0.0)])?;
    shader.set_param("absorb", &[a.x, a.y, a.z, 0.0])?;
    shader.set_param("drift", &[water.flow.x, water.flow.z, water.pattern.x, water.pattern.z])
}

/// Shader parameters belong to the shader, so every drawn volume has a copy of its own. They are used again.
fn free_shader(world: &mut World, used: &[ShaderId]) -> Result<ShaderId, String> {
    let free = (0..world.assets.shader_count() as u32)
        .map(ShaderId)
        .find(|id| !used.contains(id) && world.assets.shader(*id).is_some_and(|s| s.name == "spark water"));
    match free {
        Some(id) => Ok(id),
        None => world.assets.add_shader("spark water", SHADER),
    }
}

/// Rings around the origin, the outermost first: water is drawn without writing depth, so the far waves must come
/// before the near ones that hide them.
fn disc() -> MeshData {
    let rings = ((REACH / FIRST_RING).ln() / GROWTH.ln()).ceil() as u32;
    let mut mesh = MeshData::default();
    let point = |x: f32, z: f32| Vertex { position: [x, 0.0, z], normal: [0.0, 1.0, 0.0], ..Vertex::default() };
    mesh.vertices.push(point(0.0, 0.0));
    for r in 0..=rings {
        let radius = FIRST_RING * GROWTH.powi(r as i32);
        for s in 0..SPOKES {
            let (sin, cos) = (s as f32 / SPOKES as f32 * std::f32::consts::TAU).sin_cos();
            mesh.vertices.push(point(cos * radius, sin * radius));
        }
    }
    for r in (0..rings).rev() {
        for s in 0..SPOKES {
            let next = (s + 1) % SPOKES;
            let (a, b) = (1 + r * SPOKES + s, 1 + r * SPOKES + next);
            let (c, d) = (a + SPOKES, b + SPOKES);
            mesh.indices.extend([a, b, c, b, d, c]);
        }
    }
    for s in 0..SPOKES {
        mesh.indices.extend([0, 1 + (s + 1) % SPOKES, 1 + s]);
    }
    mesh
}

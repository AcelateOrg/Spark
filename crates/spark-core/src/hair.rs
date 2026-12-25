//! Hair and fur on a mesh: the `hair` component and what the engine makes of it.
//!
//! A few hundred guide strands are simulated here, on the threads of the engine, after the animation has moved the
//! skin they stand on. Everything else hangs on them: the renderer computes the drawn strands on the graphics card from
//! three guides each, plus the difference the strand was grown with (its curl, its lock, its own noise). A coat of fur
//! has no guides at all: its hairs are too short to swing and only bend, which the graphics card does alone.
//!
//! [`grow`] makes the strands once, `sim` moves the guides every frame.

mod grow;
mod sim;

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3, Vec4};

use crate::assets::MeshId;
use crate::cloth::ClothCollider;
use crate::garment::BodyCapsule;
use crate::mesh::Aabb;
use crate::scene::ObjectId;
use crate::{Color, World};

pub use grow::{Groom, StrandRoot};

/// Most strands of one object.
pub const MAX_STRANDS: u32 = 400_000;
/// Most simulated strands of one object.
pub const MAX_GUIDES: u32 = 4096;
pub const MAX_SEGMENTS: u32 = 32;
/// Most capsules and balls the drawn strands of one object are kept out of.
pub const MAX_COLLIDERS: usize = 24;

/// Strands of hair or fur that grow on the mesh of the object.
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct HairComponent {
    /// Strands drawn near the camera. With curves from a file, 0 draws exactly those.
    #[reflect(range = 0..=400000)]
    pub count: u32,
    /// Strands per square metre of the mesh; 0 uses `count`.
    #[reflect(range = 0.0..=20000000.0)]
    pub density: f32,
    /// Strands that are simulated; the others follow them. 0 is fur: short hairs that only bend.
    #[reflect(range = 0..=4096)]
    pub guides: u32,
    /// Straight pieces a strand is made of.
    #[reflect(range = 1..=32)]
    pub segments: u32,
    /// Length of the longest strands.
    #[reflect(unit = "m", range = 0.0005..=20.0)]
    pub length: f32,
    /// How much shorter some strands are: 0 all equal, 1 down to nothing.
    #[reflect(range = 0.0..=1.0)]
    pub length_variation: f32,
    /// The way the strands are combed, in the space of the object.
    pub direction: Vec3,
    /// How far they lie along that way: 0 stands straight up, 1 lies flat on the skin.
    #[reflect(range = 0.0..=1.0)]
    pub lay: f32,
    /// Radius of the curls; 0 is straight hair.
    #[reflect(unit = "m", range = 0.0..=1.0)]
    pub curl: f32,
    /// Turns of a curl along the whole strand.
    #[reflect(range = 0.0..=60.0)]
    pub curl_turns: f32,
    /// How much strands gather into locks towards their tips.
    #[reflect(range = 0.0..=1.0)]
    pub clump: f32,
    /// How unruly every strand is.
    #[reflect(range = 0.0..=1.0)]
    pub noise: f32,
    /// Another number, another arrangement.
    pub seed: u32,
    /// Model whose lines are the strands (`hair.glb`, `hair.blend`); empty grows them by the settings above.
    pub curves: String,
    /// Picture over the mesh that says where hair grows: white is everywhere, black is nowhere.
    pub density_map: String,
    /// Picture that scales the length: white is the full one.
    pub length_map: String,
    /// Picture of the way the strands are combed: red and green along U and V, grey is no way at all.
    pub direction_map: String,
    /// Picture that colors the strands from the skin below them.
    pub color_map: String,
    /// Width of a strand at its root.
    #[reflect(unit = "m", range = 0.00001..=0.1)]
    pub width: f32,
    /// Width of the tip as a share of it.
    #[reflect(range = 0.0..=1.0)]
    pub tip_width: f32,
    /// Color at the root.
    pub color: Color,
    /// Color at the tip.
    pub tip_color: Color,
    /// How much the strands differ in brightness.
    #[reflect(range = 0.0..=1.0)]
    pub color_variation: f32,
    /// Strength of the white highlight.
    #[reflect(range = 0.0..=4.0)]
    pub specular: f32,
    /// How wide the highlights are: 0.1 is wet, 0.6 is dull.
    #[reflect(range = 0.05..=1.0)]
    pub roughness: f32,
    /// How far the highlights move along the strand, in degrees.
    #[reflect(range = -15.0..=15.0)]
    pub shift: f32,
    /// Light that goes through the strands and around in them.
    #[reflect(range = 0.0..=2.0)]
    pub scatter: f32,
    /// Color of that light.
    pub scatter_color: Color,
    /// How dark the hair gets inside from its own shadow.
    #[reflect(range = 0.0..=4.0)]
    pub self_shadow: f32,
    /// Throws a shadow on everything else.
    pub cast_shadow: bool,
    /// How well a strand keeps its form: 0 is wet silk, 1 is wire.
    #[reflect(range = 0.0..=1.0)]
    pub stiffness: f32,
    /// Share of the speed lost in a second.
    #[reflect(range = 0.0..=1.0)]
    pub damping: f32,
    /// Weight of the strands; 0 floats.
    #[reflect(range = -4.0..=4.0)]
    pub gravity_scale: f32,
    /// How much of the wind of the scene they feel.
    #[reflect(range = 0.0..=20.0)]
    pub wind: f32,
    /// Keep the strands out of the body they grow on.
    pub collide: bool,
    /// Distance they keep from it.
    #[reflect(unit = "m", range = 0.0..=1.0)]
    pub thickness: f32,
    /// Distance from the camera where the strands start to get fewer and wider.
    #[reflect(unit = "m", range = 0.01..=1000.0)]
    pub lod_distance: f32,
    /// Distance where they are gone.
    #[reflect(unit = "m", range = 0.1..=10000.0)]
    pub distance: f32,
}

impl Default for HairComponent {
    fn default() -> Self {
        Self {
            count: 20_000,
            density: 0.0,
            guides: 160,
            segments: 16,
            length: 0.3,
            length_variation: 0.25,
            direction: Vec3::NEG_Y,
            lay: 0.0,
            curl: 0.0,
            curl_turns: 4.0,
            clump: 0.3,
            noise: 0.15,
            seed: 1,
            curves: String::new(),
            density_map: String::new(),
            length_map: String::new(),
            direction_map: String::new(),
            color_map: String::new(),
            width: 0.0004,
            tip_width: 0.25,
            color: Color::rgb(0.18, 0.11, 0.07),
            tip_color: Color::rgb(0.36, 0.23, 0.14),
            color_variation: 0.2,
            specular: 1.0,
            roughness: 0.3,
            shift: -3.0,
            scatter: 1.0,
            scatter_color: Color::WHITE,
            self_shadow: 1.0,
            cast_shadow: true,
            stiffness: 0.25,
            damping: 0.9,
            gravity_scale: 1.0,
            wind: 1.0,
            collide: true,
            thickness: 0.004,
            lod_distance: 4.0,
            distance: 60.0,
        }
    }
}

impl HairComponent {
    /// A short dense coat: what `hair.fur` starts from.
    pub fn fur() -> Self {
        Self {
            count: 60_000,
            guides: 0,
            segments: 4,
            length: 0.03,
            length_variation: 0.4,
            lay: 0.5,
            clump: 0.35,
            noise: 0.3,
            width: 0.0008,
            tip_width: 0.1,
            stiffness: 0.6,
            roughness: 0.45,
            ..Self::default()
        }
    }

    /// Only what the strands are grown from. Two components with the same answer have the same strands.
    fn growth(&self) -> Self {
        let d = Self::default();
        Self {
            width: d.width,
            tip_width: d.tip_width,
            color: d.color,
            tip_color: d.tip_color,
            color_variation: d.color_variation,
            specular: d.specular,
            roughness: d.roughness,
            shift: d.shift,
            scatter: d.scatter,
            scatter_color: d.scatter_color,
            self_shadow: d.self_shadow,
            cast_shadow: d.cast_shadow,
            stiffness: d.stiffness,
            damping: d.damping,
            gravity_scale: d.gravity_scale,
            wind: d.wind,
            collide: d.collide,
            thickness: d.thickness,
            lod_distance: d.lod_distance,
            distance: d.distance,
            ..self.clone()
        }
    }
}

/// How the skin under the hair moves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Skin {
    /// The vertices of the mesh of the object as they are.
    Mesh,
    /// A skinned part of the character `root`.
    Part { root: ObjectId, index: usize },
    /// No mesh: the strands hang on the object itself.
    None,
}

/// What the strands were grown from: when any of it changes, they grow again.
#[derive(Clone, Debug, PartialEq)]
struct Origin {
    spec: HairComponent,
    curves: Option<u64>,
    target: ObjectId,
    skin: Skin,
    mesh: Option<(MeshId, usize, usize)>,
}

/// The hair of one object.
#[derive(Debug)]
pub struct Hair {
    origin: Origin,
    pub spec: HairComponent,
    pub groom: Arc<Groom>,
    /// The object the skin belongs to: the one with the component or a mesh below it.
    pub target: ObjectId,
    /// Size of the object when the strands grew, and now relative to that.
    grown_scale: f32,
    pub scale: f32,
    guides: Vec<sim::Guide>,
    capsules: Vec<BodyCapsule>,
    /// A body that is not a character: a capsule fitted to the mesh, in the space of the target.
    core: Option<(Vec3, Vec3, f32)>,
    shapes: Vec<(Vec3, Vec3, f32)>,
    /// Two for every point of every guide: its place and its turn, both in the space of the target.
    pub pose: Vec<Vec4>,
    /// Changes whenever the strands stand differently from before.
    pub revision: u64,
    /// Balls and capsules in the space of the target: end and radius (in metres), other end.
    pub colliders: Vec<[Vec4; 2]>,
    /// What bends a hair without a guide, as a share of its weight.
    pub push: Vec3,
    /// The body drags the coat behind it: speed and place of that lag.
    lag: (Vec3, Vec3),
    frame: Mat4,
    pub time: f32,
    /// Box around the strands in the space of the target.
    pub bounds: Aabb,
    settled: bool,
    failed: bool,
}

impl Hair {
    pub fn is_empty(&self) -> bool {
        self.groom.roots.is_empty()
    }

    /// Where the points of the simulated strands are, in the space of the target object.
    pub fn guide_points(&self) -> impl Iterator<Item = Vec3> {
        self.pose.iter().step_by(2).map(|p| p.truncate())
    }

    /// Lets the strands fall anew from the form they were grown in.
    pub fn reset(&mut self) {
        self.settled = false;
    }
}

/// Strands and colliders given by a script; they belong to the object, not to its component.
#[derive(Clone, Debug, Default)]
struct Given {
    curves: Option<(u64, Arc<Vec<Vec<Vec3>>>)>,
    colliders: Vec<ClothCollider>,
}

/// All hair of a world, by the object with the component.
#[derive(Debug, Default)]
pub struct Hairs {
    map: BTreeMap<ObjectId, Hair>,
    given: BTreeMap<ObjectId, Given>,
    next: u64,
}

impl Hairs {
    pub fn get(&self, id: ObjectId) -> Option<&Hair> {
        self.map.get(&id)
    }

    pub fn get_mut(&mut self, id: ObjectId) -> Option<&mut Hair> {
        self.map.get_mut(&id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (ObjectId, &Hair)> {
        self.map.iter().map(|(&id, h)| (id, h))
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The strands of `id` are these polylines, root first, in the space of the object. `None` grows them again.
    pub fn set_curves(&mut self, id: ObjectId, curves: Option<Vec<Vec<Vec3>>>) {
        self.next += 1;
        self.given.entry(id).or_default().curves = curves.map(|c| (self.next, Arc::new(c)));
    }

    /// More things the strands do not go into, besides the body they grow on.
    pub fn set_colliders(&mut self, id: ObjectId, colliders: Vec<ClothCollider>) {
        self.given.entry(id).or_default().colliders = colliders;
    }

    pub fn colliders(&self, id: ObjectId) -> &[ClothCollider] {
        self.given.get(&id).map(|g| g.colliders.as_slice()).unwrap_or_default()
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.given.clear();
    }

    pub(crate) fn shift(&mut self, by: Vec3) {
        for hair in self.map.values_mut() {
            hair.guides.iter_mut().for_each(|g| g.shift(by));
            hair.shapes.iter_mut().for_each(|s| {
                s.0 += by;
                s.1 += by;
            });
            hair.frame.w_axis += by.extend(0.0);
        }
        for collider in self.given.values_mut().flat_map(|g| &mut g.colliders) {
            if let ClothCollider::Sphere { center, .. } = collider {
                *center += by;
            }
        }
    }
}

/// The object whose mesh carries the hair of `id`: itself, or the biggest mesh below it.
fn target_of(world: &World, id: ObjectId) -> Option<ObjectId> {
    if world.scene.get(id)?.mesh.is_some() {
        return Some(id);
    }
    let mut best = None;
    let mut queue = vec![id];
    while let Some(at) = queue.pop() {
        let Some(o) = world.scene.get(at) else { continue };
        queue.extend_from_slice(o.child_ids());
        let size = o.mesh.and_then(|m| world.assets.mesh(m)).map_or(0, |m| m.indices.len());
        if size > 0 && best.is_none_or(|(most, _)| size > most) {
            best = Some((size, at));
        }
    }
    Some(best.map_or(id, |(_, at)| at))
}

fn skin_of(world: &World, target: ObjectId) -> Skin {
    let parts = world.animator.instances.iter().flat_map(|(&root, i)| i.parts.iter().enumerate().map(move |p| (root, p)));
    let found = parts.into_iter().find(|(_, (_, p))| p.object == target && p.skin.is_some());
    match found {
        Some((root, (index, _))) => Skin::Part { root, index },
        None if world.scene.get(target).is_some_and(|o| o.mesh.is_some()) => Skin::Mesh,
        None => Skin::None,
    }
}

fn origin_of(world: &World, id: ObjectId, spec: &HairComponent) -> Option<Origin> {
    let target = target_of(world, id)?;
    let skin = skin_of(world, target);
    let mesh = world.scene.get(target)?.mesh;
    // A mesh that only moves its points keeps its hair; one with other triangles does not.
    let mesh = mesh.and_then(|m| world.assets.mesh(m).map(|d| (m, d.vertices.len(), d.indices.len())));
    let curves = world.hairs.given.get(&id).and_then(|g| g.curves.as_ref()).map(|c| c.0);
    Some(Origin { spec: spec.growth(), curves, target, skin, mesh })
}

/// Grows what a new or changed component asks for and drops what is gone. Runs before every frame and in the editor.
pub(crate) fn sync(world: &mut World) {
    let wanted: Vec<(ObjectId, HairComponent)> =
        world.scene.iter().filter_map(|(id, o)| o.hair.as_deref().map(|h| (id, h.clone()))).collect();
    if wanted.is_empty() && world.hairs.map.is_empty() && world.hairs.given.is_empty() {
        return;
    }
    let mut old = std::mem::take(&mut world.hairs.map);
    let mut fresh = Vec::new();
    for (id, spec) in wanted {
        let Some(origin) = origin_of(world, id, &spec) else { continue };
        let hair = match old.remove(&id) {
            Some(mut h) if h.origin == origin => {
                if h.spec != spec {
                    h.spec = spec;
                    h.revision += 1;
                }
                h
            }
            _ => {
                world.hairs.next += 1;
                let version = world.hairs.next;
                fresh.push(id);
                match grow::grow(world, id, &spec, &origin) {
                    Ok(grown) => sim::start(world, spec, origin, grown, version),
                    Err(e) => {
                        let name = world.scene.get(id).map_or_else(String::new, |o| o.name.clone());
                        log::error!("hair of '{name}': {e}");
                        // Remembered without strands, so the message comes once and not every frame.
                        sim::start(world, spec, origin, grow::Grown::default(), version)
                    }
                }
            }
        };
        world.hairs.map.insert(id, hair);
    }
    let World { scene, hairs, .. } = world;
    hairs.given.retain(|id, _| scene.contains(*id));
    // New strands are not drawn before they have fallen into place.
    let waiting: Vec<ObjectId> = hairs.map.iter().filter(|(_, h)| !h.settled).map(|(&id, _)| id).collect();
    if !waiting.is_empty() {
        sim::advance(world, 0.0, Some(&waiting));
    }
}

/// Moves all hair to the pose of this frame. Runs after the animation.
pub(crate) fn update(world: &mut World, dt: f32) {
    sync(world);
    if !world.hairs.map.is_empty() {
        sim::advance(world, if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 }, None);
    }
}

/// The strands of `id` as lines in the world, root first, with the tint of each: at most `most` of them, which are a thinner
/// coat of the same form. The graphics card places the strands it draws itself; this is for tools that work without one.
/// Strands are not kept out of the body here.
pub fn lines(world: &World, id: ObjectId, most: usize) -> Vec<(Vec<Vec3>, [f32; 3])> {
    world.hairs.get(id).filter(|h| h.settled && !h.is_empty()).map_or_else(Vec::new, |h| sim::lines(world, h, most))
}

/// The skin at a point of a triangle: its place, and the axes along the surface, out of it and across.
/// The shader builds the same one from the same three vertices.
fn surface(p: [Vec3; 3], n: [Vec3; 3], bary: [f32; 2]) -> (Vec3, Quat) {
    let w = [1.0 - bary[0] - bary[1], bary[0], bary[1]];
    let at = p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
    let face = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or(Vec3::Y);
    let normal = (n[0] * w[0] + n[1] * w[1] + n[2] * w[2]).normalize_or(face);
    let edge = p[1] - p[0];
    let along = (edge - normal * edge.dot(normal)).normalize_or(normal.any_orthonormal_vector());
    let turn = Quat::from_mat3(&glam::Mat3::from_cols(along, normal, along.cross(normal)));
    (at, turn)
}

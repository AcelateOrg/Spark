//! Projected decals: an image pressed onto whatever surfaces are inside a box (bullet holes, footprints, graffiti,
//! road markings, blood). They live in the world, not in the scene file: a game adds them while it runs.
//!
//! A decal is a box. Its local Z points out of the surface along `normal`; X/Y span the image. Every opaque surface of
//! the default shader inside the box gets the image blended over its base color before lighting, so the decal is lit,
//! shadowed and reflected like the surface. Surfaces that face away from `normal` fade out, so a decal on a wall does
//! not smear along the floor it touches. The renderer draws at most [`MAX_DECALS`]; adding one more drops the oldest.

use glam::{Mat4, Quat, Vec3};

use crate::material::ALL_LAYERS;
use crate::{Color, TextureId};

/// The most decals in a world at once. A pixel only tests the ones near it, up to 64 in one spot.
pub const MAX_DECALS: usize = 4096;
/// The thinnest decal box (m): a flat box would miss a surface that is a millimetre off.
pub const MIN_DECAL_DEPTH: f32 = 0.01;
/// Default box depth relative to its width: deep enough for a bumpy surface, shallow enough not to reach the other
/// side of a thin wall.
pub const DEFAULT_DEPTH_RATIO: f32 = 0.5;
/// A decal whose normal is this close to vertical lies on a floor or ceiling: its image's up is world +Z.
const FLAT_FACING: f32 = 0.99;

/// One decal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decal {
    /// The image (alpha = coverage); `None` = a solid `color` rectangle.
    pub texture: Option<TextureId>,
    /// Center of the box (m).
    pub position: Vec3,
    /// The direction the decal faces, out of the surface (unit length).
    pub normal: Vec3,
    /// Turn of the image around `normal` (radians). At 0 the image's top points up on a wall and towards +Z on a floor,
    /// and it reads the right way round seen from the front (from along `normal`).
    pub rotation: f32,
    /// Box size (m): width, height, depth along `normal`.
    pub size: Vec3,
    /// Multiplied with the image; alpha scales the coverage.
    pub color: Color,
    /// Render layers the decal marks, one bit each.
    pub layers: u32,
}

impl Decal {
    /// World from box: maps the unit box (-0.5..0.5 on each axis) onto the decal's box.
    pub fn world_from_box(&self) -> Mat4 {
        let n = self.normal.try_normalize().unwrap_or(Vec3::Y);
        // The image's up: world up on walls, world +Z (forward) on floors and ceilings, where up has no direction.
        let up = if n.y.abs() > FLAT_FACING { Vec3::Z } else { Vec3::Y };
        let x = up.cross(n).normalize();
        let y = n.cross(x);
        let turn = Quat::from_mat3(&glam::Mat3::from_cols(x, y, n)) * Quat::from_rotation_z(self.rotation);
        let size = self.size.abs().max(Vec3::splat(MIN_DECAL_DEPTH));
        Mat4::from_scale_rotation_translation(size, turn, self.position)
    }

    /// Box from world, what the shader uses to find where a surface point falls in the image.
    pub fn box_from_world(&self) -> Mat4 {
        self.world_from_box().inverse()
    }
}

/// The decals of a world, oldest first.
#[derive(Clone, Debug, Default)]
pub struct Decals {
    list: Vec<(u64, Decal)>,
    next: u64,
    /// Changes on every edit, so the renderer uploads only when something changed.
    version: u64,
    authored: Authored,
}

impl Decals {
    /// Adds a decal and returns its id. At [`MAX_DECALS`] the oldest one is removed first.
    pub fn add(&mut self, decal: Decal) -> u64 {
        if self.list.len() >= MAX_DECALS {
            self.list.remove(0);
        }
        self.next += 1;
        self.list.push((self.next, decal));
        self.version += 1;
        self.next
    }

    /// Removes a decal; `false` when it is already gone (removed, cleared or pushed out by newer ones).
    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.list.len();
        self.list.retain(|(i, _)| *i != id);
        let removed = self.list.len() != before;
        if removed {
            self.version += 1;
        }
        removed
    }

    /// Ids only grow, so the list is sorted by them.
    fn index(&self, id: u64) -> Option<usize> {
        self.list.binary_search_by_key(&id, |(i, _)| *i).ok()
    }

    pub fn get(&self, id: u64) -> Option<&Decal> {
        self.index(id).map(|i| &self.list[i].1)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Decal> {
        self.version += 1;
        self.index(id).map(|i| &mut self.list[i].1)
    }

    pub fn clear(&mut self) {
        if !self.list.is_empty() {
            self.list.clear();
            self.version += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Decal> {
        self.list.iter().map(|(_, d)| d)
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub(crate) fn shift(&mut self, by: Vec3) {
        self.list.iter_mut().for_each(|(_, d)| d.position += by);
        self.version += 1;
    }
}

/// Decals that belong to objects with a `decal` component, with what they were made from.
pub(crate) type Authored = std::collections::HashMap<crate::ObjectId, (u64, DecalComponent, glam::Mat4)>;

/// Keeps one decal in the world for every visible object with a `decal` component.
pub fn sync_components(world: &mut crate::World) {
    let wanted: Vec<(crate::ObjectId, DecalComponent, glam::Mat4)> = world
        .scene
        .iter()
        .filter_map(|(id, o)| o.decal.as_ref().map(|d| (id, d)))
        .filter(|(id, _)| world.scene.is_visible(*id))
        .map(|(id, d)| (id, d.clone(), world.scene.world_matrix(id)))
        .collect();
    let mut old = std::mem::take(&mut world.decals.authored);
    if wanted.is_empty() && old.is_empty() {
        return;
    }
    let mut now = Authored::with_capacity(wanted.len());
    for (id, spec, place) in wanted {
        if let Some(entry) = old.remove(&id) {
            if entry.1 == spec && entry.2 == place && world.decals.get(entry.0).is_some() {
                now.insert(id, entry);
                continue;
            }
            world.decals.remove(entry.0);
        }
        let texture = if spec.texture.is_empty() {
            None
        } else {
            match world.assets.load_texture(&spec.texture) {
                Ok(t) => Some(t),
                Err(e) => {
                    log::error!("decal '{}': {e}", spec.texture);
                    None
                }
            }
        };
        let scale = Vec3::new(place.x_axis.truncate().length(), place.y_axis.truncate().length(), place.z_axis.truncate().length());
        let decal = Decal {
            position: place.w_axis.truncate(),
            normal: place.transform_vector3(spec.normal).normalize_or(Vec3::Y),
            rotation: spec.rotation,
            size: spec.size * scale.max_element(),
            color: spec.color,
            texture,
            layers: spec.layers,
        };
        let key = world.decals.add(decal);
        now.insert(id, (key, spec, place));
    }
    for (key, _, _) in old.into_values() {
        world.decals.remove(key);
    }
    world.decals.authored = now;
}

/// Authored decal component attached to a scene object (persisted in `.scene`/`.prefab` and Inspector).
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct DecalComponent {
    /// Project-relative texture path (empty = solid color rectangle).
    pub texture: String,
    /// Surface normal in local/world space.
    pub normal: Vec3,
    /// Rotation around `normal` in radians.
    #[reflect(unit = "rad")]
    pub rotation: f32,
    /// Projection box size (width, height, depth) in metres.
    #[reflect(unit = "m")]
    pub size: Vec3,
    /// Tint color (alpha scales coverage).
    pub color: Color,
    /// Render layers the decal marks, one bit each.
    pub layers: u32,
}

impl Default for DecalComponent {
    fn default() -> Self {
        Self {
            texture: String::new(),
            normal: Vec3::Y,
            rotation: 0.0,
            size: Vec3::new(1.0, 1.0, DEFAULT_DEPTH_RATIO),
            color: Color::WHITE,
            layers: ALL_LAYERS,
        }
    }
}

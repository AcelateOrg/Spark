//! Light worked out ahead of time (`spark bake-light`, `graphics.lightmap`).
//!
//! What stands still gets its indirect light from pictures made by tracing rays through the finished scene: light that
//! bounced off walls, the glow of materials, lamps marked as baked, and how much of the sky each place sees. The sky
//! itself is applied while the game runs, so it may change its color; the sun's own light and shadows stay live too.
//!
//! A surface is found by what it is - the triangles of its mesh and where they stand - not by a name or a number. An
//! object that moved, or that the bake has never seen, simply keeps its ordinary light.

mod bake;
mod file;
mod trace;
mod unwrap;

pub use bake::{BakeOptions, BakeReport, bake};
pub use file::{asset_name, load};

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::{Assets, MeshData, MeshId, ObjectId, World};

/// Pictures per page: light, share of the sky, direction the light comes from.
pub const LAYERS: u32 = 3;

/// How a mesh is laid out flat. Meshes that already have a corner per face, as cubes do, keep their vertices.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    /// The old vertex of every new one, and the new triangles; `None`: the mesh stays as it is.
    pub split: Option<(Vec<u32>, Vec<u32>)>,
    /// Place of every vertex on the picture of the surface, 0..=65535 along each side.
    pub uvs: Vec<[u16; 2]>,
}

/// One object of the scene as the bake saw it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    /// Identity of the mesh and its place, see [`surface_key`].
    pub key: u64,
    pub shape: u32,
    pub page: u32,
    /// Size and corner of its picture as a share of the page.
    pub rect: [f32; 4],
}

/// A finished bake.
#[derive(Clone, Default)]
pub struct Lightmap {
    pub name: String,
    /// Checksum of the file: equal ones hold the same light.
    pub digest: [u8; 32],
    /// Side of a page in texels.
    pub size: u32,
    pub pages: u32,
    /// `pages * LAYERS` pictures, each texel an RGB9E5 color.
    pub texels: Vec<u32>,
    pub shapes: Vec<Shape>,
    pub surfaces: Vec<Surface>,
}

impl PartialEq for Lightmap {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.digest == other.digest
    }
}

impl std::fmt::Debug for Lightmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lightmap({}, {} pages of {}, {} surfaces)", self.name, self.pages, self.size, self.surfaces.len())
    }
}

/// An object that is drawn with baked light.
#[derive(Clone, Copy, Debug)]
pub struct Lit {
    /// Drawn instead of the mesh of the object; the same one unless vertices had to be split.
    pub mesh: MeshId,
    pub surface: u32,
    /// The light only fits while the object stands here.
    pub place: Mat4,
}

impl Lit {
    pub fn fits(&self, model: &Mat4) -> bool {
        self.place.abs_diff_eq(*model, 2e-3)
    }
}

/// The light in use and which objects of the scene it belongs to.
#[derive(Clone, Debug, Default)]
pub struct LightmapState {
    map: Option<Arc<Lightmap>>,
    found: HashMap<(ObjectId, MeshId), Lit>,
    /// Hash and the split copy per mesh and shape.
    meshes: HashMap<MeshId, (u64, u64)>,
    split: HashMap<(MeshId, u32), MeshId>,
    /// Surfaces by key.
    keys: HashMap<u64, u32>,
    /// Newest object looked at, and the scene as it was.
    last: Option<u32>,
    revision: Option<u64>,
    origin: Vec3,
}

impl LightmapState {
    pub fn map(&self) -> Option<&Arc<Lightmap>> {
        self.map.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    pub fn of(&self, id: ObjectId, mesh: MeshId) -> Option<&Lit> {
        self.found.get(&(id, mesh))
    }

    pub fn lit(&self) -> impl Iterator<Item = &Lit> {
        self.found.values()
    }

    /// How many meshes of objects have baked light.
    pub fn len(&self) -> usize {
        self.found.len()
    }
}

/// Finds the light of objects that are new since the last call. Before drawing.
pub fn update(world: &mut World) {
    let wanted = &world.render.lightmap;
    if world.lightmap.map.as_ref().map(Arc::as_ptr) != wanted.as_ref().map(Arc::as_ptr) {
        let map = wanted.clone();
        for id in std::mem::take(&mut world.lightmap).split.into_values() {
            world.assets.free_mesh(id);
        }
        let keys = map.iter().flat_map(|m| m.surfaces.iter().enumerate()).map(|(i, s)| (s.key, i as u32)).collect();
        world.lightmap = LightmapState { map, keys, ..Default::default() };
    }
    let state = &mut world.lightmap;
    let Some(map) = state.map.clone() else { return };
    // A level that was left took its meshes along.
    if state.split.values().any(|&id| world.assets.mesh(id).is_none()) {
        state.split.clear();
        state.found.clear();
        state.last = None;
    }
    let origin = world.origin.at();
    if origin != state.origin {
        state.found.clear();
        (state.last, state.origin) = (None, origin);
    }
    if state.revision.replace(world.scene.revision()) == Some(world.scene.revision()) && state.last.is_some() {
        return;
    }
    let mut last = state.last;
    let mut new = Vec::new();
    for (id, object) in world.scene.iter().filter(|(id, _)| state.last.is_none_or(|l| id.generation() > l)) {
        last = last.max(Some(id.generation()));
        if receives(object) {
            new.extend(object.mesh.iter().chain(object.lod.iter().map(|l| &l.1)).map(|&mesh| (id, mesh)));
        }
    }
    state.last = last;
    state.found.retain(|(id, _), _| world.scene.contains(*id));
    for (id, mesh) in new {
        let place = world.scene.world_matrix(id);
        let hash = mesh_hash(&mut state.meshes, &world.assets, mesh);
        let Some(&surface) = state.keys.get(&surface_key(hash, &place, origin)) else { continue };
        let shape = map.surfaces[surface as usize].shape;
        let drawn = match (&map.shapes[shape as usize].split, state.split.get(&(mesh, shape))) {
            (None, _) => mesh,
            (_, Some(&known)) => known,
            (Some((from, indices)), None) => {
                let Some(copy) = split_copy(&mut world.assets, mesh, from, indices) else { continue };
                state.split.insert((mesh, shape), copy);
                copy
            }
        };
        state.found.insert((id, mesh), Lit { mesh: drawn, surface, place });
    }
}

/// The mesh with the vertices the layout needs, its other streams included.
fn split_copy(assets: &mut Assets, mesh: MeshId, from: &[u32], indices: &[u32]) -> Option<MeshId> {
    let old = assets.mesh(mesh)?;
    if from.iter().any(|&i| i as usize >= old.vertices.len()) || indices.iter().any(|&i| i as usize >= from.len()) {
        return None;
    }
    let mut new = MeshData::new(from.iter().map(|&i| old.vertices[i as usize]).collect(), indices.to_vec());
    new.shape = old.shape;
    let uv2 = assets.mesh_uv2(mesh).map(|uvs| from.iter().map(|&i| uvs[i as usize]).collect::<Box<[_]>>());
    let sheen = assets.mesh_sheen_uvs(mesh).map(|uvs| from.iter().map(|&i| uvs[i as usize]).collect::<Vec<_>>());
    let id = match sheen {
        Some(uvs) => assets.add_mesh_with_sheen_uvs(new, uvs).ok()?,
        None => assets.add_mesh(new),
    };
    if uv2.is_some() {
        assets.set_mesh_uv2(id, uv2).ok()?;
    }
    Some(id)
}

/// Whether an object stands still by what it is made of. A tag `moving` says that a script moves it.
pub(crate) fn still(object: &crate::Object) -> bool {
    object.body.as_ref().is_none_or(|b| b.kind == crate::physics::BodyKind::Static)
        && object.cloth.is_none()
        && object.soft_body.is_none()
        && object.vehicle.is_none()
        && object.animator.is_none()
        && !object.transient
        && !object.has_tag("moving")
}

/// Whether baked light can be put on an object.
pub(crate) fn receives(object: &crate::Object) -> bool {
    let m = &object.material;
    object.mesh.is_some() && still(object) && object.terrain().is_none() && object.water.is_none() && !m.is_transparent() && !m.unlit
}

/// A number for the triangles of a mesh, the same on every computer.
pub(crate) fn mesh_hash(known: &mut HashMap<MeshId, (u64, u64)>, assets: &Assets, mesh: MeshId) -> u64 {
    let uid = assets.mesh_uid(mesh);
    if let Some((_, hash)) = known.get(&mesh).filter(|k| k.0 == uid) {
        return *hash;
    }
    let mut hash = 0x5350_4152_4b4c_4954;
    if let Some(data) = assets.mesh(mesh) {
        for v in &data.vertices {
            for f in v.position.iter().chain(&v.normal) {
                hash = mix(hash, u64::from(f.to_bits()));
            }
        }
        for &i in &data.indices {
            hash = mix(hash, u64::from(i));
        }
    }
    known.insert(mesh, (uid, hash));
    hash
}

fn mix(hash: u64, value: u64) -> u64 {
    let h = (hash ^ value).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^ (h >> 29)
}

/// A mesh at a place in the world. Places closer than half a millimetre are the same.
pub(crate) fn surface_key(mesh: u64, place: &Mat4, origin: Vec3) -> u64 {
    let mut place = *place;
    place.w_axis += origin.extend(0.0);
    place.to_cols_array().iter().fold(mesh, |h, v| mix(h, (f64::from(*v) * 1024.0).round() as i64 as u64))
}

/// Packs a color into the 32 bits the graphics card reads as three floats.
pub(crate) fn rgb9e5(c: Vec3) -> u32 {
    let c = c.clamp(Vec3::ZERO, Vec3::splat(65408.0));
    let most = c.max_element();
    if most <= 0.0 || !most.is_finite() {
        return 0;
    }
    let mut exponent = (most.log2().floor() as i32).max(-16) + 16;
    let scale = |e: i32| 2f32.powi(e - 24);
    if (most / scale(exponent)).round() >= 512.0 {
        exponent += 1;
    }
    let part = |v: f32| ((v / scale(exponent)).round() as u32).min(511);
    part(c.x) | part(c.y) << 9 | part(c.z) << 18 | (exponent as u32) << 27
}

//! CPU terrain: a height grid, chunked LOD meshes, layered materials and a rapier heightfield.
//!
//! A terrain is centred on the origin and spans `size.x` by `size.z` metres. `resolution` samples per
//! side means `(resolution - 1)²` cells; the renderer draws it in chunks (default [`CHUNK_CELLS`] cells) with
//! three LOD levels and skirts, and the physics backend turns the same grid into a heightfield. The
//! material layers are blended per pixel in the surface shader (splat weights or slope / height rules,
//! triplanar on steep faces); the CPU packs one texture atlas per terrain instead of baking an image
//! per chunk, so a sculpt only rebuilds meshes.

mod big;
mod component;
mod heights;
mod paint;

pub use big::{TerrainTile, WHOLE_RESOLUTION};
pub use component::sample_heightmap;
pub use heights::{Hills, load_heights};

use std::collections::{BTreeMap, VecDeque};

use glam::{Vec2, Vec3};

use crate::assets::{Assets, ImageData, MeshId, TextureId};
use crate::color::Color;
use crate::material::Material;
use crate::mesh::{MeshData, ShapeHint, Vertex};
use crate::physics::Body;
use crate::scene::{Object, ObjectId};
use crate::texture_import::{Format, TextureMips};
use crate::world::World;

/// Cells along one side of a render chunk (`33 x 33` vertices at LOD 0).
pub const CHUNK_CELLS: usize = 32;
/// LOD meshes per chunk (including the base mesh).
pub const CHUNK_LODS: usize = 3;
/// Side of one layer tile in the terrain atlas, in texels. Four layers sit in a 2x2 atlas, so a 512
/// texel tile keeps a 8 m repeat at 6 cm per texel even under the camera.
pub const LAYER_ATLAS_TILE: u32 = 512;
/// Side of the 2x2 layer atlas.
const LAYER_ATLAS_SIZE: u32 = LAYER_ATLAS_TILE * 2;
/// Largest accepted height sample grid: `8193 x 8193` floats take 256 MiB. Grids above [`WHOLE_RESOLUTION`] are drawn piece
/// by piece around the camera.
pub const MAX_RESOLUTION: usize = 8193;
/// Distance in metres at which LOD 1 and LOD 2 take over. The base mesh is LOD 0.
const LOD_DISTANCES: [f32; CHUNK_LODS - 1] = [96.0, 224.0];
/// A skirt always reaches at least this far below the chunk (covers float noise on a flat seam).
const MIN_SKIRT: f32 = 1.0;
/// Default metres per texture repeat for a layer that does not name `tiling`.
pub const DEFAULT_TILING: f32 = 8.0;

/// Handle to a terrain in [`World::terrains`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TerrainId(pub u32);

/// One material layer: a base colour texture, an optional normal map and how many metres one repeat covers.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainLayer {
    /// Albedo texture, sampled triplanar on steep faces.
    pub texture: TextureId,
    /// Tangent-space normal map (OpenGL convention), sampled like `texture`.
    pub normal_map: Option<TextureId>,
    /// Metres per texture repeat. Values below 0.01 are clamped.
    pub tiling: f32,
    /// Name of what it is made of ([`crate::surface`]); empty = what the body says.
    pub surface: String,
}

impl TerrainLayer {
    pub fn new(texture: TextureId) -> Self {
        Self { texture, normal_map: None, tiling: DEFAULT_TILING, surface: String::new() }
    }
}

/// What [`World::create_terrain`] needs. Heights are in metres and laid out row by row: `z` rows,
/// `x` columns, row 0 at `-size.z / 2`.
#[derive(Clone, Debug)]
pub struct TerrainSpec {
    /// Full size in metres (x, z). The terrain is centred on the origin.
    pub size: Vec2,
    /// Samples per side, 2..=[`MAX_RESOLUTION`].
    pub resolution: usize,
    /// Heights are clamped to `-max_height ..= max_height`; the slope / height layer rules use it.
    pub max_height: f32,
    /// `resolution²` heights (metres), row by row (`z`, then `x`).
    pub heights: Vec<f32>,
    /// 1 to 4 layers. Layer 0 is the base.
    pub layers: Vec<TerrainLayer>,
    /// Optional RGBA weights (R, G, B, A = layers 0..3). Without it the slope / height rules pick layers.
    pub splat: Option<ImageData>,
}

impl TerrainSpec {
    /// A flat terrain of one layer, useful in tests and for a quick ground plane.
    pub fn flat(size: Vec2, resolution: usize, max_height: f32, texture: TextureId) -> Self {
        Self {
            size,
            resolution,
            max_height,
            heights: vec![0.0; resolution * resolution],
            layers: vec![TerrainLayer::new(texture)],
            splat: None,
        }
    }
}

/// One rendered piece of a terrain.
#[derive(Clone, Debug)]
struct Chunk {
    /// First grid column / row (inclusive).
    x0: usize,
    z0: usize,
    /// Cells across x / z (the last row and column of chunks can be shorter).
    cells_x: usize,
    cells_z: usize,
    object: Option<ObjectId>,
    meshes: [MeshId; CHUNK_LODS],
}

impl Chunk {
    fn empty() -> Self {
        Self { x0: 0, z0: 0, cells_x: 0, cells_z: 0, object: None, meshes: [MeshId(u32::MAX); CHUNK_LODS] }
    }

    /// Terrain-local centre of the chunk on the XZ plane.
    fn center(&self, size: Vec2, resolution: usize) -> Vec2 {
        let cell = cell_size(size, resolution);
        Vec2::new(
            -size.x * 0.5 + (self.x0 as f32 + self.cells_x as f32 * 0.5) * cell.x,
            -size.y * 0.5 + (self.z0 as f32 + self.cells_z as f32 * 0.5) * cell.y,
        )
    }
}

/// The height grid and its chunks. Build one with [`World::create_terrain`].
#[derive(Clone, Debug)]
pub struct Terrain {
    size: Vec2,
    resolution: usize,
    max_height: f32,
    heights: Vec<f32>,
    layers: Vec<TerrainLayer>,
    /// 2x2 albedo atlas of the four layer textures (tile 0 is the base layer).
    albedo_atlas: TextureId,
    /// 2x2 tangent-normal atlas, present only when a layer names a normal map.
    normal_atlas: Option<TextureId>,
    /// Linear RGBA splat texture; `None` means the shader uses slope / height rules.
    splat_texture: Option<TextureId>,
    /// The weights of `splat_texture`, for painting and for plants that ask what grows where.
    splat: Option<ImageData>,
    chunk_cells: usize,
    chunks: Vec<Chunk>,
    root: Option<ObjectId>,
    collider: Option<ObjectId>,
    version: u64,
    /// Counts sculpts and strokes of paint together.
    stamp: u64,
    edits: VecDeque<big::Edit>,
    /// The pieces and collision tiles of a grid too fine to be drawn whole.
    tree: Option<big::Tree>,
}

impl Terrain {
    fn new(spec: TerrainSpec, albedo_atlas: TextureId, normal_atlas: Option<TextureId>, splat_texture: Option<TextureId>) -> Self {
        Self {
            size: spec.size,
            resolution: spec.resolution,
            max_height: spec.max_height,
            heights: spec.heights,
            layers: spec.layers,
            albedo_atlas,
            normal_atlas,
            splat_texture,
            splat: spec.splat,
            chunk_cells: CHUNK_CELLS,
            chunks: Vec::new(),
            root: None,
            collider: None,
            version: 1,
            stamp: 1,
            edits: VecDeque::new(),
            tree: None,
        }
    }

    /// Full size in metres (x, z).
    pub fn size(&self) -> Vec2 {
        self.size
    }

    /// Samples per side.
    pub fn resolution(&self) -> usize {
        self.resolution
    }

    /// Heights are clamped to `-max_height ..= max_height`, and the slope / height layer rules use it.
    pub fn max_height(&self) -> f32 {
        self.max_height
    }

    pub fn layers(&self) -> &[TerrainLayer] {
        &self.layers
    }

    /// 2x2 atlas of the layer albedo textures, shared by every chunk.
    pub fn albedo_atlas(&self) -> TextureId {
        self.albedo_atlas
    }

    /// 2x2 atlas of the layer tangent normal maps, when any layer has one.
    pub fn normal_atlas(&self) -> Option<TextureId> {
        self.normal_atlas
    }

    /// Linear RGBA splat weights (R, G, B, A = layers 0..3), when the spec supplied one.
    pub fn splat_texture(&self) -> Option<TextureId> {
        self.splat_texture
    }

    /// Layer `tiling` values packed for the surface shader; unused slots keep the default.
    pub fn layer_tilings(&self) -> [f32; 4] {
        let mut out = [DEFAULT_TILING; 4];
        for (i, layer) in self.layers.iter().take(4).enumerate() {
            out[i] = layer.tiling;
        }
        out
    }

    /// The raw height grid: `resolution²` metres, row by row (`z`, then `x`).
    pub fn heights(&self) -> &[f32] {
        &self.heights
    }

    /// Bumped by every sculpt; physics rebuilds the heightfield when it changes.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The root object of the terrain's chunks (transient, not saved).
    pub fn object(&self) -> Option<ObjectId> {
        self.root
    }

    /// Exactly the render chunks owned by this terrain, in row-major order; of a big terrain the pieces that exist now.
    pub fn chunk_objects(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.chunks.iter().filter_map(|c| c.object).chain(self.node_objects())
    }

    /// The invisible static object whose body is the heightfield collider. A big terrain has one per tile instead.
    pub fn collider_object(&self) -> Option<ObjectId> {
        self.collider
    }

    /// Height at a terrain-local XZ point (world XZ for a script-created terrain). Outside the terrain the nearest edge sample is used.
    pub fn height(&self, x: f32, z: f32) -> f32 {
        let (gx, gz) = self.grid_position(x, z);
        self.height_grid(gx, gz)
    }

    /// Smooth surface normal at a terrain-local XZ point (central differences, approx. one cell).
    pub fn normal(&self, x: f32, z: f32) -> Vec3 {
        let cell = cell_size(self.size, self.resolution);
        let e = cell.x.max(cell.y).max(0.001);
        let dx = (self.height(x + e, z) - self.height(x - e, z)) / (2.0 * e);
        let dz = (self.height(x, z + e) - self.height(x, z - e)) / (2.0 * e);
        Vec3::new(-dx, 1.0, -dz).normalize_or(Vec3::Y)
    }

    fn grid_position(&self, x: f32, z: f32) -> (f32, f32) {
        let last = (self.resolution - 1) as f32;
        let u = ((x + self.size.x * 0.5) / self.size.x).clamp(0.0, 1.0);
        let v = ((z + self.size.y * 0.5) / self.size.y).clamp(0.0, 1.0);
        (u * last, v * last)
    }

    fn height_grid(&self, gx: f32, gz: f32) -> f32 {
        let (x0, z0, fx, fz) = self.grid_cell(gx, gz);
        let r = self.resolution;
        let h00 = self.heights[z0 * r + x0];
        let h10 = self.heights[z0 * r + x0 + 1];
        let h01 = self.heights[(z0 + 1) * r + x0];
        let h11 = self.heights[(z0 + 1) * r + x0 + 1];
        (h00 * (1.0 - fx) + h10 * fx) * (1.0 - fz) + (h01 * (1.0 - fx) + h11 * fx) * fz
    }

    fn height_index(&self, gx: usize, gz: usize) -> f32 {
        self.heights[gz * self.resolution + gx]
    }

    /// Integer cell and the fraction inside it, clamped to the valid range.
    fn grid_cell(&self, gx: f32, gz: f32) -> (usize, usize, f32, f32) {
        let last = (self.resolution - 1) as f32;
        let gx = gx.clamp(0.0, last);
        let gz = gz.clamp(0.0, last);
        let x0 = (gx.floor() as usize).min(self.resolution - 2);
        let z0 = (gz.floor() as usize).min(self.resolution - 2);
        (x0, z0, gx - x0 as f32, gz - z0 as f32)
    }

    /// Normal of a sample from its neighbours `step` samples away.
    fn normal_grid(&self, gx: usize, gz: usize, step: usize) -> Vec3 {
        let last = self.resolution - 1;
        let xm = gx.saturating_sub(step);
        let xp = (gx + step).min(last);
        let zm = gz.saturating_sub(step);
        let zp = (gz + step).min(last);
        let cell = cell_size(self.size, self.resolution);
        let dx = (self.height_index(xp, gz) - self.height_index(xm, gz)) / ((xp - xm).max(1) as f32 * cell.x);
        let dz = (self.height_index(gx, zp) - self.height_index(gx, zm)) / ((zp - zm).max(1) as f32 * cell.y);
        Vec3::new(-dx, 1.0, -dz).normalize_or(Vec3::Y)
    }
}

/// Script handles remain stable even when scene terrains are repeatedly replaced. A sparse map
/// releases retired grids without reusing stale handles or leaving a growing Vec of dead slots.
#[derive(Debug, Default)]
pub struct Terrains {
    entries: BTreeMap<TerrainId, Terrain>,
    next_id: u32,
    authored: BTreeMap<ObjectId, component::Mounted>,
    pending: BTreeMap<ObjectId, Option<component::Grid>>,
}

impl Terrains {
    pub fn add(&mut self, terrain: Terrain) -> TerrainId {
        let id = TerrainId(self.next_id);
        self.next_id = self.next_id.checked_add(1).expect("terrain handle space exhausted");
        self.entries.insert(id, terrain);
        id
    }

    pub fn get(&self, id: TerrainId) -> Option<&Terrain> {
        self.entries.get(&id)
    }

    pub fn get_mut(&mut self, id: TerrainId) -> Option<&mut Terrain> {
        self.entries.get_mut(&id)
    }

    pub fn version(&self, id: TerrainId) -> Option<u64> {
        self.get(id).map(Terrain::version)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (TerrainId, &Terrain)> {
        self.entries.iter().map(|(&id, terrain)| (id, terrain))
    }

    /// Drops every terrain (a restart).
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

fn cell_size(size: Vec2, resolution: usize) -> Vec2 {
    size / (resolution - 1) as f32
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < f32::EPSILON {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl World {
    /// Creates a terrain, its chunk objects and its stateless heightfield collider. The grid is
    /// checked here; an invalid spec is an error and nothing is added.
    pub fn create_terrain(&mut self, mut spec: TerrainSpec) -> Result<TerrainId, String> {
        if !spec.size.x.is_finite() || !spec.size.y.is_finite() || spec.size.x <= 0.0 || spec.size.y <= 0.0 {
            return Err(format!("terrain size must be two positive finite numbers, got ({}, {})", spec.size.x, spec.size.y));
        }
        if !(2..=MAX_RESOLUTION).contains(&spec.resolution) {
            return Err(format!("terrain resolution must be 2..={MAX_RESOLUTION}, got {}", spec.resolution));
        }
        if !spec.max_height.is_finite() || spec.max_height <= 0.0 {
            return Err(format!("terrain max_height must be a positive finite number, got {}", spec.max_height));
        }
        let samples = spec.resolution * spec.resolution;
        if spec.heights.len() != samples {
            return Err(format!("terrain needs {} x {} = {samples} heights, got {}", spec.resolution, spec.resolution, spec.heights.len()));
        }
        if !spec.heights.iter().all(|h| h.is_finite()) {
            return Err("terrain heights must be finite numbers".into());
        }
        if spec.layers.is_empty() || spec.layers.len() > 4 {
            return Err(format!("terrain needs 1..=4 layers, got {}", spec.layers.len()));
        }
        for (i, layer) in spec.layers.iter_mut().enumerate() {
            if !layer.tiling.is_finite() || layer.tiling <= 0.0 {
                return Err(format!("terrain layer {i}: tiling must be a positive number of metres, got {}", layer.tiling));
            }
            layer.tiling = layer.tiling.max(0.01);
        }
        if let Some(splat) = &spec.splat {
            splat.validate().map_err(|e| format!("terrain splat: {e}"))?;
        }
        let limit = spec.max_height;
        for h in &mut spec.heights {
            *h = h.clamp(-limit, limit);
        }

        // One atlas per terrain: the surface shader blends the four layers per pixel, so a chunk (and a
        // sculpt) never owns a baked albedo / normal image. Each mip level is built per tile so a lower
        // level cannot average a neighbouring tile into the picture (a pale line at every repeat).
        let albedo_atlas = self.layer_atlas(&spec.layers);
        let normal_atlas = spec.layers.iter().any(|layer| layer.normal_map.is_some()).then(|| {
            let normal = build_layer_atlas(&self.assets, &spec.layers, true);
            let normal_mips = layer_atlas_mips(&normal);
            self.assets.add_texture_with_mips(normal, normal_mips)
        });
        let splat_texture = spec.splat.as_ref().map(|splat| self.assets.add_texture(splat.clone()));

        Ok(self.install_terrain(Terrain::new(spec, albedo_atlas, normal_atlas, splat_texture), None))
    }

    fn layer_atlas(&mut self, layers: &[TerrainLayer]) -> TextureId {
        let albedo = build_layer_atlas(&self.assets, layers, false);
        let mips = layer_atlas_mips(&albedo);
        self.assets.add_texture_with_mips(albedo, mips)
    }

    fn install_terrain(&mut self, terrain: Terrain, owner: Option<ObjectId>) -> TerrainId {
        let big = terrain.resolution > WHOLE_RESOLUTION;
        let id = self.terrains.add(terrain);
        // A scene component gets one transient child: both heightfield and parent of the chunk
        // meshes. This keeps the authored object's own mesh/body intact. Luau retains its two roots.
        let collider = Object {
            name: "Terrain collider".into(),
            transient: true,
            parent: owner,
            body: (!big).then(Body::fixed),
            terrain: Some(id),
            ..Object::empty()
        };
        let (root, collider) = if owner.is_some() || big {
            let root = self.scene.add(collider);
            (root, root)
        } else {
            let root = self.scene.add(Object { name: "Terrain".into(), transient: true, ..Object::empty() });
            (root, self.scene.add(collider))
        };
        let terrain = self.terrains.get_mut(id).expect("just inserted");
        terrain.root = Some(root);
        if big {
            self.plant_terrain_tree(id);
            return id;
        }
        terrain.collider = Some(collider);
        self.plan_terrain_chunks(id);
        let count = self.terrains.get(id).expect("just inserted").chunks.len();
        for i in 0..count {
            self.refresh_terrain_chunk(id, i, true).expect("just planned");
        }
        id
    }

    /// Sets the height at a terrain-local XZ point (and within `radius` metres of it) by `delta`, with a smooth
    /// falloff. Rebuilds the meshes of every touched chunk and (via `Terrain::version`) the collider;
    /// the shared layer atlas and splat are untouched. Returns the number of chunks rebuilt.
    pub fn set_terrain_height(&mut self, id: TerrainId, x: f32, z: f32, radius: f32, delta: f32) -> Result<usize, String> {
        if !x.is_finite() || !z.is_finite() {
            return Err(format!("terrain position must be finite, got ({x}, {z})"));
        }
        if !radius.is_finite() || radius <= 0.0 {
            return Err(format!("terrain sculpt radius must be positive, got {radius}"));
        }
        if !delta.is_finite() {
            return Err(format!("terrain sculpt delta must be finite, got {delta}"));
        }
        self.brush_terrain(id, x, z, radius, TerrainBrush::Raise(delta))
    }

    /// Changes the ground around a terrain-local point, fully in the middle of the brush and not at all at `radius`.
    /// Returns the number of pieces that were built again.
    pub fn brush_terrain(&mut self, id: TerrainId, x: f32, z: f32, radius: f32, brush: TerrainBrush) -> Result<usize, String> {
        let numbers = match brush {
            TerrainBrush::Raise(delta) => [delta, 0.0],
            TerrainBrush::Smooth(strength) => [strength, 0.0],
            TerrainBrush::Flatten { height, strength } => [height, strength],
        };
        if ![x, z, radius].iter().chain(&numbers).all(|v| v.is_finite()) || radius <= 0.0 {
            return Err(format!("a terrain brush needs finite numbers and a positive radius, got ({x}, {z}), {radius}, {brush:?}"));
        }
        let Some(terrain) = self.terrains.get_mut(id) else {
            return Err("terrain was destroyed (the world was reset?)".into());
        };
        let cell = cell_size(terrain.size, terrain.resolution);
        let side = terrain.resolution;
        let last = side - 1;
        let cx = (x + terrain.size.x * 0.5) / cell.x;
        let cz = (z + terrain.size.y * 0.5) / cell.y;
        let rx = radius / cell.x;
        let rz = radius / cell.y;
        let clamp = |v: f32| (v as isize).clamp(0, last as isize) as usize;
        let (x_start, x_end) = (clamp((cx - rx).floor()), clamp((cx + rx).ceil()));
        let (z_start, z_end) = (clamp((cz - rz).floor()), clamp((cz + rz).ceil()));
        let limit = terrain.max_height;
        let width = x_end - x_start + 1;
        let before: Vec<f32> =
            (z_start..=z_end).flat_map(|z| terrain.heights[z * side + x_start..=z * side + x_end].iter().copied()).collect();
        for gz in z_start..=z_end {
            for gx in x_start..=x_end {
                let d = Vec2::new((gx as f32 - cx) * cell.x, (gz as f32 - cz) * cell.y).length();
                if d > radius {
                    continue;
                }
                let falloff = smoothstep(0.0, 1.0, 1.0 - d / radius);
                let old = before[(gz - z_start) * width + gx - x_start];
                let new = match brush {
                    TerrainBrush::Raise(delta) => old + delta * falloff,
                    TerrainBrush::Flatten { height, strength } => old + (height - old) * strength.clamp(0.0, 1.0) * falloff,
                    TerrainBrush::Smooth(strength) => {
                        // The mean of the neighbours as they were before this touch.
                        let mut sum = 0.0;
                        for nz in [gz.saturating_sub(1), gz, (gz + 1).min(last)] {
                            for nx in [gx.saturating_sub(1), gx, (gx + 1).min(last)] {
                                sum += if (x_start..=x_end).contains(&nx) && (z_start..=z_end).contains(&nz) {
                                    before[(nz - z_start) * width + nx - x_start]
                                } else {
                                    terrain.heights[nz * side + nx]
                                };
                            }
                        }
                        old + (sum / 9.0 - old) * strength.clamp(0.0, 1.0) * falloff
                    }
                };
                terrain.heights[gz * side + gx] = new.clamp(-limit, limit);
            }
        }
        let before = if terrain.is_big() { before } else { Vec::new() };
        terrain.log_edit((x_start, z_start), (x_end, z_end), before);
        Ok(self.rebuild_terrain(id, (x_start, z_start), (x_end, z_end)))
    }

    /// Replaces all heights: `resolution`² metres, row by row. Undo of a sculpting tool.
    pub fn set_terrain_heights(&mut self, id: TerrainId, heights: Vec<f32>) -> Result<(), String> {
        let Some(terrain) = self.terrains.get_mut(id) else {
            return Err("terrain was destroyed (the world was reset?)".into());
        };
        if heights.len() != terrain.heights.len() || !heights.iter().all(|h| h.is_finite()) {
            return Err(format!("expected {} finite heights, got {}", terrain.heights.len(), heights.len()));
        }
        let limit = terrain.max_height;
        let before = std::mem::replace(&mut terrain.heights, heights);
        for h in &mut terrain.heights {
            *h = h.clamp(-limit, limit);
        }
        let last = terrain.resolution - 1;
        let before = if terrain.is_big() { before } else { Vec::new() };
        terrain.log_edit((0, 0), (last, last), before);
        self.rebuild_terrain(id, (0, 0), (last, last));
        Ok(())
    }

    /// Builds the pieces around changed samples again.
    fn rebuild_terrain(&mut self, id: TerrainId, (x_start, z_start): (usize, usize), (x_end, z_end): (usize, usize)) -> usize {
        // The heightfield collider is rebuilt by the next physics sync, which skips work when nothing in the scene
        // changed: new heights are a change it must not skip.
        crate::physics::invalidate_sync(self);
        let Some(terrain) = self.terrains.get(id) else { return 0 };
        if terrain.is_big() {
            return self.rebuild_terrain_pieces(id, (x_start, z_start), (x_end, z_end));
        }
        let last = terrain.resolution - 1;
        // The cell range maps to chunk ranges. The last (short) chunk is included by clamping. A vertex on a chunk edge
        // belongs to both chunks and its normal changed too, so the cell before the range counts as well.
        let (chunk_x0, chunk_z0, chunk_x1, chunk_z1) = {
            let chunk_of = |g: usize, cells: usize| g.min(cells.saturating_sub(1)) / terrain.chunk_cells;
            let cx0 = chunk_of(x_start.saturating_sub(1), last);
            let cx1 = chunk_of(x_end, last);
            let cz0 = chunk_of(z_start.saturating_sub(1), last);
            let cz1 = chunk_of(z_end, last);
            (cx0, cz0, cx1, cz1)
        };
        let per_row = last.div_ceil(terrain.chunk_cells);
        let mut rebuilt = 0;
        let mut indices = Vec::new();
        for cz in chunk_z0..=chunk_z1 {
            for cx in chunk_x0..=chunk_x1 {
                indices.push(cz * per_row + cx);
            }
        }
        for index in indices {
            if self.refresh_terrain_chunk(id, index, false).is_ok() {
                rebuilt += 1;
            }
        }
        rebuilt
    }
}

// The chunk planning and rebuilding methods are separate so `create_terrain` stays readable.

impl World {
    fn plan_terrain_chunks(&mut self, id: TerrainId) {
        let Some(terrain) = self.terrains.get_mut(id) else { return };
        let cells = terrain.resolution - 1;
        let chunk_cells = terrain.chunk_cells;
        terrain.chunks.clear();
        for z0 in (0..cells).step_by(chunk_cells) {
            for x0 in (0..cells).step_by(chunk_cells) {
                let mut chunk = Chunk::empty();
                chunk.x0 = x0;
                chunk.z0 = z0;
                chunk.cells_x = chunk_cells.min(cells - x0);
                chunk.cells_z = chunk_cells.min(cells - z0);
                terrain.chunks.push(chunk);
            }
        }
    }

    fn refresh_terrain_chunk(&mut self, id: TerrainId, index: usize, create: bool) -> Result<(), String> {
        let Some(terrain) = self.terrains.get(id) else {
            return Err("terrain was destroyed (the world was reset?)".into());
        };
        let Some(chunk) = terrain.chunks.get(index) else {
            return Err(format!("terrain has no chunk {index}"));
        };
        let meshes: Vec<MeshData> = (0..CHUNK_LODS).map(|lod| build_chunk_mesh(terrain, chunk, 1 << lod)).collect();
        let lod0_bounds = meshes[0].bounds();
        let look = terrain.chunk_look();
        let mut mesh_ids = chunk.meshes;
        for (lod, mesh) in meshes.into_iter().enumerate() {
            if create || mesh_ids[lod].0 == u32::MAX {
                mesh_ids[lod] = self.assets.add_mesh(mesh);
            } else {
                self.assets.update_mesh_vertices(mesh_ids[lod], mesh.vertices);
            }
        }
        let center = chunk.center(terrain.size, terrain.resolution);
        let root = terrain.root;
        let object_id = chunk.object;
        if create || object_id.is_none() {
            let mut object = Object { name: format!("Terrain chunk {} {}", chunk.x0, chunk.z0), transient: true, ..Object::empty() };
            object.transform.position = Vec3::new(center.x, 0.0, center.y);
            object.mesh = Some(mesh_ids[0]);
            object.lod = [(LOD_DISTANCES[0], mesh_ids[1]), (LOD_DISTANCES[1], mesh_ids[2])].to_vec();
            object.material = look;
            object.local_bounds = lod0_bounds;
            object.parent = root;
            object.terrain = Some(id);
            let made = self.scene.add(object);
            if let Some(terrain) = self.terrains.get_mut(id)
                && let Some(chunk) = terrain.chunks.get_mut(index)
            {
                chunk.object = Some(made);
                chunk.meshes = mesh_ids;
            }
        } else if let Some(object_id) = object_id {
            if let Some(object) = self.scene.get_mut(object_id) {
                object.mesh = Some(mesh_ids[0]);
                object.local_bounds = lod0_bounds;
            }
            if let Some(terrain) = self.terrains.get_mut(id)
                && let Some(chunk) = terrain.chunks.get_mut(index)
            {
                chunk.meshes = mesh_ids;
            }
        }
        Ok(())
    }
}

impl Terrain {
    /// The material of its pieces: the atlases and the layer weights sit in the slots the surface shader expects.
    fn chunk_look(&self) -> Material {
        Material::color(Color::WHITE)
            .with_texture(self.albedo_atlas)
            .with_normal_map(self.normal_atlas)
            .with_orm_map(self.splat_texture)
            .with_double_sided(true)
    }
}

// ------------------------------------------------------------------------- mesh building

fn build_chunk_mesh(terrain: &Terrain, chunk: &Chunk, step: usize) -> MeshData {
    let step = step.max(1);
    let nx = chunk.cells_x.div_ceil(step);
    let nz = chunk.cells_z.div_ceil(step);
    let row = nx + 1;
    let cell = cell_size(terrain.size, terrain.resolution);
    let center = chunk.center(terrain.size, terrain.resolution);
    let (min_h, max_h) = chunk_height_range(terrain, chunk, if chunk.cells_x > CHUNK_CELLS * CHUNK_CELLS { step } else { 1 });
    // Reach below the lowest surface point (not just below the highest) so a neighbour at any LOD and
    // height cannot peek through the seam.
    let skirt_depth = (max_h - min_h) + MIN_SKIRT;

    let mut mesh = MeshData { shape: ShapeHint::Custom, ..MeshData::default() };
    mesh.vertices.reserve((row) * (nz + 1) + 2 * (row + nz + 1));
    let mut grid_gx = Vec::with_capacity(row);
    let mut grid_gz = Vec::with_capacity(nz + 1);
    for i in 0..=nx {
        grid_gx.push(chunk.x0 + (i * step).min(chunk.cells_x));
    }
    for j in 0..=nz {
        grid_gz.push(chunk.z0 + (j * step).min(chunk.cells_z));
    }
    for &gz in &grid_gz {
        for &gx in &grid_gx {
            let world = Vec3::new(
                -terrain.size.x * 0.5 + gx as f32 * cell.x,
                terrain.height_index(gx, gz),
                -terrain.size.y * 0.5 + gz as f32 * cell.y,
            );
            let local = Vec3::new(world.x - center.x, world.y, world.z - center.y);
            let tu = (gx.saturating_sub(chunk.x0)) as f32 / chunk.cells_x as f32;
            // The terrain shader ignores UVs for sampling and reads uv.y as the unskirted surface height:
            // a skirt vertex copies its top vertex's UV, so the layer rules see the top surface instead of
            // one metre lower down (which used to paint the skirt as a pale strip on every chunk seam).
            mesh.vertices.push(Vertex::new(local, terrain.normal_grid(gx, gz, step), [tu, world.y]));
        }
    }
    for j in 0..nz {
        for i in 0..nx {
            let a = (j * row + i) as u32;
            let b = a + row as u32;
            // Counter-clockwise seen from above (+Y).
            mesh.indices.extend([a, b + 1, a + 1, a, b, b + 1]);
        }
    }
    add_skirts(&mut mesh, row, nz, skirt_depth);
    mesh
}

/// Heights of a chunk; a huge piece only looks at the samples it draws.
fn chunk_height_range(terrain: &Terrain, chunk: &Chunk, step: usize) -> (f32, f32) {
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    for gz in (chunk.z0..=chunk.z0 + chunk.cells_z).step_by(step) {
        for gx in (chunk.x0..=chunk.x0 + chunk.cells_x).step_by(step) {
            let h = terrain.height_index(gx, gz);
            min = min.min(h);
            max = max.max(h);
        }
    }
    (min, max)
}

/// Drops a vertical skirt from every border vertex so a neighbour at another LOD cannot show a crack.
fn add_skirts(mesh: &mut MeshData, row: usize, nz: usize, depth: f32) {
    let last_col = row - 1;
    let mut skirt_of = vec![None; row * (nz + 1)];
    let mut edges: Vec<(u32, u32)> = Vec::new();
    // Top and bottom edges.
    for i in 0..last_col {
        edges.push((i as u32, (i + 1) as u32));
        let base = nz * row;
        edges.push(((base + i) as u32, (base + i + 1) as u32));
    }
    // Left and right edges.
    for j in 0..nz {
        edges.push(((j * row) as u32, ((j + 1) * row) as u32));
        edges.push(((j * row + last_col) as u32, ((j + 1) * row + last_col) as u32));
    }
    let mut add_skirt = |mesh: &mut MeshData, main: u32| -> u32 {
        if let Some(existing) = skirt_of[main as usize] {
            return existing;
        }
        let mut v = mesh.vertices[main as usize];
        v.position[1] -= depth;
        let made = mesh.vertices.len() as u32;
        mesh.vertices.push(v);
        skirt_of[main as usize] = Some(made);
        made
    };
    for (a, b) in edges {
        let sa = add_skirt(mesh, a);
        let sb = add_skirt(mesh, b);
        mesh.indices.extend([a, b, sa, b, sb, sa]);
    }
}

// ------------------------------------------------------------------------- layer atlas

/// Packs the four layer textures into one 2x2 atlas. Missing layers get white (albedo) or a flat
/// normal, so the shader can sample every tile unconditionally. The normal atlas is uploaded as data
/// by the renderer, so it is never treated as a colour.
fn build_layer_atlas(assets: &Assets, layers: &[TerrainLayer], normal: bool) -> ImageData {
    const T: u32 = LAYER_ATLAS_TILE;
    const S: usize = LAYER_ATLAS_SIZE as usize;
    let mut pixels = vec![0u8; S * S * 4];
    for tile in 0..4usize {
        let image = layers
            .get(tile)
            .and_then(|layer| if normal { layer.normal_map } else { Some(layer.texture) })
            .and_then(|texture| assets.texture(texture));
        let fill = if normal { [128u8, 128, 255, 255] } else { [255u8, 255, 255, 255] };
        let ox = (tile as u32 & 1) * T;
        let oy = (tile as u32 >> 1) * T;
        match image.filter(|image| image.width > 0 && image.height > 0 && image.pixels.len() >= 4) {
            Some(image) => blit_tile(&mut pixels, ox, oy, image),
            None => {
                for y in 0..T {
                    for x in 0..T {
                        let i = (((oy + y) * LAYER_ATLAS_SIZE + ox + x) * 4) as usize;
                        pixels[i..i + 4].copy_from_slice(&fill);
                    }
                }
            }
        }
    }
    ImageData { width: LAYER_ATLAS_SIZE, height: LAYER_ATLAS_SIZE, pixels }
}

/// Resamples `image` into one atlas tile with a wrapping bilinear filter (layer textures repeat).
fn blit_tile(atlas: &mut [u8], ox: u32, oy: u32, image: &ImageData) {
    const T: u32 = LAYER_ATLAS_TILE;
    let w = image.width as i64;
    let h = image.height as i64;
    let at = |x: i64, y: i64| -> [u8; 4] {
        let x = x.rem_euclid(w) as usize;
        let y = y.rem_euclid(h) as usize;
        let i = (y * image.width as usize + x) * 4;
        [image.pixels[i], image.pixels[i + 1], image.pixels[i + 2], image.pixels[i + 3]]
    };
    for y in 0..T {
        // Destination texel centres map to source texel centres (the `- 0.5`), so a same-size image is
        // copied without the half-texel blur a plain `+ 0.5` sampling would add.
        let v = (y as f32 + 0.5) / T as f32 * h as f32 - 0.5;
        let y0 = v.floor() as i64;
        let fy = v - y0 as f32;
        for x in 0..T {
            let u = (x as f32 + 0.5) / T as f32 * w as f32 - 0.5;
            let x0 = u.floor() as i64;
            let fx = u - x0 as f32;
            let p00 = at(x0, y0);
            let p10 = at(x0 + 1, y0);
            let p01 = at(x0, y0 + 1);
            let p11 = at(x0 + 1, y0 + 1);
            let i = (((oy + y) * LAYER_ATLAS_SIZE + ox + x) * 4) as usize;
            for k in 0..4 {
                let top = p00[k] as f32 * (1.0 - fx) + p10[k] as f32 * fx;
                let bottom = p01[k] as f32 * (1.0 - fx) + p11[k] as f32 * fx;
                atlas[i + k] = to_u8((top * (1.0 - fy) + bottom * fy) / 255.0);
            }
        }
    }
}

/// Builds the mip tail of a 2x2 layer atlas **per tile**. A normal mip chain would average the
/// neighbouring tile into the edge texels of a level, and the shader's repeat sampling then shows a
/// pale seam line at every texture repeat.
fn layer_atlas_mips(atlas: &ImageData) -> TextureMips {
    let mut tail = Vec::new();
    let mut prev = atlas.pixels.clone();
    let mut prev_size = LAYER_ATLAS_SIZE;
    while prev_size > 1 {
        let size = prev_size / 2;
        let mut next = vec![0u8; (size * size * 4) as usize];
        if size == 1 {
            // The 2x2 whole-atlas level: one blended colour for a terrain that is a few pixels wide.
            let mut sum = [0u32; 4];
            for i in 0..4 {
                for k in 0..4 {
                    sum[k] += prev[i * 4 + k] as u32;
                }
            }
            for k in 0..4 {
                next[k] = (sum[k] / 4) as u8;
            }
        } else {
            let dst_tile = size / 2;
            let prev_tile = prev_size / 2;
            for tile_y in 0..2u32 {
                for tile_x in 0..2u32 {
                    let src = tile_y * prev_tile * prev_size + tile_x * prev_tile;
                    let dst = tile_y * dst_tile * size + tile_x * dst_tile;
                    for y in 0..dst_tile {
                        for x in 0..dst_tile {
                            let mut sum = [0u32; 4];
                            for dy in 0..2u32 {
                                for dx in 0..2u32 {
                                    let i = ((src + (y * 2 + dy) * prev_size + x * 2 + dx) * 4) as usize;
                                    for k in 0..4 {
                                        sum[k] += prev[i + k] as u32;
                                    }
                                }
                            }
                            let i = ((dst + y * size + x) * 4) as usize;
                            for k in 0..4 {
                                next[i + k] = (sum[k] / 4) as u8;
                            }
                        }
                    }
                }
            }
        }
        tail.extend_from_slice(&next);
        prev = next;
        prev_size = size;
    }
    TextureMips { format: Format::None, rgba_tail: tail, blocks: Vec::new() }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Authored terrain component attached to a scene object (persisted in `.scene`/`.prefab` and Inspector).
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct TerrainComponent {
    /// Terrain width along X in metres.
    #[reflect(unit = "m", range = 1.0..=10000.0)]
    pub width: f32,
    /// Terrain depth along Z in metres.
    #[reflect(unit = "m", range = 1.0..=10000.0)]
    pub depth: f32,
    /// Maximum vertical elevation in metres.
    #[reflect(unit = "m", range = 0.0..=2000.0)]
    pub height_scale: f32,
    /// Cells per side of a render chunk. The image determines sample resolution, not this budget.
    #[reflect(range = 16..=512)]
    pub chunk_size: u32,
    /// Project-relative image (red / 255 × height_scale), empty for flat terrain. The longer side determines grid resolution (2..=8193).
    pub heightmap: String,
    /// Texture of the ground. Empty = plain white.
    pub layer1: String,
    /// Texture of the second layer: steep ground, unless `splat` says otherwise. Empty = no such layer.
    pub layer2: String,
    /// Texture of the third layer: high ground, unless `splat` says otherwise.
    pub layer3: String,
    /// Texture of the fourth layer: ground below zero, unless `splat` says otherwise.
    pub layer4: String,
    /// Metres one repeat of each layer's texture covers.
    #[reflect(unit = "m")]
    pub tiling: [f32; 4],
    /// What each layer is made of: names from `surfaces.toml`, for steps and hits.
    pub surfaces: Vec<String>,
    /// Picture whose red, green, blue and alpha say how much of layers 1 to 4 is where. Empty = slope and height decide.
    pub splat: String,
}

/// One touch of [`World::brush_terrain`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TerrainBrush {
    /// Metres to add; negative digs.
    Raise(f32),
    /// Evens out bumps, by a share 0..1.
    Smooth(f32),
    /// Pulls the ground to one height, by a share 0..1.
    Flatten { height: f32, strength: f32 },
}

impl Terrain {
    /// Where a ray (terrain-local, `dir` of length 1) first meets the ground.
    pub fn ray_hit(&self, origin: Vec3, dir: Vec3, far: f32) -> Option<Vec3> {
        let half = self.size * 0.5;
        let (mut t0, mut t1) = (0.0f32, far);
        for (o, d, h) in [(origin.x, dir.x, half.x), (origin.z, dir.z, half.y)] {
            if d.abs() < 1e-9 {
                if o.abs() > h {
                    return None;
                }
                continue;
            }
            let (a, b) = ((-h - o) / d, (h - o) / d);
            (t0, t1) = (t0.max(a.min(b)), t1.min(a.max(b)));
        }
        let above = |t: f32| {
            let p = origin + dir * t;
            p.y - self.height(p.x, p.z)
        };
        let step = cell_size(self.size, self.resolution).min_element() * 0.5;
        let from_above = above(t0) >= 0.0;
        let mut t = t0;
        while t < t1 {
            // Farther away a pixel covers more ground.
            let next = (t + step.max(t * 0.002)).min(t1);
            if (above(next) >= 0.0) != from_above {
                let (mut a, mut b) = (t, next);
                for _ in 0..16 {
                    let m = (a + b) * 0.5;
                    if (above(m) >= 0.0) == from_above { a = m } else { b = m }
                }
                return Some(origin + dir * b);
            }
            t = next;
        }
        None
    }
}

impl TerrainComponent {
    /// The layer textures up to the last one that is named.
    pub fn layer_paths(&self) -> Vec<&str> {
        let all = [&self.layer1, &self.layer2, &self.layer3, &self.layer4].map(String::as_str);
        let count = all.iter().rposition(|p| !p.is_empty()).map_or(0, |i| i + 1);
        all[..count].to_vec()
    }
}

impl Default for TerrainComponent {
    fn default() -> Self {
        Self {
            width: 64.0,
            depth: 64.0,
            height_scale: 16.0,
            chunk_size: 32,
            heightmap: String::new(),
            layer1: String::new(),
            layer2: String::new(),
            layer3: String::new(),
            layer4: String::new(),
            tiling: [DEFAULT_TILING; 4],
            surfaces: Vec::new(),
            splat: String::new(),
        }
    }
}

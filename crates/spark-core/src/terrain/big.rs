//! Terrains of thousands of samples per side: only the pieces the camera needs have a mesh.
//!
//! The grid is a square tree. A leaf covers [`CHUNK_CELLS`] cells sample by sample; every level above covers twice as many
//! with the same number of vertices. A piece is split while the camera is close to it, so the ground is finest underfoot
//! and the horizon costs a handful of meshes. The collision surface is cut into tiles, so a sculpt rebuilds one of them.

use std::collections::BTreeMap;

use super::{CHUNK_CELLS, Chunk, Terrain, TerrainId};
use crate::assets::MeshId;
use crate::physics::Body;
use crate::scene::{Object, ObjectId};
use crate::{Aabb, Vec2, Vec3, World};

/// Largest grid drawn whole, chunk by chunk with fixed distances. Finer grids use the tree.
pub const WHOLE_RESOLUTION: usize = 513;
/// Cells along one side of a collision tile.
const TILE_CELLS: usize = 128;
/// A piece is split when the camera is closer than this many of its sides.
const SPLIT: f32 = 2.5;
/// Pieces built per frame after the first one.
const BUILDS_PER_FRAME: usize = 24;
/// Frames an unused piece keeps its mesh.
const KEEP_FRAMES: u32 = 240;
/// Edits remembered for the physics and the plants.
const EDITS: usize = 64;

/// Level (0 = finest), column and row.
type Key = (u32, u32, u32);

#[derive(Clone, Debug)]
struct Node {
    object: ObjectId,
    mesh: MeshId,
    bounds: Aabb,
    idle: u32,
}

/// One change of the heights or of the painted layers.
#[derive(Clone, Debug)]
pub(super) struct Edit {
    pub stamp: u64,
    /// The version of the heights after it.
    pub version: u64,
    /// First and last changed column and row.
    pub min: (usize, usize),
    pub max: (usize, usize),
    /// The heights before it, row by row. Empty on grids small enough for the physics to keep a copy.
    pub before: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Tree {
    nodes: BTreeMap<Key, Node>,
    /// Collision tiles row by row and the terrain version each was built from.
    tiles: Vec<(ObjectId, u64)>,
    drawn: bool,
    building: bool,
}

/// A rectangle of the grid with a body of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainTile {
    pub x0: usize,
    pub z0: usize,
    pub cells_x: usize,
    pub cells_z: usize,
}

impl Terrain {
    fn cells(&self) -> usize {
        self.resolution - 1
    }

    fn top_level(&self) -> u32 {
        self.cells().div_ceil(CHUNK_CELLS).next_power_of_two().trailing_zeros()
    }

    fn node_chunk(&self, (level, x, z): Key) -> Option<Chunk> {
        let side = CHUNK_CELLS << level;
        let (x0, z0) = (x as usize * side, z as usize * side);
        let cells = self.cells();
        (x0 < cells && z0 < cells).then(|| Chunk { x0, z0, cells_x: side.min(cells - x0), cells_z: side.min(cells - z0), ..Chunk::empty() })
    }

    fn tiles_per_row(&self) -> usize {
        self.cells().div_ceil(TILE_CELLS)
    }

    /// The part of the grid a collision tile covers and where its center is, relative to the terrain.
    pub fn tile(&self, index: usize) -> (TerrainTile, Vec2) {
        let row = self.tiles_per_row();
        let (x0, z0) = (index % row * TILE_CELLS, index / row * TILE_CELLS);
        let cells = self.cells();
        let tile = TerrainTile { x0, z0, cells_x: TILE_CELLS.min(cells - x0), cells_z: TILE_CELLS.min(cells - z0) };
        let chunk = Chunk { x0, z0, cells_x: tile.cells_x, cells_z: tile.cells_z, ..Chunk::empty() };
        (tile, chunk.center(self.size, self.resolution))
    }

    /// The version of the heights inside a collision tile.
    pub fn tile_version(&self, index: usize) -> u64 {
        self.tree.as_ref().and_then(|t| t.tiles.get(index)).map_or(self.version, |t| t.1)
    }

    /// Whether the terrain is too fine to be drawn whole.
    pub fn is_big(&self) -> bool {
        self.tree.is_some()
    }

    /// Whether the last frame still showed a coarse piece in place of finer ones.
    pub(crate) fn is_building(&self) -> bool {
        self.tree.as_ref().is_some_and(|t| t.building)
    }

    pub(super) fn node_objects(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.tree.iter().flat_map(|t| t.nodes.values().map(|n| n.object))
    }

    pub(super) fn log_edit(&mut self, min: (usize, usize), max: (usize, usize), before: Vec<f32>) {
        self.version = self.version.wrapping_add(1).max(1);
        self.remember(min, max, before);
        if let Some(tree) = &mut self.tree {
            let row = (self.resolution - 1).div_ceil(TILE_CELLS);
            let version = self.version;
            // A border sample belongs to the tiles on both of its sides.
            for z in min.1.saturating_sub(1) / TILE_CELLS..=(max.1 / TILE_CELLS).min(row - 1) {
                for x in min.0.saturating_sub(1) / TILE_CELLS..=(max.0 / TILE_CELLS).min(row - 1) {
                    if let Some(tile) = tree.tiles.get_mut(z * row + x) {
                        tile.1 = version;
                    }
                }
            }
        }
    }

    /// New layer weights inside a rectangle of samples.
    pub(super) fn note_paint(&mut self, min: (usize, usize), max: (usize, usize)) {
        self.remember(min, max, Vec::new());
    }

    fn remember(&mut self, min: (usize, usize), max: (usize, usize), before: Vec<f32>) {
        self.stamp += 1;
        if self.edits.len() == EDITS {
            self.edits.pop_front();
        }
        self.edits.push_back(Edit { stamp: self.stamp, version: self.version, min, max, before });
    }

    /// Changes with every sculpt and every stroke of paint.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// The rectangle (terrain-local XZ, metres) sculpted or painted after `stamp`, or `None` when that is no longer known.
    pub fn changes_since(&self, stamp: u64) -> Option<(Vec2, Vec2)> {
        let newer: Vec<&Edit> = self.edits.iter().filter(|e| e.stamp > stamp).collect();
        if newer.first().is_none_or(|e| e.stamp != stamp + 1) {
            return None;
        }
        let cell = super::cell_size(self.size, self.resolution);
        let at = |(x, z): (usize, usize)| Vec2::new(x as f32, z as f32) * cell - self.size * 0.5;
        Some(newer.iter().fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(a, b), e| (a.min(at(e.min) - cell), b.max(at(e.max) + cell))))
    }

    /// The height of a big terrain at a point as it was at `version`.
    pub fn height_at_version(&self, version: u64, x: f32, z: f32) -> f32 {
        let (gx, gz) = self.grid_position(x, z);
        let (x0, z0, fx, fz) = self.grid_cell(gx, gz);
        let old = |x: usize, z: usize| {
            self.edits
                .iter()
                .filter(|e| e.version > version && !e.before.is_empty())
                .find(|e| (e.min.0..=e.max.0).contains(&x) && (e.min.1..=e.max.1).contains(&z))
                .map_or_else(|| self.height_index(x, z), |e| e.before[(z - e.min.1) * (e.max.0 - e.min.0 + 1) + x - e.min.0])
        };
        (old(x0, z0) * (1.0 - fx) + old(x0 + 1, z0) * fx) * (1.0 - fz) + (old(x0, z0 + 1) * (1.0 - fx) + old(x0 + 1, z0 + 1) * fx) * fz
    }

    /// The pieces to show for a camera at `eye` (terrain-local) and the ones that are missing for it, coarse first.
    fn select(&self, tree: &Tree, eye: Vec3) -> (Vec<Key>, Vec<Key>) {
        let cell = super::cell_size(self.size, self.resolution).max_element();
        let (mut shown, mut missing) = (Vec::new(), Vec::new());
        let mut stack = vec![(self.top_level(), 0, 0)];
        while let Some(key @ (level, x, z)) = stack.pop() {
            let Some(node) = tree.nodes.get(&key) else {
                missing.push(key);
                continue;
            };
            let side = (CHUNK_CELLS << level) as f32 * cell;
            if level > 0 && eye.clamp(node.bounds.min, node.bounds.max).distance(eye) < side * SPLIT {
                let children: Vec<Key> = [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .map(|(dx, dz)| (level - 1, x * 2 + dx, z * 2 + dz))
                    .into_iter()
                    .filter(|&k| self.node_chunk(k).is_some())
                    .collect();
                let absent: Vec<Key> = children.iter().copied().filter(|k| !tree.nodes.contains_key(k)).collect();
                if absent.is_empty() {
                    stack.extend(children);
                    continue;
                }
                missing.extend(absent);
            }
            shown.push(key);
        }
        missing.sort_by_key(|k| std::cmp::Reverse(k.0));
        (shown, missing)
    }
}

impl World {
    /// Creates the collision tiles; the drawn pieces come with the first frame.
    pub(super) fn plant_terrain_tree(&mut self, id: TerrainId) {
        let Some(terrain) = self.terrains.get_mut(id) else { return };
        let (root, version) = (terrain.root, terrain.version);
        let tiles: Vec<Vec2> = (0..terrain.tiles_per_row().pow(2)).map(|i| terrain.tile(i).1).collect();
        let tiles = tiles
            .into_iter()
            .enumerate()
            .map(|(i, at)| {
                let mut o = Object {
                    name: "Terrain collider".into(),
                    transient: true,
                    parent: root,
                    body: Some(Body::fixed()),
                    terrain: Some(id),
                    terrain_tile: Some(i as u32),
                    ..Object::empty()
                };
                o.transform.position = Vec3::new(at.x, 0.0, at.y);
                (self.scene.add(o), version)
            })
            .collect();
        if let Some(terrain) = self.terrains.get_mut(id) {
            terrain.tree = Some(Tree { tiles, ..Tree::default() });
        }
    }

    /// Shows the right pieces of every big terrain for the camera of this frame.
    pub(crate) fn update_terrains(&mut self) {
        let big: Vec<TerrainId> = self.terrains.iter().filter(|(_, t)| t.is_big()).map(|(id, _)| id).collect();
        for id in big {
            self.update_big_terrain(id);
        }
    }

    fn update_big_terrain(&mut self, id: TerrainId) {
        let Some(terrain) = self.terrains.entries.get_mut(&id) else { return };
        let Some(root) = terrain.root.filter(|&r| self.scene.contains(r)) else { return };
        let Some(mut tree) = terrain.tree.take() else { return };
        let mut eye = self.scene.world_matrix(root).inverse().transform_point3(self.scene.camera.position);
        if !eye.is_finite() {
            eye = Vec3::ZERO;
        }
        // The first frame builds everything it shows; later ones finish a bounded number of pieces and meanwhile keep
        // the coarser piece in their place.
        let first = !std::mem::replace(&mut tree.drawn, true);
        let shown = loop {
            let terrain = &self.terrains.entries[&id];
            let (shown, mut missing) = terrain.select(&tree, eye);
            tree.building = !missing.is_empty();
            if missing.is_empty() {
                break shown;
            }
            if !first {
                missing.truncate(BUILDS_PER_FRAME);
            }
            let chunks: Vec<(Key, Chunk)> = missing.into_iter().filter_map(|k| Some((k, terrain.node_chunk(k)?))).collect();
            let built = crate::tasks::map(&chunks, 2, |(k, c)| super::build_chunk_mesh(terrain, c, 1 << k.0));
            let look = terrain.chunk_look();
            let (size, resolution) = (terrain.size, terrain.resolution);
            for ((key, chunk), mesh) in chunks.into_iter().zip(built) {
                let bounds = mesh.bounds();
                let mesh = self.assets.add_mesh(mesh);
                let at = chunk.center(size, resolution);
                let mut o = Object {
                    name: format!("Terrain piece {} {} {}", key.0, key.1, key.2),
                    transient: true,
                    mesh: Some(mesh),
                    material: look,
                    local_bounds: bounds,
                    parent: Some(root),
                    terrain: Some(id),
                    visible: false,
                    ..Object::empty()
                };
                o.transform.position = Vec3::new(at.x, 0.0, at.y);
                let object = self.scene.add(o);
                let offset = Vec3::new(at.x, 0.0, at.y);
                tree.nodes.insert(key, Node { object, mesh, bounds: Aabb::new(bounds.min + offset, bounds.max + offset), idle: 0 });
            }
            if !first {
                break self.terrains.entries[&id].select(&tree, eye).0;
            }
        };
        let shown: std::collections::BTreeSet<Key> = shown.into_iter().collect();
        let top = self.terrains.entries[&id].top_level();
        let mut dropped = Vec::new();
        for (key, node) in &mut tree.nodes {
            let on = shown.contains(key);
            if let Some(o) = self.scene.get_mut(node.object)
                && o.visible != on
            {
                o.visible = on;
            }
            node.idle = if on { 0 } else { node.idle + 1 };
            if node.idle > KEEP_FRAMES && key.0 < top {
                dropped.push(*key);
            }
        }
        for key in dropped {
            if let Some(node) = tree.nodes.remove(&key) {
                self.destroy_object(node.object);
                self.assets.free_mesh(node.mesh);
            }
        }
        if let Some(terrain) = self.terrains.entries.get_mut(&id) {
            terrain.tree = Some(tree);
        }
    }

    /// Rebuilds the pieces that show a changed rectangle of samples. Returns how many.
    pub(super) fn rebuild_terrain_pieces(&mut self, id: TerrainId, min: (usize, usize), max: (usize, usize)) -> usize {
        let Some(terrain) = self.terrains.entries.get(&id) else { return 0 };
        let Some(tree) = &terrain.tree else { return 0 };
        let touched: Vec<(Key, Chunk, MeshId, ObjectId)> = tree
            .nodes
            .iter()
            .filter_map(|(&k, n)| Some((k, terrain.node_chunk(k)?, n.mesh, n.object)))
            .filter(|(k, c, ..)| {
                let step = 1usize << k.0;
                c.x0 <= max.0 + step && c.x0 + c.cells_x + step >= min.0 && c.z0 <= max.1 + step && c.z0 + c.cells_z + step >= min.1
            })
            .collect();
        let built = crate::tasks::map(&touched, 2, |(k, c, ..)| super::build_chunk_mesh(terrain, c, 1 << k.0));
        let (size, resolution) = (terrain.size, terrain.resolution);
        let count = touched.len();
        for ((key, chunk, mesh, object), data) in touched.into_iter().zip(built) {
            let bounds = data.bounds();
            self.assets.update_mesh_vertices(mesh, data.vertices);
            if let Some(o) = self.scene.get_mut(object) {
                o.local_bounds = bounds;
            }
            let at = chunk.center(size, resolution);
            let offset = Vec3::new(at.x, 0.0, at.y);
            if let Some(node) = self.terrains.entries.get_mut(&id).and_then(|t| t.tree.as_mut()).and_then(|t| t.nodes.get_mut(&key)) {
                node.bounds = Aabb::new(bounds.min + offset, bounds.max + offset);
            }
        }
        count
    }

    /// Frees the meshes of the pieces. Their objects go with the root.
    pub(super) fn release_terrain_tree(&mut self, tree: Tree) {
        for node in tree.nodes.into_values() {
            if self.scene.contains(node.object) {
                self.destroy_object(node.object);
            }
            self.assets.free_mesh(node.mesh);
        }
    }
}

//! Persistent terrain components. A command checks/decompresses its heightmap before it
//! changes the authored value. Only a settled transaction may allocate transient objects.

use std::collections::HashSet;

use super::{CHUNK_LODS, MAX_RESOLUTION, Terrain, TerrainComponent, TerrainId, TerrainLayer, TerrainSpec};
use crate::assets::{Assets, ImageData, is_guid_reference};
use crate::scene::{ObjectId, Scene};
use crate::{Color, CommandError, Vec2, World};

/// Sample exactly like `terrain.create`: row z, column x, nearest texel including both
/// edges. Read the red byte as linear data, never sRGB-correct or average it with G/B.
pub fn sample_heightmap(image: &ImageData, resolution: usize, height_scale: f32) -> Result<Vec<f32>, String> {
    image.validate()?;
    if image.width == 0 || image.height == 0 {
        return Err("a terrain heightmap cannot be empty".into());
    }
    if !(2..=MAX_RESOLUTION).contains(&resolution) || !height_scale.is_finite() || height_scale < 0.0 {
        return Err(format!("expected a 2..={MAX_RESOLUTION} grid and a finite nonnegative height scale"));
    }
    let texel = |i: usize, side: u32| (i as f32 / (resolution - 1) as f32 * (side - 1) as f32).round() as u32;
    let mut heights = Vec::with_capacity(resolution * resolution);
    for z in 0..resolution {
        let row = texel(z, image.height);
        for x in 0..resolution {
            let red = image.pixel(texel(x, image.width), row)[0];
            heights.push(red as f32 / 255.0 * height_scale);
        }
    }
    Ok(heights)
}

#[derive(Debug)]
pub(super) struct Grid {
    resolution: usize,
    heights: Vec<f32>,
}

impl TerrainComponent {
    /// Shared by commands and simulation checkpoints, which bypass reflection's range checks.
    pub(crate) fn validate_dimensions(&self) -> Result<(), String> {
        if !(1.0..=10000.0).contains(&self.width) || !(1.0..=10000.0).contains(&self.depth) {
            return Err("terrain.width and terrain.depth must each be 1..=10000 metres".into());
        }
        if !(0.0..=2000.0).contains(&self.height_scale) || !(16..=512).contains(&self.chunk_size) {
            return Err("terrain.height_scale must be 0..=2000 metres and terrain.chunk_size must be 16..=512 cells".into());
        }
        Ok(())
    }

    fn prepare_grid(&self, assets: &mut Assets) -> Result<Grid, String> {
        self.validate_dimensions()?;
        if self.heightmap.is_empty() {
            let resolution = self.chunk_size as usize + 1;
            return Ok(Grid { resolution, heights: vec![0.0; resolution * resolution] });
        }
        let load = |assets: &mut Assets| -> Result<Grid, String> {
            let path = if is_guid_reference(&self.heightmap) { assets.resolve_reference(&self.heightmap)? } else { self.heightmap.clone() };
            // Project-relative even in an editor world. ImageData::load also sees packed games.
            let full = crate::vfs::jail(&assets.root, &path)?;
            let image = ImageData::load(&full)?;
            assets.check_budget(&full, image.pixels.len() as u64)?;
            let resolution = (image.width.max(image.height) as usize).clamp(2, MAX_RESOLUTION);
            let heights = sample_heightmap(&image, resolution, self.height_scale)?;
            Ok(Grid { resolution, heights })
        };
        load(assets).map_err(|e| format!("terrain.heightmap '{}': {e}", self.heightmap))
    }
}

/// Generated assets have reusable slot numbers. Never release a slot taken over by another
/// asset, or a mesh / atlas that has been shared with an unrelated live object.
#[derive(Debug)]
pub(super) struct Mounted {
    pub(super) id: TerrainId,
    atlas_uid: u64,
    mesh_uids: Vec<[u64; CHUNK_LODS]>,
}

impl Terrain {
    pub(crate) fn matches_component(&self, spec: &TerrainComponent) -> bool {
        self.size == Vec2::new(spec.width, spec.depth)
            && self.max_height == spec.height_scale
            && self.chunk_cells == spec.chunk_size as usize
    }
}

impl World {
    /// Runtime handle for an authored terrain. Re-query after changing its component.
    pub fn terrain_for_object(&self, owner: ObjectId) -> Option<TerrainId> {
        self.terrains.authored.get(&owner).map(|live| live.id)
    }

    pub(crate) fn stage_terrain(&mut self, owner: ObjectId, spec: Option<TerrainComponent>) -> Result<(), CommandError> {
        let grid = spec.as_ref().map(|t| t.prepare_grid(&mut self.assets)).transpose().map_err(|error| {
            let name = self.scene[owner].node_id().map_or_else(|| self.scene[owner].name.clone(), ToString::to_string);
            CommandError::Invalid(format!("node '{name}', {error}"))
        })?;
        self.scene[owner].terrain_spec = spec;
        self.terrains.pending.insert(owner, grid);
        Ok(())
    }

    /// Checkpoint grids are validated before the slot swap. Do not resolve the authored image
    /// here: its bytes may have changed, and it does not contain any subsequent sculpt edits.
    pub(crate) fn stage_terrain_checkpoint(&mut self, owner: ObjectId, resolution: usize, heights: Vec<f32>) {
        self.terrains.pending.insert(owner, Some(Grid { resolution, heights }));
    }

    /// The non-authored terrains belong to live script handles. A rewind keeps their *current*
    /// data and assets, not an earlier copy. Each has two roots, unlike a component's one child.
    pub(crate) fn terrain_rewind_fits(&self, count: usize, root_seq: u64) -> bool {
        let runtime = self.terrains.entries.len().saturating_sub(self.terrains.authored.len());
        self.terrains.next_id.checked_add(count as u32).is_some() && root_seq.checked_add(2 * runtime as u64).is_some()
    }

    /// Called after put_slots has reserved every restored generation. Never destroy the old
    /// helper IDs in the new scene: even an imported save is allowed to use them for real nodes.
    pub(crate) fn rebind_terrain_helpers(&mut self, old: &Scene) {
        self.terrains.pending.clear();
        let authored = std::mem::take(&mut self.terrains.authored);
        let mut retired = Vec::with_capacity(authored.len());
        for live in authored.into_values() {
            if let Some(terrain) = self.terrains.entries.remove(&live.id) {
                retired.push((terrain, live));
            }
        }
        // Keep script-created terrain handles usable without allocating another atlas or LOD.
        let mut attach = |id: Option<ObjectId>, parent| {
            let mut object = old.get(id?).filter(|o| o.is_transient())?.clone();
            object.parent = parent;
            Some(self.scene.add(object))
        };
        for terrain in self.terrains.entries.values_mut() {
            terrain.root = attach(terrain.root, None);
            terrain.collider = attach(terrain.collider, None);
            for chunk in &mut terrain.chunks {
                chunk.object = terrain.root.and_then(|root| attach(chunk.object, Some(root)));
            }
        }
        // Only release slots after ordinary objects and runtime helpers can protect shared assets.
        for (terrain, live) in retired {
            self.release_terrain_assets(terrain, live);
        }
    }

    /// Called once after the outer command, including after any batch rollback. A failed
    /// scene load must not free generated slots that Assets::rollback is about to truncate.
    pub(crate) fn sync_terrain_components(&mut self) {
        for (owner, grid) in std::mem::take(&mut self.terrains.pending) {
            let Some((grid, spec)) = grid.zip(self.scene.get(owner).and_then(|o| o.terrain_spec.as_ref())) else {
                self.drop_terrain_component(owner);
                continue;
            };
            let size = Vec2::new(spec.width, spec.depth);
            let max_height = spec.height_scale;
            let chunk_cells = spec.chunk_size as usize;
            if let Some(live) = self.terrain_for_object(owner).and_then(|id| self.terrains.get(id))
                && live.matches_component(spec)
                && live.heights == grid.heights
            {
                continue;
            }
            self.drop_terrain_component(owner);
            // Without authored texture layers a single white texel covers the entire atlas.
            let white = self.assets.add_texture(ImageData::solid(Color::WHITE));
            let spec = TerrainSpec {
                size,
                max_height,
                resolution: grid.resolution,
                heights: grid.heights,
                layers: vec![TerrainLayer::new(white)],
                splat: None,
            };
            let mut terrain = Terrain::new(spec, white, None, None);
            terrain.chunk_cells = chunk_cells;
            let id = self.install_terrain(terrain, Some(owner));
            let chunks = &self.terrains.get(id).expect("just installed").chunks;
            let mesh_uids = chunks.iter().map(|chunk| chunk.meshes.map(|m| self.assets.mesh_uid(m))).collect();
            self.terrains.authored.insert(owner, Mounted { id, atlas_uid: self.assets.texture_uid(white), mesh_uids });
        }
    }

    pub(crate) fn drop_terrain_component(&mut self, owner: ObjectId) {
        self.terrains.pending.remove(&owner);
        let Some(live) = self.terrains.authored.remove(&owner) else { return };
        let Some(terrain) = self.terrains.entries.remove(&live.id) else { return };
        if let Some(root) = terrain.root.filter(|&root| self.scene.contains(root)) {
            // On owner destruction the whole subtree is already gone. Removing just the
            // component also needs to retire the helper body, children and side tables.
            self.destroy_object(root);
        }
        self.release_terrain_assets(terrain, live);
    }

    fn release_terrain_assets(&mut self, terrain: Terrain, live: Mounted) {
        let used: HashSet<_> = self.scene.iter().flat_map(|(_, o)| o.mesh.into_iter().chain(o.lod.iter().map(|&(_, m)| m))).collect();
        for (chunk, uids) in terrain.chunks.into_iter().zip(live.mesh_uids) {
            for (mesh, uid) in chunk.meshes.into_iter().zip(uids) {
                if self.assets.mesh_uid(mesh) == uid && !used.contains(&mesh) {
                    self.assets.free_mesh(mesh);
                }
            }
        }
        let atlas = terrain.albedo_atlas;
        if self.assets.texture_uid(atlas) == live.atlas_uid
            && !self.assets.texture_is_pinned(atlas)
            && !self.scene.iter().any(|(_, o)| crate::doc::object_textures(o).any(|t| t == atlas))
            && !self.particles.tail_textures(&self.scene).any(|(_, t)| t == atlas)
            && !self.terrains.iter().any(|(_, t)| t.layers.iter().any(|l| l.texture == atlas || l.normal_map == Some(atlas)))
        {
            self.assets.free_texture(atlas);
        }
    }
}

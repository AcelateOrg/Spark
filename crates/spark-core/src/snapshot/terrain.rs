//! v2 adds a table of authored owners and their actual simulation grids to the v1 payload.
//! Nothing here looks up a path, decodes an image or trusts a serialized runtime handle.

use serde::de::{Error, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use super::{MAX_V2_SLOTS, Payload, RestorePlan, SnapshotError, plan_restore};
use crate::{ObjectId, TerrainComponent, World, terrain::MAX_RESOLUTION};

// Bound the work amplified by a small input: each chunk creates three LOD meshes and an object.
const MAX_OWNERS: usize = 256;
const MAX_SAMPLES: usize = 16 * 1024 * 1024 + (1 << 14);
const MAX_CHUNKS: usize = 4096;
const MAX_PATH: usize = 4096;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(super) struct TerrainTable(Vec<Entry>);

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    owner: ObjectId,
    spec: TerrainComponent,
    resolution: usize,
    heights: Vec<f32>,
}

/// Keep the wire independent of TerrainComponent's Rust layout. Both variable-size fields
/// borrow directly from the file, so even a forged length cannot allocate a path or a grid.
#[derive(Serialize, Deserialize)]
struct Record<'a> {
    owner: u64,
    width: f32,
    depth: f32,
    height_scale: f32,
    chunk_size: u32,
    heightmap: &'a str,
    #[serde(borrow)]
    layers: [&'a str; 6],
    tiling: [f32; 4],
    resolution: u32,
    #[serde(serialize_with = "write_bytes")]
    grid: &'a [u8],
}

fn write_bytes<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_bytes(bytes)
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let surfaces = self.spec.surfaces.join("\n");
        #[cfg(target_endian = "little")]
        let grid = bytemuck::cast_slice(&self.heights);
        #[cfg(target_endian = "big")]
        let grid = &self.heights.iter().flat_map(|h| h.to_le_bytes()).collect::<Vec<_>>();
        Record {
            owner: self.owner.to_bits(),
            width: self.spec.width,
            depth: self.spec.depth,
            height_scale: self.spec.height_scale,
            chunk_size: self.spec.chunk_size,
            heightmap: &self.spec.heightmap,
            layers: [&self.spec.layer1, &self.spec.layer2, &self.spec.layer3, &self.spec.layer4, &self.spec.splat, &surfaces],
            tiling: self.spec.tiling,
            resolution: self.resolution as u32,
            grid,
        }
        .serialize(serializer)
    }
}

#[derive(Default)]
struct Budget {
    samples: usize,
    chunks: usize,
}

impl Budget {
    // All arithmetic follows the per-axis and chunk-size checks. No dimensions from the file
    // are multiplied, used as divisors or passed to the mesh builder before these checks.
    fn reserve(&mut self, spec: &TerrainComponent, resolution: usize, bytes: usize) -> Result<(), SnapshotError> {
        spec.validate_dimensions().map_err(SnapshotError::corrupt)?;
        if spec.heightmap.len() > MAX_PATH
            || (!spec.heightmap.is_empty()
                && crate::guid_of_reference(&spec.heightmap).is_none()
                && crate::vfs::game_relative(&spec.heightmap).is_err())
        {
            return Err(SnapshotError::corrupt("invalid terrain heightmap reference"));
        }
        let chunk = spec.chunk_size as usize;
        if !(2..=MAX_RESOLUTION).contains(&resolution) || (spec.heightmap.is_empty() && resolution != chunk + 1) {
            return Err(SnapshotError::corrupt("invalid terrain resolution"));
        }
        let samples = resolution * resolution;
        if bytes != samples * size_of::<f32>() {
            return Err(SnapshotError::corrupt("terrain sample count does not match the grid"));
        }
        // A big terrain builds its pieces around the camera instead of all at once.
        let side = if resolution > crate::terrain::WHOLE_RESOLUTION { 1 } else { (resolution - 1).div_ceil(chunk) };
        self.samples += samples;
        self.chunks += side * side;
        if self.samples > MAX_SAMPLES || self.chunks > MAX_CHUNKS {
            return Err(SnapshotError::corrupt("terrain samples or chunks exceed the checkpoint budget"));
        }
        Ok(())
    }
}

fn check_heights(spec: &TerrainComponent, heights: &[f32]) -> Result<(), SnapshotError> {
    if !heights.iter().all(|h| h.abs() <= spec.height_scale) {
        return Err(SnapshotError::corrupt("terrain contains non-finite or out-of-range heights"));
    }
    Ok(())
}

impl<'de> Deserialize<'de> for TerrainTable {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Records;
        impl<'de> Visitor<'de> for Records {
            type Value = TerrainTable;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a bounded table of authored terrain grids")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<TerrainTable, A::Error> {
                let count =
                    seq.size_hint().filter(|n| (1..=MAX_OWNERS).contains(n)).ok_or_else(|| A::Error::custom("invalid terrain count"))?;
                let mut entries = Vec::with_capacity(count);
                let mut budget = Budget::default();
                for _ in 0..count {
                    let record: Record<'de> = seq.next_element()?.ok_or_else(|| A::Error::custom("missing terrain"))?;
                    if record.heightmap.len() > MAX_PATH || record.layers.iter().any(|p| p.len() > MAX_PATH) {
                        return Err(A::Error::custom("terrain path too long"));
                    }
                    let spec = TerrainComponent {
                        width: record.width,
                        depth: record.depth,
                        height_scale: record.height_scale,
                        chunk_size: record.chunk_size,
                        heightmap: record.heightmap.to_owned(),
                        layer1: record.layers[0].to_owned(),
                        layer2: record.layers[1].to_owned(),
                        layer3: record.layers[2].to_owned(),
                        layer4: record.layers[3].to_owned(),
                        splat: record.layers[4].to_owned(),
                        tiling: record.tiling,
                        surfaces: record.layers[5].split('\n').filter(|_| !record.layers[5].is_empty()).map(str::to_owned).collect(),
                    };
                    let resolution = record.resolution as usize;
                    budget.reserve(&spec, resolution, record.grid.len()).map_err(A::Error::custom)?;
                    let heights: Vec<_> = record.grid.as_chunks::<4>().0.iter().copied().map(f32::from_le_bytes).collect();
                    check_heights(&spec, &heights).map_err(A::Error::custom)?;
                    entries.push(Entry { owner: ObjectId::from_bits(record.owner), spec, resolution, heights });
                }
                Ok(TerrainTable(entries))
            }
        }
        deserializer.deserialize_seq(Records)
    }
}

fn check_transform(matrix: glam::Mat4) -> Result<(), SnapshotError> {
    let determinant = matrix.determinant();
    if !matrix.is_finite() || !determinant.is_finite() || determinant == 0.0 {
        return Err(SnapshotError::corrupt("terrain requires a finite, non-singular world transform"));
    }
    Ok(())
}

impl TerrainTable {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn capture(world: &World, slots: usize) -> Result<Self, SnapshotError> {
        let mut entries = Vec::new();
        let mut budget = Budget::default();
        for (owner, object) in world.scene.objects() {
            let Some(spec) = &object.terrain_spec else { continue };
            if slots > MAX_V2_SLOTS {
                return Err(SnapshotError::corrupt("too many scene slots for a terrain checkpoint"));
            }
            check_transform(world.scene.world_matrix(owner))?;
            if entries.len() == MAX_OWNERS {
                return Err(SnapshotError::corrupt("too many authored terrains for one checkpoint"));
            }
            let terrain = world
                .terrain_for_object(owner)
                .and_then(|id| world.terrains.get(id))
                .filter(|t| t.matches_component(spec))
                .ok_or_else(|| SnapshotError::corrupt("authored terrain is not mounted or is out of sync"))?;
            let resolution = terrain.resolution();
            budget.reserve(spec, resolution, std::mem::size_of_val(terrain.heights()))?;
            check_heights(spec, terrain.heights())?;
            entries.push(Entry { owner, spec: spec.clone(), resolution, heights: terrain.heights().to_vec() });
        }
        Ok(Self(entries))
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn plan(&self, payload: &Payload) -> Result<RestorePlan, SnapshotError> {
        if !self.is_empty() && payload.scene.slots.len() > MAX_V2_SLOTS {
            return Err(SnapshotError::corrupt("too many scene slots for a terrain checkpoint"));
        }
        let mut plan = plan_restore(payload)?;
        for entry in &self.0 {
            // The restore plan already proved the hierarchy acyclic and complete.
            let mut cursor = Some(entry.owner);
            let mut matrix = glam::Mat4::IDENTITY;
            while let Some(id) = cursor {
                let Some((generation, Some(object))) = plan.slots.get(id.index() as usize) else {
                    return Err(SnapshotError::corrupt("missing terrain owner or ancestor"));
                };
                if *generation != id.generation() || !object.transform.rotation.is_normalized() {
                    return Err(SnapshotError::corrupt("invalid terrain owner or rotation"));
                }
                matrix = object.local_matrix() * matrix;
                cursor = object.parent;
            }
            check_transform(matrix)?;
            let owner = plan.slots[entry.owner.index() as usize].1.as_mut().expect("checked above");
            if owner.transient || owner.terrain_spec.replace(entry.spec.clone()).is_some() {
                return Err(SnapshotError::corrupt("invalid or duplicate terrain owner"));
            }
        }
        Ok(plan)
    }

    pub(super) fn mount(&self, world: &mut World) {
        for entry in &self.0 {
            world.stage_terrain_checkpoint(entry.owner, entry.resolution, entry.heights.clone());
        }
        world.sync_terrain_components();
    }
}

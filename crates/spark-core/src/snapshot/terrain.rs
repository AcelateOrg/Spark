//! v2 adds a table of authored owners and their actual simulation grids to the v1 payload.
//! Nothing here looks up a path, decodes an image or trusts a serialized runtime handle.

use serde::de::{Error, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use super::{MAX_V2_SLOTS, Payload, RestorePlan, SnapshotError, plan_restore};
use crate::{ObjectId, TerrainComponent, World, terrain::MAX_RESOLUTION};

// Bound the work amplified by a small input: each chunk creates three LOD meshes and an object.
const MAX_OWNERS: usize = 256;
const MAX_SAMPLES: usize = 4 * MAX_RESOLUTION * MAX_RESOLUTION;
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
    resolution: u32,
    #[serde(serialize_with = "write_bytes")]
    grid: &'a [u8],
}

fn write_bytes<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_bytes(bytes)
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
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
        let side = (resolution - 1).div_ceil(chunk);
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
                    if record.heightmap.len() > MAX_PATH {
                        return Err(A::Error::custom("terrain path too long"));
                    }
                    let spec = TerrainComponent {
                        width: record.width,
                        depth: record.depth,
                        height_scale: record.height_scale,
                        chunk_size: record.chunk_size,
                        heightmap: record.heightmap.to_owned(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, Snapshot};

    #[test]
    fn v2_rejects_bad_grids_owners_versions_and_unbounded_lengths() {
        let mut world = World::new();
        let owner = world.spawn_empty();
        let node = world.node_id(owner).unwrap();
        world.apply(&Command::AddComponent { node, component: "terrain".into(), value: None }).unwrap();
        let snapshot = world.snapshot();
        let bytes = snapshot.to_bytes();
        assert_eq!(Snapshot::from_bytes(&bytes).unwrap(), snapshot);
        let reject = |bytes: &[u8]| assert_eq!(Snapshot::from_bytes(bytes).unwrap_err().code(), "SPK-1405");
        let edit = |change: fn(&mut Entry)| {
            let mut bad = snapshot.clone();
            change(&mut bad.terrains.as_mut().unwrap().0[0]);
            reject(&bad.to_bytes());
        };
        edit(|e| e.owner = ObjectId::from_raw(e.owner.index(), e.owner.generation() + 1));
        edit(|e| e.owner = ObjectId::from_bits(u64::MAX));
        edit(|e| e.spec.chunk_size = 0);
        edit(|e| e.spec.height_scale = f32::NAN);
        edit(|e| e.spec.heightmap = "../changed.png".into());
        edit(|e| e.spec.heightmap = "guid:broken".into());
        edit(|e| e.spec.heightmap = "a".repeat(MAX_PATH + 1));
        edit(|e| e.resolution = u32::MAX as usize);
        edit(|e| e.heights.truncate(4));
        edit(|e| e.heights[0] = f32::NAN);
        edit(|e| e.heights[0] = e.spec.height_scale + 1.0);
        let mut duplicate = snapshot.clone();
        let rows = &mut duplicate.terrains.as_mut().unwrap().0;
        rows.push(rows[0].clone());
        reject(&duplicate.to_bytes());
        let mut invalid = snapshot.clone();
        invalid.payload.scene.slots[owner.index() as usize].object.as_mut().unwrap().transient = true;
        reject(&invalid.to_bytes());
        reject(&bytes[..bytes.len() - 1]);
        let mut trailing = bytes.clone();
        trailing.push(0);
        reject(&trailing);

        // A v1 reader must see a distinct version. Neither a relabelled payload nor an
        // empty table is a valid alternate encoding. Reject enormous counts before reserve.
        let mut v1 = snapshot.clone();
        v1.terrains = Ok(TerrainTable::default());
        let mut prefix = v1.to_bytes();
        assert_ne!(prefix[8..12], bytes[8..12]);
        prefix[8..12].copy_from_slice(&bytes[8..12]);
        assert!(bytes.starts_with(&prefix));
        reject(&prefix);
        for count in [0, MAX_OWNERS as u64 + 1, u64::MAX] {
            let mut file = prefix.clone();
            file.extend(bincode::serde::encode_to_vec(count, bincode::config::standard()).unwrap());
            reject(&file);
        }
        let mut relabelled = bytes;
        relabelled[8..12].copy_from_slice(&1u32.to_le_bytes());
        reject(&relabelled);
    }

    #[test]
    fn terrain_budget_counts_all_grids_and_generated_chunks() {
        let spec = TerrainComponent { heightmap: "ridge.png".into(), chunk_size: 16, ..Default::default() };
        let mut budget = Budget::default();
        for _ in 0..4 {
            budget.reserve(&spec, MAX_RESOLUTION, MAX_RESOLUTION * MAX_RESOLUTION * 4).unwrap();
        }
        assert_eq!((budget.samples, budget.chunks), (MAX_SAMPLES, MAX_CHUNKS));
        assert!(budget.reserve(&spec, 2, 16).is_err());
        let mut budget = Budget { chunks: MAX_CHUNKS, ..Default::default() };
        assert!(budget.reserve(&spec, 2, 16).is_err());
    }
}

//! What a frame draws as virtual geometry: which copies of which meshes each view looks at.

use std::collections::HashMap;

use spark_core::virtual_mesh::Record;
use spark_core::{Mat4, Vec3, Vec4};

use super::gpu::{Room, Shape, ViewRecord};
use super::pool::Mesh;
use crate::culling::frustum_planes;
use crate::instancing::DIRECT;
use crate::residency::Mixed;
use crate::resources::{Batch3, BatchKey};

/// Item flags of virtual_cull.wgsl.
pub(super) const CAMERA: u32 = 1;
pub(super) const CONES: u32 = 2;
pub(super) const LOOSE: u32 = 4;

/// Records of one item, and what an item can bring along for the motion and the outline passes.
const ITEM: usize = 3;
pub(super) type Extra = [Record; 6];

/// Clusters that share a draw: one view, one material.
pub(super) struct Batch {
    pub(super) view: u32,
    pub(super) draw: Batch3,
    /// Holds objects that moved since the last frame.
    pub(super) moving: bool,
    pub(super) outlined: bool,
}

/// Copies of one mesh that lie side by side.
pub(super) struct Item {
    /// The object as the draws address it (`spark_load_object`, but a slot instead of a place in the visible list).
    pub(super) word: u32,
    pub(super) count: u32,
    pub(super) flags: u32,
    /// How far a vertex can be from where the mesh has it (m).
    pub(super) pad: f32,
    pub(super) extra: Option<Extra>,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub(super) items: Vec<Record>,
    extras: Vec<Extra>,
    pub(super) views: Vec<ViewRecord>,
    pub(super) batches: Vec<Batch>,
    ids: HashMap<(u32, BatchKey, bool, bool), u32, Mixed>,
    count: u32,
    copies: u32,
    most: u32,
    depth: u32,
    /// Copies the camera looks at and the triangles they have in full.
    pub(super) seen: (u32, u64),
    /// All clusters and triangles behind the copies, for the first guess of the room.
    behind: (u64, u64),
    pub(super) wire: bool,
    /// The camera looks a second time after its own depth is known.
    pub(super) twice: bool,
    /// First view of the lamps.
    pub(super) lamps: u32,
    pub(super) group: Option<wgpu::BindGroup>,
}

impl Plan {
    /// Starts over. `most` = copies a frame can place.
    pub(super) fn begin(&mut self, most: u32) {
        self.items.clear();
        self.extras.clear();
        self.views.clear();
        self.batches.clear();
        self.ids.clear();
        (self.count, self.copies, self.most, self.depth) = (0, 0, most, 0);
        (self.seen, self.behind) = ((0, 0), (0, 0));
        (self.wire, self.twice, self.lamps) = (false, false, 0);
        self.group = None;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.copies == 0
    }

    /// Whether the second look has anything to draw.
    pub(crate) fn late(&self) -> bool {
        self.twice && !self.is_empty()
    }

    pub(super) fn shape(&self) -> Shape {
        Shape {
            copies: self.copies,
            items: self.count,
            batches: self.batches.len() as u32,
            words: if self.wire { 6 } else { 3 },
            depth: self.depth.saturating_sub(1),
        }
    }

    pub(super) fn add(&mut self, view: u32, key: BatchKey, mesh: &Mesh, item: Item) {
        let count = item.count.min(self.most - self.copies);
        if count == 0 {
            return;
        }
        let table = &mesh.source.table;
        let outlined = item.extra.is_some_and(|e| e[4][3] != 0);
        let moving = item.extra.is_some_and(|e| e[5][1] != 0);
        let next = self.batches.len() as u32;
        // Every mesh reads the same buffers, so meshes with the same material share a draw.
        let key = BatchKey { mesh: usize::MAX, ..key };
        let batch = *self.ids.entry((view, key, moving, outlined)).or_insert(next);
        if batch == next {
            self.batches.push(Batch { view, draw: Batch3::start(key, 0), moving, outlined });
        }
        let behind = |per_copy: u64| per_copy * u64::from(count);
        self.behind = (self.behind.0 + behind(u64::from(table.clusters)), self.behind.1 + behind(table.triangles));
        if item.flags & CAMERA != 0 {
            self.seen = (self.seen.0 + count, self.seen.1 + behind(table.triangles));
        }
        let at = [mesh.nodes, mesh.groups, table.root, batch];
        let before = self.copies;
        self.copies += count;
        self.depth = self.depth.max(table.depth);
        // Cells of a set often follow each other in the buffer.
        if item.extra.is_none() && item.word & DIRECT != 0 {
            let last = self.items.len().wrapping_sub(ITEM);
            if let Some([first, mesh, more]) = self.items.get_mut(last..)
                && *mesh == at
                && first[3] == view
                && first[0] + first[1] == item.word
                && *more == [item.flags, item.pad.to_bits(), 0, 0]
            {
                first[1] += count;
                return;
            }
        }
        let extra = item.extra.map_or(0, |e| {
            self.extras.push(e);
            self.extras.len() as u32
        });
        self.items.extend([[item.word, count, before, view], at, [item.flags, item.pad.to_bits(), extra, 0]]);
    }

    /// Puts what the items bring along behind them.
    pub(super) fn finish(&mut self) {
        self.count = (self.items.len() / ITEM) as u32;
        let end = self.items.len();
        for more in self.items.iter_mut().skip(2).step_by(ITEM).filter(|m| m[2] != 0) {
            more[2] = (end + (more[2] as usize - 1) * size_of::<Extra>() / size_of::<Record>()) as u32;
        }
        self.items.extend(self.extras.iter().flatten());
    }

    /// Room to begin with. The frames after go by what the GPU counted.
    pub(super) fn guess(&self) -> Room {
        let most = |behind: u64, limit: u64| behind.min(limit) as u32;
        let copies = self.copies;
        Room {
            nodes: most(self.behind.0, 1 << 17).max(copies.saturating_mul(2)),
            clusters: most(self.behind.0, 1 << 18).max(copies.saturating_mul(2)),
            visible: most(self.behind.0, 1 << 18).max(copies.saturating_mul(2)),
            triangles: most(self.behind.1, 1 << 22).max(copies.saturating_mul(64)),
        }
    }
}

/// What a view asks of the clusters. `side` = height of its picture in pixels, `error` = pixels a cluster may be off.
pub(super) fn view_record(view_proj: &Mat4, sharp: &Mat4, eye: Vec3, near: f32, side: f32, error: f32) -> ViewRecord {
    let planes = frustum_planes(view_proj).map(|p| {
        let length = p.truncate().length();
        // The far plane of an endless view.
        if length < 1e-9 { Vec4::W } else { p / length }.to_array()
    });
    let ortho = sharp.row(3).truncate().length() < 1e-6;
    let pixels = sharp.row(1).truncate().length() * side * 0.5;
    ViewRecord {
        planes,
        eye: eye.extend(near.max(1e-3)).to_array(),
        scale: [pixels / error.max(1e-3), if ortho { 1.0 } else { 0.0 }, 0.0, 0.0],
    }
}

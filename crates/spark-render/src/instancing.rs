//! Drawing of instance sets (`spark_core::instances`): thousands of copies of one object.
//!
//! The copies live in one storage buffer, cell by cell, and stay there while their cell is in use: a frame only picks the
//! visible cells and issues one draw per cell and level of detail. The vertex shader does the rest for every copy: its
//! level of detail by its own distance, thinning out and shrinking at the end of the view.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use spark_core::instances::{Cell, InstanceSet, PackedInstance, Skin};
use spark_core::{Aabb, Mat4, ObjectId, Vec3};

use crate::culling::outside_frustum;
use crate::resources::{Batch3, Candidate};

/// Levels of detail one set can have: two bits of the instance index.
pub(crate) const MAX_LEVELS: usize = 4;
/// Top bit of an instance index: it addresses a copy directly, not the list of visible objects.
pub(crate) const DIRECT: u32 = 1 << 31;
const LEVEL_SHIFT: u32 = 29;
/// Copies the indices can address.
const MAX_COPIES: u64 = 1 << LEVEL_SHIFT;
const RECORD: u64 = size_of::<PackedInstance>() as u64;
/// Copies the buffer starts with.
const START: u32 = 2048;
/// Frames a cell keeps its place after it was last needed, and one of a crowd, which is another list the next frame.
const KEEP: u64 = 240;
const KEEP_MOVING: u64 = 8;
/// Marks the numbers of lists that belong to a crowd's model.
const SHARED: u64 = 1 << 63;
/// Marks the slot in the header of a crowd.
const BENDS: u32 = 1 << 31;

struct Resident {
    first: u32,
    count: u32,
    used: u64,
    uploaded: bool,
    moving: bool,
}

/// The buffer with the copies and who holds which part of it.
pub(crate) struct InstanceStore {
    pub(crate) buffer: wgpu::Buffer,
    capacity: u32,
    max: u32,
    cells: HashMap<u64, Resident>,
    /// Header records of a set, one per level, and when they were last needed.
    headers: HashMap<ObjectId, Resident>,
    /// Free ranges in order, never touching each other.
    free: Vec<(u32, u32)>,
    tick: u64,
    full: bool,
}

fn storage(device: &wgpu::Device, copies: u32) -> wgpu::Buffer {
    crate::gpu_util::object_storage(device, "spark instances", (u64::from(copies) * RECORD) as usize)
}

/// Takes `count` places out of a list of free ranges.
pub(crate) fn take(free: &mut Vec<(u32, u32)>, count: u32) -> Option<u32> {
    let at = free.iter().position(|r| r.1 >= count)?;
    let first = free[at].0;
    if free[at].1 == count {
        free.remove(at);
    } else {
        free[at] = (first + count, free[at].1 - count);
    }
    Some(first)
}

/// Gives a range back.
pub(crate) fn give(free: &mut Vec<(u32, u32)>, first: u32, count: u32) {
    let at = free.partition_point(|r| r.0 < first);
    free.insert(at, (first, count));
    if at + 1 < free.len() && first + count == free[at + 1].0 {
        free[at].1 += free.remove(at + 1).1;
    }
    if at > 0 && free[at - 1].0 + free[at - 1].1 == first {
        free[at - 1].1 += free.remove(at).1;
    }
}

impl InstanceStore {
    pub(crate) fn new(device: &wgpu::Device, binding_limit: u64) -> Self {
        let max = (binding_limit / RECORD).min(MAX_COPIES) as u32;
        let capacity = START.min(max);
        Self {
            buffer: storage(device, capacity),
            capacity,
            max,
            cells: HashMap::new(),
            headers: HashMap::new(),
            free: vec![(0, capacity)],
            tick: 0,
            full: false,
        }
    }

    /// Forgets what was uploaded (a new level).
    pub(crate) fn clear(&mut self) {
        self.cells.clear();
        self.headers.clear();
        self.free = vec![(0, self.capacity)];
        self.full = false;
    }

    /// Bytes of the buffer.
    pub(crate) fn bytes(&self) -> u64 {
        u64::from(self.capacity) * RECORD
    }

    /// Drops the parts nobody asked for since `before`.
    fn evict(&mut self, before: u64) {
        let free = &mut self.free;
        for map in [&mut self.headers as &mut dyn Evict, &mut self.cells] {
            map.evict(before, self.tick, free);
        }
    }

    /// Makes room for this frame's sets and cells and uploads what is new. Returns the uploaded bytes and whether the
    /// buffer was replaced (the bind group has to follow).
    pub(crate) fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, sets: &[SetDraw], slot: impl Fn(u32) -> u32) -> (u64, bool) {
        self.tick += 1;
        if sets.is_empty() && self.cells.is_empty() {
            return (0, false);
        }
        self.evict(self.tick.saturating_sub(KEEP));
        let mut replaced = false;
        if !self.place(sets) {
            // Too small: drop everything that is not needed now, then grow. A grown buffer starts empty.
            self.evict(self.tick);
            if !self.place(sets) {
                let needed: u64 = sets.iter().map(|s| MAX_LEVELS as u64 + s.lists().map(|(_, l, _)| l.len() as u64).sum::<u64>()).sum();
                let wanted = (needed + needed / 2).next_power_of_two().clamp(u64::from(self.capacity), u64::from(self.max)) as u32;
                if wanted > self.capacity {
                    self.capacity = wanted;
                    self.buffer = storage(device, wanted);
                    replaced = true;
                }
                self.clear();
                if !self.place(sets) && !self.full {
                    self.full = true;
                    log::warn!(
                        "instances: {needed} copies are needed at once, this GPU takes {}: the farthest are not drawn; \
                         lower `distance` or `density`",
                        self.max
                    );
                }
            }
        }
        let mut bytes = 0;
        let mut records: Vec<PackedInstance> = Vec::new();
        for set in sets {
            let Some(header) = self.headers.get(&set.id).map(|h| h.first) else { continue };
            let mut levels = [PackedInstance::default(); MAX_LEVELS];
            let first = |list: &(u64, _)| self.cells.get(&(list.0 | SHARED)).map(|r| r.first);
            let bends = set.skin.and_then(|s| Some((first(&s.influences)?, first(&s.poses)?)));
            for (i, level) in set.levels.iter().enumerate() {
                levels[i] = PackedInstance {
                    position: [level.near, level.far, set.band],
                    scale: bends.map_or(0.0, |b| b.1 as f32),
                    rotation: [slot(level.candidate) | if set.skin.is_some() { BENDS } else { 0 }, set.fade.0.to_bits()],
                    tint: set.fade.1.to_bits(),
                    header: bends.map_or(0, |b| b.0 + 1),
                };
            }
            queue.write_buffer(&self.buffer, u64::from(header) * RECORD, bytemuck::cast_slice(&levels));
            bytes += RECORD * MAX_LEVELS as u64;
            for (uid, list, copies) in set.lists() {
                let Some(r) = self.cells.get_mut(&uid).filter(|r| !r.uploaded) else { continue };
                records.clear();
                records.extend(list.iter().map(|i| if copies { PackedInstance { header, ..*i } } else { *i }));
                queue.write_buffer(&self.buffer, u64::from(r.first) * RECORD, bytemuck::cast_slice(&records));
                bytes += records.len() as u64 * RECORD;
                r.uploaded = true;
            }
        }
        (bytes, replaced)
    }

    /// Finds a place for every set and cell of the frame; `false` when some did not fit.
    fn place(&mut self, sets: &[SetDraw]) -> bool {
        let mut all = true;
        for set in sets {
            match self.headers.get_mut(&set.id) {
                Some(h) => h.used = self.tick,
                None => match take(&mut self.free, MAX_LEVELS as u32) {
                    Some(first) => {
                        self.headers
                            .insert(set.id, Resident { first, count: MAX_LEVELS as u32, used: self.tick, uploaded: true, moving: false });
                    }
                    None => all = false,
                },
            }
            for (uid, list, copies) in set.lists() {
                let count = list.len() as u32;
                if let Some(r) = self.cells.get_mut(&uid) {
                    r.used = self.tick;
                } else {
                    match take(&mut self.free, count) {
                        Some(first) => {
                            let moving = copies && set.skin.is_some();
                            self.cells.insert(uid, Resident { first, count, used: self.tick, uploaded: false, moving });
                        }
                        None => all = false,
                    }
                }
            }
        }
        all
    }

    /// First copy of a cell in the buffer.
    pub(crate) fn first(&self, uid: u64) -> Option<u32> {
        self.cells.get(&uid).map(|r| r.first)
    }
}

trait Evict {
    fn evict(&mut self, before: u64, tick: u64, free: &mut Vec<(u32, u32)>);
}

impl<K: Eq + Hash> Evict for HashMap<K, Resident> {
    fn evict(&mut self, before: u64, tick: u64, free: &mut Vec<(u32, u32)>) {
        self.retain(|_, r| {
            let keep = r.used >= if r.moving { before.max(tick.saturating_sub(KEEP_MOVING)) } else { before };
            if !keep {
                give(free, r.first, r.count);
            }
            keep
        });
    }
}

/// One level of detail of a set this frame.
#[derive(Clone, Copy)]
pub(crate) struct Level {
    pub(crate) candidate: u32,
    pub(crate) near: f32,
    pub(crate) far: f32,
}

/// A cell that is drawn this frame, by the camera or by a light.
pub(crate) struct CellDraw<'w> {
    pub(crate) cell: &'w Cell,
    /// World bounding sphere with the meshes included.
    pub(crate) center: Vec3,
    pub(crate) radius: f32,
    /// Distance from the camera to the nearest and the farthest point.
    pub(crate) near: f32,
    far: f32,
    pub(crate) visible: bool,
    /// Bit per sun cascade.
    pub(crate) cascades: u8,
    pub(crate) lamps: bool,
}

/// A set that is drawn this frame.
pub(crate) struct SetDraw<'w> {
    pub(crate) id: ObjectId,
    pub(crate) levels: Vec<Level>,
    /// Share of a level's distance over which it swaps with the next.
    pub(crate) band: f32,
    /// Where the copies begin to vanish and where the last is gone (m).
    pub(crate) fade: (f32, f32),
    pub(crate) layers: u32,
    pub(crate) cells: Vec<CellDraw<'w>>,
    pub(crate) skin: Option<&'w Skin>,
}

impl SetDraw<'_> {
    /// What the set needs in the buffer: a number, the records, and whether they are copies.
    fn lists(&self) -> impl Iterator<Item = (u64, &[PackedInstance], bool)> {
        // The numbers of crowds and of cells are counted apart.
        let skin = self.skin.into_iter().flat_map(|s| [&s.influences, &s.poses]).map(|(uid, list)| (uid | SHARED, list.as_slice(), false));
        skin.chain(self.cells.iter().map(|c| (c.cell.uid, c.cell.items.as_slice(), true)))
    }
}

/// What decides which cells of a set are drawn.
pub(crate) struct SetView<'a> {
    pub(crate) eye: Vec3,
    pub(crate) view_proj: Mat4,
    pub(crate) shown: bool,
    /// The sun cascades the set casts into.
    pub(crate) cascades: &'a [Mat4],
    /// Bounds of the object's largest mesh.
    pub(crate) mesh: Aabb,
}

/// The cells of a set to draw, nearest first. `hidden` tells whether the last frame's depth covers a box, `lit` whether
/// a sphere is near a lamp that casts shadows.
pub(crate) fn visible_cells<'w>(
    set: &'w InstanceSet,
    model: &Mat4,
    view: &SetView,
    hidden: impl Fn(&Aabb, Vec3, f32) -> bool,
    lit: impl Fn(Vec3, f32) -> bool,
) -> Vec<CellDraw<'w>> {
    let options = set.options();
    // Whatever way a copy is turned, its mesh stays within this distance of its origin.
    let reach = set.skin().map_or(view.mesh.min.abs().max(view.mesh.max.abs()).length(), |s| s.reach);
    let mut cells = Vec::new();
    for cell in set.cells().filter(|c| !c.items.is_empty()) {
        let pad = Vec3::splat(reach * cell.max_scale);
        let bounds = Aabb { min: cell.bounds.min - pad, max: cell.bounds.max + pad };
        let world = bounds.transform(model);
        let (near, far) = (
            view.eye.distance(view.eye.clamp(world.min, world.max)),
            (view.eye - world.min).abs().max((view.eye - world.max).abs()).length(),
        );
        let center = (world.min + world.max) * 0.5;
        let radius = (world.max - world.min).length() * 0.5;
        let visible = view.shown
            && near < options.distance
            && !outside_frustum(&(view.view_proj * *model), &bounds)
            && !hidden(&bounds, center, radius);
        let shade = near < options.shadow_distance.min(options.distance);
        let cascades = if shade {
            view.cascades.iter().enumerate().filter(|(_, c)| !outside_frustum(&(**c * *model), &bounds)).fold(0, |m, (i, _)| m | 1 << i)
        } else {
            0
        };
        let lamps = shade && lit(center, radius);
        if visible || cascades != 0 || lamps {
            cells.push(CellDraw { cell, center, radius, near, far, visible, cascades, lamps });
        }
    }
    cells.sort_by(|a, b| a.near.total_cmp(&b.near));
    cells
}

impl CellDraw<'_> {
    /// The level the cell casts its shadow with: a shadow forgives a coarser shape than the object itself.
    fn shadow_level(&self, set: &SetDraw) -> usize {
        set.levels.iter().rposition(|l| l.near <= self.near * 2.0 + 1.0).unwrap_or(0)
    }

    /// Changes whenever the shadow of the cell does.
    pub(crate) fn shadow_hash(&self, set: &SetDraw, model: &Mat4, look: u64) -> u64 {
        let mut h = std::hash::DefaultHasher::new();
        (self.cell.uid, self.shadow_level(set), look).hash(&mut h);
        bytemuck::bytes_of(&model.to_cols_array()).hash(&mut h);
        h.finish()
    }
}

/// Copies of a cell that are not thinned out at `distance`: the shader's rule, for the nearest point of the cell.
pub(crate) fn kept(count: usize, fade: (f32, f32), distance: f32) -> u32 {
    let t = ((distance - fade.0) / (fade.1 - fade.0).max(1e-3)).clamp(0.0, 1.0);
    let share = 1.0 - t * t * (3.0 - 2.0 * t);
    ((count as f32 * share * 1.1).ceil() as usize + 1).min(count) as u32
}

/// The draws of the frame's sets.
#[derive(Default)]
pub(crate) struct SetBatches {
    pub(crate) color: Vec<Batch3>,
    /// Sun shadow draws, run by run.
    pub(crate) sun: Vec<Batch3>,
    /// Part of `sun` for each cascade.
    pub(crate) cascades: Vec<(usize, usize)>,
    pub(crate) copies: u32,
    pub(crate) triangles: u64,
}

impl SetBatches {
    pub(crate) fn build(&mut self, store: &InstanceStore, sets: &[SetDraw], candidates: &[Candidate], cascades: usize) {
        self.color.clear();
        self.sun.clear();
        self.cascades.clear();
        (self.copies, self.triangles) = (0, 0);
        for set in sets {
            for (i, level) in set.levels.iter().enumerate() {
                let c = &candidates[level.candidate as usize];
                if c.virt {
                    continue;
                }
                for cell in set.cells.iter().filter(|c| c.visible) {
                    if cell.near >= level.far * (1.0 + set.band) || cell.far < level.near {
                        continue;
                    }
                    let Some(first) = store.first(cell.cell.uid) else { continue };
                    let count = kept(cell.cell.items.len(), set.fade, cell.near);
                    self.copies += count;
                    self.triangles += c.triangles * u64::from(count);
                    push(&mut self.color, c.key(), first, i, count, false);
                }
            }
        }
        for cascade in 0..cascades {
            let start = self.sun.len();
            for set in sets {
                for level in 0..set.levels.len() {
                    for cell in set.cells.iter().filter(|c| c.cascades & (1 << cascade) != 0 && c.shadow_level(set) == level) {
                        let fresh = self.sun.len() == start;
                        shadow_draw(&mut self.sun, store, set, cell, candidates, fresh);
                    }
                }
            }
            self.cascades.push((start, self.sun.len()));
        }
    }
}

/// Adds the shadow of a cell to `list`. Returns whether a new draw was started.
pub(crate) fn shadow_draw(
    list: &mut Vec<Batch3>,
    store: &InstanceStore,
    set: &SetDraw,
    cell: &CellDraw,
    candidates: &[Candidate],
    fresh: bool,
) -> bool {
    let level = cell.shadow_level(set);
    let look = &candidates[set.levels[level].candidate as usize];
    let Some(first) = store.first(cell.cell.uid).filter(|_| !look.virt) else { return false };
    let count = kept(cell.cell.items.len(), set.fade, cell.near);
    push(list, look.shadow_key(), first, level, count, fresh)
}

/// Adds copies to the last draw when they directly follow it, else as a draw of their own.
fn push(list: &mut Vec<Batch3>, key: crate::resources::BatchKey, first: u32, level: usize, count: u32, fresh: bool) -> bool {
    let first = DIRECT | (level as u32) << LEVEL_SHIFT | first;
    if !fresh
        && let Some(last) = list.last_mut()
        && last.first + last.count == first
        && last.key() == key
    {
        last.count += count;
        return false;
    }
    let mut batch = Batch3::start(key, first);
    batch.count = count;
    batch.direct = true;
    list.push(batch);
    true
}

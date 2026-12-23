//! Thousands of copies of one object: forests, grass, stones, crowds of props.
//!
//! An instance set belongs to an ordinary object. The object gives the mesh, its levels of detail and the material; the
//! set lists where the copies stand, relative to the object. Copies are sorted into square cells, so a frame only looks at
//! cells, and each cell keeps its copies in a random order, so drawing the first half of a cell thins it evenly.
//!
//! A set is filled by hand ([`Instances::add`]) or grows by itself around the camera from a rule ([`Growth`]): then only
//! the cells near the camera exist, whatever the size of the world.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::scene::{Object, ObjectId};
use crate::terrain::{Terrain, TerrainId};
use crate::{Aabb, Color, Mat4, MeshData, MeshId, Quat, Vec2, Vec3, World};

/// Side of a cell in metres unless the set names another one.
pub const DEFAULT_CELL: f32 = 32.0;
/// Copies one cell may hold when a rule fills it.
const MAX_GROWN_PER_CELL: usize = 16_384;
/// Cells a growing set makes per frame once the first frame filled its surroundings.
const CELLS_PER_FRAME: usize = 24;
/// Trunks of cells closer than this are solid (m).
const SOLID_DISTANCE: f32 = 96.0;

/// One copy, relative to the object of its set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: f32,
    /// Multiplies the color of the material.
    pub color: Color,
}

impl Default for Instance {
    fn default() -> Self {
        Self { position: Vec3::ZERO, rotation: Quat::IDENTITY, scale: 1.0, color: Color::WHITE }
    }
}

/// The same copy as the shaders read it (`struct SparkInstance`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PackedInstance {
    pub position: [f32; 3],
    pub scale: f32,
    /// Quaternion, four signed 16-bit parts.
    pub rotation: [u32; 2],
    /// Linear-ish RGB tint in 8-bit parts (gamma 2); the top byte is the place of the copy in its cell, 0..255.
    pub tint: u32,
    /// Filled in by the renderer.
    pub header: u32,
}

impl PackedInstance {
    pub fn new(i: &Instance, rank: f32) -> Self {
        let q = i.rotation.normalize().to_array().map(|v| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16) as u32);
        let c = i.color.to_linear().map(|v| (v.clamp(0.0, 1.0).sqrt() * 255.0).round() as u32);
        Self {
            position: i.position.to_array(),
            scale: i.scale,
            rotation: [q[0] | q[1] << 16, q[2] | q[3] << 16],
            tint: c[0] | c[1] << 8 | c[2] << 16 | ((rank.clamp(0.0, 1.0) * 255.0) as u32) << 24,
            header: 0,
        }
    }

    pub fn unpack(&self) -> Instance {
        let part = |v: u32| (v as u16 as i16) as f32 / 32767.0;
        let [a, b] = self.rotation;
        let c = |shift: u32| {
            let v = (self.tint >> shift & 255) as f32 / 255.0;
            v * v
        };
        Instance {
            position: Vec3::from_array(self.position),
            rotation: Quat::from_xyzw(part(a), part(a >> 16), part(b), part(b >> 16)).normalize(),
            scale: self.scale,
            color: Color::rgb(crate::color::linear_to_srgb(c(0)), crate::color::linear_to_srgb(c(8)), crate::color::linear_to_srgb(c(16))),
        }
    }
}

/// A square of the ground with its copies.
#[derive(Clone, Debug)]
pub struct Cell {
    /// Changes whenever the copies do: the renderer keeps what it uploaded under this number.
    pub uid: u64,
    /// Origins of the copies, relative to the object of the set.
    pub bounds: Aabb,
    /// Largest scale in the cell.
    pub max_scale: f32,
    pub items: Arc<Vec<PackedInstance>>,
}

/// How the copies of a set bend (see [`crate::crowd`]). The numbers name the lists on the graphics card.
#[derive(Clone, Debug)]
pub struct Skin {
    /// Bones and weights of two vertices a record: (`rotation`), (`tint`, `header`), four 8-bit parts each.
    pub influences: (u64, Arc<Vec<PackedInstance>>),
    /// First a record with the number of bones in `header`, then the place of every bone, pose after pose.
    pub poses: (u64, Arc<Vec<PackedInstance>>),
    /// No pose goes farther from the origin of a copy.
    pub reach: f32,
}

/// What a set looks like from afar and how it collides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstanceOptions {
    /// Copies farther than this are not drawn (m). They shrink away over the last part of the way.
    pub distance: f32,
    /// Where the set begins to thin out, as a share of `distance`: 1 = every copy is drawn up to the end.
    pub thin_from: f32,
    /// Copies cast shadows up to this distance (m), when the material casts any.
    pub shadow_distance: f32,
    /// Side of a cell (m).
    pub cell: f32,
    /// Radius and height of an upright solid column in every copy at scale 1 (a trunk), or nothing.
    pub solid: Option<(f32, f32)>,
}

impl InstanceOptions {
    /// Side of the cells for this many copies per square metre. Few copies in a cell are many cells to look at; many of
    /// them in a cell are drawn although only some are seen.
    pub fn cell_for(density: f32) -> f32 {
        let side = (16.0 / density.max(1e-4)).sqrt();
        [16.0, 32.0, 64.0].into_iter().find(|c| *c >= side).unwrap_or(128.0)
    }
}

impl Default for InstanceOptions {
    fn default() -> Self {
        Self { distance: 1000.0, thin_from: 1.0, shadow_distance: 150.0, cell: DEFAULT_CELL, solid: None }
    }
}

/// The rule by which a set grows around the camera. The same rule always gives the same plants in the same places.
#[derive(Clone, Debug, PartialEq)]
pub struct Growth {
    /// The ground. Without a terrain the plants stand on the plane y = 0 of the object.
    pub terrain: Option<TerrainId>,
    /// Plants per square metre.
    pub density: f32,
    pub seed: u32,
    /// Smallest and largest scale.
    pub scale: (f32, f32),
    /// Slopes the plants accept, degrees from flat.
    pub slope: (f32, f32),
    /// Ground heights they accept (m).
    pub height: (f32, f32),
    /// Terrain layers they grow on (bit per layer); 0 = all.
    pub layers: u32,
    /// How much a plant leans with the ground: 0 = upright, 1 = along its normal.
    pub align: f32,
    /// Moves every plant down into the ground (m).
    pub sink: f32,
    /// Colors are picked between these two.
    pub tint: (Color, Color),
    /// Size of the patches in metres and how bare it is between them, 0..1 (0 = grows evenly).
    pub patches: (f32, f32),
    /// Limits the rule to this rectangle of the object's plane: (min, max).
    pub area: Option<(Vec2, Vec2)>,
    /// Painted share of the density over the terrain, `side` x `side` values of 0..255 row by row.
    pub mask: Option<Arc<Mask>>,
}

impl Default for Growth {
    fn default() -> Self {
        Self {
            terrain: None,
            density: 1.0,
            seed: 1,
            scale: (0.8, 1.2),
            slope: (0.0, 45.0),
            height: (f32::NEG_INFINITY, f32::INFINITY),
            layers: 0,
            align: 0.0,
            sink: 0.0,
            tint: (Color::WHITE, Color::WHITE),
            patches: (10.0, 0.0),
            area: None,
            mask: None,
        }
    }
}

/// A painted density map laid over a rectangle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    pub side: usize,
    pub values: Vec<u8>,
}

impl Mask {
    /// Smooth value 0..1 at `u`, `v` in 0..1.
    pub fn at(&self, u: f32, v: f32) -> f32 {
        if self.side < 2 || self.values.len() < self.side * self.side {
            return 1.0;
        }
        let last = (self.side - 1) as f32;
        let (x, y) = (u.clamp(0.0, 1.0) * last, v.clamp(0.0, 1.0) * last);
        let (x0, y0) = ((x as usize).min(self.side - 2), (y as usize).min(self.side - 2));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |x: usize, y: usize| f32::from(self.values[y * self.side + x]) / 255.0;
        (at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx) * (1.0 - fy) + (at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx) * fy
    }
}

type Key = (i32, i32);

/// The copies of one object.
#[derive(Clone, Debug)]
pub struct InstanceSet {
    options: InstanceOptions,
    growth: Option<Growth>,
    cells: BTreeMap<Key, Cell>,
    /// Cells of a growing set whose ground or rule changed.
    stale: std::collections::BTreeSet<Key>,
    /// Circles where nothing grows: center and radius on the object's plane.
    bare: Vec<(Vec2, f32)>,
    /// Stamp of the terrain the cells were grown on.
    ground: u64,
    fresh: bool,
    /// Where the camera was when nothing was left to grow: near there nothing can be missing.
    settled: Option<Vec2>,
    /// The cells changed since the object got its bounds.
    resized: bool,
    count: usize,
    skin: Option<Skin>,
    /// Bodies of the solid cells near the camera: the cell's `uid`, the object and its mesh.
    bodies: HashMap<Key, (u64, ObjectId, MeshId)>,
}

impl InstanceSet {
    pub fn options(&self) -> &InstanceOptions {
        &self.options
    }

    pub fn skin(&self) -> Option<&Skin> {
        self.skin.as_ref()
    }

    pub fn growth(&self) -> Option<&Growth> {
        self.growth.as_ref()
    }

    /// Copies that exist now. A growing set only has those around the camera.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn cells(&self) -> impl Iterator<Item = &Cell> {
        self.cells.values()
    }

    /// Box around the origins of all copies.
    pub fn bounds(&self) -> Aabb {
        self.cells.values().fold(Aabb::EMPTY, |b, c| b.union(&c.bounds))
    }

    /// Copies within `radius` of a point, relative to the object, nearest first.
    pub fn near(&self, at: Vec3, radius: f32) -> Vec<Instance> {
        let mut found: Vec<(f32, Instance)> = self
            .keys_near(Vec2::new(at.x, at.z), radius)
            .filter_map(|k| self.cells.get(&k))
            .flat_map(|c| c.items.iter())
            .map(|i| (Vec3::from_array(i.position).distance(at), i))
            .filter(|(d, _)| *d <= radius)
            .map(|(d, i)| (d, i.unpack()))
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, i)| i).collect()
    }

    fn key(&self, x: f32, z: f32) -> Key {
        ((x / self.options.cell).floor() as i32, (z / self.options.cell).floor() as i32)
    }

    fn keys_near(&self, at: Vec2, radius: f32) -> impl Iterator<Item = Key> + use<> {
        let (a, b) = (self.key(at.x - radius, at.y - radius), self.key(at.x + radius, at.y + radius));
        (a.1..=b.1).flat_map(move |z| (a.0..=b.0).map(move |x| (x, z)))
    }

    fn put(&mut self, key: Key, items: impl Into<Arc<Vec<PackedInstance>>>, uid: u64) {
        let items = items.into();
        let old = self.cells.get(&key).map_or(0, |c| c.items.len());
        self.count = self.count + items.len() - old;
        self.resized = true;
        if items.is_empty() && self.growth.is_none() {
            self.cells.remove(&key);
            return;
        }
        let bounds = Aabb::from_points(items.iter().map(|i| Vec3::from_array(i.position)));
        let max_scale = items.iter().map(|i| i.scale).fold(0.0, f32::max);
        self.cells.insert(key, Cell { uid, bounds, max_scale, items });
    }
}

/// Every instance set of a world, by the object it belongs to.
#[derive(Clone, Debug, Default)]
pub struct Instances {
    sets: BTreeMap<ObjectId, InstanceSet>,
    next_uid: u64,
}

impl Instances {
    pub fn get(&self, id: ObjectId) -> Option<&InstanceSet> {
        self.sets.get(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (ObjectId, &InstanceSet)> {
        self.sets.iter().map(|(&id, s)| (id, s))
    }

    /// Turns the object into the pattern of a set: from now on it is drawn where the copies are.
    pub fn create(&mut self, id: ObjectId, options: InstanceOptions, growth: Option<Growth>) {
        let options = InstanceOptions { cell: options.cell.clamp(1.0, 1024.0), ..options };
        let set = InstanceSet {
            options,
            growth,
            cells: BTreeMap::new(),
            stale: Default::default(),
            bare: Vec::new(),
            ground: 0,
            fresh: true,
            settled: None,
            resized: true,
            count: 0,
            skin: None,
            bodies: self.sets.remove(&id).map_or_else(HashMap::new, |old| old.bodies),
        };
        self.sets.insert(id, set);
    }

    fn uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }

    /// Adds copies. Returns `false` when the object has no set or its set grows by a rule.
    pub fn add(&mut self, id: ObjectId, items: &[Instance]) -> bool {
        let first = self.next_uid + 1;
        let Some(set) = self.sets.get_mut(&id).filter(|s| s.growth.is_none()) else { return false };
        let mut by_cell: BTreeMap<Key, Vec<Instance>> = BTreeMap::new();
        for i in items.iter().filter(|i| i.position.is_finite() && i.scale.is_finite() && i.rotation.is_finite()) {
            by_cell.entry(set.key(i.position.x, i.position.z)).or_default().push(*i);
        }
        for (n, (key, mut added)) in by_cell.into_iter().enumerate() {
            if let Some(old) = set.cells.get(&key) {
                added.splice(0..0, old.items.iter().map(PackedInstance::unpack));
            }
            let uid = first + n as u64;
            self.next_uid = uid;
            set.put(key, pack(added, key), uid);
        }
        true
    }

    /// Puts other copies in the place of all a set has, for copies that move every frame. Their bounds are of the places
    /// alone, like those of a cell.
    pub(crate) fn replace(&mut self, id: ObjectId, items: Vec<PackedInstance>) -> Aabb {
        let uid = self.uid();
        let Some(set) = self.sets.get_mut(&id) else { return Aabb::EMPTY };
        set.put((0, 0), items, uid);
        set.bounds()
    }

    /// Copies of an animated model: `rotation` holds the turn around Y and the pose of each.
    pub(crate) fn set_skin(&mut self, id: ObjectId, skin: Skin) {
        if let Some(set) = self.sets.get_mut(&id) {
            set.skin = Some(skin);
        }
    }

    /// Puts other copies into one cell of a set that somebody else sorts into cells.
    pub(crate) fn set_cell(&mut self, id: ObjectId, key: Key, items: Arc<Vec<PackedInstance>>) {
        let uid = self.uid();
        let Some(set) = self.sets.get_mut(&id) else { return };
        if !items.is_empty() || set.cells.contains_key(&key) {
            set.put(key, items, uid);
        }
    }

    /// Takes the copies within `radius` of a point away, relative to the object. In a growing set nothing grows there
    /// again. Returns how many are gone now.
    pub fn remove(&mut self, id: ObjectId, at: Vec3, radius: f32) -> usize {
        let Some(set) = self.sets.get_mut(&id) else { return 0 };
        let center = Vec2::new(at.x, at.z);
        if set.growth.is_some() {
            set.bare.push((center, radius));
        }
        let mut gone = 0;
        let mut uid = self.next_uid;
        for key in set.keys_near(center, radius) {
            let Some(cell) = set.cells.get(&key) else { continue };
            let inside = |i: &PackedInstance| Vec2::new(i.position[0], i.position[2]).distance(center) <= radius;
            let hit = cell.items.iter().filter(|i| inside(i)).count();
            if hit > 0 {
                let left: Vec<PackedInstance> = cell.items.iter().filter(|i| !inside(i)).copied().collect();
                uid += 1;
                set.put(key, left, uid);
                gone += hit;
            }
        }
        self.next_uid = uid;
        gone
    }

    /// Empties a set; a growing one starts over with its rule.
    pub fn clear_set(&mut self, id: ObjectId) {
        if let Some(set) = self.sets.get_mut(&id) {
            set.cells.clear();
            set.bare.clear();
            set.count = 0;
            set.fresh = true;
            set.settled = None;
            set.resized = true;
        }
    }

    /// Changes what does not move the copies: distances and solidity.
    pub fn set_options(&mut self, id: ObjectId, options: InstanceOptions) {
        if let Some(set) = self.sets.get_mut(&id) {
            set.options = InstanceOptions { cell: set.options.cell, ..options };
            set.settled = None;
        }
    }

    /// Replaces the rule of a growing set. The plants change cell by cell, without a gap.
    pub fn set_growth(&mut self, id: ObjectId, growth: Growth) {
        if let Some(set) = self.sets.get_mut(&id).filter(|s| s.growth.is_some()) {
            set.stale.extend(set.cells.keys().copied());
            set.growth = Some(growth);
            set.settled = None;
        }
    }

    /// Replaces the painted map of a growing set. Only the cells inside `changed` (min, max on its plane) grow again.
    pub fn set_mask(&mut self, id: ObjectId, mask: Arc<Mask>, changed: Option<(Vec2, Vec2)>) {
        let Some(set) = self.sets.get_mut(&id) else { return };
        let Some(growth) = &mut set.growth else { return };
        growth.mask = Some(mask);
        let cell = set.options.cell;
        let inside = |k: &Key| {
            let min = Vec2::new(k.0 as f32, k.1 as f32) * cell;
            changed.is_none_or(|(a, b)| a.x <= min.x + cell && a.y <= min.y + cell && b.x >= min.x && b.y >= min.y)
        };
        set.stale.extend(set.cells.keys().copied().filter(inside));
        set.settled = None;
    }

    /// Whether some set still grows cells it has to show.
    pub fn is_growing(&self) -> bool {
        self.sets.values().any(|s| s.growth.is_some() && s.settled.is_none())
    }

    /// Drops every set. The bodies they made are objects of the scene and go with it.
    pub fn clear(&mut self) {
        // Numbers are never reused: the renderer may still hold the cells of the old level.
        self.sets.clear();
    }
}

/// Packs the copies of a cell in a random but repeatable order.
fn pack(mut items: Vec<Instance>, key: Key) -> Vec<PackedInstance> {
    let order = |i: &Instance| hash(i.position.x.to_bits() ^ key.0 as u32, i.position.z.to_bits() ^ key.1 as u32, 77);
    items.sort_by_cached_key(order);
    let n = items.len().max(1) as f32;
    items.iter().enumerate().map(|(k, i)| PackedInstance::new(i, k as f32 / n)).collect()
}

/// A repeatable number for a place.
pub(crate) fn hash(a: u32, b: u32, c: u32) -> u32 {
    let mut h = a.wrapping_mul(0x9e37_79b1) ^ b.wrapping_mul(0x85eb_ca77) ^ c.wrapping_mul(0xc2b2_ae3d);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    h ^ (h >> 15)
}

struct Dice(u32, u32);

impl Dice {
    fn roll(&mut self) -> f32 {
        self.1 = self.1.wrapping_add(1);
        hash(self.0, self.1, 0x51) as f32 / u32::MAX as f32
    }
}

/// Smooth random field, 0..1, with features about one unit wide.
fn field(x: f32, y: f32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fy) = (smooth(x - x0), smooth(y - y0));
    let at = |dx: i32, dy: i32| hash((x0 as i32 + dx) as u32, (y0 as i32 + dy) as u32, seed) as f32 / u32::MAX as f32;
    (at(0, 0) * (1.0 - fx) + at(1, 0) * fx) * (1.0 - fy) + (at(0, 1) * (1.0 - fx) + at(1, 1) * fx) * fy
}

fn grow(rule: &Growth, terrain: Option<&Terrain>, bare: &[(Vec2, f32)], cell: f32, key: Key) -> Vec<PackedInstance> {
    let origin = Vec2::new(key.0 as f32, key.1 as f32) * cell;
    let mut rect = (origin, origin + Vec2::splat(cell));
    if let Some((min, max)) = rule.area {
        rect = (rect.0.max(min), rect.1.min(max));
    }
    if let Some(t) = terrain {
        rect = (rect.0.max(t.size() * -0.5), rect.1.min(t.size() * 0.5));
    }
    if rect.0.x >= rect.1.x || rect.0.y >= rect.1.y {
        return Vec::new();
    }
    // A jittered grid over the whole cell: even without looking planted, and the same whatever the rectangle.
    let wanted = (f64::from(rule.density.max(0.0)) * f64::from(cell) * f64::from(cell)).min(MAX_GROWN_PER_CELL as f64);
    let side = (wanted.sqrt().ceil() as u32).max(1);
    let share = (wanted / f64::from(side * side)) as f32;
    let step = cell / side as f32;
    let near: Vec<(Vec2, f32)> =
        bare.iter().copied().filter(|(c, r)| c.clamp(origin, origin + Vec2::splat(cell)).distance(*c) <= *r).collect();
    let (min_flat, max_flat) = (rule.slope.1.clamp(0.0, 90.0).to_radians().cos(), rule.slope.0.clamp(0.0, 90.0).to_radians().cos());
    let mut made = Vec::new();
    for gz in 0..side {
        for gx in 0..side {
            let mut dice = Dice(hash(key.0 as u32, key.1 as u32, rule.seed) ^ (gz * side + gx).wrapping_mul(0x9e37_79b1), 0);
            let at = origin + Vec2::new(gx as f32 + dice.roll(), gz as f32 + dice.roll()) * step;
            let mut chance = share;
            let (roll, size, turn, hue) = (dice.roll(), dice.roll(), dice.roll(), dice.roll());
            if at.x < rect.0.x || at.y < rect.0.y || at.x >= rect.1.x || at.y >= rect.1.y {
                continue;
            }
            if rule.patches.1 > 0.0 {
                let scale = rule.patches.0.max(0.1);
                let v = field(at.x / scale, at.y / scale, rule.seed ^ 9) * 0.7
                    + field(at.x / scale * 2.7, at.y / scale * 2.7, rule.seed ^ 5) * 0.3;
                let grown = ((v - 0.35) / 0.3).clamp(0.0, 1.0);
                chance *= 1.0 - rule.patches.1.clamp(0.0, 1.0) * (1.0 - grown);
            }
            if let (Some(mask), Some(t)) = (&rule.mask, terrain) {
                chance *= mask.at(at.x / t.size().x + 0.5, at.y / t.size().y + 0.5);
            }
            if roll >= chance || near.iter().any(|(c, r)| c.distance(at) <= *r) {
                continue;
            }
            let (y, normal) = terrain.map_or((0.0, Vec3::Y), |t| (t.height(at.x, at.y), t.normal(at.x, at.y)));
            if y < rule.height.0 || y > rule.height.1 || normal.y < min_flat - 1e-4 || normal.y > max_flat + 1e-4 {
                continue;
            }
            if let Some(t) = terrain.filter(|_| rule.layers != 0) {
                let w = t.layer_weights(at.x, at.y);
                let share: f32 = (0..4).filter(|i| rule.layers & (1 << i) != 0).map(|i| w[i]).sum();
                if dice.roll() >= share {
                    continue;
                }
            }
            let up = Vec3::Y.lerp(normal, rule.align.clamp(0.0, 1.0)).normalize_or(Vec3::Y);
            let (a, b) = (rule.tint.0, rule.tint.1);
            let mix = |a: f32, b: f32| a + (b - a) * hue;
            made.push(Instance {
                position: Vec3::new(at.x, y, at.y) - up * rule.sink,
                rotation: Quat::from_rotation_arc(Vec3::Y, up) * Quat::from_rotation_y(turn * std::f32::consts::TAU),
                scale: rule.scale.0 + (rule.scale.1 - rule.scale.0) * size,
                color: Color { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: 1.0 },
            });
        }
    }
    pack(made, key)
}

/// Adds an object drawn as a set of copies.
pub fn spawn(world: &mut World, object: Object, options: InstanceOptions, growth: Option<Growth>) -> ObjectId {
    let id = world.scene.add(object);
    world.instances.create(id, options, growth);
    id
}

/// Grows and drops cells around the camera, keeps the trunks near it solid and forgets sets whose object is gone.
pub fn update(world: &mut World) {
    if world.instances.is_empty() {
        return;
    }
    let mut sets = std::mem::take(&mut world.instances.sets);
    let gone: Vec<ObjectId> = sets.keys().copied().filter(|&id| !world.scene.contains(id)).collect();
    for set in gone.iter().filter_map(|id| sets.remove(id)) {
        for (_, body, mesh) in set.bodies.into_values() {
            drop_body(world, body, mesh);
        }
    }
    for (&id, set) in &mut sets {
        let model = world.scene.world_matrix(id);
        let eye = model.inverse().transform_point3(world.scene.camera.position);
        let scale = model.x_axis.truncate().length().max(1e-4);
        if eye.is_finite() {
            tend(world, set, eye, scale);
            solidify(world, set, id, eye, scale);
        }
        if std::mem::take(&mut set.resized) {
            let bounds = set.bounds();
            if let Some(o) = world.scene.get_mut(id) {
                o.local_bounds = bounds;
            }
        }
    }
    world.instances.sets = sets;
}

fn tend(world: &mut World, set: &mut InstanceSet, eye: Vec3, scale: f32) {
    let Some(rule) = &set.growth else { return };
    let terrain = rule.terrain.and_then(|id| world.terrains.get(id));
    if rule.terrain.is_some() && terrain.is_none() {
        set.cells.clear();
        set.count = 0;
        set.resized = true;
        return;
    }
    let version = terrain.map_or(1, Terrain::stamp);
    let margin = set.options.cell * 0.25;
    let at = Vec2::new(eye.x, eye.z);
    if set.ground == version && set.settled.is_some_and(|p| p.distance(at) < margin) {
        return;
    }
    set.settled = None;
    let rule = rule.clone();
    if set.ground != version {
        let changed = terrain.and_then(|t| t.changes_since(set.ground));
        for &key in set.cells.keys() {
            let min = Vec2::new(key.0 as f32, key.1 as f32) * set.options.cell;
            let max = min + Vec2::splat(set.options.cell);
            if changed.is_none_or(|(a, b)| a.x <= max.x && a.y <= max.y && b.x >= min.x && b.y >= min.y) {
                set.stale.insert(key);
            }
        }
        set.ground = version;
    }
    let cell = set.options.cell;
    let reach = set.options.distance / scale + margin;
    let away = |k: Key| {
        let min = Vec2::new(k.0 as f32, k.1 as f32) * cell;
        at.clamp(min, min + Vec2::splat(cell)).distance(at)
    };
    let far: Vec<Key> = set.cells.keys().copied().filter(|&k| away(k) > reach + cell).collect();
    for key in far {
        if let Some(c) = set.cells.remove(&key) {
            set.count -= c.items.len();
            set.resized = true;
        }
    }
    let cells = &set.cells;
    set.stale.retain(|k| cells.contains_key(k));
    let mut missing: Vec<Key> = set.keys_near(at, reach).filter(|k| !cells.contains_key(k) && away(*k) <= reach).collect();
    if !set.fresh && missing.len() > CELLS_PER_FRAME {
        missing.sort_by(|a, b| away(*a).total_cmp(&away(*b)));
        missing.truncate(CELLS_PER_FRAME);
    }
    if missing.len() < CELLS_PER_FRAME {
        let mut stale: Vec<Key> = set.stale.iter().copied().collect();
        stale.sort_by(|a, b| away(*a).total_cmp(&away(*b)));
        missing.extend(stale.into_iter().take(CELLS_PER_FRAME - missing.len()));
    }
    set.fresh = false;
    if missing.is_empty() {
        set.settled = Some(at);
        return;
    }
    let bare = &set.bare;
    let grown = crate::tasks::map(&missing, 2, |&key| grow(&rule, terrain, bare, cell, key));
    for (key, items) in missing.into_iter().zip(grown) {
        set.stale.remove(&key);
        let uid = world.instances.uid();
        set.put(key, items, uid);
    }
}

/// Trunks of solid copies in a world box, also where nothing has grown yet: foot, radius and height.
pub fn trunks(
    sets: &Instances,
    scene: &crate::scene::Scene,
    terrains: &crate::terrain::Terrains,
    min: Vec3,
    max: Vec3,
) -> Vec<(Vec3, f32, f32)> {
    let mut out = Vec::new();
    for (id, set) in sets.iter() {
        let Some((radius, height)) = set.options.solid else { continue };
        let model = scene.world_matrix(id);
        let inverse = model.inverse();
        if !inverse.is_finite() {
            continue;
        }
        let scale = model.x_axis.truncate().length();
        let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
        for corner in Aabb::new(min, max).corners() {
            let p = inverse.transform_point3(corner);
            (lo, hi) = (lo.min(Vec2::new(p.x, p.z)), hi.max(Vec2::new(p.x, p.z)));
        }
        let cell = set.options.cell;
        let terrain = set.growth.as_ref().and_then(|g| g.terrain).and_then(|t| terrains.get(t));
        let key = |v: f32| (v / cell).floor() as i32;
        for key in (key(lo.y)..=key(hi.y)).flat_map(|z| (key(lo.x)..=key(hi.x)).map(move |x| (x, z))) {
            let grown;
            let items = match (set.cells.get(&key), &set.growth) {
                (Some(c), _) => &c.items[..],
                (None, Some(rule)) if rule.terrain.is_none() || terrain.is_some() => {
                    grown = grow(rule, terrain, &set.bare, cell, key);
                    &grown[..]
                }
                _ => continue,
            };
            for i in items.iter().map(PackedInstance::unpack) {
                let at = model.transform_point3(i.position);
                if at.x >= min.x && at.x <= max.x && at.z >= min.z && at.z <= max.z {
                    out.push((at, radius * i.scale * scale, height * i.scale * scale));
                }
            }
        }
    }
    out
}

/// Gives the cells near the camera a body made of the columns of their copies.
fn solidify(world: &mut World, set: &mut InstanceSet, owner: ObjectId, eye: Vec3, scale: f32) {
    let reach = SOLID_DISTANCE / scale;
    let near = |c: &Cell| {
        let p = eye.clamp(c.bounds.min, c.bounds.max);
        Vec2::new(p.x - eye.x, p.z - eye.z).length() <= reach
    };
    let solid = set.options.solid;
    let cells = &set.cells;
    let mut dropped = Vec::new();
    set.bodies.retain(|key, (uid, body, mesh)| {
        let keep = solid.is_some() && world.scene.contains(*body) && cells.get(key).is_some_and(|c| c.uid == *uid && near(c));
        if !keep {
            dropped.push((*body, *mesh));
        }
        keep
    });
    for (body, mesh) in dropped {
        drop_body(world, body, mesh);
    }
    let Some((radius, height)) = solid else { return };
    for key in set.keys_near(Vec2::new(eye.x, eye.z), reach) {
        let Some(cell) = cells.get(&key).filter(|c| !c.items.is_empty()) else { continue };
        if set.bodies.contains_key(&key) || !near(cell) {
            continue;
        }
        let mesh = world.assets.add_mesh(columns(cell, radius, height));
        let body = Object {
            name: "Instance collider".into(),
            transient: true,
            visible: false,
            mesh: Some(mesh),
            local_bounds: world.assets.mesh_bounds(mesh),
            parent: Some(owner),
            body: Some(crate::physics::Body::fixed()),
            ..Object::empty()
        };
        let body = world.scene.add(body);
        set.bodies.insert(key, (cell.uid, body, mesh));
    }
}

fn drop_body(world: &mut World, body: ObjectId, mesh: MeshId) {
    if world.scene.contains(body) {
        world.destroy_object(body);
    }
    world.assets.free_mesh(mesh);
}

/// One six-sided column per copy.
fn columns(cell: &Cell, radius: f32, height: f32) -> MeshData {
    const SIDES: usize = 6;
    let mut mesh = MeshData::default();
    let ring: Vec<Vec3> = (0..SIDES)
        .map(|i| {
            let a = i as f32 / SIDES as f32 * std::f32::consts::TAU;
            Vec3::new(a.sin(), 0.0, a.cos()) * radius
        })
        .collect();
    for i in cell.items.iter().map(PackedInstance::unpack) {
        let m = Mat4::from_scale_rotation_translation(Vec3::splat(i.scale), i.rotation, i.position);
        let base = mesh.vertices.len() as u32;
        for y in [0.0, height] {
            for p in &ring {
                mesh.vertices.push(crate::Vertex::new(m.transform_point3(*p + Vec3::Y * y), Vec3::Y, [0.0; 2]));
            }
        }
        let n = SIDES as u32;
        for s in 0..n {
            let (a, b) = (base + s, base + (s + 1) % n);
            mesh.indices.extend([a, b, b + n, a, b + n, a + n]);
        }
        for s in 1..n - 1 {
            mesh.indices.extend([base + n, base + n + s, base + n + s + 1]);
        }
    }
    mesh
}

/// Turns an object with its children into instance sets, one per mesh, that share the same places: whatever moves a copy
/// of one part moves the others. Returns the objects of the sets.
pub fn from_object(world: &mut World, root: ObjectId, options: InstanceOptions, growth: Option<&Growth>) -> Vec<ObjectId> {
    let home = world.scene.world_matrix(root).inverse();
    let mut queue = vec![root];
    let mut parts = Vec::new();
    while let Some(id) = queue.pop() {
        let Some(o) = world.scene.get(id) else { continue };
        queue.extend_from_slice(o.child_ids());
        if o.mesh.is_some() {
            parts.push((id, home * world.scene.world_matrix(id)));
        }
    }
    let mut made = Vec::new();
    for (id, place) in parts {
        if id != root && !place.abs_diff_eq(Mat4::IDENTITY, 1e-5) {
            // The place of a part inside the object goes into its vertices: a copy only knows its own place.
            let old: Vec<MeshId> = world.scene[id].mesh.into_iter().chain(world.scene[id].lod.iter().map(|l| l.1)).collect();
            let mut moved = old.iter().map(|&m| world.assets.mesh(m).map(|data| data.transformed(&place))).collect::<Vec<_>>().into_iter();
            let mut next = |world: &mut World, old: MeshId| moved.next().flatten().map_or(old, |data| world.assets.add_mesh(data));
            if let Some(mesh) = world.scene[id].mesh {
                world.scene[id].mesh = Some(next(world, mesh));
            }
            for i in 0..world.scene[id].lod.len() {
                let mesh = world.scene[id].lod[i].1;
                world.scene[id].lod[i].1 = next(world, mesh);
            }
        }
        if id != root {
            let _ = world.scene.set_parent(id, Some(root));
            world.scene[id].transform = Default::default();
        }
        // One solid column per copy is enough.
        let options = if made.is_empty() { options } else { InstanceOptions { solid: None, ..options } };
        world.instances.create(id, options, growth.cloned());
        made.push(id);
    }
    made
}

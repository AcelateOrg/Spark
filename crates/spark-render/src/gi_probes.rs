//! Diffuse irradiance probes (`graphics.gi_probes`): light bounced by nearby geometry, including geometry the camera
//! cannot see.
//!
//! Each volume is a 3D grid of probes. Opaque geometry is rasterized into a coarse voxel grid from the objects' world
//! bounds and materials; each probe traces a fixed set of directions (a Fibonacci sphere, so the result does not depend
//! on frame rate or wall clock) through that grid and stores the incoming bounce as L1 spherical harmonics. The
//! irradiance / PI of a surface is `c0 + c1*n.x + c2*n.y + c3*n.z`, which a PBR surface multiplies by its albedo.
//!
//! A DDGI-style depth cube (mean hit distance along each of six directions) is stored next to each probe. A surface
//! farther from a probe than that direction's mean is probably behind an occluder, so its light is weighted down: a
//! bright wall does not leak through the thin wall behind it.
//!
//! Cost is bounded by [`PROBE_BUDGET`]: at most that many probes are traced per frame, from the grid centre outwards,
//! so the probes a camera in the middle samples light up first and a volume of 2197 probes refreshes in about 35 frames.
//! Unchanged volumes stop tracing and uploading when converged. A snapped camera move retains overlapping
//! samples in world space while the newly exposed part streams in. Fixed local boxes (`graphics.gi_volumes`)
//! share the same atlas and tracing budget; the shader blends them only where their bounds overlap.
//! No GPU ray tracing or readback is involved.

mod stream;

use spark_core::gi_bake::{Cell, GiBake, GiStreamStatus, SceneKey};
use spark_core::render::{GiVolumes, RenderSettings};
use spark_core::{Mat4, Scene, Vec3, World, sha256::Sha256};

use crate::DiffuseGi;
use crate::ibl::{f32_to_half, half_to_f32};

/// A probe grid axis never exceeds this many cells, which bounds the GPU texture and the CPU work.
pub(crate) use crate::limits::MAX_PROBE_AXIS;
/// Probes traced per frame. This is the whole per-frame CPU budget of the feature: every probe costs
/// [`DIRECTIONS`] rays, each marching at most [`RAY_RANGE`] metres.
pub(crate) use crate::limits::PROBE_BUDGET;
/// Voxels per axis of the coarse scene, independent of the probe resolution.
const MAX_VOXEL_AXIS: usize = 48;
/// Directions traced per probe: one L1 estimate, so 48 sample points over the sphere are plenty.
const DIRECTIONS: usize = 48;
/// Where a ray leaves the probe, metres.
const RAY_BIAS: f32 = 0.05;
/// Longest ray, metres. Bounce light beyond this is left to the sky / SSGI.
const RAY_RANGE: f32 = 32.0;
/// Samples taken per voxel along a ray: a thin wall always gets at least one sample.
const MARCH_STEPS_PER_CELL: f32 = 3.0;
/// Half extent of the automatic volume around the camera, metres.
const AUTO_EXTENT: f32 = 16.0;
/// Smallest / largest distance between probes, metres.
const MIN_SPACING: f32 = 0.25;
const MAX_SPACING: f32 = 16.0;
/// Distance between probes when the setting is not finite, metres (matches [`spark_core::render::GiProbes`]).
const DEFAULT_SPACING: f32 = 2.0;
/// Smallest voxel, metres: below this a voxel grid is finer than the feature can use.
const MIN_CELL: f32 = 0.05;

/// One probe: L1 irradiance / PI and a six-direction depth cube that says whether a surface is in front of its light.
#[derive(Clone, Copy, Default)]
pub(crate) struct Probe {
    /// `c[0] + c[1] * n.x + c[2] * n.y + c[3] * n.z` is irradiance / PI for normal `n`.
    pub(crate) c: [[f32; 3]; 4],
    /// Mean distance (m) the rays along each ambient-cube direction travelled before they hit geometry
    /// (`+X, -X, +Y, -Y, +Z, -Z`, see [`direction_index`]).
    pub(crate) mean: [f32; 6],
    /// False for a probe that is empty (inside geometry, or not traced yet): it contributes no light.
    pub(crate) valid: bool,
    /// An empty probe inside a wall has already consumed its turn. Do not retry it ahead of new cells.
    gathered: bool,
}

/// A probe grid: `dims` probes per axis, `spacing` metres apart, starting at `min`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Grid {
    pub(crate) min: Vec3,
    pub(crate) spacing: f32,
    pub(crate) dims: [usize; 3],
}

impl Grid {
    pub(crate) fn new(min: Vec3, max: Vec3, spacing: f32) -> Self {
        let spacing = if spacing.is_finite() { spacing.clamp(MIN_SPACING, MAX_SPACING) } else { DEFAULT_SPACING };
        let extent = (max - min).max(Vec3::ZERO);
        let axis = |e: f32| ((e / spacing).floor() as usize).min(MAX_PROBE_AXIS - 1) + 1;
        Self { min, spacing, dims: [axis(extent.x), axis(extent.y), axis(extent.z)] }
    }

    /// Limit the extent *before* placing the lower corner. Clipping a 32 m box from its lower corner
    /// puts the entire grid behind the camera when the author requests 25 cm spacing.
    fn following(camera: Vec3, spacing: f32) -> Self {
        let cells = ((2.0 * AUTO_EXTENT / spacing).floor() as usize).min(MAX_PROBE_AXIS - 1);
        let snapped = (camera / spacing).round() * spacing;
        let center = if snapped.is_finite() { snapped } else { Vec3::ZERO };
        let min = center - Vec3::splat(0.5 * cells as f32 * spacing);
        Self { min, spacing, dims: [cells + 1; 3] }
    }

    pub(crate) fn total(&self) -> usize {
        self.dims[0] * self.dims[1] * self.dims[2]
    }

    pub(crate) fn position(&self, index: usize) -> Vec3 {
        let (x, y, z) = self.xyz(index);
        self.min + Vec3::new(x as f32, y as f32, z as f32) * self.spacing
    }

    fn xyz(&self, index: usize) -> (usize, usize, usize) {
        let x = index % self.dims[0];
        let y = (index / self.dims[0]) % self.dims[1];
        let z = index / (self.dims[0] * self.dims[1]);
        (x, y, z)
    }

    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (z * self.dims[1] + y) * self.dims[0] + x
    }

    /// The upper corner of the actual grid (a `max` that does not land on a probe is rounded down).
    pub(crate) fn max(&self) -> Vec3 {
        self.min
            + Vec3::new(self.dims[0].saturating_sub(1) as f32, self.dims[1].saturating_sub(1) as f32, self.dims[2].saturating_sub(1) as f32)
                * self.spacing
    }
}

/// One static object as the voxelizer sees it: an oriented world AABB and the material it bounces.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VoxelObject {
    pub(crate) min: Vec3,
    pub(crate) max: Vec3,
    /// Linear diffuse colour.
    pub(crate) albedo: [f32; 3],
    /// Linear emitted colour (added to the bounce; an emissive wall tints even in shadow).
    pub(crate) emissive: [f32; 3],
}

/// A coarse voxelization of the scene: what a probe ray hits, and the material at the hit.
pub(crate) struct Voxels {
    min: Vec3,
    cell: f32,
    dims: [usize; 3],
    occupied: Vec<bool>,
    albedo: Vec<[f32; 3]>,
    emissive: Vec<[f32; 3]>,
}

struct Hit {
    distance: f32,
    normal: Vec3,
    albedo: [f32; 3],
    emissive: [f32; 3],
}

impl Voxels {
    pub(crate) fn build(min: Vec3, max: Vec3, objects: &[VoxelObject]) -> Self {
        let extent = (max - min).max(Vec3::splat(MIN_CELL));
        let cell = (extent.x.max(extent.y).max(extent.z) / MAX_VOXEL_AXIS as f32).max(MIN_CELL);
        let dims = [
            ((extent.x / cell).ceil() as usize).clamp(1, MAX_VOXEL_AXIS),
            ((extent.y / cell).ceil() as usize).clamp(1, MAX_VOXEL_AXIS),
            ((extent.z / cell).ceil() as usize).clamp(1, MAX_VOXEL_AXIS),
        ];
        let count = dims[0] * dims[1] * dims[2];
        let mut voxels =
            Self { min, cell, dims, occupied: vec![false; count], albedo: vec![[0.0; 3]; count], emissive: vec![[0.0; 3]; count] };
        voxels.populate(objects);
        voxels
    }

    fn populate(&mut self, objects: &[VoxelObject]) {
        for object in objects {
            self.add(object);
        }
    }

    fn intersects(&self, object: &VoxelObject) -> bool {
        // Only clamp boxes that actually intersect this volume. Otherwise a distant building becomes
        // a phantom wall (and potentially an emitter) on the nearest border of the voxel grid.
        let max = self.min + Vec3::from_array(self.dims.map(|n| n as f32)) * self.cell;
        object.min.is_finite() && object.max.is_finite() && object.max.cmpge(self.min).all() && object.min.cmplt(max).all()
    }

    fn add(&mut self, object: &VoxelObject) {
        if !self.intersects(object) {
            return;
        }
        let cell_of = |p: Vec3, i: usize| {
            let local = (p - self.min) / self.cell;
            let at = local.to_array()[i].floor();
            at.clamp(0.0, self.dims[i] as f32 - 1.0) as usize
        };
        let lo = [cell_of(object.min, 0), cell_of(object.min, 1), cell_of(object.min, 2)];
        let hi = [cell_of(object.max, 0), cell_of(object.max, 1), cell_of(object.max, 2)];
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    let i = (z * self.dims[1] + y) * self.dims[0] + x;
                    self.occupied[i] = true;
                    self.albedo[i] = object.albedo;
                    self.emissive[i] = object.emissive;
                }
            }
        }
    }

    fn index_of(&self, p: Vec3) -> Option<[usize; 3]> {
        let local = (p - self.min) / self.cell;
        // This runs at each ray step. In the half-open grid, truncation is exactly floor.
        // Check before converting so a point just below the lower face never becomes cell 0.
        let inside = |v: f32, axis: usize| v >= 0.0 && v < self.dims[axis] as f32;
        if inside(local.x, 0) && inside(local.y, 1) && inside(local.z, 2) {
            Some([local.x as usize, local.y as usize, local.z as usize])
        } else {
            None
        }
    }

    fn solid(&self, p: Vec3) -> bool {
        self.index_of(p).is_some_and(|[x, y, z]| self.occupied[(z * self.dims[1] + y) * self.dims[0] + x])
    }

    fn is_solid(&self, x: i64, y: i64, z: i64) -> bool {
        if x < 0 || y < 0 || z < 0 || x >= self.dims[0] as i64 || y >= self.dims[1] as i64 || z >= self.dims[2] as i64 {
            return false;
        }
        self.occupied[(z as usize * self.dims[1] + y as usize) * self.dims[0] + x as usize]
    }

    /// The exposed face of a voxel that points most against `dir`: the surface normal a ray entering there sees.
    fn face_normal(&self, x: usize, y: usize, z: usize, dir: Vec3) -> Vec3 {
        let (x, y, z) = (x as i64, y as i64, z as i64);
        let mut best = -dir;
        let mut best_dot = -1.0f32;
        let mut consider = |normal: Vec3, empty: bool| {
            if !empty {
                return;
            }
            let d = (-dir).dot(normal);
            if d > best_dot {
                best_dot = d;
                best = normal;
            }
        };
        consider(Vec3::X, !self.is_solid(x + 1, y, z));
        consider(Vec3::NEG_X, !self.is_solid(x - 1, y, z));
        consider(Vec3::Y, !self.is_solid(x, y + 1, z));
        consider(Vec3::NEG_Y, !self.is_solid(x, y - 1, z));
        consider(Vec3::Z, !self.is_solid(x, y, z + 1));
        consider(Vec3::NEG_Z, !self.is_solid(x, y, z - 1));
        best
    }

    fn trace(&self, origin: Vec3, dir: Vec3, range: f32) -> Option<Hit> {
        let step = self.cell / MARCH_STEPS_PER_CELL;
        let mut t = 0.0;
        while t <= range {
            let p = origin + dir * t;
            if let Some([x, y, z]) = self.index_of(p) {
                let i = (z * self.dims[1] + y) * self.dims[0] + x;
                if self.occupied[i] {
                    return Some(Hit {
                        distance: t,
                        normal: self.face_normal(x, y, z, dir),
                        albedo: self.albedo[i],
                        emissive: self.emissive[i],
                    });
                }
            } else if self.away(p, dir) {
                return None;
            }
            t += step;
        }
        None
    }

    /// Whether a point outside the grid moves further away from it (nothing can be hit behind us).
    fn away(&self, p: Vec3, dir: Vec3) -> bool {
        let center = self.min + Vec3::new(self.dims[0] as f32, self.dims[1] as f32, self.dims[2] as f32) * (self.cell * 0.5);
        (center - p).dot(dir) < 0.0
    }
}

/// A probe grid plus the voxelized scene it gathers from.
pub(crate) struct Volume {
    pub(crate) grid: Grid,
    pub(crate) voxels: Voxels,
    pub(crate) probes: Vec<Probe>,
    /// Probe indices from the grid centre outwards: the first frame budget lights the probes a surface near the middle
    /// of the volume samples, instead of waiting for a round robin that starts at the far corner.
    pub(crate) order: Vec<usize>,
}

impl Volume {
    fn for_grid(grid: Grid, objects: &[VoxelObject]) -> Self {
        let voxels = voxels_around(&grid, objects);
        let probes = vec![Probe::default(); grid.total()];
        let mut volume = Self { grid, voxels, probes, order: Vec::new() };
        // Sort once per volume: the centre is where the camera lives (auto) or the middle of the authored box.
        let centre = grid.min + (grid.max() - grid.min) * 0.5;
        let mut order: Vec<usize> = (0..volume.probes.len()).collect();
        // A camera snap creates a new grid. Evaluate the distance only once per probe;
        // the stable sort keeps the same index tie-break as (distance, index).
        order.sort_by_cached_key(|&i| grid.position(i).distance_squared(centre).to_bits());
        volume.order = order;
        volume
    }

    /// Keep only samples at the same world positions. Newly exposed and not-yet-gathered cells
    /// precede reused samples, still centre first, so repeated short moves make forward progress.
    fn inherit(&mut self, old: &Self) {
        let grid = self.grid;
        if grid.spacing != old.grid.spacing {
            return;
        }
        let shift = (grid.min - old.grid.min) / grid.spacing;
        if !shift.is_finite() || (shift - shift.round()).abs().max_element() > 0.001 || shift.abs().max_element() >= MAX_PROBE_AXIS as f32 {
            return;
        }
        let [dx, dy, dz] = shift.round().as_ivec3().to_array();
        let [nx, ny, nz] = old.grid.dims;
        for (index, probe) in self.probes.iter_mut().enumerate() {
            let (x, y, z) = grid.xyz(index);
            let (x, y, z) = ((x as i32 + dx) as usize, (y as i32 + dy) as usize, (z as i32 + dz) as usize);
            if x < nx && y < ny && z < nz {
                *probe = old.probes[old.grid.index(x, y, z)];
            }
        }
        self.order.sort_by_key(|&i| self.probes[i].gathered);
    }

    /// Rebuilds only the voxels (geometry moved); the traced probe values stay until the budget refreshes them.
    pub(crate) fn rebuild(&mut self, objects: &[VoxelObject]) {
        // The grid hasn't moved. Reuse its buffers and reset occupancy only. Each new
        // occupant writes both colors; trace never reads either from an empty voxel.
        self.voxels.occupied.fill(false);
        self.voxels.populate(objects);
    }

    /// Traces probe `index`. `sun_dir` is the direction the sun light travels; `sun_color` its linear radiance.
    pub(crate) fn compute(&mut self, index: usize, sun_dir: Vec3, sun_color: [f32; 3]) {
        if index >= self.probes.len() {
            return;
        }
        let position = self.grid.position(index);
        self.probes[index] = compute_probe(&self.voxels, position, sun_dir, sun_color);
    }

    /// Traces every probe for offline export without a GPU.
    pub(crate) fn compute_all(&mut self, sun_dir: Vec3, sun_color: [f32; 3]) {
        for i in 0..self.probes.len() {
            self.compute(i, sun_dir, sun_color);
        }
    }
}

/// Index of the ambient-cube direction closest to `v`: `+X, -X, +Y, -Y, +Z, -Z`.
fn direction_index(v: Vec3) -> usize {
    let (x, y, z) = (v.x.abs(), v.y.abs(), v.z.abs());
    if x >= y && x >= z {
        usize::from(v.x < 0.0)
    } else if y >= z {
        2 + usize::from(v.y < 0.0)
    } else {
        4 + usize::from(v.z < 0.0)
    }
}

fn compute_probe(voxels: &Voxels, position: Vec3, sun_dir: Vec3, sun_color: [f32; 3]) -> Probe {
    // A probe inside geometry would see its own walls at zero distance and leak; it is simply empty.
    if voxels.solid(position) {
        return Probe { gathered: true, ..Default::default() };
    }
    let mut c = [[0.0f32; 3]; 4];
    let (mut sum, mut hits) = ([0.0f32; 6], [0u32; 6]);
    for &(dir, bucket) in PROBE_RAYS.iter() {
        let Some(hit) = voxels.trace(position + dir * RAY_BIAS, dir, RAY_RANGE - RAY_BIAS) else { continue };
        let distance = hit.distance + RAY_BIAS;
        let n_dot_l = hit.normal.dot(-sun_dir).max(0.0);
        let radiance: [f32; 3] = std::array::from_fn(|ch| hit.albedo[ch] * sun_color[ch] * n_dot_l + hit.emissive[ch]);
        for ch in 0..3 {
            c[0][ch] += radiance[ch];
            c[1][ch] += radiance[ch] * dir.x;
            c[2][ch] += radiance[ch] * dir.y;
            c[3][ch] += radiance[ch] * dir.z;
        }
        sum[bucket] += distance;
        hits[bucket] += 1;
    }
    let n = DIRECTIONS as f32;
    // E/π of an L1 fit: c0 = mean(L), c1..c3 = 2 * mean(L * direction).
    let band = [1.0f32 / n, 2.0 / n, 2.0 / n, 2.0 / n];
    for (row, factor) in c.iter_mut().zip(band) {
        for value in row.iter_mut() {
            *value *= factor;
        }
    }
    // A direction with no hit looks at open space, so nothing there can be behind an occluder.
    let mean = std::array::from_fn(|i| if hits[i] == 0 { RAY_RANGE } else { sum[i] / hits[i] as f32 });
    Probe { c, mean, valid: true, gathered: true }
}

/// Direction and depth bucket are invariant across probes, camera positions and bakes.
static PROBE_RAYS: std::sync::LazyLock<[(Vec3, usize); DIRECTIONS]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|i| {
        let dir = fibonacci(i, DIRECTIONS);
        (dir, direction_index(dir))
    })
});

/// A deterministic point on the unit sphere (Fibonacci / golden-angle distribution).
fn fibonacci(i: usize, n: usize) -> Vec3 {
    let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
    let r = (1.0 - y * y).max(0.0).sqrt();
    let phi = i as f32 * std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
    Vec3::new(r * phi.cos(), y, r * phi.sin())
}

// ─── GPU side ────────────────────────────────────────────────

/// Group-0 binding of the probe texture (next to the screen-space GI at 15 and glass at 16).
pub(crate) use crate::limits::PROBES_BINDING;
/// Texels per probe in z: (c0, mean+X), (c1, mean-X), (c2, mean+Y), (c3, mean-Y), (mean+Z, mean-Z, valid, -).
const TEXELS_PER_PROBE: usize = 5;
/// Packed texture size: a fixed axis so the bind group never changes. The shader clamps to the active grid.
const TEXTURE_AXIS: usize = MAX_PROBE_AXIS;

/// How the CPU texture is laid out for `queue.write_texture`: width 32 * 8 bytes = 256, the copy alignment.
const _: () = assert!(TEXTURE_AXIS * 8 == 256, "the probe texture copy must be 256-byte row aligned");

/// Fixed box locations for the fragment shader. The main frame block is already 4096 bytes;
/// this small uniform uses no additional sampled texture or storage-buffer slot.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct BoxRecord {
    min_strength: [f32; 4],
    counts_spacing: [f32; 4],
    max_offset: [f32; 4],
}

const BOXES: usize = GiVolumes::MAX_VOLUMES;
pub(crate) const BOX_BYTES: u64 = std::mem::size_of::<[BoxRecord; BOXES]>() as u64;
pub(crate) use crate::limits::GI_BOXES_BINDING;

struct Resident {
    volume: Volume,
    /// Next probe to trace and remaining work before this box can sleep.
    next: usize,
    remaining: usize,
    scene_key: u64,
    sunlight: (Vec3, [f32; 3]),
    /// Consider a cache once on admission or replacement. Never hash an animated scene
    /// cryptographically on each frame: subsequent edits use the ordinary live refresh budget.
    checked_bake: Option<[u8; 32]>,
    request: Option<stream::Request>,
}

impl Resident {
    fn new(grid: Grid, objects: &[VoxelObject], sunlight: (Vec3, [f32; 3])) -> Self {
        let volume = Volume::for_grid(grid, objects);
        let scene_key = objects_hash(objects, &volume.voxels);
        Self { volume, next: 0, remaining: grid.total(), scene_key, sunlight, checked_bake: None, request: None }
    }

    fn seed(&mut self, bake: Option<&GiBake>, objects: &[VoxelObject]) -> bool {
        let stamp = bake.map(GiBake::digest);
        if self.checked_bake == stamp {
            return false;
        }
        self.checked_bake = stamp;
        let Some(bake) = bake else { return false };
        let key = bake_key(&self.volume, objects, self.sunlight);
        let Some(cells) = bake.lookup(&key, self.volume.probes.len()) else { return false };
        for (probe, cell) in self.volume.probes.iter_mut().zip(cells) {
            *probe = unpack_probe(cell);
        }
        self.remaining = 0;
        self.next = 0;
        true
    }

    fn refresh(&mut self, objects: &[VoxelObject], sunlight: (Vec3, [f32; 3])) {
        // Only geometry touching this voxel grid can wake its probes. A moving actor in another
        // room must not put every box back on the tracing queue.
        let key = objects_hash(objects, &self.volume.voxels);
        if key != self.scene_key {
            self.volume.rebuild(objects);
        }
        if key != self.scene_key || self.sunlight != sunlight {
            // Cancel before polling, even when the previous generation has already replied.
            if let Some(request) = &mut self.request {
                request.invalidate();
            }
            // Keep the cursor moving, even when the sun moves every frame.
            self.remaining = self.volume.grid.total();
            self.scene_key = key;
            self.sunlight = sunlight;
        }
    }

    fn needs_trace(&self) -> bool {
        self.remaining > 0 && !self.request.as_ref().is_some_and(stream::Request::applying)
    }

    fn trace(&mut self, bytes: &mut [u8], offset: usize, dirty: &mut DirtyPages) {
        let index = self.volume.order[self.next];
        self.next = (self.next + 1) % self.volume.grid.total();
        self.volume.compute(index, self.sunlight.0, self.sunlight.1);
        if write_probe(bytes, offset + index, &self.volume.probes[index]) {
            dirty.mark(offset + index);
        }
        self.remaining -= 1;
    }
}

/// One fixed-size GPU atlas for both the legacy grid and the local volumes. Offsets are linear
/// probe indices, not texture coordinates, so even small or narrow rooms share the same pages.
pub(crate) struct GiProbes {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    boxes: wgpu::Buffer,
    bytes: Vec<u8>,
    residents: [Option<Resident>; BOXES],
    stream: stream::Worker,
    records: [BoxRecord; BOXES],
    /// Zero for the legacy, unbounded grid as well as when off.
    pub(crate) box_count: u32,
    /// Fair across boxes, including when a small box finishes in the middle of a frame.
    cursor: usize,
    last_frame: Option<u64>,
}

impl GiProbes {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark gi probes"),
            size: wgpu::Extent3d {
                width: TEXTURE_AXIS as u32,
                height: TEXTURE_AXIS as u32,
                depth_or_array_layers: (TEXTURE_AXIS * TEXELS_PER_PROBE) as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let boxes = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark diffuse GI volumes"),
            size: BOX_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            texture,
            view,
            boxes,
            bytes: vec![0; GiVolumes::CAPACITY * TEXELS_PER_PROBE * 8],
            residents: Default::default(),
            stream: Default::default(),
            records: Default::default(),
            box_count: 0,
            cursor: 0,
            last_frame: None,
        }
    }

    pub(crate) fn bindings(&self) -> (&wgpu::TextureView, &wgpu::Buffer) {
        (&self.view, &self.boxes)
    }

    /// The public single-grid fields stay zero in local mode, including during reflection capture.
    pub(crate) fn frame_params(&self) -> ([f32; 4], [f32; 4]) {
        if self.box_count != 0 {
            return ([0.0; 4], [0.0; 4]);
        }
        (self.records[0].min_strength, self.records[0].counts_spacing)
    }

    /// The light the probes gathered moves with the world.
    pub(crate) fn shift(&mut self, by: Vec3) {
        for resident in self.residents.iter_mut().flatten() {
            resident.volume.grid.min += by;
            resident.volume.voxels.min += by;
        }
    }

    pub(crate) fn level_changed(&mut self) {
        self.off();
        self.last_frame = None;
        self.stream.level_changed();
    }

    pub(crate) fn off(&mut self) {
        self.stream.bind(None, &mut self.residents);
        if self.records[0].min_strength[3] == 0.0 {
            return;
        }
        self.records = Default::default();
        self.residents = Default::default();
        self.box_count = 0;
        self.cursor = 0;
    }

    /// Reconcile by grid, not slot. Reordering the rooms or removing an earlier one re-packs
    /// already gathered samples rather than re-tracing them or showing the old occupant's light.
    #[allow(clippy::too_many_arguments)] // scene facts already available at the caller
    pub(crate) fn sync(
        &mut self,
        queue: &wgpu::Queue,
        settings: &RenderSettings,
        frame: u64,
        camera: Vec3,
        objects: &[VoxelObject],
        sun_dir: Vec3,
        sun_color: [f32; 3],
    ) -> DiffuseGi {
        let mut stats = DiffuseGi::default();
        let local = !settings.gi_volumes.as_slice().is_empty();
        let requested = if local { settings.gi_volumes.as_slice() } else { settings.gi_probes.as_slice() };
        self.stream.bind(settings.gi_stream.as_ref(), &mut self.residents);
        let mut slots = [0; BOXES];
        let mut statuses = [GiStreamStatus::Idle; BOXES];
        let mut uploads: [Option<stream::Upload>; BOXES] = Default::default();
        let mut old = std::mem::take(&mut self.residents);
        let mut records = [BoxRecord::default(); BOXES];
        let mut total = 0;
        let mut count = 0;
        let mut repack = [false; BOXES];
        let sunlight = (sun_dir, sun_color);
        for (slot, b) in requested.iter().enumerate() {
            let strength = if b.strength.is_finite() { b.strength.clamp(0.0, 1.0) } else { 1.0 };
            if strength <= 0.0 {
                continue;
            }
            let spacing = if b.spacing.is_finite() { b.spacing.clamp(MIN_SPACING, MAX_SPACING) } else { DEFAULT_SPACING };
            let grid = if b.auto {
                Grid::following(camera, spacing)
            } else {
                let lo = if b.min.is_finite() { b.min } else { Vec3::splat(-AUTO_EXTENT) };
                let hi = if b.max.is_finite() { b.max } else { Vec3::splat(AUTO_EXTENT) };
                Grid::new(lo, hi, spacing)
            };
            let record = BoxRecord {
                min_strength: grid.min.extend(strength).to_array(),
                counts_spacing: [grid.dims[0] as f32, grid.dims[1] as f32, grid.dims[2] as f32, grid.spacing],
                max_offset: (if local { b.max } else { grid.max() }).extend(total as f32).to_array(),
            };
            let existing = old.iter().position(|v| v.as_ref().is_some_and(|r| r.volume.grid == grid));
            let resident = if let Some(slot) = existing {
                repack[count] = self.records[slot].max_offset[3] != total as f32;
                let mut resident = old[slot].take().expect("matched resident grid");
                resident.refresh(objects, sunlight);
                resident
            } else {
                repack[count] = true;
                let mut resident = Resident::new(grid, objects, sunlight);
                if b.auto
                    && self.box_count == 0
                    && let Some(previous) = &old[0]
                {
                    resident.volume.inherit(&previous.volume);
                }
                resident
            };
            slots[count] = slot;
            self.residents[count] = Some(resident);
            records[count] = record;
            total += grid.total();
            count += 1;
        }
        drop(old); // cancel evicted rooms before reusing the queue
        if count == 0 {
            self.off();
            return stats;
        }
        // Only the scheduling order changes. Keep the shader atlas dense and stable, and the
        // script's paths and status in authored slot order, even when a room is muted.
        let mut order = std::array::from_fn::<_, BOXES, _>(|i| i);
        if settings.gi_stream.is_some() && camera.is_finite() {
            order[..count].sort_unstable_by_key(|&i| {
                let record = records[i];
                let lo = Vec3::from_slice(&record.min_strength);
                let hi = Vec3::from_slice(&record.max_offset);
                let distance = camera.distance_squared(camera.clamp(lo, hi));
                (distance.to_bits(), slots[i])
            });
        }
        let before = self.stream.begin_frame(frame);
        for &index in &order[..count] {
            let slot = slots[index];
            let auto = requested[slot].auto;
            let resident = self.residents[index].as_mut().expect("active resident");
            if !auto && let Some((status, upload)) = self.stream.poll(slot, resident, objects) {
                statuses[slot] = status;
                uploads[index] = upload;
            } else {
                resident.request = None;
                repack[index] |= resident.seed(settings.gi_bake.as_ref().filter(|_| !auto), objects);
            }
        }
        self.stream.record(before, &mut stats);
        if local && (self.box_count != count as u32 || self.records != records) {
            queue.write_buffer(&self.boxes, 0, bytemuck::cast_slice(&records));
        }
        self.records = records;
        self.box_count = if local { count as u32 } else { 0 };
        let mut dirty = DirtyPages::default();
        for (index, upload) in uploads.into_iter().enumerate().take(count) {
            let offset = records[index].max_offset[3] as usize;
            if repack[index] {
                // A moved room can already have a streamed prefix. Reconcile its entire span
                // from the CPU mirror (including empty cells), never the settled neighbours.
                // Unused tail cells are inaccessible and reconciled on the next admission.
                let resident = self.residents[index].as_ref().expect("active resident");
                for (i, probe) in resident.volume.probes.iter().enumerate() {
                    if write_probe(&mut self.bytes, offset + i, probe) {
                        dirty.mark(offset + i);
                    }
                }
            } else if let Some(upload) = upload {
                upload.apply(&mut self.bytes, offset, &mut dirty);
            }
        }
        // Exactly one shared frame budget, even if a screenshot or second view draws again.
        let mut traced = 0;
        if self.last_frame != Some(frame) {
            while traced < PROBE_BUDGET {
                let slot =
                    (0..count).map(|i| (self.cursor + i) % count).find(|&i| self.residents[i].as_ref().is_some_and(Resident::needs_trace));
                let Some(slot) = slot else { break };
                self.residents[slot].as_mut().expect("active resident").trace(
                    &mut self.bytes,
                    records[slot].max_offset[3] as usize,
                    &mut dirty,
                );
                self.cursor = (slot + 1) % count;
                traced += 1;
            }
        }
        if traced > 0 {
            self.last_frame = Some(frame);
        }
        stats.volumes = count as u32;
        stats.probes = total as u32;
        stats.traced = traced as u32;
        stats.remaining = self.residents.iter().flatten().map(|r| r.remaining as u32).sum();
        for pages in dirty.runs() {
            let bytes = &self.bytes[pages.start * PAGE_BYTES..pages.end * PAGE_BYTES];
            write_texture(queue, &self.texture, pages.start, bytes);
            stats.atlas_upload_bytes += bytes.len() as u64;
        }
        if let Some(plan) = &settings.gi_stream {
            plan.publish(statuses);
        }
        stats
    }
}

/// The live and offline paths see exactly the same world transforms, inherited visibility,
/// opaque bounds and linear radiance. Do not cull by camera or use a renderer-specific mesh cache.
pub(crate) fn voxel_objects(scene: &Scene, mats: &[Mat4], vis: &[bool]) -> Vec<VoxelObject> {
    let mut objects = Vec::new();
    for (id, obj) in scene.iter() {
        let i = id.index() as usize;
        if obj.mesh.is_none() || !vis[i] || obj.material.is_transparent() {
            continue;
        }
        let bounds = obj.local_bounds();
        if bounds.is_empty() {
            continue;
        }
        let (min, max) = world_bounds(&mats[i], bounds.min, bounds.max);
        let color = obj.material.color.to_linear();
        let emit = if obj.material.unlit { color } else { obj.material.emissive.to_linear() };
        objects.push(VoxelObject { min, max, albedo: [color[0], color[1], color[2]], emissive: [emit[0], emit[1], emit[2]] });
    }
    objects
}

/// Hash actual inputs, not asset ids or frame numbers. Preserve object order: the last overlapping
/// box wins in the voxelizer. Strength and a fractional remainder beyond the last probe are applied
/// by the shader only. Change the domain tag whenever tracing or radiance semantics change.
fn bake_key(volume: &Volume, objects: &[VoxelObject], (direction, color): (Vec3, [f32; 3])) -> SceneKey {
    let mut hash = Sha256::new();
    hash.update(b"spark/gi/fibonacci48/l1-depth/v1");
    let grid = volume.grid;
    for count in grid.dims {
        hash.update(&(count as u32).to_le_bytes());
    }
    let mut vector = |v: [f32; 3]| {
        for component in v {
            hash.update(&component.to_le_bytes());
        }
    };
    vector(grid.min.to_array());
    vector([grid.spacing, RAY_RANGE, RAY_BIAS]);
    vector(direction.to_array());
    vector(color);
    for object in objects.iter().filter(|o| volume.voxels.intersects(o)) {
        vector(object.min.to_array());
        vector(object.max.to_array());
        vector(object.albedo);
        vector(object.emissive);
    }
    hash.finalize()
}

/// Trace the authored fixed volumes completely on the CPU. Ignores any previously loaded cache.
/// An automatic camera-following grid has no stable position to export.
pub fn bake_gi(world: &World, name: &str) -> Result<GiBake, String> {
    bake_rooms(world, name, None)
}

/// Trace just the one-based authored slot, irrespective of its current blend strength.
/// The result is a normal v1 cache usable by both the streaming and synchronous paths.
pub fn bake_gi_room(world: &World, name: &str, room: usize) -> Result<GiBake, String> {
    bake_rooms(world, name, Some(room))
}

fn bake_rooms(world: &World, name: &str, room: Option<usize>) -> Result<GiBake, String> {
    let settings = &world.render;
    let boxes = if settings.gi_volumes.as_slice().is_empty() { settings.gi_probes.as_slice() } else { settings.gi_volumes.as_slice() };
    if boxes.is_empty() || boxes.iter().any(|b| b.auto) {
        return Err("set graphics.gi_volumes or a fixed graphics.gi_probes grid before baking".into());
    }
    // Validate Rust-authored legacy bounds as strictly as new multi-box layouts.
    GiVolumes::new(boxes.to_vec())?;
    let boxes = if let Some(room) = room {
        if !(1..=boxes.len()).contains(&room) {
            return Err(format!("GI room {room} is out of range; the scene has {} fixed volumes", boxes.len()));
        }
        &boxes[room - 1..room]
    } else {
        boxes
    };
    let mut mats = Vec::new();
    let mut vis = Vec::new();
    world.scene.compute_world_transforms(world.time.alpha(), &mut mats, &mut vis);
    let objects = voxel_objects(&world.scene, &mats, &vis);
    let sun = &world.scene.sun;
    let color = sun.color.to_linear();
    let direction = sun.direction.normalize_or(Vec3::NEG_Y);
    let radiance = std::array::from_fn(|i| color[i] * sun.intensity);
    let mut entries = Vec::new();
    for b in boxes {
        let mut volume = Volume::for_grid(Grid::new(b.min, b.max, b.spacing), &objects);
        let key = bake_key(&volume, &objects, (direction, radiance));
        if entries.iter().any(|(k, _)| k == &key) {
            continue;
        }
        volume.compute_all(direction, radiance);
        entries.push((key, volume.probes.iter().map(pack_probe).collect()));
    }
    GiBake::encode(name, &entries)
}

/// The voxels reach two probe spacings beyond the grid, so a wall on the boundary still bounces.
fn voxels_around(grid: &Grid, objects: &[VoxelObject]) -> Voxels {
    let pad = Vec3::splat(grid.spacing * 2.0);
    Voxels::build(grid.min - pad, grid.max() + pad, objects)
}

fn objects_hash(objects: &[VoxelObject], voxels: &Voxels) -> u64 {
    // FNV-1a over the bounds and the materials the voxels are built from.
    fn mix(h: &mut u64, bits: u64) {
        *h ^= bits;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn f(h: &mut u64, v: f32) {
        mix(h, u64::from(v.to_bits()));
    }
    let mut h = 0x8422_2325_cbf2_9ce4u64;
    for o in objects.iter().filter(|o| voxels.intersects(o)) {
        for v in [o.min.x, o.min.y, o.min.z, o.max.x, o.max.y, o.max.z] {
            f(&mut h, v);
        }
        for v in o.albedo.iter().chain(o.emissive.iter()) {
            f(&mut h, *v);
        }
    }
    h
}

const PAGE_CELLS: usize = TEXTURE_AXIS * TEXTURE_AXIS;
const PAGE_BYTES: usize = PAGE_CELLS * TEXELS_PER_PROBE * 8;
const _: () = assert!(PAGE_BYTES * TEXTURE_AXIS == DiffuseGi::ATLAS_BYTES);

/// One bit of damage per five complete z planes. Adjacent pages share a single host write;
/// a changed probe in the final room never causes an upload of every room in front of it.
#[derive(Default)]
struct DirtyPages([bool; TEXTURE_AXIS]);

impl DirtyPages {
    fn mark(&mut self, cell: usize) {
        self.0[cell / PAGE_CELLS] = true;
    }

    fn runs(&self) -> impl Iterator<Item = std::ops::Range<usize>> {
        let mut at = 0;
        std::iter::from_fn(move || {
            let first = at + self.0[at..].iter().position(|&dirty| dirty)?;
            at = first + self.0[first..].iter().take_while(|&&dirty| dirty).count();
            Some(first..at)
        })
    }
}

fn pack_probe(probe: &Probe) -> Cell {
    let texels = [
        [probe.c[0][0], probe.c[0][1], probe.c[0][2], probe.mean[0]],
        [probe.c[1][0], probe.c[1][1], probe.c[1][2], probe.mean[1]],
        [probe.c[2][0], probe.c[2][1], probe.c[2][2], probe.mean[2]],
        [probe.c[3][0], probe.c[3][1], probe.c[3][2], probe.mean[3]],
        [probe.mean[4], probe.mean[5], if probe.valid { 1.0 } else { 0.0 }, 0.0],
    ];
    let mut cell = [0; spark_core::gi_bake::CELL_BYTES];
    for (word, &value) in cell.as_chunks_mut::<2>().0.iter_mut().zip(texels.as_flattened()) {
        *word = f32_to_half(value).to_le_bytes();
    }
    cell
}

fn unpack_probe(cell: &Cell) -> Probe {
    let words = cell.as_chunks::<2>().0;
    let channel = |i: usize| half_to_f32(u16::from_le_bytes(words[i]));
    Probe {
        c: std::array::from_fn(|i| std::array::from_fn(|k| channel(i * 4 + k))),
        mean: [3, 7, 11, 15, 16, 17].map(channel),
        valid: channel(18) == 1.0,
        gathered: true,
    }
}

fn texel_offset(index: usize, plane: usize) -> usize {
    let page = index / PAGE_CELLS;
    let xy = index % PAGE_CELLS;
    ((page * TEXELS_PER_PROBE + plane) * PAGE_CELLS + xy) * 8
}

fn write_probe(bytes: &mut [u8], index: usize, probe: &Probe) -> bool {
    let cell = if probe.valid { pack_probe(probe) } else { [0; spark_core::gi_bake::CELL_BYTES] };
    let mut changed = false;
    for (k, texel) in cell.as_chunks::<8>().0.iter().enumerate() {
        let at = texel_offset(index, k);
        if bytes[at..at + 8] != *texel {
            bytes[at..at + 8].copy_from_slice(texel);
            changed = true;
        }
    }
    changed
}

/// Keep the uploaded slice height identical to the CPU pitch. A padded sub-box loses probe planes
/// on D3D12 (visible in gi-probes). No upload is needed after convergence.
fn write_texture(queue: &wgpu::Queue, texture: &wgpu::Texture, first_page: usize, bytes: &[u8]) {
    let origin = wgpu::Origin3d { x: 0, y: 0, z: (first_page * TEXELS_PER_PROBE) as u32 };
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some((TEXTURE_AXIS * 8) as u32),
            rows_per_image: Some(TEXTURE_AXIS as u32),
        },
        wgpu::Extent3d { depth_or_array_layers: (bytes.len() / (PAGE_CELLS * 8)) as u32, ..texture.size() },
    );
}

/// World-space AABB of a local `bounds` under `model`.
pub(crate) fn world_bounds(model: &Mat4, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for i in 0..8 {
        let c = Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        );
        let p = model.transform_point3(c);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    (lo, hi)
}

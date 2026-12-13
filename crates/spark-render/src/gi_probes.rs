//! Diffuse irradiance probes (`graphics.gi_probes`): light bounced by nearby geometry, including geometry the camera
//! cannot see.
//!
//! The volume is a 3D grid of probes. Static geometry is rasterized into a coarse voxel grid from the objects' world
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
//! samples in world space while the newly exposed part streams in. No GPU ray tracing or readback is involved.

use spark_core::{Mat4, Vec3};

use crate::ibl::f32_to_half;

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
/// Width of a direction's depth moment relative to its mean, for the visibility falloff (mirrors `sky.wgsl`).
/// Only the CPU mirror of the shader (`Volume::sample`) uses it; the GPU samples `PROBE_DEPTH_SPREAD` in the WGSL.
#[cfg(test)]
const DEPTH_SPREAD: f32 = 0.25;
/// Smallest spread of a depth moment, metres (CPU mirror only, like [`DEPTH_SPREAD`]).
#[cfg(test)]
const MIN_DEPTH_SPREAD: f32 = 0.05;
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

impl Probe {
    /// Irradiance / PI for normal `n`.
    #[cfg(test)]
    pub(crate) fn irradiance(&self, n: Vec3) -> [f32; 3] {
        if !self.valid {
            return [0.0; 3];
        }
        std::array::from_fn(|ch| (self.c[0][ch] + self.c[1][ch] * n.x + self.c[2][ch] * n.y + self.c[3][ch] * n.z).max(0.0))
    }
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
        for object in objects {
            voxels.add(object);
        }
        voxels
    }

    fn add(&mut self, object: &VoxelObject) {
        // Only clamp boxes that actually intersect this volume. Otherwise a distant building becomes
        // a phantom wall (and potentially an emitter) on the nearest border of the voxel grid.
        let max = self.min + Vec3::from_array(self.dims.map(|n| n as f32)) * self.cell;
        if !object.min.is_finite() || !object.max.is_finite() || object.max.cmplt(self.min).any() || object.min.cmpge(max).any() {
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
        let at = [local.x.floor(), local.y.floor(), local.z.floor()];
        if at.iter().enumerate().any(|(i, v)| *v < 0.0 || *v >= self.dims[i] as f32) {
            return None;
        }
        Some([at[0] as usize, at[1] as usize, at[2] as usize])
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
    #[cfg(test)]
    pub(crate) fn new(min: Vec3, max: Vec3, spacing: f32, objects: &[VoxelObject]) -> Self {
        Self::for_grid(Grid::new(min, max, spacing), objects)
    }

    fn for_grid(grid: Grid, objects: &[VoxelObject]) -> Self {
        let voxels = voxels_around(&grid, objects);
        let probes = vec![Probe::default(); grid.total()];
        let mut volume = Self { grid, voxels, probes, order: Vec::new() };
        // Sort once per volume: the centre is where the camera lives (auto) or the middle of the authored box.
        let centre = grid.min + (grid.max() - grid.min) * 0.5;
        let mut order: Vec<usize> = (0..volume.probes.len()).collect();
        order.sort_unstable_by_key(|&i| (grid.position(i).distance_squared(centre).to_bits(), i));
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
        self.voxels = voxels_around(&self.grid, objects);
    }

    /// Traces probe `index`. `sun_dir` is the direction the sun light travels; `sun_color` its linear radiance.
    pub(crate) fn compute(&mut self, index: usize, sun_dir: Vec3, sun_color: [f32; 3]) {
        if index >= self.probes.len() {
            return;
        }
        let position = self.grid.position(index);
        self.probes[index] = compute_probe(&self.voxels, position, sun_dir, sun_color);
    }

    /// Traces every probe (tests and a scene that wants the whole volume at once).
    #[cfg(test)]
    pub(crate) fn compute_all(&mut self, sun_dir: Vec3, sun_color: [f32; 3]) {
        for i in 0..self.probes.len() {
            self.compute(i, sun_dir, sun_color);
        }
    }

    /// Trilinear sample with the visibility weight, mirroring `probe_irradiance` in `sky.wgsl`: rgb = irradiance / PI,
    /// a = share of the eight probes that are valid and visible.
    #[cfg(test)]
    pub(crate) fn sample(&self, position: Vec3, n: Vec3) -> [f32; 4] {
        let dims = self.grid.dims;
        let last = Vec3::new(dims[0].saturating_sub(1) as f32, dims[1].saturating_sub(1) as f32, dims[2].saturating_sub(1) as f32);
        let p = ((position - self.grid.min) / self.grid.spacing).clamp(Vec3::ZERO, last);
        let base = [p.x.floor() as usize, p.y.floor() as usize, p.z.floor() as usize];
        let next = [(base[0] + 1).min(dims[0] - 1), (base[1] + 1).min(dims[1] - 1), (base[2] + 1).min(dims[2] - 1)];
        let f = p - Vec3::new(base[0] as f32, base[1] as f32, base[2] as f32);
        let frac = [f.x, f.y, f.z];
        let mut sum = [0.0f32; 3];
        let mut weight = 0.0;
        for k in 0..8usize {
            let use_axis = [k & 1 != 0, k & 2 != 0, k & 4 != 0];
            let at = [
                if use_axis[0] { next[0] } else { base[0] },
                if use_axis[1] { next[1] } else { base[1] },
                if use_axis[2] { next[2] } else { base[2] },
            ];
            let trilinear = (0..3).map(|axis| if use_axis[axis] { frac[axis] } else { 1.0 - frac[axis] }).product::<f32>();
            let i = self.grid.index(at[0], at[1], at[2]);
            let probe = &self.probes[i];
            if !probe.valid {
                continue;
            }
            let to_surface = position - self.grid.position(i);
            let w = trilinear * visibility(probe.mean[direction_index(to_surface)], to_surface.length());
            let light = probe.irradiance(n);
            for ch in 0..3 {
                sum[ch] += light[ch] * w;
            }
            weight += w;
        }
        if weight <= 1e-4 {
            return [0.0; 4];
        }
        [sum[0] / weight, sum[1] / weight, sum[2] / weight, weight.min(1.0)]
    }
}

/// DDGI-style Chebyshev visibility: 1 up to the mean hit distance along that direction, then a soft falloff by the
/// depth spread.
#[cfg(test)]
pub(crate) fn visibility(mean: f32, distance: f32) -> f32 {
    if mean <= 0.0 {
        return 0.0;
    }
    if distance <= mean {
        return 1.0;
    }
    let spread = (mean * DEPTH_SPREAD).max(MIN_DEPTH_SPREAD);
    let variance = spread * spread;
    let d = distance - mean;
    variance / (variance + d * d)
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
    for i in 0..DIRECTIONS {
        let dir = fibonacci(i, DIRECTIONS);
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
        let bucket = direction_index(dir);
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

/// The GPU probe texture and the CPU volume behind it.
pub(crate) struct GiProbes {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Half-float bytes of the packed texture (five texels per probe).
    bytes: Vec<u8>,
    volume: Option<Volume>,
    /// Next probe to trace, round robin.
    next: usize,
    /// Number of probes left before the current geometry and sunlight are fully represented.
    remaining: usize,
    sunlight: Option<(Vec3, [f32; 3])>,
    /// Hash of the geometry and materials the voxels were built from (probes survive a scene-only change).
    scene_key: Option<u64>,
    /// Honest state for the frame block: false = the grid is off.
    enabled: bool,
    /// How much of the gathered bounce is added (the settings' strength, 0 while off).
    strength: f32,
    /// Frame of the last trace: a screenshot of the same frame must not advance the round robin.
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
        let cells = TEXTURE_AXIS * TEXTURE_AXIS * TEXTURE_AXIS * TEXELS_PER_PROBE;
        Self {
            texture,
            view,
            bytes: vec![0; cells * 8],
            volume: None,
            next: 0,
            remaining: 0,
            sunlight: None,
            scene_key: None,
            enabled: false,
            strength: 0.0,
            last_frame: None,
        }
    }

    pub(crate) fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// The frame block: xyz = grid minimum, w = strength; xyz = probe counts, w = spacing.
    pub(crate) fn frame_params(&self) -> ([f32; 4], [f32; 4]) {
        match &self.volume {
            Some(volume) if self.enabled => {
                let grid = volume.grid;
                (
                    [grid.min.x, grid.min.y, grid.min.z, self.strength],
                    [grid.dims[0] as f32, grid.dims[1] as f32, grid.dims[2] as f32, grid.spacing],
                )
            }
            _ => ([0.0; 4], [0.0; 4]),
        }
    }

    /// A level may reuse the same grid and frame counter, but never the previous level's light.
    /// Invalidate even while the effect is off: the next sync clears the texture before sampling.
    pub(crate) fn level_changed(&mut self) {
        self.off();
        self.volume = None;
    }

    #[cfg(test)]
    pub(crate) fn sample(&self, position: Vec3, normal: Vec3) -> [f32; 4] {
        self.volume.as_ref().expect("GI volume").sample(position, normal)
    }

    /// Stops sampling the grid (the texture keeps its last values, the shader ignores it).
    pub(crate) fn off(&mut self) {
        self.enabled = false;
        self.strength = 0.0;
        self.last_frame = None;
    }

    /// Updates the volume for this frame: rebuilds the voxels when the scene or the grid changed, then traces the
    /// per-frame probe budget. `objects` are the world-space bounds/materials of the visible scene.
    #[allow(clippy::too_many_arguments)] // the scene facts are distinct inputs and the caller already has them
    pub(crate) fn sync(
        &mut self,
        queue: &wgpu::Queue,
        settings: Option<spark_core::render::GiProbes>,
        frame: u64,
        camera: Vec3,
        objects: &[VoxelObject],
        sun_dir: Vec3,
        sun_color: [f32; 3],
    ) {
        let Some(settings) = settings else {
            self.off();
            return;
        };
        let strength = if settings.strength.is_finite() { settings.strength.clamp(0.0, 1.0) } else { 1.0 };
        if strength <= 0.0 {
            self.off();
            return;
        }
        self.strength = strength;
        let spacing = if settings.spacing.is_finite() { settings.spacing.clamp(MIN_SPACING, MAX_SPACING) } else { DEFAULT_SPACING };
        let grid = if settings.auto {
            Grid::following(camera, spacing)
        } else {
            // A non-finite bound (from a script) must not reach the shader or the loop counters.
            let lo = if settings.min.is_finite() { settings.min } else { Vec3::splat(-AUTO_EXTENT) };
            let hi = if settings.max.is_finite() { settings.max } else { Vec3::splat(AUTO_EXTENT) };
            Grid::new(lo, hi, spacing)
        };
        let scene_key = objects_hash(objects);
        let rebuilt = self.volume.as_ref().is_none_or(|v| v.grid != grid);
        if rebuilt {
            let mut volume = Volume::for_grid(grid, objects);
            if settings.auto
                && let Some(old) = &self.volume
            {
                volume.inherit(old);
            }
            self.next = 0;
            self.bytes.fill(0);
            for (index, probe) in volume.probes.iter().enumerate().filter(|(_, p)| p.valid) {
                write_probe(&mut self.bytes, &grid, index, probe);
            }
            self.volume = Some(volume);
        } else if self.scene_key != Some(scene_key)
            && let Some(volume) = self.volume.as_mut()
        {
            // Geometry moved: the voxels are new, the probes in hand stay and refresh round robin (no pop to black).
            volume.rebuild(objects);
        }
        let Some(volume) = self.volume.as_mut() else { return };
        if rebuilt || self.scene_key != Some(scene_key) || self.sunlight != Some((sun_dir, sun_color)) {
            // A continually moving sun or object must not restart at probe zero and starve the corners.
            self.remaining = grid.total();
            self.scene_key = Some(scene_key);
            self.sunlight = Some((sun_dir, sun_color));
        }
        // A screenshot draws the same frame again: the round robin must not advance there.
        if self.remaining > 0 && (rebuilt || self.last_frame != Some(frame)) {
            self.last_frame = Some(frame);
            let count = self.remaining.min(PROBE_BUDGET);
            let mut lo = if rebuilt { [0; 3] } else { grid.dims };
            let mut hi = if rebuilt { grid.dims } else { [0; 3] };
            for _ in 0..count {
                let index = volume.order[self.next];
                self.next = (self.next + 1) % grid.total();
                volume.compute(index, sun_dir, sun_color);
                write_probe(&mut self.bytes, &volume.grid, index, &volume.probes[index]);
                let (x, y, z) = grid.xyz(index);
                for (axis, at) in [x, y, z].into_iter().enumerate() {
                    lo[axis] = lo[axis].min(at);
                    hi[axis] = hi[axis].max(at + 1);
                }
            }
            self.remaining -= count;
            write_texture(queue, &self.texture, &self.bytes, lo, hi);
        }
        self.enabled = true;
    }
}

/// The voxels reach two probe spacings beyond the grid, so a wall on the boundary still bounces.
fn voxels_around(grid: &Grid, objects: &[VoxelObject]) -> Voxels {
    let pad = Vec3::splat(grid.spacing * 2.0);
    Voxels::build(grid.min - pad, grid.max() + pad, objects)
}

fn objects_hash(objects: &[VoxelObject]) -> u64 {
    // FNV-1a over the bounds and the materials the voxels are built from.
    fn mix(h: &mut u64, bits: u64) {
        *h ^= bits;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn f(h: &mut u64, v: f32) {
        mix(h, u64::from(v.to_bits()));
    }
    let mut h = 0x8422_2325_cbf2_9ce4u64;
    mix(&mut h, objects.len() as u64);
    for o in objects {
        for v in [o.min.x, o.min.y, o.min.z, o.max.x, o.max.y, o.max.z] {
            f(&mut h, v);
        }
        for v in o.albedo.iter().chain(o.emissive.iter()) {
            f(&mut h, *v);
        }
    }
    h
}

fn write_probe(bytes: &mut [u8], grid: &Grid, index: usize, probe: &Probe) {
    let (x, y, z) = grid.xyz(index);
    let texels = [
        [probe.c[0][0], probe.c[0][1], probe.c[0][2], probe.mean[0]],
        [probe.c[1][0], probe.c[1][1], probe.c[1][2], probe.mean[1]],
        [probe.c[2][0], probe.c[2][1], probe.c[2][2], probe.mean[2]],
        [probe.c[3][0], probe.c[3][1], probe.c[3][2], probe.mean[3]],
        [probe.mean[4], probe.mean[5], if probe.valid { 1.0 } else { 0.0 }, 0.0],
    ];
    for (k, texel) in texels.iter().enumerate() {
        let at = ((z * TEXELS_PER_PROBE + k) * TEXTURE_AXIS * TEXTURE_AXIS + y * TEXTURE_AXIS + x) * 8;
        for (ch, value) in texel.iter().enumerate() {
            let half = f32_to_half(*value);
            bytes[at + ch * 2..at + ch * 2 + 2].copy_from_slice(&half.to_le_bytes());
        }
    }
}

/// One copy of the active or changed probe box. Pitches are those of the full CPU mirror, even for a sub-box.
fn write_texture(queue: &wgpu::Queue, texture: &wgpu::Texture, bytes: &[u8], lo: [usize; 3], hi: [usize; 3]) {
    let origin = wgpu::Origin3d { x: lo[0] as u32, y: lo[1] as u32, z: (lo[2] * TEXELS_PER_PROBE) as u32 };
    let first = ((lo[2] * TEXELS_PER_PROBE * TEXTURE_AXIS + lo[1]) * TEXTURE_AXIS + lo[0]) * 8;
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
        &bytes[first..],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some((TEXTURE_AXIS * 8) as u32),
            rows_per_image: Some(TEXTURE_AXIS as u32),
        },
        wgpu::Extent3d {
            width: (hi[0] - lo[0]) as u32,
            height: (hi[1] - lo[1]) as u32,
            depth_or_array_layers: ((hi[2] - lo[2]) * TEXELS_PER_PROBE) as u32,
        },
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

// The L1 probe texel layout must match `probe_tap` in `sky.wgsl`: five texels per probe, z-major.

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::Color;

    fn white() -> [f32; 3] {
        [1.0; 3]
    }

    fn red() -> [f32; 3] {
        [0.8, 0.03, 0.03]
    }

    #[test]
    fn a_distant_emitter_is_not_clamped_onto_the_volume_boundary() {
        let wall = VoxelObject { min: Vec3::new(100.0, -4.0, -4.0), max: Vec3::new(101.0, 4.0, 4.0), albedo: red(), emissive: red() };
        let voxels = Voxels::build(Vec3::splat(-4.0), Vec3::splat(4.0), &[wall]);
        assert!(voxels.trace(Vec3::ZERO, Vec3::X, RAY_RANGE).is_none());
        let crossing = VoxelObject { min: Vec3::new(3.0, -4.0, -4.0), ..wall };
        let voxels = Voxels::build(Vec3::splat(-4.0), Vec3::splat(4.0), &[crossing]);
        assert_eq!(voxels.trace(Vec3::ZERO, Vec3::X, RAY_RANGE).unwrap().emissive, red());
    }

    #[test]
    fn a_moving_grid_keeps_world_light_and_prioritises_the_open_edge() {
        let fine = Grid::following(Vec3::ZERO, MIN_SPACING);
        assert_eq!(fine.dims, [MAX_PROBE_AXIS; 3]);
        assert_eq!(fine.max(), -fine.min);
        let mut old = Volume::for_grid(Grid::following(Vec3::ZERO, 8.0), &[]);
        for (i, probe) in old.probes.iter_mut().enumerate() {
            probe.gathered = true;
            probe.valid = true;
            probe.c[0] = [i as f32; 3];
        }
        let mut moved = Volume::for_grid(Grid::following(Vec3::X * 8.0, 8.0), &[]);
        moved.inherit(&old);
        let shared = moved.grid.index(0, 2, 2);
        assert_eq!(moved.probes[shared].c[0], old.probes[old.grid.index(1, 2, 2)].c[0]);
        assert!(moved.order[..25].iter().all(|&i| !moved.probes[i].valid && moved.grid.xyz(i).0 == 4));
        let mut cut = Volume::for_grid(Grid::following(Vec3::X * 128.0, 8.0), &[]);
        cut.inherit(&moved);
        assert!(cut.probes.iter().all(|p| !p.valid));
    }

    #[test]
    fn a_static_grid_sleeps_until_the_sun_or_geometry_changes() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        let settings = Some(spark_core::render::GiProbes { spacing: 8.0, ..Default::default() });
        let grid = &mut renderer.gi_probes;
        let frame = |grid: &mut GiProbes, tick, objects: &[VoxelObject], sun| {
            grid.sync(&renderer.queue, settings, tick, Vec3::ZERO, objects, Vec3::NEG_Y, sun);
        };
        frame(grid, 1, &[], white());
        frame(grid, 1, &[], white());
        assert_eq!(grid.remaining, 125 - PROBE_BUDGET, "a second view must not spend the same frame's budget twice");
        frame(grid, 2, &[], white());
        assert_eq!(grid.remaining, 0);
        frame(grid, 3, &[], white());
        assert_eq!(grid.last_frame, Some(2), "an unchanged scene should incur no trace/upload");
        frame(grid, 4, &[], red());
        assert_eq!(grid.remaining, 125 - PROBE_BUDGET);
        let wall = VoxelObject { min: Vec3::new(-2.0, -4.0, -4.0), max: Vec3::new(-1.0, 4.0, 4.0), albedo: red(), emissive: red() };
        frame(grid, 5, &[wall], red());
        assert_eq!(grid.remaining, 125 - PROBE_BUDGET);
        frame(grid, 6, &[wall], red());
        assert!(grid.sample(Vec3::ZERO, Vec3::NEG_X)[0] > 0.01);
    }

    /// A white floor under a red emissive wall on its -X side: a point next to the wall reads red bounce even though the
    /// wall is not in front of the camera, and a point far away reads far less of it.
    #[test]
    fn off_screen_red_wall_tints_the_floor() {
        let floor = VoxelObject { min: Vec3::new(-6.0, 0.0, -6.0), max: Vec3::new(6.0, 0.2, 6.0), albedo: white(), emissive: [0.0; 3] };
        let wall = VoxelObject { min: Vec3::new(-6.0, 0.2, -6.0), max: Vec3::new(-5.7, 4.0, 6.0), albedo: red(), emissive: red() };
        let mut volume = Volume::new(Vec3::new(-6.0, -1.0, -6.0), Vec3::new(6.0, 4.0, 6.0), 1.0, &[floor, wall]);
        volume.compute_all(Vec3::NEG_Y, [0.0; 3]);
        let near = volume.sample(Vec3::new(-4.5, 0.25, 0.0), Vec3::Y);
        let far = volume.sample(Vec3::new(4.5, 0.25, 0.0), Vec3::Y);
        println!("near wall: {near:?}, far: {far:?}");
        assert!(near[0] > 0.01, "the red wall must bounce onto the floor: {near:?}");
        assert!(near[0] > near[2] * 3.0, "the bounce must be red, not grey: {near:?}");
        assert!(near[0] > far[0] * 1.5, "the tint must fall off away from the wall: near {near:?}, far {far:?}");
    }

    /// A sunlit wall between two probes: the side it faces sees white bounce, the back side stays dark. The wall is thin
    /// and no probe is inside it, so only the depth cube can stop the lit probe's light from bleeding across.
    #[test]
    fn light_does_not_leak_through_a_thin_wall() {
        let wall = VoxelObject { min: Vec3::new(0.4, 0.0, -4.0), max: Vec3::new(0.7, 4.0, 4.0), albedo: white(), emissive: [0.0; 3] };
        let mut volume = Volume::new(Vec3::new(-4.0, 0.0, -4.0), Vec3::new(4.0, 4.0, 4.0), 2.0, &[wall]);
        // Light travels +X: it comes from -X and lights the wall's -X face.
        volume.compute_all(Vec3::X, [3.0; 3]);
        let front = volume.sample(Vec3::new(-2.0, 2.0, 0.0), Vec3::Y);
        // The probes are at x = 0 (lit side) and x = 2 (shadow side); this point sits between them, behind the wall.
        let behind = volume.sample(Vec3::new(1.2, 2.0, 0.0), Vec3::Y);
        let front_lum = front[0] + front[1] + front[2];
        let behind_lum = behind[0] + behind[1] + behind[2];
        println!("front: {front:?}, behind: {behind:?}");
        assert!(front_lum > 0.05, "the lit side must bounce some light: {front:?}");
        assert!(behind_lum < front_lum * 0.05, "light leaked through the thin wall: front {front:?}, behind {behind:?}");
    }

    /// The visibility weight is 1 in front of the mean hit distance and falls off behind it.
    #[test]
    fn visibility_falls_off_behind_the_depth_moment() {
        assert_eq!(visibility(1.0, 0.5), 1.0);
        let near = visibility(1.0, 2.0);
        let far = visibility(1.0, 10.0);
        assert!(near > 0.0 && near < 1.0, "{near}");
        assert!(far < near, "farther behind the depth moment must weigh less: {near} {far}");
        assert_eq!(visibility(0.0, 0.0), 0.0);
    }

    /// The per-frame budget starts at the grid centre, where a surface near the middle of the volume samples, instead of
    /// at the far corner a plain round robin would take many seconds to reach.
    #[test]
    fn the_budget_starts_at_the_middle_of_the_volume() {
        let volume = Volume::new(Vec3::splat(-8.0), Vec3::splat(8.0), 2.0, &[]);
        let first = volume.grid.position(volume.order[0]);
        let last = volume.order.last().copied().unwrap_or(0);
        assert_eq!(first, Vec3::ZERO, "the centre probe must be traced first");
        assert!(volume.grid.position(last).length() > first.length(), "the corners come later");
    }

    /// A grid rounds `max` down to its last probe and keeps the spacing in its legal range.
    #[test]
    fn grid_lands_on_probe_positions() {
        let grid = Grid::new(Vec3::ZERO, Vec3::new(4.9, 2.0, 0.0), 2.0);
        assert_eq!(grid.dims, [3, 2, 1]);
        assert_eq!(grid.total(), 6);
        assert_eq!(grid.max(), Vec3::new(4.0, 2.0, 0.0));
        assert_eq!(grid.position(0), Vec3::ZERO);
        assert_eq!(grid.position(5), Vec3::new(4.0, 2.0, 0.0));
        assert_eq!(Grid::new(Vec3::ZERO, Vec3::splat(100.0), 1.0).dims[0], MAX_PROBE_AXIS);
        assert!(Grid::new(Vec3::ZERO, Vec3::splat(1.0), 0.0).spacing >= MIN_SPACING);
    }

    /// Probe albedo comes from `Material::color.to_linear()`: a mid grey is sRGB-decoded once, not used as is.
    #[test]
    fn material_colour_is_stored_linear() {
        let c = Color::rgb(0.5, 0.5, 0.5).to_linear();
        assert!((c[0] - 0.214).abs() < 0.01, "sRGB 0.5 must decode to about 0.214, got {c:?}");
    }
}

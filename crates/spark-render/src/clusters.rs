//! Clustered lighting: the view-space grid a frame's lights are binned into (see ADR 0012).
//!
//! One `array<u32>` storage buffer (group 0, binding 10) carries the whole grid: an eight-word header, one
//! `(offset, count)` range per cluster and an index page of global light indices. The surface shader looks up the
//! cluster a fragment falls in and walks only that cluster's list instead of testing every light of the frame. The
//! grid is fixed (16 x 9 screen tiles x 24 logarithmic depth slices), so the buffer is a constant size whatever the
//! viewport and a fragment's work is bounded by [`MAX_CLUSTER_LIGHTS`].
//!
//! The CPU and the WGSL in `spark-core/src/shaders/surface.wgsl` must agree on the mapping: `cluster_index` there
//! repeats [`build_clusters`]'s tile and slice arithmetic. Change one, change the other.

use spark_core::{Camera, Mat4, Vec3};

use crate::uniforms::{LightUniform, MAX_LIGHTS};

/// The whole block, in bytes: what one storage binding has to reach (the widest of the three the 3D pass binds).
pub(crate) use crate::limits::CLUSTER_BUFFER_SIZE;
/// The whole block, in words.
pub(crate) use crate::limits::CLUSTER_BUFFER_WORDS;
/// Clusters of the grid.
pub(crate) use crate::limits::CLUSTER_COUNT;
/// Screen tiles across the view, horizontally.
pub(crate) use crate::limits::GRID_X;
/// Screen tiles down the view: a 16:9-ish view keeps the tiles roughly square.
pub(crate) use crate::limits::GRID_Y;
/// Logarithmic depth slices between the camera near and far plane.
pub(crate) use crate::limits::GRID_Z;
/// Header words: grid x, y, z, words per range, range base, index base, lights laid out, reserved.
pub(crate) use crate::limits::HEADER_WORDS;
/// First word of the index page: the header and one range per cluster come first.
pub(crate) use crate::limits::INDEX_BASE;
pub(crate) use crate::limits::MAX_CLUSTER_DECALS;
/// Most light indices one cluster lists. Sized so every light of the frame budget (256) with a moderate range fits:
/// 128 candidates cover 256 lights of range 12 to 20 spread over the default grid (the dense ring tested is 78 at
/// most); a denser stack keeps its most important [`MAX_CLUSTER_LIGHTS`] and counts the rest in
/// [`ClusterGrid::overflow`].
pub(crate) use crate::limits::MAX_CLUSTER_LIGHTS;
/// Words one cluster's light and decal `(offset, count)` ranges take.
pub(crate) use crate::limits::RANGE_WORDS;
/// NDC slack kept around a cluster's tile. A fragment's tile comes from the jittered view-projection and the
/// builder's from the plain one (a TAA sub-pixel shift apart), and the loop owns rounding either way, so a light is
/// listed in the neighbour tiles it can reach rather than dropping out of one side of a boundary.
const TILE_SLACK: f32 = 0.005;

/// What one frame's grid holds, and what the frame reports about it.
pub(crate) struct ClusterGrid {
    /// Header, the ranges of every cluster, then the lists one after another: at most [`CLUSTER_BUFFER_WORDS`] words.
    pub(crate) words: Vec<u32>,
    /// Clusters that listed at least one light.
    pub(crate) occupied: u32,
    /// Largest per-cluster list length: one fragment's upper bound on the lights it walks.
    pub(crate) max_lights: u32,
    /// Sum of every cluster's list length: the entries the grid hands the fragments.
    pub(crate) index_entries: u32,
    /// Lights of the list that are in no cluster at all: distinct lights the frame did not draw anywhere. At most the
    /// number of lights in the list, unlike [`ClusterGrid::overflow`].
    pub(crate) unlisted: u32,
    /// Light-cluster pairs cut from a cluster that already held its [`MAX_CLUSTER_LIGHTS`] most important lights. One
    /// light covering several full clusters adds one here per cut pair, so this can exceed the number of lights.
    pub(crate) overflow: u32,
}

/// The view-space geometry of one frame's grid: its depth slices, its tile corners and its camera.
struct View {
    lo: f32,
    /// ln(far / lo): the depth slices are geometric between those two.
    span: f32,
    tan_half: f32,
    aspect: f32,
    /// Half extents of an orthographic view in metres; `None` for a perspective camera.
    ortho: Option<(f32, f32)>,
}

impl View {
    fn of(cam: &Camera, aspect: f32) -> Self {
        let aspect = aspect.max(0.001);
        // The shader reads the same two numbers out of `frame.camera` (`clusters.rs` and the WGSL must agree).
        let lo = cam.near.max(0.0001).max(0.001);
        let hi = cam.far.max(lo * 2.0);
        let ortho = cam.ortho.map(|h| {
            let hh = h.max(0.001) * 0.5;
            (hh * aspect, hh)
        });
        let tan_half = (cam.fov.clamp(1.0, 179.0).to_radians() * 0.5).tan();
        View { lo, span: (hi / lo).ln(), tan_half, aspect, ortho }
    }

    /// View depths covered by depth slice `k`. The last slice runs on to the end of the world, the way the shader
    /// clamps a depth past the far plane into it: a light behind a visible surface still has to light it.
    fn depths(&self, k: u32) -> (f32, f32) {
        let step = 1.0 / GRID_Z as f32;
        let at = |i: u32| self.lo * (i as f32 * step * self.span).exp();
        let d0 = at(k);
        let d1 = if k + 1 == GRID_Z { self.lo * self.span.exp() * 1e3 } else { at(k + 1) };
        (d0, d1)
    }

    /// Depth slice a view depth falls in (0 .. [`GRID_Z`]), saturating at both ends.
    fn slice(&self, depth: f32) -> u32 {
        if !depth.is_finite() || depth <= self.lo {
            return 0;
        }
        let t = (depth / self.lo).ln() / self.span;
        let k = (t * GRID_Z as f32).floor();
        if k <= 0.0 { 0 } else { (k as u32).min(GRID_Z - 1) }
    }

    /// NDC x of a view-space x seen at one view depth (or anywhere, for an orthographic camera).
    fn ndc_x(&self, x: f32, depth: f32) -> Option<f32> {
        match self.ortho {
            Some((hw, _)) => Some(x / hw),
            None => {
                let d = depth * self.tan_half * self.aspect;
                if d <= 1e-6 { None } else { Some(x / d) }
            }
        }
    }

    /// NDC y of a view-space y seen at one view depth (or anywhere, for an orthographic camera).
    fn ndc_y(&self, y: f32, depth: f32) -> Option<f32> {
        match self.ortho {
            Some((_, hh)) => Some(y / hh),
            None => {
                let d = depth * self.tan_half;
                if d <= 1e-6 { None } else { Some(y / d) }
            }
        }
    }

    /// View-space box around the cell (tile x, tile y, depth slice k), padded by [`TILE_SLACK`].
    fn cell(&self, x: u32, y: u32, k: u32) -> (Vec3, Vec3) {
        let (d0, d1) = self.depths(k);
        let nx0 = 2.0 * x as f32 / GRID_X as f32 - 1.0 - TILE_SLACK;
        let nx1 = 2.0 * (x + 1) as f32 / GRID_X as f32 - 1.0 + TILE_SLACK;
        let ny0 = 1.0 - 2.0 * (y + 1) as f32 / GRID_Y as f32 - TILE_SLACK;
        let ny1 = 1.0 - 2.0 * y as f32 / GRID_Y as f32 + TILE_SLACK;
        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for d in [d0, d1] {
            for nx in [nx0, nx1] {
                for ny in [ny0, ny1] {
                    // Left to right, in the same order the fragment side uses, so a tied boundary stays tied.
                    let (px, py) = match self.ortho {
                        Some((hw, hh)) => (nx * hw, ny * hh),
                        None => (nx * d * self.tan_half * self.aspect, ny * d * self.tan_half),
                    };
                    let p = Vec3::new(px, py, -d);
                    min = min.min(p);
                    max = max.max(p);
                }
            }
        }
        (min, max)
    }
}

/// Squared distance from `p` to the box (0 inside it).
fn box_distance_sq(min: Vec3, max: Vec3, p: Vec3) -> f32 {
    let q = Vec3::new(p.x.clamp(min.x, max.x), p.y.clamp(min.y, max.y), p.z.clamp(min.z, max.z));
    (q - p).length_squared()
}

/// How much one light can contribute to one cluster: its brightest channel times the shader's smooth range window at
/// the distance to the closest point of the cluster. A full cluster keeps the highest values, so the lights whose cut
/// changes the image least are the ones that go; ties break on the light index (ascending) for a stable frame.
fn importance(light: &LightUniform, distance: f32) -> f32 {
    let range = light.position[3];
    if range.is_nan() || range <= 0.0 {
        return 0.0;
    }
    let x = (distance / range).clamp(0.0, 1.0);
    // The same window and attenuation as the shader (`surface.wgsl`, `lighting`), so "important" means "bright here".
    let window = 1.0 - x * x;
    let attenuation = window * window / (1.0 + 4.0 * x * x);
    let brightness = light.color[0].max(light.color[1]).max(light.color[2]).max(0.0);
    brightness * attenuation
}

/// Bins this frame's lights into the view-space grid: one range per cluster and an index page of the global light
/// indices each cluster can see. Each cluster keeps its [`MAX_CLUSTER_LIGHTS`] most important candidates (see
/// [`importance`]), ordered brightest-first, so an overflowing cluster loses its dimmest / farthest lights instead of
/// a block of the view, and counts every cut pair in [`ClusterGrid::overflow`].
///
/// `decals` are bounding spheres; a cluster lists the ones that reach it in the given order, the last
/// [`MAX_CLUSTER_DECALS`] when there are more.
pub(crate) fn build_clusters(lights: &[LightUniform], decals: &[(Vec3, f32)], cam: &Camera, view: &Mat4, aspect: f32) -> ClusterGrid {
    let grid = View::of(cam, aspect);
    let count = lights.len().min(MAX_LIGHTS);
    let mut words = vec![0u32; INDEX_BASE];
    words[0] = GRID_X;
    words[1] = GRID_Y;
    words[2] = GRID_Z;
    words[3] = RANGE_WORDS as u32;
    words[4] = HEADER_WORDS as u32;
    words[5] = INDEX_BASE as u32;
    words[6] = count as u32;

    // Per-cluster list length and the importance parallel to the index page, so an insertion compares floats instead
    // of recomputing a candidate's distance to a cluster it was not binned for.
    let mut counts = vec![0u32; CLUSTER_COUNT];
    let pages = if count == 0 { 0 } else { CLUSTER_COUNT * MAX_CLUSTER_LIGHTS };
    let mut weights = vec![0f32; pages];
    let mut lists = vec![0u32; pages];
    let mut overflow = 0u32;
    for (i, light) in lights[..count].iter().enumerate() {
        let centre = view.transform_point3(Vec3::new(light.position[0], light.position[1], light.position[2]));
        for_each_cluster(&grid, centre, light.position[3].max(0.0), |c, distance_sq| {
            let weight = importance(light, distance_sq.sqrt());
            let n = counts[c] as usize;
            let page = c * MAX_CLUSTER_LIGHTS;
            // Insert brightest-first; a tie keeps the earlier (closer to the camera) light ahead.
            let mut at = n;
            while at > 0 && weights[page + at - 1] < weight {
                at -= 1;
            }
            let mut last = n;
            if n == MAX_CLUSTER_LIGHTS {
                // The list is full: whatever is inserted drops the dimmest entry, and a candidate below it is the one
                // that goes. Either way one light-cluster pair is missing from the page.
                overflow += 1;
                if at == n {
                    return;
                }
                last = n - 1;
            } else {
                counts[c] = n as u32 + 1;
            }
            lists.copy_within(page + at..page + last, page + at + 1);
            weights.copy_within(page + at..page + last, page + at + 1);
            lists[page + at] = i as u32;
            weights[page + at] = weight;
        });
    }
    let mut marks: Vec<Vec<u32>> = vec![Vec::new(); if decals.is_empty() { 0 } else { CLUSTER_COUNT }];
    for (i, &(position, radius)) in decals.iter().enumerate() {
        for_each_cluster(&grid, view.transform_point3(position), radius, |c, _| marks[c].push(i as u32));
    }
    let (mut occupied, mut max_lights, mut index_entries) = (0u32, 0u32, 0u32);
    let mut present = vec![false; count];
    for (c, &n) in counts.iter().enumerate() {
        let at = HEADER_WORDS + c * RANGE_WORDS;
        if n > 0 {
            let list = &lists[c * MAX_CLUSTER_LIGHTS..][..n as usize];
            words[at] = words.len() as u32;
            words[at + 1] = n;
            words.extend_from_slice(list);
            for &light in list {
                present[light as usize] = true;
            }
            occupied += 1;
            index_entries += n;
            max_lights = max_lights.max(n);
        }
        if let Some(list) = marks.get(c).filter(|list| !list.is_empty()) {
            let list = &list[list.len().saturating_sub(MAX_CLUSTER_DECALS)..];
            words[at + 2] = words.len() as u32;
            words[at + 3] = list.len() as u32;
            words.extend_from_slice(list);
        }
    }
    debug_assert!(words.len() <= CLUSTER_BUFFER_WORDS);
    // Distinct lights: the ones no list ended up holding, after every eviction (not the pairs an insertion replaced).
    let unlisted = present.iter().filter(|&&shown| !shown).count() as u32;
    ClusterGrid { words, occupied, max_lights, index_entries, unlisted, overflow }
}

/// Calls `hit(cluster, squared distance)` for every cluster a sphere touches.
fn for_each_cluster(grid: &View, centre: Vec3, radius: f32, mut hit: impl FnMut(usize, f32)) {
    let depth = -centre.z;
    // The slices the sphere's own depth interval reaches, one slice of slack on each side so a fragment whose slice
    // comes out of the shader's `log` one ulp away still finds it.
    let k0 = grid.slice(depth - radius).saturating_sub(1);
    let k1 = grid.slice(depth + radius).saturating_add(1).min(GRID_Z - 1);
    for k in k0..=k1 {
        let (xs, ys) = light_tiles(grid, k, centre, radius);
        for y in ys.0..=ys.1 {
            for x in xs.0..=xs.1 {
                let (min, max) = grid.cell(x, y, k);
                let distance_sq = box_distance_sq(min, max, centre);
                if distance_sq <= radius * radius {
                    hit((k * GRID_Y + y) as usize * GRID_X as usize + x as usize, distance_sq);
                }
            }
        }
    }
}

/// Tile columns and rows of one depth slice that can hold a light sphere: a superset of the clusters the cell test
/// below then accepts. A point of the sphere is at most `radius` from its centre on every axis, so the NDC corners
/// of `centre +- radius` at both slice depths bound every NDC value it can project to (the division by depth is
/// monotone on each side of zero, so the two ends are enough). The last slice runs on to the end of the world, and a
/// camera-plane or non-finite case falls back to the whole grid: the cell test, never the box, decides.
fn light_tiles(grid: &View, k: u32, centre: Vec3, radius: f32) -> ((u32, u32), (u32, u32)) {
    let whole = ((0, GRID_X - 1), (0, GRID_Y - 1));
    if k + 1 == GRID_Z {
        return whole;
    }
    let (d0, d1) = grid.depths(k);
    if d0 <= 1e-4 || !d1.is_finite() {
        return whole;
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for d in [d0, d1] {
        for ex in [centre.x - radius, centre.x + radius] {
            let Some(nx) = grid.ndc_x(ex, d) else { return whole };
            x0 = x0.min(nx);
            x1 = x1.max(nx);
        }
        for ey in [centre.y - radius, centre.y + radius] {
            let Some(ny) = grid.ndc_y(ey, d) else { return whole };
            y0 = y0.min(ny);
            y1 = y1.max(ny);
        }
    }
    if !(x0.is_finite() && x1.is_finite() && y0.is_finite() && y1.is_finite()) {
        return whole;
    }
    // One tile of slack on each side, then clamp into the grid; tile rows count down from the top, so -ndc.y.
    let tiles = |lo: f32, hi: f32, n: u32| {
        let first = (((lo * 0.5 + 0.5) * n as f32).floor() as i64 - 1).clamp(0, n as i64 - 1) as u32;
        let last = (((hi * 0.5 + 0.5) * n as f32).ceil() as i64 - 1).clamp(0, n as i64 - 1) as u32;
        (first, last.max(first))
    };
    let (cx0, cx1) = tiles(x0, x1, GRID_X);
    let (cy0, cy1) = tiles(-y1, -y0, GRID_Y);
    ((cx0, cx1), (cy0, cy1))
}

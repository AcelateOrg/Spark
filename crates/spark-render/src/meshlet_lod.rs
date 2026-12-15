//! Opt-in GPU meshlet LOD. One workgroup handles a terrain tile or an imported mesh patch.
//! Append surviving triangles to the object's one indexed indirect draw. The ordinary mesh
//! remains intact for shadows, captures, CPU rendering, unsupported and over-budget draws.

#[cfg(any(windows, target_os = "linux"))]
mod imported;

use bytemuck::{Pod, Zeroable};
use spark_core::{Aabb, Mat4, MeshData, MeshId, Vec3, World};

use crate::consts::{VARIANT_ADDITIVE, VARIANT_ALPHA, VARIANT_SHEEN_UVS};
use crate::renderer::Renderer;
use crate::residency::InstanceWrites;
use crate::resources::{INSTANCE_RECORD_BYTES, ShaderRef};
use crate::stats::MeshletStats;

const _: () = assert!(INSTANCE_RECORD_BYTES.is_multiple_of(16));
const SIDE: u32 = 8;
const VERTICES: u32 = SIDE + 1;
const TILE_WORDS: usize = 1 + (SIDE * SIDE * 6) as usize;
const MAX_INDEX_BYTES: u64 = 32 << 20;
const MAX_PATTERN_BYTES: u64 = 16 << 20;
const LEFT: u32 = 1;
const RIGHT: u32 = 2;
const TOP: u32 = 4;
const BOTTOM: u32 = 8;

#[derive(Clone, Copy)]
pub(crate) struct Draw {
    pub(crate) mesh: usize,
    pub(crate) first_index: u32,
}

pub(crate) struct Grid {
    cols: u32,
    rows: u32,
    bounds: Vec<Aabb>,
    skirt_floor: f32,
}

impl Grid {
    /// Validate the surface and skirt topology before deriving addresses. A partial border chunk
    /// that cannot be tiled exactly keeps its normal renderer, never a truncated grid.
    fn new(data: &MeshData) -> Option<Self> {
        let row = *data.indices.get(4)?;
        let width = row.checked_sub(1)?;
        if width < SIDE || width > spark_core::terrain::MAX_RESOLUTION as u32 || !width.is_multiple_of(SIDE) {
            return None;
        }
        // (w+1)(h+1) grid vertices + 2(w+h) skirt vertices.
        let vertices = data.vertices.len();
        let height = ((vertices + 8) / (width as usize + 3)).checked_sub(3)?;
        if height < SIDE as usize || height > spark_core::terrain::MAX_RESOLUTION || !height.is_multiple_of(SIDE as usize) {
            return None;
        }
        let height = height as u32;
        let surface = row * (height + 1);
        let perimeter = 2 * (width + height);
        if vertices != (surface + perimeter) as usize || data.indices.len() != ((width * height + perimeter) * 6) as usize {
            return None;
        }
        let mut faces = data.indices.as_chunks::<6>().0.iter().copied();
        for z in 0..height {
            for x in 0..width {
                let a = z * row + x;
                let b = a + row;
                if faces.next()? != [a, b + 1, a + 1, a, b, b + 1] {
                    return None;
                }
            }
        }
        // The shader derives skirt vertices in the same order as terrain::add_skirts. Verify
        // their exact correspondence too, so another mesh layout can never reuse this path.
        let mut skirt = vec![u32::MAX; surface as usize];
        let mut next = surface;
        let mut lower = |i: u32| {
            let at = &mut skirt[i as usize];
            if *at == u32::MAX {
                *at = next;
                next += 1;
            }
            *at
        };
        let horizontal = (0..width).flat_map(|x| [(x, x + 1), (height * row + x, height * row + x + 1)]);
        let vertical = (0..height).flat_map(|z| [(z * row, z * row + row), (z * row + width, z * row + row + width)]);
        for (a, b) in horizontal.chain(vertical) {
            let (sa, sb) = (lower(a), lower(b));
            if faces.next()? != [a, b, sa, b, sb, sa] {
                return None;
            }
        }
        let (cols, rows) = (width / SIDE, height / SIDE);
        let mut bounds = Vec::with_capacity((cols * rows) as usize);
        for z in 0..rows {
            for x in 0..cols {
                let start = (z * row + x) * SIDE;
                let samples = (0..=SIDE).flat_map(|j| {
                    let i = (start + j * row) as usize;
                    data.vertices[i..i + VERTICES as usize].iter().map(|v| Vec3::from_array(v.position))
                });
                bounds.push(Aabb::from_points(samples));
            }
        }
        let skirt_floor = data.vertices[surface as usize..].iter().map(|v| v.position[1]).fold(f32::INFINITY, f32::min);
        Some(Self { cols, rows, bounds, skirt_floor })
    }
}

/// A coarse triangle is (a,b,c), with a-b the shared diagonal. Split b-c and/or c-a
/// at their fine midpoint. No fine neighbour can end an edge in the middle of ours.
fn half(out: &mut Vec<u32>, a: u32, b: u32, c: u32, split_bc: bool, split_ca: bool) {
    let (bc, ca) = ((b + c) / 2, (c + a) / 2);
    match (split_bc, split_ca) {
        (false, false) => out.extend([a, b, c]),
        (true, false) => out.extend([a, b, bc, a, bc, c]),
        (false, true) => out.extend([a, b, ca, ca, b, c]),
        (true, true) => out.extend([a, b, bc, a, bc, ca, ca, bc, c]),
    }
}

/// One full-resolution pattern and sixteen half-resolution seam masks. Each word addresses
/// a vertex in a local 9x9 grid. The compute pass expands it using the actual mesh row stride.
fn patterns() -> Vec<u32> {
    let mut words = Vec::with_capacity(17 * TILE_WORDS);
    for mode in 0..17u32 {
        let start = words.len();
        words.push(0);
        let mask = mode.saturating_sub(1);
        let step = if mode == 0 { 1 } else { 2 };
        for z in (0..SIDE).step_by(step as usize) {
            for x in (0..SIDE).step_by(step as usize) {
                let a = z * VERTICES + x;
                let b = a + step;
                let c = a + step * VERTICES;
                let d = c + step;
                half(&mut words, a, d, b, x + step == SIDE && mask & RIGHT != 0, z == 0 && mask & TOP != 0);
                half(&mut words, d, a, c, x == 0 && mask & LEFT != 0, z + step == SIDE && mask & BOTTOM != 0);
            }
        }
        words[start] = (words.len() - start - 1) as u32;
        debug_assert!(words.len() <= start + TILE_WORDS);
        words.resize(start + TILE_WORDS, 0);
    }
    words
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Tile {
    min: [f32; 4],
    max: [f32; 4],
    draw: [u32; 4],
    grid: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    view_proj: [[f32; 4]; 4],
    camera: [f32; 4],
    layout: [u32; 4],
}

#[derive(Default)]
pub(crate) struct Meshlets {
    gpu: Option<Gpu>,
    generation: ((u64, u64), u64),
    patterns: Vec<u32>,
    #[cfg(any(windows, target_os = "linux"))]
    imports: imported::Cache,
    tiles: Vec<Tile>,
    indices: u32,
}

impl Meshlets {
    fn reset(&mut self, generation: ((u64, u64), u64), patterns: Vec<u32>) {
        *self = Self {
            generation,
            patterns,
            #[cfg(any(windows, target_os = "linux"))]
            imports: self.imports.next_generation(),
            ..Default::default()
        };
    }
}

struct Gpu {
    pipeline: wgpu::ComputePipeline,
    params: wgpu::Buffer,
    patterns: wgpu::Buffer,
    written: usize,
    tiles: wgpu::Buffer,
    output: wgpu::Buffer,
    mirror: Vec<u8>,
}

impl Gpu {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark meshlets"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/meshlet_lod.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("spark meshlets"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            pipeline,
            patterns: crate::gpu_util::object_storage(device, "spark meshlet patterns", 256),
            written: 0,
            params: crate::gpu_util::uniform_buffer(device, "spark meshlet parameters", size_of::<Params>() as u64),
            tiles: crate::gpu_util::object_storage(device, "spark meshlet bounds", 256),
            output: Self::indices(device, 256),
            mirror: Vec::new(),
        }
    }

    fn indices(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark meshlet indices"),
            size,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    }

    fn bytes(&self) -> u64 {
        self.tiles.size() + self.output.size() + self.params.size() + self.patterns.size()
    }
}

impl Renderer {
    pub(crate) fn meshlet_buffers(&self, draw: Draw) -> Option<(&wgpu::Buffer, &wgpu::Buffer)> {
        let source = self.meshes.get(draw.mesh)?.as_ref()?;
        Some((&source.vertices, &self.meshlets.gpu.as_ref()?.output))
    }

    /// Keep a full-size slice per selected draw so no atomic append can overrun another draw.
    /// Unsupported or over-budget draws retain the preselected mesh and its normal argument block.
    pub(crate) fn plan_meshlets(&mut self, world: &World, active: bool, _still: bool, stats: &mut MeshletStats) {
        if !world.render.meshlet_lod || !self.gpu_culling() {
            if !self.meshlets.patterns.is_empty() {
                self.meshlets.reset(Default::default(), Vec::new());
            }
            return;
        }
        let generation = (crate::probes::level_key(world), world.assets.generation());
        if self.meshlets.generation != generation || self.meshlets.patterns.is_empty() {
            self.meshlets.reset(generation, patterns());
        }
        self.meshlets.tiles.clear();
        self.meshlets.indices = 0;
        stats.buffer_bytes = self.meshlets.gpu.as_ref().map_or(0, Gpu::bytes);
        #[cfg(any(windows, target_os = "linux"))]
        {
            // Invalidate before any new append, even on an empty frame. A replacement can
            // have exactly the old size but completely different indices.
            let prefix = self.meshlets.imports.retire(&world.assets, &mut self.meshlets.patterns);
            if let Some(gpu) = &mut self.meshlets.gpu {
                gpu.written = gpu.written.min(prefix * size_of::<u32>());
            }
        }
        if !active {
            return;
        }
        let max_indices = (self.instance_binding_limit.min(MAX_INDEX_BYTES) / 4) as u32;
        let max_tiles = (self.device.limits().max_compute_workgroups_per_dimension as usize)
            .min(self.instance_binding_limit as usize / size_of::<Tile>());
        let max_words = (self.instance_binding_limit.min(MAX_PATTERN_BYTES) / 4) as usize;
        #[cfg(any(windows, target_os = "linux"))]
        self.meshlets.imports.poll(&world.assets, &mut self.meshlets.patterns, _still);
        let eye = world.scene.camera.position;
        for (arg, b) in self.batches.iter_mut().enumerate() {
            if b.count != 1
                || b.skin.is_some()
                || b.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE | VARIANT_SHEEN_UVS) != 0
                || b.shader != ShaderRef::Default
            {
                continue;
            }
            let ci = self.order[b.first as usize];
            let c = &self.candidates[ci as usize];
            if !c.in_view {
                continue;
            }
            let Some(obj) = world.scene.get(c.id) else { continue };
            if c.uniform.terrain[0] <= 0.0 {
                #[cfg(any(windows, target_os = "linux"))]
                {
                    let id = MeshId(b.mesh as u32);
                    if !imported::eligible(&world.assets, obj, id) {
                        continue;
                    }
                    let Some(mesh) = self.meshes.get(b.mesh).and_then(Option::as_ref) else { continue };
                    // A change in the interpolation of a masked surface could cut holes in it.
                    if obj.material.alpha_cutoff > 0.0 && (mesh.has_alpha || c.texture.is_some_and(|t| self.textures[t].has_alpha)) {
                        continue;
                    }
                    if self.meshlets.patterns.len() > max_words || mesh.index_count > max_indices - self.meshlets.indices {
                        stats.budget_fallbacks += 1;
                        continue;
                    }
                    let Some(patches) = self.meshlets.imports.get(&world.assets, id, &mut self.meshlets.patterns, max_words, _still, stats)
                    else {
                        continue;
                    };
                    if self.meshlets.tiles.len() + patches.len() > max_tiles {
                        stats.budget_fallbacks += 1;
                        continue;
                    }
                    let slot = self.object_slots.slot(ci);
                    self.meshlets.tiles.extend(patches.iter().map(|&patch| {
                        let mut tile = patch;
                        tile.draw[0] = arg as u32;
                        tile.draw[1] = slot;
                        tile
                    }));
                    b.meshlet = Some(Draw { mesh: b.mesh, first_index: self.meshlets.indices });
                    self.meshlets.indices += mesh.index_count;
                    stats.imports += 1;
                    stats.reference_triangles += c.triangles;
                }
                continue;
            }
            let (Some(base), &[(d1, second), (d2, last)]) = (obj.mesh, obj.lod.as_slice()) else { continue };
            if obj.terrain().is_none() || !(d1 > 0.0 && d2 > d1) {
                continue;
            }
            // Keep the finest level any tile can need. A chunk crossing the next threshold
            // can now display both levels simultaneously instead of popping at its centre.
            let nearest = c.center.distance(eye) - c.radius;
            let (source, coarse, threshold) = if nearest < d1 {
                (base, second, d1)
            } else if nearest < d2 {
                (second, last, d2)
            } else {
                continue;
            };
            let mesh = source.0 as usize;
            let Some(coarser) = self.meshes.get(coarse.0 as usize).and_then(Option::as_ref) else { continue };
            let coarse_vertices = coarser.vertex_count;
            let Some(gpu_mesh) = self.meshes.get_mut(mesh).and_then(Option::as_mut) else { continue };
            if gpu_mesh.grid.is_none() {
                let Some(grid) = world.assets.mesh(MeshId(mesh as u32)).and_then(Grid::new) else { continue };
                gpu_mesh.grid = Some(Box::new(grid));
            }
            let Some(grid) = &gpu_mesh.grid else { continue };
            let (width, height) = (grid.cols * SIDE, grid.rows * SIDE);
            if coarse_vertices != ((width / 2 + 1) * (height / 2 + 1) + width + height) as usize {
                continue;
            }
            if self.meshlets.patterns.len() > max_words
                || self.meshlets.tiles.len() + grid.bounds.len() > max_tiles
                || gpu_mesh.index_count > max_indices - self.meshlets.indices
            {
                stats.budget_fallbacks += 1;
                continue;
            }
            let first_index = self.meshlets.indices;
            let row = width + 1;
            let slot = self.object_slots.slot(ci);
            for (i, bounds) in grid.bounds.iter().enumerate() {
                let (x, z) = (i as u32 % grid.cols, i as u32 / grid.cols);
                let mut min = bounds.min;
                if x == 0 || z == 0 || x + 1 == grid.cols || z + 1 == grid.rows {
                    min.y = min.y.min(grid.skirt_floor);
                }
                self.meshlets.tiles.push(Tile {
                    min: min.extend(threshold * threshold).to_array(),
                    max: bounds.max.extend(bounds.center().y).to_array(),
                    draw: [arg as u32, slot, (z * row + x) * SIDE, row],
                    grid: [x, z, grid.cols, grid.rows],
                });
            }
            b.meshlet = Some(Draw { mesh, first_index });
            self.meshlets.indices += gpu_mesh.index_count;
            stats.chunks += 1;
            stats.reference_triangles += c.triangles;
        }
        stats.candidates = self.meshlets.tiles.len() as u32;
    }

    /// After object culling, before the color draw. Bind all patches in one dispatch; a workgroup
    /// that sees an empty indirect instance count emits no indices. Nothing waits on a GPU read.
    pub(crate) fn dispatch_meshlets(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view_proj: Mat4,
        camera: Vec3,
        batches: u32,
        stats: &mut MeshletStats,
    ) {
        if self.meshlets.tiles.is_empty() || !self.gpu_cull.active() {
            return;
        }
        let gpu = self.meshlets.gpu.get_or_insert_with(|| Gpu::new(&self.device));
        let input = size_of_val(self.meshlets.tiles.as_slice());
        let output = u64::from(self.meshlets.indices) * 4;
        if gpu.output.size() < output {
            gpu.output = Gpu::indices(&self.device, output.next_power_of_two().min(self.instance_binding_limit));
        }
        if gpu.tiles.size() < input as u64 {
            gpu.tiles = crate::gpu_util::object_storage(
                &self.device,
                "spark meshlet bounds",
                input.next_power_of_two().min(self.instance_binding_limit as usize),
            );
            gpu.mirror.clear();
        }
        // The terrain lookup table is a fixed prefix. Upload only an appended or relocated
        // suffix of the imported indices. A stationary frame costs no host writes.
        let patterns = bytemuck::cast_slice::<u32, u8>(&self.meshlets.patterns);
        if gpu.patterns.size() < patterns.len() as u64 {
            let capacity = patterns.len().next_power_of_two().min(self.instance_binding_limit as usize);
            gpu.patterns = crate::gpu_util::object_storage(&self.device, "spark meshlet patterns", capacity);
            gpu.written = 0;
        }
        if gpu.written < patterns.len() {
            self.queue.write_buffer(&gpu.patterns, gpu.written as u64, &patterns[gpu.written..]);
            stats.pattern_upload_bytes = (patterns.len() - gpu.written) as u64;
            gpu.written = patterns.len();
        }
        let mut edits = InstanceWrites::new(&mut gpu.mirror, input);
        for (i, tile) in self.meshlets.tiles.iter().enumerate() {
            edits.stage(i, bytemuck::bytes_of(tile));
        }
        stats.tile_upload_bytes = edits.upload(|at, bytes| self.queue.write_buffer(&gpu.tiles, at as u64, bytes));
        stats.buffer_bytes = gpu.bytes();
        (stats.gpu_visible, stats.gpu_coarse, stats.gpu_triangles) = self.gpu_cull.meshlet_stats();
        let params = Params {
            view_proj: view_proj.to_cols_array_2d(),
            camera: camera.extend(0.0).to_array(),
            layout: [(INSTANCE_RECORD_BYTES / 16) as u32, batches + 2, self.width, self.height],
        };
        self.queue.write_buffer(&gpu.params, 0, bytemuck::bytes_of(&params));
        let buffers =
            [&gpu.params, &gpu.tiles, &gpu.patterns, &self.object_buffer, self.gpu_cull.args(), &gpu.output, self.gpu_cull.counts()];
        let entries =
            std::array::from_fn::<_, 7, _>(|i| wgpu::BindGroupEntry { binding: i as u32, resource: buffers[i].as_entire_binding() });
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark meshlets"),
            layout: &gpu.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("spark meshlets"), timestamp_writes: None });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &bindings, &[]);
        pass.dispatch_workgroups(stats.candidates, 1, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn all_stitch_patterns_cover_the_same_tile_without_interior_cracks() {
        let words = patterns();
        for (mode, tile) in words.as_chunks::<TILE_WORDS>().0.iter().enumerate() {
            let count = tile[0] as usize;
            assert!(count < TILE_WORDS && count.is_multiple_of(3));
            let mut edges = BTreeMap::new();
            let mut twice_area = 0;
            let position = |v: u32| ((v % VERTICES) as i32, (v / VERTICES) as i32);
            for &[a, b, c] in tile[1..=count].as_chunks::<3>().0 {
                let (x, y) = position(a);
                let (u, v) = position(b);
                let (s, t) = position(c);
                let area = (v - y) * (s - x) - (u - x) * (t - y);
                assert!(area > 0, "back-facing or degenerate triangle in pattern {mode}");
                twice_area += area;
                for (i, j) in [(a, b), (b, c), (c, a)] {
                    assert!(i < VERTICES * VERTICES);
                    *edges.entry((i.min(j), i.max(j))).or_insert(0) += 1;
                }
            }
            assert_eq!(twice_area, (2 * SIDE * SIDE) as i32);
            for ((i, j), n) in edges {
                let (x, y) = position(i);
                let (u, v) = position(j);
                let side = SIDE as i32;
                let edge = if x == 0 && u == 0 {
                    LEFT
                } else if x == side && u == side {
                    RIGHT
                } else if y == 0 && v == 0 {
                    TOP
                } else if y == side && v == side {
                    BOTTOM
                } else {
                    0
                };
                if edge == 0 {
                    assert_eq!(n, 2, "interior edge {i}-{j} in pattern {mode}");
                } else {
                    let step = if mode == 0 || (mode as u32 - 1) & edge != 0 { 1 } else { 2 };
                    assert_eq!((n, x.abs_diff(u) + y.abs_diff(v)), (1, step));
                }
            }
        }
    }

    /// The four corners of a single chunk can cross its 96 m threshold while the central
    /// tiles are still near. On a flat, solid plane the representation must not change a pixel.
    #[test]
    fn terrain_meshlets_mix_lods_frustum_cull_and_fall_back_without_losing_coverage() {
        use spark_core::{Color, ImageData, TerrainSpec, Vec2};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut r) = crate::test_support::gpu_renderer(96, 96) else { return };
        r.set_occlusion(false);
        let mut world = World::new();
        let texture = world.assets.add_texture(ImageData::solid(Color::WHITE));
        let id = world.create_terrain(TerrainSpec::flat(Vec2::splat(64.0), 33, 20.0, texture)).unwrap();
        world.scene.camera.position = Vec3::new(0.0, 90.0, 0.1);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(72.0);
        world.scene.background = Color::RED;
        world.scene.sun.intensity = 0.0;
        world.scene.ambient = Color::WHITE;
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        let reference = r.screenshot(&world).unwrap();
        assert_ne!(reference.pixel(48, 48), reference.pixel(1, 1));
        assert_eq!(r.last_stats().meshlets.candidates, 0);
        world.render.meshlet_lod = true;
        let mixed = r.screenshot(&world).unwrap();
        assert!(reference.pixels.iter().zip(&mixed.pixels).all(|(a, b)| a.abs_diff(*b) <= 1), "flat terrain must be watertight");
        if !r.gpu_culling() {
            assert_eq!(r.last_stats().meshlets.chunks, 0);
            return;
        }
        let cold = r.last_stats().meshlets;
        assert_eq!((cold.chunks, cold.candidates), (1, 16), "{cold:?}");
        assert!(cold.tile_upload_bytes > 0 && cold.buffer_bytes >= cold.tile_upload_bytes);
        // A map callback need not run on the first non-blocking poll, even after the draw
        // completed. Never assume every adapter returns counters exactly one frame later.
        for _ in 0..4 {
            r.screenshot(&world).unwrap();
            if r.last_stats().meshlets.gpu_visible != 0 {
                break;
            }
        }
        let mixed = r.last_stats().meshlets;
        eprintln!("mixed terrain: {mixed:?}");
        assert_eq!(mixed.tile_upload_bytes, 0);
        assert_eq!(mixed.gpu_visible, 16);
        assert!(mixed.gpu_coarse > 0 && mixed.gpu_coarse < mixed.gpu_visible);
        assert!(u64::from(mixed.gpu_triangles) < mixed.reference_triangles);

        let limit = r.instance_binding_limit;
        r.instance_binding_limit = 4096;
        assert!(r.screenshot(&world).unwrap() == reference);
        assert_eq!(r.last_stats().meshlets.budget_fallbacks, 1);
        r.instance_binding_limit = limit;
        world.set_terrain_height(id, 0.0, 0.0, 8.0, 5.0).unwrap();
        world.scene.camera.position = Vec3::new(0.0, 10.0, 0.1);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(12.0);
        let near = r.screenshot(&world).unwrap();
        assert!(r.last_stats().meshlets.tile_upload_bytes > 0, "in-place sculpt must invalidate the tile bounds");
        for _ in 0..4 {
            r.screenshot(&world).unwrap();
            let tiles = r.last_stats().meshlets;
            if tiles.gpu_visible > 0 && tiles.gpu_visible < tiles.candidates {
                break;
            }
        }
        let close = r.last_stats().meshlets;
        eprintln!("near terrain: {close:?}");
        assert!(close.gpu_visible > 0 && close.gpu_visible < close.candidates);
        assert_eq!(close.gpu_coarse, 0);
        world.render.meshlet_lod = false;
        assert!(r.screenshot(&world).unwrap() == near);
        assert_eq!(r.last_stats().meshlets.buffer_bytes, 0);
        world.render.meshlet_lod = true;
        r.set_gpu_culling(false);
        assert!(r.screenshot(&world).unwrap() == near);
        assert_eq!(r.last_stats().meshlets.chunks, 0);
    }
}

//! Hi-Z occlusion culling from the previous frame's depth.
//!
//! This is phase 2 of culling (`culling.rs` is phase 1). The depth the scene pass rendered is reduced on the GPU to a
//! grid of tiles, each holding the smallest and the largest depth under it. That grid is copied into a staging buffer
//! and read back at the *start of the next frame*, so no frame ever waits for its own depth; it is turned into
//! eye-space distances along the camera axis and extended into a mip chain, where a tile holds the farthest surface of
//! its four children. A box is hidden when every tile under its screen rectangle holds a real surface that is nearer
//! than the box's own nearest point, with a margin.
//!
//! - **Never waits**: the readback polls the device once (`PollType::Poll`) and takes the map only if the copy has
//!   already landed. A frame whose map is still in flight draws everything, exactly as the first frame does, so
//!   phase 2 can never turn the previous frame's GPU latency into this frame's CPU time.
//!
//! Two properties matter more than the culling rate:
//!
//! - **Conservative**: every doubt (no pyramid, an empty box, a box reaching the camera plane, a background tile, a
//!   depth that decoded to nothing, a NaN) means "not occluded". An object that is visible is never removed.
//! - **Free when off**: with occlusion disabled no pass is encoded, nothing is read back and nothing is allocated.
//!
//! The decision itself (`hidden`) is a pure function of a `Pyramid` and a box, so it is unit tested without a GPU.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use spark_core::{Aabb, Mat4, Vec3, Vec4};

use crate::renderer::Renderer;

/// Tile edge in scene pixels at the internal resolution. `shaders/occlusion.wgsl` reads the same number.
const TILE: u32 = crate::limits::OCCLUSION_TILE;
/// The grid never has more tiles than this per axis: the tile edge doubles until it fits, so the reduce pass costs a
/// bounded amount whatever the internal resolution is.
const MAX_TILES: u32 = crate::limits::OCCLUSION_MAX_TILES;
/// A box is tested at the smallest level where its screen rectangle spans at most this many tiles per axis.
const QUERY_SPAN: u32 = crate::limits::OCCLUSION_QUERY_SPAN;
/// A tile hides a box only when the tile's far distance plus this margin is still nearer than the box: 5 cm plus 1 %
/// of the distance (depth precision, tessellation and the one frame of lag all fit inside it).
pub(crate) use crate::limits::OCCLUSION_MARGIN_BASE as MARGIN_BASE;
pub(crate) use crate::limits::OCCLUSION_MARGIN_FRACTION as MARGIN_FRACTION;
/// Below this a depth is not a surface: the scene pass clears depth to 0.0, which is the far plane of reversed-Z.
const DEPTH_EPSILON: f32 = 1e-6;
/// Clear value of the reduce target. Not a valid depth, so a tile no draw wrote decodes to "no surface".
const NO_DATA: f64 = 1.0e30;
/// Grid format: x = the tile's smallest depth (its farthest surface, reversed-Z), y = the largest.
const REDUCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
/// Bytes of one grid texel: two f32.
const TILE_BYTES: usize = 8;

/// One frame's depth as eye distances along the camera axis, as a mip chain of tile grids.
///
/// Level 0 is the tile grid itself; a level holds the maximum of its four children, i.e. the farthest surface under
/// that tile. Every value is a distance from `Pyramid::camera` along `Pyramid::vp`'s forward axis, or
/// `f32::INFINITY` where the depth holds no surface (background, or a tile the reduce pass did not write).
pub(crate) struct Pyramid {
    /// Tiles at level 0: x, y.
    pub tiles: (u32, u32),
    /// Tiles per full screen width and height (scene size / tile edge). The grid is `ceil` of that, so its last
    /// column and row are partly off screen: a box is mapped with this, not with `tiles`, or it lands up to half a
    /// tile off near the right and bottom edges and skips the tile it really covers.
    pub scale: (f32, f32),
    /// Level 0 (the grid) first, then each level up to 1 x 1.
    pub levels: Vec<Vec<f32>>,
    /// The view-projection that rendered this depth (TAA shift included): boxes are projected with it.
    pub vp: Mat4,
    /// The camera position of that frame.
    pub camera: Vec3,
    /// The camera's forward axis of that frame. Every distance in `levels` is measured along it, and so is a box's
    /// own distance in the query: a radial distance is longer off-axis (1.41x at the corner of a 90 degree view) and
    /// would make a visible box look farther away than the surface in front of it.
    pub forward: Vec3,
    pub near: f32,
    pub far: f32,
    /// The nearest surface anywhere in level 0, as the same distance: a box can only be hidden by a surface
    /// nearer than its own nearest point, so a box at or in front of this distance can never be rejected.
    /// Deciding that with one dot product instead of projecting its eight corners is what keeps the query
    /// cheap on a frame that has thousands of objects nothing can hide (see hidden below).
    pub nearest: f32,
}

/// Hi-Z occlusion culling state: the switch, the GPU reduce with its staging buffer, the frame waiting to be read
/// back, and the pyramid built from the frame before that.
pub(crate) struct Occlusion {
    /// Automatic, and on by default: no game setting turns this on (see `Renderer::set_occlusion`).
    enabled: bool,
    /// The reduce pipeline, built by the first frame that records (`occlusion.wgsl`).
    pipeline: Option<ReducePipeline>,
    /// The grid texture, its bind group over the scene depth and the staging buffer, for one (scene size, samples).
    reduce: Option<ReduceTarget>,
    /// The frame whose grid sits in `reduce`'s staging buffer and has not been read back yet.
    pending: Option<Recorded>,
    /// The previous frame's depth, or `None`: nothing is culled until a frame has been recorded.
    pyramid: Option<Pyramid>,
    /// A reason that would repeat every frame was already logged.
    noted: bool,
}

impl Default for Occlusion {
    fn default() -> Self {
        // On: the feature is automatic and a frame's phase 2 only ever removes what the previous frame proved hidden.
        Self { enabled: true, pipeline: None, reduce: None, pending: None, pyramid: None, noted: false }
    }
}

impl Occlusion {
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Whether a frame's depth has been read back, so a box could be rejected at all. A screenshot is often the only
    /// frame a headless run draws, and the first frame can never reject anything (see `Renderer::screenshot`).
    pub(crate) fn has_pyramid(&self) -> bool {
        self.pyramid.is_some()
    }

    /// The decoded pyramid of the previous frame, if it has landed: `gpu_cull.rs` uploads level 0 from it so both
    /// paths cull with the same distances.
    pub(crate) fn pyramid(&self) -> Option<&Pyramid> {
        self.pyramid.as_ref()
    }

    /// Turning it off drops everything in flight: no pass, no readback, and (until a frame is recorded again) no
    /// culling after it is turned back on.
    pub(crate) fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.forget();
        }
    }

    /// Drops the pyramid and the frame waiting to be read back: nothing is culled until a frame is recorded again.
    pub(crate) fn forget(&mut self) {
        self.pending = None;
        self.pyramid = None;
    }

    /// Logs one reason the feature cannot run here, once.
    fn note_once(&mut self, message: &str) {
        if !self.noted {
            self.noted = true;
            log::info!("occlusion culling off: {message}");
        }
    }
}

/// The reduce pipeline: one fullscreen triangle per grid tile, which reads that tile's depth texels.
struct ReducePipeline {
    /// Group 0: the single-sample scene depth.
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

impl ReducePipeline {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark occlusion reduce"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/occlusion.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spark occlusion depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark occlusion reduce"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spark occlusion reduce"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(REDUCE_FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self { layout, pipeline }
    }
}

/// The GPU side of one (scene size, sample count): the grid texture, the bind group that reads the scene depth into it
/// and the staging buffer the grid is copied into. Rebuilt only when that key changes, never per frame.
struct ReduceTarget {
    key: (u32, u32, u32),
    tiles: (u32, u32),
    bytes_per_row: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    staging: wgpu::Buffer,
    /// A map of the staging buffer is requested or held, so it cannot take the next copy until it is unmapped.
    mapped: bool,
    /// The map callback's answer: [`MAP_PENDING`], [`MAP_OK`] or [`MAP_FAILED`]. A map that has not landed stays
    /// requested across frames instead of being cancelled, so a GPU running a frame or two behind still delivers.
    map_state: Arc<AtomicU8>,
}

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

/// What one readback attempt found.
enum ReadBack {
    /// The copy landed (and decoded to a pyramid, or did not).
    Landed(Option<Pyramid>),
    /// The map is still in flight: keep it, cull nothing this frame, try again next frame.
    InFlight,
}

/// A recorded frame whose grid has not been read back yet: what the pyramid needs to decode it.
struct Recorded {
    key: (u32, u32, u32),
    tiles: (u32, u32),
    bytes_per_row: u32,
    /// The view-projection that rendered this depth.
    vp: Mat4,
    camera: Vec3,
    near: f32,
    far: f32,
}

impl Renderer {
    /// Start of a frame: poll the previous frame's readback *without waiting* and rebuild the CPU pyramid from it.
    /// A map that has not landed yet leaves the frame with no pyramid (it culls nothing, like the first frame);
    /// `Err` = the device reported an error, and the frame then runs with no occlusion as well.
    pub(crate) fn occlusion_begin(&mut self) -> Result<(), String> {
        // The pyramid is always one frame old, and only a frame that was recorded may be used: drop what is left over
        // from a failed or skipped record before installing this frame's.
        self.occlusion.pyramid = None;
        if !self.occlusion.enabled {
            return Ok(());
        }
        let Some(recorded) = self.occlusion.pending.as_ref() else {
            // A forgotten frame can leave its map behind: release it so the next record can copy again.
            if let Some(target) = self.occlusion.reduce.as_mut()
                && target.mapped
            {
                target.staging.unmap();
                target.mapped = false;
            }
            return Ok(());
        };
        let device = &self.device;
        let Some(target) = self.occlusion.reduce.as_mut().filter(|t| t.key == recorded.key) else {
            self.occlusion.pending = None;
            return Ok(());
        };
        let result = read_back(device, target, recorded);
        match result {
            Ok(ReadBack::InFlight) => Ok(()),
            Ok(ReadBack::Landed(pyramid)) => {
                self.occlusion.pending = None;
                self.occlusion.pyramid = pyramid;
                Ok(())
            }
            Err(err) => {
                self.occlusion.pending = None;
                Err(err)
            }
        }
    }

    /// End of a frame, after `resolve_depth`: encode the depth reduce of this frame and queue its readback.
    #[allow(clippy::too_many_arguments)] // the interface child B codes against: this frame's own numbers, one each
    pub(crate) fn occlusion_record(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scene_size: (u32, u32),
        samples: u32,
        view_proj: Mat4,
        camera: Vec3,
        near: f32,
        far: f32,
    ) -> Result<(), String> {
        if !self.occlusion.enabled {
            self.occlusion.forget();
            return Ok(());
        }
        // The OpenGL backend does not guarantee a float render target for the grid, and a reduce pass that failed would
        // read back whatever the driver left there: phase 2 stays off there instead of guessing at the depth.
        if self.info.backend == "Gl" {
            self.occlusion.note_once("the OpenGL backend does not guarantee an Rg32Float render target");
            self.occlusion.forget();
            return Ok(());
        }
        let Some(depth) = self.scene_target.as_ref() else {
            self.occlusion.forget();
            return Ok(());
        };
        // `occlusion.wgsl` reduces fixed TILE x TILE blocks. A scene so large that the grid would need a wider edge
        // (over MAX_TILES * TILE pixels a side) would have its tiles read from the wrong pixels: stay off instead.
        if grid(scene_size).0 != TILE {
            self.occlusion.note_once("the scene is wider than the occlusion grid covers");
            self.occlusion.forget();
            return Ok(());
        }
        // A new scene size or sample count rebuilds the grid (never a frame), and `ensure_scene_target` drops it through
        // `forget_occlusion_target()` whenever it makes a new target, so a cached bind group always reads the depth of
        // the target it was built for.
        let key = (scene_size.0, scene_size.1, samples);
        if self.occlusion.reduce.as_ref().is_none_or(|target| target.key != key) {
            if self.occlusion.pipeline.is_none() {
                self.occlusion.pipeline = Some(ReducePipeline::new(&self.device));
            }
            let Some(pipeline) = self.occlusion.pipeline.as_ref() else {
                return Ok(());
            };
            self.occlusion.reduce = Some(build_reduce(&self.device, &depth.depth_view, &pipeline.layout, key));
        }
        let meta = {
            let Some(pipeline) = self.occlusion.pipeline.as_ref() else {
                return Ok(());
            };
            let Some(target) = self.occlusion.reduce.as_ref() else {
                return Ok(());
            };
            // The staging buffer still holds a map in flight: it cannot take a copy, and the frame it belongs to is
            // still `pending`. This frame records nothing; the next one after the map lands records again.
            if target.mapped {
                return Ok(());
            }
            encode_reduce(encoder, pipeline, target);
            (target.tiles, target.bytes_per_row)
        };
        self.occlusion.pending = Some(Recorded { key, tiles: meta.0, bytes_per_row: meta.1, vp: view_proj, camera, near, far });
        Ok(())
    }

    /// True only when the previous frame's depth proves this object completely hidden.
    pub(crate) fn occluded(&self, bounds: &Aabb, model: &Mat4, center: Vec3, radius: f32) -> bool {
        if !self.occlusion.enabled {
            return false;
        }
        match self.occlusion.pyramid.as_ref() {
            Some(pyramid) => hidden(pyramid, bounds, model, center, radius),
            None => false,
        }
    }

    /// Drops the pyramid: a camera cut, a level change, a resize or a new scene target. Nothing is culled until a new
    /// frame is recorded.
    pub(crate) fn forget_occlusion(&mut self) {
        self.occlusion.forget();
    }

    /// A new scene target: also drop the grid and its bind group, which read the old target's depth view. Keying the
    /// cache on (size, samples) alone would keep a stale view if the target were ever rebuilt at the same size.
    pub(crate) fn forget_occlusion_target(&mut self) {
        self.occlusion.forget();
        self.occlusion.reduce = None;
    }
}

/// Grid size (tiles) and tile edge for a scene of `size`: the edge doubles until the grid fits `MAX_TILES`.
fn grid(size: (u32, u32)) -> (u32, (u32, u32)) {
    let (w, h) = (size.0.max(1), size.1.max(1));
    let (mut edge, mut tiles) = (TILE, (w.div_ceil(TILE), h.div_ceil(TILE)));
    while tiles.0 > MAX_TILES || tiles.1 > MAX_TILES {
        edge = edge.saturating_mul(2);
        tiles = (w.div_ceil(edge), h.div_ceil(edge));
    }
    (edge, tiles)
}

/// The grid texture, the bind group that reads `depth` into it and the staging buffer, for `key`.
fn build_reduce(device: &wgpu::Device, depth: &wgpu::TextureView, layout: &wgpu::BindGroupLayout, key: (u32, u32, u32)) -> ReduceTarget {
    let (_, tiles) = grid((key.0, key.1));
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark occlusion grid"),
        size: wgpu::Extent3d { width: tiles.0, height: tiles.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: REDUCE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("spark occlusion grid"),
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(depth) }],
    });
    // A texture-to-buffer copy needs rows on the 256-byte boundary (`COPY_BYTES_PER_ROW_ALIGNMENT`).
    let bytes_per_row = (tiles.0 * TILE_BYTES as u32).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark occlusion readback"),
        size: bytes_per_row as u64 * tiles.1 as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    ReduceTarget {
        key,
        tiles,
        bytes_per_row,
        texture,
        view,
        bind_group,
        staging,
        mapped: false,
        map_state: Arc::new(AtomicU8::new(MAP_PENDING)),
    }
}

/// The reduce pass (one fragment per tile) and the copy of the grid into the staging buffer.
fn encode_reduce(encoder: &mut wgpu::CommandEncoder, pipeline: &ReducePipeline, target: &ReduceTarget) {
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("spark occlusion reduce"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    // Cleared to a value that is not a depth: a tile the draw does not reach decodes to "no surface",
                    // so a reduce pass the driver refused can never hide anything.
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: NO_DATA, g: NO_DATA, b: 0.0, a: 0.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &target.staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(target.bytes_per_row),
                rows_per_image: Some(target.tiles.1),
            },
        },
        wgpu::Extent3d { width: target.tiles.0, height: target.tiles.1, depth_or_array_layers: 1 },
    );
}

/// Request the map of the staging buffer (once per copy), poll once without waiting, and build the pyramid when
/// the copy submitted earlier has landed. `InFlight` = not yet: the frame culls nothing rather than waiting, and the
/// map stays requested, because unmapping a pending map cancels it and a GPU that runs a frame behind would then
/// never deliver a grid at all.
fn read_back(device: &wgpu::Device, target: &mut ReduceTarget, recorded: &Recorded) -> Result<ReadBack, String> {
    if !target.mapped {
        target.map_state.store(MAP_PENDING, Ordering::Release);
        let state = Arc::clone(&target.map_state);
        target.staging.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            state.store(if result.is_ok() { MAP_OK } else { MAP_FAILED }, Ordering::Release);
        });
        target.mapped = true;
    }
    // One non-blocking poll: it fires every callback that is already due and returns. A frame never waits
    // for the copy, so the GPU's latency is never put in front of this frame.
    if let Err(err) = device.poll(READBACK_POLL) {
        target.staging.unmap();
        target.mapped = false;
        return Err(format!("occlusion readback: GPU poll failed: {err}"));
    }
    match target.map_state.load(Ordering::Acquire) {
        MAP_PENDING => Ok(ReadBack::InFlight),
        state => {
            let slice = target.staging.slice(..);
            let mapped = (state == MAP_OK).then(|| slice.get_mapped_range().ok()).flatten();
            let built = landed_pyramid(mapped.as_deref(), |data| build_pyramid(data, recorded));
            // wgpu asserts (not errors) when a buffer is unmapped while a view of it is alive, so the view is
            // dropped before the unmap rather than left to the end of the scope.
            drop(mapped);
            target.staging.unmap();
            target.mapped = false;
            Ok(ReadBack::Landed(built))
        }
    }
}

/// The poll every readback uses. Not a wait: waiting for the map turns the frame before this one's whole
/// GPU latency into this frame's CPU time, and nothing is bought by it, because a frame with no pyramid
/// draws everything exactly as the first frame does. `the_readback_poll_never_waits` pins that choice.
const READBACK_POLL: wgpu::PollType = wgpu::PollType::Poll;

/// The pyramid a frame may cull with. `ready` is the tile grid when this frame's poll found the copy
/// had landed, and `None` while the map is still in flight: a frame whose map is not ready culls nothing
/// (it is the first-frame frame), it never decodes a half-written grid, and it never waits for one.
fn landed_pyramid(ready: Option<&[u8]>, decode: impl FnOnce(&[u8]) -> Option<Pyramid>) -> Option<Pyramid> {
    decode(ready?)
}

/// Decode the tile grid into a pyramid of eye distances. `None` when the frame cannot be decoded at all (a singular
/// view-projection, a short buffer): the caller then draws with no occlusion instead of guessing.
fn build_pyramid(data: &[u8], recorded: &Recorded) -> Option<Pyramid> {
    let inv_vp = recorded.vp.try_inverse()?;
    let forward = forward_axis(&inv_vp, recorded.camera)?;
    let (tw, th) = (recorded.tiles.0.max(1) as usize, recorded.tiles.1.max(1) as usize);
    let row = recorded.bytes_per_row as usize;
    if data.len() < row.checked_mul(th)? {
        return None;
    }
    let mut base = Vec::with_capacity(tw * th);
    for y in 0..th {
        for x in 0..tw {
            // The tile's smallest depth is the farthest surface under it: the conservative choice for hiding a box.
            let at = y * row + x * TILE_BYTES;
            let bytes = data.get(at..at + 4)?;
            let depth = f32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            base.push(eye_distance(&inv_vp, recorded.camera, forward, depth));
        }
    }
    let tiles = (tw as u32, th as u32);
    // The nearest surface of the frame, taken before the mip chain consumes the base grid. A tile with no
    // surface holds INFINITY, so a grid of background keeps INFINITY here and prunes nothing in the wrong
    // direction.
    let nearest = base.iter().copied().fold(f32::INFINITY, f32::min);
    let scale = (recorded.key.0.max(1) as f32 / TILE as f32, recorded.key.1.max(1) as f32 / TILE as f32);
    Some(Pyramid {
        tiles,
        scale,
        levels: mip_chain(base, tiles),
        vp: recorded.vp,
        camera: recorded.camera,
        forward,
        near: recorded.near,
        far: recorded.far,
        nearest,
    })
}

/// The camera's forward axis, from its inverse view-projection: the eye to the centre of the near plane (depth 1.0).
fn forward_axis(inv_vp: &Mat4, camera: Vec3) -> Option<Vec3> {
    let point = *inv_vp * Vec4::new(0.0, 0.0, 1.0, 1.0);
    if point.w.abs() < 1e-9 {
        return None;
    }
    let axis = (point.truncate() / point.w - camera).normalize_or_zero();
    (axis != Vec3::ZERO && axis.is_finite()).then_some(axis)
}

/// Eye-space distance along `forward` of the surface at reversed-Z `depth`, from the frame's inverse view-projection.
/// Exact for a perspective projection and independent of the pixel: the point at `depth` on the centre ray is on the
/// camera axis. `INFINITY` when the depth is not a surface (the far-plane clear, or a tile no draw wrote).
fn eye_distance(inv_vp: &Mat4, camera: Vec3, forward: Vec3, depth: f32) -> f32 {
    if !(depth > DEPTH_EPSILON && depth <= 1.0) {
        return f32::INFINITY;
    }
    let point = *inv_vp * Vec4::new(0.0, 0.0, depth, 1.0);
    if point.w.abs() < 1e-9 {
        return f32::INFINITY;
    }
    let distance = (point.truncate() / point.w - camera).dot(forward);
    if distance.is_finite() && distance > 0.0 { distance } else { f32::INFINITY }
}

/// Level 0 first, then each level halved (rounded up) with a tile = the farthest of its four children.
fn mip_chain(base: Vec<f32>, tiles: (u32, u32)) -> Vec<Vec<f32>> {
    let (mut w, mut h) = (tiles.0.max(1), tiles.1.max(1));
    let mut levels = Vec::with_capacity(w.max(h).ilog2() as usize + 1);
    levels.push(base);
    while w > 1 || h > 1 {
        let (nw, nh) = (w.div_ceil(2).max(1), h.div_ceil(2).max(1));
        let mut next = vec![f32::NEG_INFINITY; (nw * nh) as usize];
        if let Some(prev) = levels.last() {
            for y in 0..nh {
                for x in 0..nw {
                    // A tile that would hang over the edge just has fewer children.
                    for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                        let (sx, sy) = (x * 2 + dx, y * 2 + dy);
                        if sx < w && sy < h {
                            let far = prev[(sy * w + sx) as usize];
                            let slot = &mut next[(y * nw + x) as usize];
                            *slot = slot.max(far);
                        }
                    }
                }
            }
        }
        levels.push(next);
        w = nw;
        h = nh;
    }
    levels
}

/// The decision, pure so it needs no GPU: `true` only when every tile under the box's screen rectangle holds a real
/// surface that is nearer than the box. A box is never removed on a guess.
// A comparison that is not provably true must mean "not occluded", so every test here is negated: `!(a > b)` keeps a
// NaN on the "do not cull" side, while `a <= b` is false for a NaN and would fall through to culling.
#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn hidden(pyramid: &Pyramid, bounds: &Aabb, model: &Mat4, center: Vec3, radius: f32) -> bool {
    if bounds.is_empty() || !(radius > 0.0) || pyramid.levels.is_empty() {
        return false;
    }
    let (tw, th) = (pyramid.tiles.0.max(1), pyramid.tiles.1.max(1));
    // The box's own nearest point, as a distance along the camera axis (the axis every level value is measured
    // along), clamped to the near plane.
    let near_distance = ((center - pyramid.camera).dot(pyramid.forward) - radius).max(pyramid.near);
    if !near_distance.is_finite() {
        return false;
    }
    // An exact prune, not a heuristic: hiding a box needs every tile of its rectangle to hold a surface
    // nearer than the box, so it needs one somewhere on the whole screen. When not even the nearest surface
    // of the frame is nearer than the box, no tile can prove anything and the eight corners need not be
    // projected at all. That is the whole cost of a query on a frame nothing can hide, and it is the reason
    // thousands of visible objects do not pay for the grid.
    if !(pyramid.nearest + MARGIN_BASE + MARGIN_FRACTION * pyramid.nearest < near_distance) {
        return false;
    }
    let mvp = pyramid.vp * *model;
    // The box's screen rectangle in tile coordinates (y down, like the depth image).
    let (mut x0, mut x1) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut y0, mut y1) = (f32::INFINITY, f32::NEG_INFINITY);
    for corner in bounds.corners() {
        let clip = mvp * corner.extend(1.0);
        // A corner at or behind the camera plane says nothing about the box's footprint: it can cover the whole screen.
        if !(clip.w > 1e-6) {
            return false;
        }
        let ndc = clip.truncate() / clip.w;
        if !ndc.x.is_finite() || !ndc.y.is_finite() {
            return false;
        }
        let tx = (ndc.x * 0.5 + 0.5) * pyramid.scale.0;
        let ty = (0.5 - ndc.y * 0.5) * pyramid.scale.1;
        (x0, x1) = (x0.min(tx), x1.max(tx));
        (y0, y1) = (y0.min(ty), y1.max(ty));
    }
    // The tiles the rectangle covers, clamped to the grid. A box that misses the grid entirely has no tiles to check.
    if x1 < 0.0 || y1 < 0.0 || x0 >= tw as f32 || y0 >= th as f32 {
        return false;
    }
    let (a, b) = (x0.max(0.0) as u32, x1.min(tw as f32 - 1.0) as u32);
    let (c, d) = (y0.max(0.0) as u32, y1.min(th as f32 - 1.0) as u32);
    if a > b || c > d {
        return false;
    }
    // The smallest level at which the rectangle spans at most QUERY_SPAN tiles per axis.
    let (mut level, mut lw, mut lh) = (0usize, tw, th);
    while level + 1 < pyramid.levels.len() {
        if (b >> level) - (a >> level) < QUERY_SPAN && (d >> level) - (c >> level) < QUERY_SPAN {
            break;
        }
        level += 1;
        lw = lw.div_ceil(2).max(1);
        lh = lh.div_ceil(2).max(1);
    }
    let Some(tiles) = pyramid.levels.get(level) else {
        return false;
    };
    for ty in (c >> level)..=(d >> level) {
        for tx in (a >> level)..=(b >> level) {
            if ty >= lh || tx >= lw {
                return false;
            }
            let Some(&far) = tiles.get((ty * lw + tx) as usize) else {
                return false;
            };
            // Only a real surface hides something: the far plane, and any depth that decoded to nothing, cannot.
            if !(far < pyramid.far) {
                return false;
            }
            let margin = MARGIN_BASE + MARGIN_FRACTION * far;
            if !(far + margin < near_distance) {
                return false;
            }
        }
    }
    true
}

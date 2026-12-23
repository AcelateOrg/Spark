//! Public information types: GPU description and per-frame statistics.

/// GPU / driver info.
#[derive(Clone, Debug)]
pub struct GpuInfo {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
}

impl std::fmt::Display for GpuInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}, {}, driver: {})", self.name, self.backend, self.device_type, self.driver)
    }
}

/// Most passes one frame can report a timing for: every 3D pass plus the longest post chain with room to spare.
pub use crate::limits::MAX_PASS_TIMINGS;

/// The GPU time one pass of the frame took, filled only when per-pass timings are turned on (see
/// [`Renderer::set_pass_timings`](crate::Renderer::set_pass_timings)); the debug flag SPARK_PASS_TIMINGS=1 turns them on
/// for a run. `gpu_ms` is 0.0 on an adapter that cannot record timestamps, while the name still reports the pass order.
#[derive(Clone, Copy, Debug, Default)]
pub struct PassTiming {
    pub name: &'static str,
    pub gpu_ms: f32,
}

/// Reflection-probe work observed during one draw. Interactive draws can publish at most one asynchronous result.
/// A still can wait for several captures; those count as blocking completions, never as async latency samples.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProbeRefresh {
    /// Captures submitted for readback, not the number of faces.
    pub submitted: u32,
    /// Valid results published to the cube array (includes blocking completions).
    pub completed: u32,
    /// Captures invalidated by a world, slot or probe change, or superseded by a fresh still capture.
    pub stale: u32,
    /// GPU readback or filter errors. Neither these nor cancelled work enter the latency distribution.
    pub failed: u32,
    /// The subset of completions that required the synchronous path.
    pub blocking_completed: u32,
    /// One job is still in flight at the end of the draw.
    pub pending: bool,
    /// Time from starting the six faces until the filtered cube upload is queued and its revision published.
    /// Includes GPU readback, the worker and the wait for the next poll; not a GPU timestamp or a frame time.
    pub async_latency: Option<std::time::Duration>,
    /// Number of draw intervals between submission and that publication, independent of simulation time.
    pub async_frames: u64,
}

/// Diffuse probe work for one draw, separate from reflection captures. The limits are shared
/// by repeated draws of a simulation frame. Atlas bytes include repacking and live tracing.
#[derive(Clone, Copy, Debug, Default)]
pub struct DiffuseGi {
    pub volumes: u32,
    pub probes: u32,
    pub traced: u32,
    pub remaining: u32,
    /// Admission attempts (including a retry if the bounded worker queue was full).
    pub stream_attempts: u32,
    /// Decoded cells applied to the live atlas, not file bytes read in the background.
    pub streamed: u32,
    /// Host writes to the atlas texture only, in whole 32x32x5 pages.
    pub atlas_upload_bytes: u64,
    /// Frame-thread preparation and enqueue time. Not a GPU timestamp or worker latency.
    pub cpu: std::time::Duration,
}

impl DiffuseGi {
    pub const TRACE_BUDGET: usize = crate::limits::PROBE_BUDGET;
    pub const REQUEST_BUDGET: usize = 2;
    pub const STREAM_BUDGET: usize = 4096;
    pub const ATLAS_BYTES: usize = spark_core::render::GiVolumes::CAPACITY * spark_core::gi_bake::CELL_BYTES;
}

/// Object storage and address lists in one frame. These are buffer capacities and actual queue
/// host writes, not GPU heap measurements. They exclude geometry, depth, camera data and lighting.
#[derive(Clone, Copy, Debug, Default)]
pub struct SceneResidency {
    /// Drawable objects, each with a single slot shared across color, probe and shadow passes.
    pub objects: u32,
    /// References to those slots (before GPU visibility compaction), including shadows.
    pub draw_indices: u32,
    pub object_buffer_bytes: u64,
    pub index_buffer_bytes: u64,
    pub cull_buffer_bytes: u64,
    /// Both the persistent draw template and the GPU's writable copy.
    pub indirect_buffer_bytes: u64,
    pub object_upload_bytes: u64,
    pub index_upload_bytes: u64,
    pub cull_upload_bytes: u64,
    pub indirect_upload_bytes: u64,
    /// Copies of instance sets.
    pub copies_buffer_bytes: u64,
    pub copies_upload_bytes: u64,
}

/// Compute-selected terrain tiles and static glTF patches. The gpu_* counters share the asynchronous visibility readback
/// (typically one frame old); reference_triangles is the ordinary current whole-mesh selection.
#[derive(Clone, Copy, Debug, Default)]
pub struct MeshletStats {
    pub chunks: u32,
    /// Imported draws now using local level selection, and those still on the ordinary
    /// path while the worker prepares their mesh (including draws waiting for its slot).
    pub imports: u32,
    pub preparing: u32,
    pub candidates: u32,
    pub budget_fallbacks: u32,
    pub reference_triangles: u64,
    pub gpu_visible: u32,
    pub gpu_coarse: u32,
    pub gpu_triangles: u32,
    pub buffer_bytes: u64,
    pub tile_upload_bytes: u64,
    pub pattern_upload_bytes: u64,
}

pub use spark_core::render::VirtualStats;

/// Numbers about the last rendered frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub draw_calls: u32,
    pub probe_refresh: ProbeRefresh,
    pub diffuse_gi: DiffuseGi,
    pub residency: SceneResidency,
    pub meshlets: MeshletStats,
    pub virtual_geometry: VirtualStats,
    /// Objects skipped because they were outside the camera view (culling phase 1). Objects the previous frame's
    /// depth proved hidden are counted in `occluded` instead, never here.
    pub culled: u32,
    /// Objects rejected by culling phase 2: the previous frame's depth shows every tile they cover is nearer than
    /// them, so they were not drawn in the color pass. They keep casting into the sun cascades and the light cubes
    /// exactly as a frustum-culled caster does. 0 on the first frame, after a camera cut and when occlusion is off.
    pub occluded: u32,
    /// Instance records the color pass drew this frame (visible, not occluded, opaque or blended objects). Lower than
    /// the same scene with occlusion culling off is what phase 2 bought; the shadow passes are not counted here.
    pub instances: u32,
    /// Instance records the GPU cull pass rejected this frame (frustum and Hi-Z). Counted by the GPU itself and read
    /// back a frame later, so it can lag `instances` by one frame; 0 when GPU culling is off or unavailable. The CPU
    /// counters above stay the reference values, so a device on the fallback path reports the same frame as before.
    pub gpu_culled: u32,
    /// Instance records the GPU cull pass kept for the color pass: its actual instance count. Read back with
    /// `gpu_culled` (one frame of lag); 0 when GPU culling is off or unavailable.
    pub gpu_visible: u32,
    /// Visible lights that were not drawn anywhere this frame: left out of the frame's light budget
    /// (`Light::MAX_VISIBLE`) or not listed by a single cluster they reach. At most the number of visible lights.
    /// A light cut from one full cluster but listed by another was drawn, so it is not counted here.
    pub lights_dropped: u32,
    /// Light-cluster pairs cut from a cluster that already held its `MAX_CLUSTER_LIGHTS` most important lights. One
    /// light that covers several full clusters adds one per cut pair, so this can exceed the number of lights; 0 means
    /// every cluster the grid covers listed every light that reaches it.
    pub cluster_overflow: u32,
    /// Clusters of the view grid that listed at least one light this frame. 0 with no visible lights, and always
    /// below the full `GRID_X * GRID_Y * GRID_Z` when the scene is a normal one.
    pub clusters: u32,
    /// Total light entries across all per-cluster lists: the sum of every cluster's list length. A light that covers
    /// several clusters is counted in each of them, so this says how much work the grid hands to the fragments.
    pub cluster_lights: u32,
    /// Largest number of lights one cluster listed: the per-fragment upper bound the color pass can walk. It never
    /// exceeds `MAX_CLUSTER_LIGHTS`.
    pub cluster_max: u32,
    /// CPU reference triangle count, before GPU meshlet selection. See `meshlets` for actual
    /// compute-selected terrain counts. The 2D canvas is separate (`canvas_quads`).
    pub triangles: u64,
    /// 2D canvas batches drawn this frame, both the "scene" and "ui" layers: one draw per run of vertices that share a
    /// texture and filter. `draw_calls`, `instances` and `triangles` describe the 3D pass only, so a game that draws
    /// nothing but sprites, shapes and text reports 0 there and its work here.
    pub canvas_draw_calls: u32,
    /// 2D canvas quads drawn this frame, both layers, counted as six vertices each: a shape, a sprite and one glyph are
    /// one quad; a circle's triangle fan contributes one per six vertices too. A 2D game with no 3D objects still moves
    /// this and `canvas_draw_calls`, while `instances` and `triangles` stay 0.
    pub canvas_quads: u32,
    pub internal_size: (u32, u32),
    /// Post passes run (0 = plain upscale).
    pub post_passes: u32,
    /// Passes whose GPU time was recorded this frame, in the order they ran (0 = per-pass timings are off).
    pub pass_count: u8,
    /// The executed order with each pass's GPU time. Entries past `pass_count` are unused. The times are of the
    /// previous submitted frame (the timestamps are read back a frame later); the names are this frame's order.
    pub passes: [PassTiming; MAX_PASS_TIMINGS],
}

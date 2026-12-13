//! Reflection probes on the GPU (see `spark_core::reflection_probe`).
//!
//! Every probe owns six consecutive layers of one `texture_cube_array` (group 0, binding 19). Published probes are
//! packed into a fixed uniform buffer (binding 18), so collection edits never rebuild the frame bind group. The renderer
//! captures the scene from the probe's centre as six cube faces into a shared scratch cube array, reads them back,
//! prefilters them on the CPU with the sky prefilter (`ibl::specular`) and uploads the result into the probe's layers.
//!
//! Interactive rendering starts at most one capture at a time and polls it across frames. Desktop prefiltering runs
//! on a worker. Still captures can wait for the probes so screenshots do not depend on GPU or worker timing.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use bytemuck::{Pod, Zeroable};
use spark_core::clock::Instant;
use spark_core::reflection_probe::{MAX_PROBE_RESOLUTION, MAX_REFLECTION_PROBES, ProbeUpdate, ReflectionProbe};
use spark_core::{Mat4, ObjectId, Vec3, World};

use crate::consts::*;
use crate::ibl::*;
use crate::limits::{HEADER_WORDS, MAX_CAPTURE_LIGHTS, RANGE_WORDS};
use crate::stats::ProbeRefresh;
use crate::uniforms::LightUniform;

/// Group 0 binding of the probe records.
pub(crate) const PROBE_BUFFER_BINDING: u32 = 18;
/// Group 0 binding of the prefiltered probe cubes.
pub(crate) const PROBE_CUBE_BINDING: u32 = 19;
/// Side of a stored probe cubemap (pixels). A reflection seen in a surface is filtered by the surface's roughness,
/// and the mip chain hides the rest: a sharper cube would cost memory without showing.
pub(crate) const PROBE_SIZE: u32 = 32;
/// One mip per roughness level of a [`PROBE_SIZE`] cube down to 1x1.
pub(crate) const PROBE_MIPS: u32 = 6;
/// Six cube faces per probe slot.
pub(crate) const PROBE_LAYERS: u32 = MAX_REFLECTION_PROBES as u32 * 6;
/// Mips of the capture target: [`MAX_PROBE_RESOLUTION`] halving down to the smallest accepted capture side.
pub(crate) const CAPTURE_MIPS: u32 = 4;
/// Near plane of a probe capture (m). The probe has no camera geometry in front of it.
pub(crate) const CAPTURE_NEAR: f32 = 0.05;
/// Far plane of a probe capture (m): a level or a skybox farther than this is outside every practical probe box.
pub(crate) const CAPTURE_FAR: f32 = 100.0;

// The same storage layout as clusters.rs, but a single range covers the entire cubemap.
const CAPTURE_INDEX_BASE: usize = HEADER_WORDS + RANGE_WORDS;
const CAPTURE_CLUSTER_WORDS: usize = CAPTURE_INDEX_BASE + MAX_CAPTURE_LIGHTS;

/// Matches `struct ReflectionProbe` in `sky.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct ProbeRecord {
    /// xyz = box centre (m), w = slot in the cube array (layer = slot * 6 + face).
    position: [f32; 4],
    /// xyz = box half extents (m), w = blend (0 = the probe does not apply).
    extents: [f32; 4],
    /// xyz = current centre minus the capture origin; w unused.
    box_from_capture: [f32; 4],
}

pub(crate) const BUFFER_SIZE: u64 = (MAX_REFLECTION_PROBES * std::mem::size_of::<ProbeRecord>()) as u64;

/// Script handles and generational scene ids are independent namespaces. Neither may inherit the other's cube.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeOwner {
    Script(u64),
    Scene(ObjectId),
}

#[derive(Clone, Copy, PartialEq)]
struct SceneProbe {
    object: ObjectId,
    probe: ReflectionProbe,
    revision: u64,
    local_edit: u64,
}

type SceneSlots = [Option<SceneProbe>; MAX_REFLECTION_PROBES];

pub(crate) struct Probes {
    pub(crate) buffer: wgpu::Buffer,
    /// Scratch bindings 6 and 10 used only by the probe frame group, never by the main view.
    pub(crate) lights: wgpu::Buffer,
    pub(crate) clusters: wgpu::Buffer,
    cube: wgpu::Texture,
    /// `CubeArray` view of `cube` bound to the surface and skybox shaders.
    pub(crate) view: wgpu::TextureView,
    capture: Capture,
    captured: [Option<ProbeKey>; MAX_REFLECTION_PROBES],
    authored: SceneSlots,
    warned_overflow: bool,
    /// `ReflectionProbes::version` already uploaded to `buffer`.
    uploaded: Option<u64>,
    /// Length of the packed, published prefix. Cube layers keep their stable slots; a hole, a
    /// zero-blend probe or a first capture in flight costs no per-fragment iteration.
    pub(crate) count: u32,
    pending: Option<ProbeJob>,
    next_slot: usize,
    draw: u64,
    refresh: ProbeRefresh,
    #[cfg(not(target_arch = "wasm32"))]
    filter: Option<mpsc::SyncSender<FilterRequest>>,
}

/// Retain the actual origin of an in-flight or published image, never the latest requested one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ProbeKey {
    slot: usize,
    id: ProbeOwner,
    revision: u64,
    level: (u64, u64),
    origin: Vec3,
}

impl ProbeKey {
    /// Blend zero reserves a handle and its stable slot but never consumes the one interactive
    /// capture. Re-enabling the probe is a settings edit and requests fresh geometry.
    fn needs_capture(self, probe: &ReflectionProbe, existing: Option<Self>) -> bool {
        probe.blend > 0.0 && (probe.update == ProbeUpdate::Always || existing != Some(self))
    }

    fn current_probe<'a>(self, world: &'a World, authored: &'a SceneSlots) -> Option<&'a ReflectionProbe> {
        if self.level != level_key(world) {
            return None;
        }
        match self.id {
            ProbeOwner::Script(id) => world.reflection_probes.probe_for_capture(self.slot, id, self.revision, self.origin),
            ProbeOwner::Scene(id) => {
                let p = authored[self.slot].as_ref()?;
                (p.object == id && p.revision == self.revision && p.probe.accepts_origin(self.origin)).then_some(&p.probe)
            }
        }
    }
}

/// Two previews may use the same renderer, both starting at generation zero with probe #1.
pub(crate) fn level_key(world: &World) -> (u64, u64) {
    (world.reflection_probes.epoch(), world.level().generation)
}

type ProbeLevels = Vec<Vec<[f32; 4]>>;

pub(crate) struct ProbeReadback {
    buffer: wgpu::Buffer,
    ready: Receiver<Result<(), wgpu::BufferAsyncError>>,
    size: u32,
    padded: u32,
    format: wgpu::TextureFormat,
}

impl ProbeReadback {
    pub(crate) fn new(buffer: wgpu::Buffer, size: u32, padded: u32, format: wgpu::TextureFormat) -> Self {
        let (send, ready) = mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        Self { buffer, ready, size, padded, format }
    }

    fn filter(self) -> Result<ProbeLevels, String> {
        let slice = self.buffer.slice(..);
        let data = slice.get_mapped_range().map_err(|error| format!("{error:?}"))?;
        let faces = decode_faces(&data, self.size, self.padded, self.format);
        drop(data);
        self.buffer.unmap();
        let source = faces.and_then(|faces| CubeSource::from_linear(self.size, faces)).ok_or("invalid probe face data")?;
        Ok(specular(&source, PROBE_SIZE, PROBE_MIPS))
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FilterRequest {
    readback: ProbeReadback,
    done: mpsc::Sender<Result<ProbeLevels, String>>,
}

/// One reusable worker per renderer, with no backlog. If a level is unloaded while it is filtering, dropping the
/// result receiver cancels publication and the next level can submit new GPU work without waiting for the old one.
#[cfg(not(target_arch = "wasm32"))]
fn filter_worker() -> Result<mpsc::SyncSender<FilterRequest>, String> {
    let (send, receive) = mpsc::sync_channel::<FilterRequest>(0);
    std::thread::Builder::new()
        .name("spark-probe-filter".into())
        .spawn(move || {
            while let Ok(request) = receive.recv() {
                let _ = request.done.send(request.readback.filter());
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(send)
}

enum ProbeJobState {
    Readback(ProbeReadback),
    Mapped(ProbeReadback),
    #[cfg(not(target_arch = "wasm32"))]
    Filtering(Receiver<Result<ProbeLevels, String>>),
}

struct ProbeJob {
    key: ProbeKey,
    started: Instant,
    start_draw: u64,
    state: ProbeJobState,
}

/// Shared scratch target of every capture: six faces, mips down to the smallest accepted resolution, and a depth
/// target per mip. One probe is rendered at a time, so one target serves all of them.
pub(crate) struct Capture {
    pub(crate) texture: wgpu::Texture,
    /// `[mip][face]`: a render pass attachment is one 2D slice, never the whole array.
    pub(crate) color: [[wgpu::TextureView; 6]; CAPTURE_MIPS as usize],
    pub(crate) depth: [wgpu::TextureView; CAPTURE_MIPS as usize],
}

impl Probes {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat, scene_format: wgpu::TextureFormat) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark reflection probes"),
            size: BUFFER_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cube = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark reflection probe cubes"),
            size: wgpu::Extent3d { width: PROBE_SIZE, height: PROBE_SIZE, depth_or_array_layers: PROBE_LAYERS },
            mip_level_count: PROBE_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view =
            cube.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::CubeArray), ..Default::default() });
        let storage = |label, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            buffer,
            lights: storage("spark probe lights", size_of::<[LightUniform; MAX_CAPTURE_LIGHTS]>()),
            clusters: storage("spark probe light indices", size_of::<[u32; CAPTURE_CLUSTER_WORDS]>()),
            cube,
            view,
            capture: Capture::new(device, scene_format),
            captured: [None; MAX_REFLECTION_PROBES],
            authored: [None; MAX_REFLECTION_PROBES],
            warned_overflow: false,
            uploaded: None,
            count: 0,
            pending: None,
            next_slot: 0,
            draw: 0,
            refresh: ProbeRefresh::default(),
            #[cfg(not(target_arch = "wasm32"))]
            filter: None,
        }
    }

    /// One upload per cube, not per face. A 1x1x1 grid always selects range zero, regardless of the face's view.
    /// Its list contains just the packed indices; the usual shader still tests distance, cone and surface normal.
    pub(crate) fn upload_lights(&self, queue: &wgpu::Queue, scene: &spark_core::Scene, mats: &[Mat4], vis: &[bool], origin: Vec3) -> u32 {
        let mut lights = [LightUniform::zeroed(); MAX_CAPTURE_LIGHTS];
        let count = crate::lighting::collect_probe_lights(scene, mats, vis, origin, &mut lights);
        if count == 0 {
            return 0; // cluster_light_range skips both buffers when frame.light_count.x is zero.
        }
        let mut words = [0u32; CAPTURE_CLUSTER_WORDS];
        let base = CAPTURE_INDEX_BASE as u32;
        words[..HEADER_WORDS].copy_from_slice(&[1, 1, 1, RANGE_WORDS as u32, HEADER_WORDS as u32, base, count as u32, 0]);
        words[HEADER_WORDS..CAPTURE_INDEX_BASE].copy_from_slice(&[base, count as u32]);
        for (i, index) in words[CAPTURE_INDEX_BASE..].iter_mut().take(count).enumerate() {
            *index = i as u32;
        }
        queue.write_buffer(&self.lights, 0, bytemuck::cast_slice(&lights[..count]));
        queue.write_buffer(&self.clusters, 0, bytemuck::cast_slice(&words[..CAPTURE_INDEX_BASE + count]));
        count as u32
    }

    /// The capture scratch target, for the passes the renderer records into it.
    pub(crate) fn capture(&self) -> &Capture {
        &self.capture
    }

    pub(crate) fn begin_frame(&mut self) {
        self.draw = self.draw.wrapping_add(1);
        self.refresh = ProbeRefresh::default();
    }

    pub(crate) fn refresh(&self) -> ProbeRefresh {
        ProbeRefresh { pending: self.is_pending(), ..self.refresh }
    }

    pub(crate) fn level_changed(&mut self) {
        if self.pending.take().is_some() {
            self.refresh.stale += 1;
        }
        self.next_slot = 0;
        self.captured.fill(None);
        self.authored.fill(None);
        self.warned_overflow = false;
        self.uploaded = None;
    }

    /// Reconcile visible scene nodes before accepting any asynchronous work. Script handles keep their own slots.
    /// World-space boxes follow their node's centre, even off camera. Other scene edits must not dirty a still probe.
    pub(crate) fn prepare(&mut self, world: &World, matrices: &[Mat4], visible: &[bool]) {
        let mut free = [true; MAX_REFLECTION_PROBES];
        for (slot, ..) in world.reflection_probes.entries() {
            free[slot] = false;
        }
        let mut candidates = world.scene.iter().filter_map(|(object, node)| {
            let spec = node.reflection_probe?;
            let i = object.index() as usize;
            if !visible[i] {
                return None;
            }
            let position = matrices[i].transform_point3(Vec3::ZERO);
            let local_edit = world.scene.reflection_probe_revision(object);
            Some(SceneProbe { object, probe: spec.at(position), revision: self.draw, local_edit })
        });

        // Select in scene order, reserve surviving slots first, then assign newcomers from the high end (scripts
        // normally grow from slot zero). All scratch space is bounded even when a file contains thousands of probes.
        let mut next = [None; MAX_REFLECTION_PROBES];
        let mut newcomers = [None; MAX_REFLECTION_PROBES];
        for (i, mut entry) in candidates.by_ref().take(MAX_REFLECTION_PROBES - world.reflection_probes.len()).enumerate() {
            let previous = self.authored.iter().enumerate().find_map(|(slot, p)| p.filter(|p| p.object == entry.object).map(|p| (slot, p)));
            if let Some((slot, old)) = previous
                && free[slot]
            {
                free[slot] = false;
                if old.local_edit == entry.local_edit && entry.probe.tracks(&old.probe) {
                    entry.revision = old.revision;
                }
                next[slot] = Some(entry);
            } else {
                newcomers[i] = Some(entry);
            }
        }
        for (slot, entry) in (0..MAX_REFLECTION_PROBES).rev().filter(|&i| free[i]).zip(newcomers.into_iter().flatten()) {
            next[slot] = Some(entry);
        }
        if !self.warned_overflow && candidates.next().is_some() {
            log::warn!("reflection probe limit ({MAX_REFLECTION_PROBES}): skipping excess scene probes; script probes keep their slots");
            self.warned_overflow = true;
        }
        if self.authored != next {
            self.authored = next;
            self.uploaded = None;
        }
    }

    fn entries(&self, world: &World) -> impl Iterator<Item = (ProbeKey, ReflectionProbe)> {
        let level = level_key(world);
        let script = world.reflection_probes.entries().map(|(slot, id, rev, p)| (slot, ProbeOwner::Script(id), rev, *p));
        let scene = self
            .authored
            .iter()
            .enumerate()
            .filter_map(|(slot, entry)| entry.map(|p| (slot, ProbeOwner::Scene(p.object), p.revision, p.probe)));
        script.chain(scene).map(move |(slot, id, revision, probe)| (ProbeKey { slot, id, revision, level, origin: probe.position }, probe))
    }

    /// Uploads the probe records when the world's collection changed. `self.count` is what the shader loops over.
    pub(crate) fn sync(&mut self, queue: &wgpu::Queue, world: &World) {
        let probes = &world.reflection_probes;
        if self.uploaded == Some(probes.version()) {
            return;
        }
        self.uploaded = Some(probes.version());
        let mut records = [ProbeRecord::zeroed(); MAX_REFLECTION_PROBES];
        let mut count = 0;
        for (slot, captured) in self.captured.iter_mut().enumerate() {
            let Some(key) = *captured else { continue };
            let Some(probe) = key.current_probe(world, &self.authored) else {
                // Invalidate permanently: returning to the former location must not resurrect the old cube.
                *captured = None;
                continue;
            };
            if probe.blend <= 0.0 {
                continue;
            }
            // Preserve slot order for overlapping boxes, but never move the actual cubemap.
            records[count] = ProbeRecord {
                position: probe.position.extend(slot as f32).to_array(),
                extents: probe.half_extents().extend(probe.blend.clamp(0.0, 1.0)).to_array(),
                box_from_capture: (probe.position - key.origin).extend(0.0).to_array(),
            };
            count += 1;
        }
        self.count = count as u32;
        if count > 0 {
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&records[..count]));
        }
    }

    /// Fixed-size round robin over physical slots, not the packed publication order. A hole,
    /// disabled probe or just-finished Always capture cannot displace the next eligible request.
    pub(crate) fn due(&self, world: &World) -> impl Iterator<Item = (ProbeKey, ReflectionProbe)> + use<> {
        let mut turns = [None; MAX_REFLECTION_PROBES];
        if !self.is_pending() {
            for (key, probe) in self.entries(world) {
                if key.needs_capture(&probe, self.captured[key.slot]) {
                    let turn = (key.slot + MAX_REFLECTION_PROBES - self.next_slot) % MAX_REFLECTION_PROBES;
                    turns[turn] = Some((key, probe));
                }
            }
        }
        turns.into_iter().flatten()
    }

    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn set_pending(&mut self, key: ProbeKey, readback: ProbeReadback, started: Instant) {
        self.refresh.submitted += 1;
        self.next_slot = (key.slot + 1) % MAX_REFLECTION_PROBES;
        self.pending = Some(ProbeJob { key, started, start_draw: self.draw, state: ProbeJobState::Readback(readback) });
    }

    /// Poll the GPU readback or CPU prefilter without waiting in interactive frames.
    pub(crate) fn advance(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, world: &World, wait: bool) {
        let Some(job) = self.pending.take() else { return };
        // Check before poll/recv: neither a screenshot nor the next valid probe should have to wait for stale work.
        // A still recaptures Always from this draw's geometry and honours a newer explicit refresh.
        // Never block on a previous job only to overwrite its cube immediately. Interactive refreshes
        // still coalesce: continuous update() calls must let an earlier result finish.
        let superseded = wait
            && job.start_draw != self.draw
            && self.entries(world).any(|(key, probe)| key.slot == job.key.slot && key.needs_capture(&probe, Some(job.key)));
        if superseded || job.key.current_probe(world, &self.authored).is_none_or(|probe| probe.blend <= 0.0) {
            self.refresh.stale += 1;
            return;
        }
        if let Err(error) = self.finish_job(job, device, queue, wait) {
            self.refresh.failed += 1;
            log::warn!("reflection probe capture failed: {error}");
        }
    }

    fn finish_job(&mut self, job: ProbeJob, device: &wgpu::Device, queue: &wgpu::Queue, wait: bool) -> Result<(), String> {
        let key = job.key;
        let mut state = job.state;
        let levels = loop {
            match state {
                ProbeJobState::Readback(readback) => {
                    let poll = if wait { wgpu::PollType::wait_indefinitely() } else { wgpu::PollType::Poll };
                    device.poll(poll).map_err(|error| error.to_string())?;
                    match readback.ready.try_recv() {
                        Ok(result) => result.map_err(|error| error.to_string())?,
                        Err(TryRecvError::Empty) if !wait => {
                            self.pending = Some(ProbeJob { state: ProbeJobState::Readback(readback), ..job });
                            return Ok(());
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                    state = ProbeJobState::Mapped(readback);
                }
                ProbeJobState::Mapped(readback) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    if !wait {
                        let worker = match &self.filter {
                            Some(worker) => worker,
                            None => self.filter.insert(filter_worker()?),
                        };
                        let (done, receive) = mpsc::channel();
                        let state = match worker.try_send(FilterRequest { readback, done }) {
                            Ok(()) => ProbeJobState::Filtering(receive),
                            Err(mpsc::TrySendError::Full(request)) => ProbeJobState::Mapped(request.readback),
                            Err(mpsc::TrySendError::Disconnected(_)) => {
                                self.filter = None;
                                return Err("reflection probe worker stopped".into());
                            }
                        };
                        self.pending = Some(ProbeJob { state, ..job });
                        return Ok(());
                    }
                    break readback.filter()?;
                }
                #[cfg(not(target_arch = "wasm32"))]
                ProbeJobState::Filtering(receive) => {
                    if wait {
                        break receive.recv().map_err(|error| error.to_string())??;
                    }
                    match receive.try_recv() {
                        Ok(levels) => break levels?,
                        Err(TryRecvError::Empty) => {
                            self.pending = Some(ProbeJob { state: ProbeJobState::Filtering(receive), ..job });
                            return Ok(());
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
        };
        write_cube_array_levels(queue, &self.cube, key.slot as u32 * 6, &levels);
        self.captured[key.slot] = Some(key);
        self.uploaded = None;
        self.refresh.completed += 1;
        // A still may also drain an interactive capture. Count it, but do not report its wait as async latency.
        // WebAssembly filters on the frame thread and has no asynchronous worker.
        if wait || cfg!(target_arch = "wasm32") {
            self.refresh.blocking_completed += 1;
        } else {
            self.refresh.async_latency = Some(job.started.elapsed());
            self.refresh.async_frames = self.draw.wrapping_sub(job.start_draw);
        }
        Ok(())
    }
}

impl Capture {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let size = wgpu::Extent3d { width: MAX_PROBE_RESOLUTION, height: MAX_PROBE_RESOLUTION, depth_or_array_layers: 6 };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark reflection probe capture"),
            size,
            mip_level_count: CAPTURE_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark reflection probe capture depth"),
            size: wgpu::Extent3d { width: MAX_PROBE_RESOLUTION, height: MAX_PROBE_RESOLUTION, depth_or_array_layers: 1 },
            mip_level_count: CAPTURE_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let color = std::array::from_fn(|mip| {
            std::array::from_fn(|face| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_mip_level: mip as u32,
                    mip_level_count: Some(1),
                    base_array_layer: face as u32,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
        });
        let depth = std::array::from_fn(|mip| {
            depth.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: mip as u32,
                mip_level_count: Some(1),
                ..Default::default()
            })
        });
        Self { texture, color, depth }
    }
}

/// View and projection of one face of a probe capture (+X, -X, +Y, -Y, +Z, -Z), 90 degree square, reversed depth.
pub(crate) fn capture_view_proj(position: Vec3, face: usize) -> (Mat4, Mat4) {
    const FACES: [(Vec3, Vec3); 6] = [
        (Vec3::X, Vec3::NEG_Y),
        (Vec3::NEG_X, Vec3::NEG_Y),
        (Vec3::Y, Vec3::Z),
        (Vec3::NEG_Y, Vec3::NEG_Z),
        (Vec3::Z, Vec3::NEG_Y),
        (Vec3::NEG_Z, Vec3::NEG_Y),
    ];
    let (dir, up) = FACES[face.min(FACES.len() - 1)];
    // The scene pipeline compares depth with `Greater` against a 0.0 clear, so the capture must use the same
    // reversed projection the render camera does; a standard 0..1 projection would keep the farthest surface.
    let camera = spark_core::Camera { fov: 90.0, near: CAPTURE_NEAR, far: CAPTURE_FAR, ..Default::default() };
    let proj = camera.render_projection(1.0);
    (spark_core::glam::camera::rh::view::look_to_mat4(position, dir, up), proj)
}

/// Turns the six read-back faces of a capture (linear colour, `size * size` each, rows `padded` bytes apart) into the
/// faces [`crate::ibl::CubeSource::from_linear`] and the prefilter expect.
pub(crate) fn decode_faces(data: &[u8], size: u32, padded: u32, format: wgpu::TextureFormat) -> Option<Vec<Vec<[f32; 3]>>> {
    let bytes = crate::ibl::bytes_per_texel(format);
    let mut faces = Vec::with_capacity(6);
    for face in 0..6 {
        let mut texels = Vec::with_capacity((size * size) as usize);
        // A right-handed capture looks down the face with the cube's +V as camera-up.
        // Raster rows run down from +NDC Y; IBL rows run in the opposite direction.
        // Flip on readback, not in the projection (which would also flip the winding).
        for y in (0..size).rev() {
            let row = (face * size + y) * padded;
            for x in 0..size {
                let start = row + x * bytes;
                let texel = data.get(start as usize..(start + bytes) as usize)?;
                let color = match format {
                    wgpu::TextureFormat::Rgba16Float => [
                        half_to_f32(u16::from_le_bytes([texel[0], texel[1]])),
                        half_to_f32(u16::from_le_bytes([texel[2], texel[3]])),
                        half_to_f32(u16::from_le_bytes([texel[4], texel[5]])),
                    ],
                    wgpu::TextureFormat::Rgba8UnormSrgb => {
                        [srgb8_to_linear(texel[0]), srgb8_to_linear(texel[1]), srgb8_to_linear(texel[2])]
                    }
                    // The scene format is one of the two above; anything else is read as linear 8-bit.
                    _ => [f32::from(texel[0]) / 255.0, f32::from(texel[1]) / 255.0, f32::from(texel[2]) / 255.0],
                };
                texels.push(color);
            }
        }
        faces.push(texels);
    }
    Some(faces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProbeOwner::{Scene, Script};

    const NO_NODES: SceneSlots = [None; MAX_REFLECTION_PROBES];

    #[test]
    fn a_frame_submits_probe_work_and_later_frames_publish_it() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        let mut world = World::new();
        let hidden =
            world.reflection_probes.add(ReflectionProbe { resolution: 16, blend: 0.0, update: ProbeUpdate::Always, ..Default::default() });
        let id = world.reflection_probes.add(ReflectionProbe { resolution: 16, ..Default::default() });
        renderer.draw_timed(&world).unwrap();
        let started = renderer.last_stats().probe_refresh;
        assert_eq!((started.submitted, started.completed, started.pending), (1, 0, true));
        assert!(renderer.probes.is_pending());
        assert_eq!(renderer.probes.pending.as_ref().unwrap().key.id, Script(id), "zero blend must not occupy the queue");
        assert_eq!(renderer.probes.captured[1], None);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while renderer.probes.captured[1].is_none() {
            assert!(std::time::Instant::now() < deadline, "the probe pipeline did not publish its result");
            renderer.draw_timed(&world).unwrap();
        }
        assert_eq!(renderer.probes.captured[1].map(|key| (key.id, key.revision)), Some((Script(id), 1)));
        assert_eq!(renderer.probes.count, 1);
        assert!(!renderer.probes.is_pending());
        let done = renderer.last_stats().probe_refresh;
        assert_eq!((done.submitted, done.completed, done.stale, done.failed, done.pending), (0, 1, 0, 0, false));
        #[cfg(not(target_arch = "wasm32"))]
        assert!(done.async_latency.is_some() && done.async_frames >= 1 && done.blocking_completed == 0);
        renderer.draw_timed(&world).unwrap();
        assert!(renderer.last_stats().probe_refresh.async_latency.is_none(), "a completion cannot be counted twice");
        world.reflection_probes.get_mut(hidden).unwrap().blend = 1.0;
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.probes.pending.as_ref().unwrap().key.id, Script(hidden));
        world.reflection_probes.get_mut(hidden).unwrap().blend = 0.0;
        renderer.draw_timed(&world).unwrap();
        let cancelled = renderer.last_stats().probe_refresh;
        assert_eq!((cancelled.stale, cancelled.pending, cancelled.submitted), (1, false, 0));
    }

    #[test]
    fn a_completed_job_cannot_replace_the_capture_of_a_reused_slot() {
        let mut world = World::new();
        let old_id = world.reflection_probes.add(ReflectionProbe::default());
        let (slot, id, revision, _) = world.reflection_probes.entries().next().unwrap();
        let request = ProbeKey { slot, id: Script(id), revision, level: level_key(&world), origin: Vec3::ZERO };
        assert!(request.current_probe(&world, &NO_NODES).is_some());
        assert!(world.reflection_probes.remove(old_id));
        world.reflection_probes.add(ReflectionProbe::default());
        assert!(request.current_probe(&world, &NO_NODES).is_none());
    }

    #[test]
    fn refresh_is_not_an_edit_and_the_same_counters_in_another_world_do_not_match() {
        let mut world = World::new();
        let mut other = World::new();
        let id = world.reflection_probes.add(ReflectionProbe::default());
        assert_eq!(other.reflection_probes.add(ReflectionProbe::default()), id);
        let request = ProbeKey { slot: 0, id: Script(id), revision: 1, level: level_key(&world), origin: Vec3::ZERO };
        assert!(request.current_probe(&other, &NO_NODES).is_none());
        world.reflection_probes.touch(id);
        assert!(request.current_probe(&world, &NO_NODES).is_some());
        world.reflection_probes.get_mut(id).unwrap().position = Vec3::X;
        assert!(request.current_probe(&world, &NO_NODES).is_none());
        let moved = ProbeKey { revision: 3, origin: Vec3::X, ..request };
        assert!(moved.current_probe(&world, &NO_NODES).is_some());
        world.note_scene_loaded("another.scene", true);
        assert!(moved.current_probe(&world, &NO_NODES).is_none());
        let before_rewind = ProbeKey { level: level_key(&world), ..moved };
        let checkpoint = world.snapshot();
        world.restore(&checkpoint).unwrap();
        assert!(before_rewind.current_probe(&world, &NO_NODES).is_none());
        assert_eq!(world.reflection_probes.get(id).unwrap().position, Vec3::X);
    }

    #[test]
    fn scene_changes_cancel_old_work_and_always_does_not_starve_other_modes() {
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        renderer.set_occlusion(false);
        let mut world = World::new();
        let cube = world.add_mesh(spark_core::MeshData::cube(1.0));
        let wall = world.spawn(cube, spark_core::Material::unlit(spark_core::Color::rgb(1.0, 0.0, 0.0)));
        world.scene[wall].transform.position = Vec3::NEG_X * 2.5;
        world.scene[wall].transform.scale = Vec3::new(0.5, 6.0, 6.0);
        world.render.gi_probes =
            Some(spark_core::render::GiProbes { min: Vec3::splat(-3.0), max: Vec3::splat(3.0), spacing: 1.0, ..Default::default() });
        let probe = ReflectionProbe { resolution: 16, ..Default::default() };
        let first = world.reflection_probes.add(probe);
        renderer.draw_timed(&world).unwrap();
        assert!(renderer.gi_probes.sample(Vec3::ZERO, Vec3::NEG_X)[0] > 0.01);
        let mut other = World::new();
        // Keep the frame number and grid identical: only the world changed. The 7³ grid exceeds
        // two frame budgets, so a stale centre cannot be fixed by an incidental second trace.
        other.render.gi_probes = world.render.gi_probes;
        let plane = other.add_mesh(spark_core::MeshData::plane(2.0, 2.0));
        assert_eq!(other.reflection_probes.add(probe), first);
        renderer.draw_timed(&other).unwrap();
        let clear = renderer.gi_probes.sample(Vec3::ZERO, Vec3::NEG_X);
        assert!(clear[3] > 0.99 && clear[0] == 0.0, "{clear:?}");
        assert_eq!(renderer.last_stats().probe_refresh.stale, 1);
        assert_eq!(renderer.meshes[plane.0 as usize].as_ref().unwrap().index_count, 6);
        assert_eq!(renderer.probes.pending.as_ref().unwrap().key.level, level_key(&other));
        assert_eq!(renderer.probes.captured[0], None);
        renderer.screenshot(&other).unwrap();
        let still = renderer.last_stats().probe_refresh;
        assert_eq!((still.completed, still.blocking_completed, still.async_latency), (1, 1, None));
        assert!(renderer.probes.due(&other).next().is_none());

        #[cfg(not(target_arch = "wasm32"))]
        {
            // Deliberately keep the sender alive: a stale filter must be dropped, not polled until it finishes.
            let (send, receive) = mpsc::channel();
            let key = ProbeKey { slot: 0, id: Script(first), revision: 1, level: level_key(&other), origin: Vec3::ZERO };
            renderer.probes.pending =
                Some(ProbeJob { key, started: Instant::now(), start_draw: renderer.probes.draw, state: ProbeJobState::Filtering(receive) });
            other.reflection_probes.get_mut(first).unwrap().position = Vec3::X;
            renderer.draw_timed(&other).unwrap();
            assert!(send.send(Ok(Vec::new())).is_err());
            let cancelled = renderer.last_stats().probe_refresh;
            assert_eq!((cancelled.stale, cancelled.completed, cancelled.async_latency), (1, 0, None));
            assert_eq!(renderer.probes.pending.as_ref().unwrap().key.revision, 2);
        }
        other.reflection_probes.get_mut(first).unwrap().update = ProbeUpdate::Always;
        let manual = other.reflection_probes.add(ReflectionProbe { update: ProbeUpdate::Manual, ..probe });
        other.note_scene_loaded("arena.scene", true);
        renderer.draw_timed(&other).unwrap();
        assert_eq!(renderer.probes.pending.as_ref().unwrap().key.id, Script(first));
        // A pending job from the former level cannot occupy the only slot after another level change.
        other.note_scene_loaded("gallery.scene", true);
        renderer.draw_timed(&other).unwrap();
        assert_eq!(renderer.probes.pending.as_ref().unwrap().key.level, level_key(&other));
        assert_eq!(renderer.probes.captured[0], None);
        renderer.probes.advance(&renderer.device, &renderer.queue, &other, true);
        assert_eq!(renderer.probes.due(&other).next().unwrap().0.id, Script(manual));
        renderer.screenshot(&other).unwrap();
        assert_eq!(renderer.probes.captured[1].map(|key| (key.id, key.revision)), Some((Script(manual), 1)));
        assert_eq!(renderer.probes.due(&other).count(), 1);
        assert_eq!(renderer.probes.due(&other).next().unwrap().0.id, Script(first));
        other.reflection_probes.touch(manual);
        assert_eq!(renderer.probes.due(&other).next().unwrap().0.id, Script(manual));
        other.reset();
        renderer.draw_timed(&other).unwrap();
        assert!(!renderer.probes.is_pending());
        assert_eq!(renderer.probes.count, 0);
        assert!(renderer.probes.captured.iter().all(Option::is_none));
    }

    #[test]
    fn always_probes_follow_off_camera_point_and_spot_lights() {
        use spark_core::{Color, Light, Material, MeshData, Quat, render::DebugView};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        renderer.set_occlusion(false);
        renderer.set_gpu_culling(false);
        let mut world = World::new();
        world.scene.sun.intensity = 0.0;
        world.scene.ambient = Color::BLACK;
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::Z * 2.4;
        world.scene.camera.look_at(Vec3::ZERO);
        let cube = world.add_mesh(MeshData::cube(1.0));
        world.spawn(cube, Material::pbr(Color::WHITE, 1.0, 0.05));
        let wall = world.spawn(cube, Material::color(Color::WHITE));
        world.scene[wall].transform.position = Vec3::Z * 5.0;
        world.scene[wall].transform.scale = Vec3::new(12.0, 12.0, 1.0);
        let id = world.reflection_probes.add(ReflectionProbe {
            position: Vec3::Z * 2.0,
            size: Vec3::splat(8.0),
            resolution: 32,
            update: ProbeUpdate::Always,
            ..Default::default()
        });

        // A whole budget of distant lamps precedes the one that can reach the white wall.
        // All are behind the camera and outside the mirror's direct lighting range.
        for i in 0..MAX_CAPTURE_LIGHTS {
            let far = world.spawn_empty();
            world.scene[far].transform.position = Vec3::Z * (8.0 + i as f32);
            world.scene[far].light = Some(Light::point(Color::WHITE, 1.0, 0.5));
        }
        let pivot = world.spawn_empty();
        let lamp = world.spawn_empty();
        world.scene.set_parent(lamp, Some(pivot)).unwrap();
        world.scene[pivot].transform.position = Vec3::Z * 3.9;
        world.scene[lamp].light = Some(Light::point(Color::rgb(1.0, 0.0, 0.0), 4.0, 1.3));
        let red = renderer.screenshot(&world).unwrap().pixel(16, 16);
        assert_eq!(renderer.last_stats().cluster_lights, 0);
        assert!(red[0] > 100 && red[2] < 30, "expected the point-lit reflection: {red:?}");

        renderer.draw_timed(&world).unwrap();
        assert!(renderer.probes.is_pending());
        world.scene[lamp].light = Some(Light::spot(Color::rgb(0.0, 0.0, 1.0), 4.0, 1.3, std::f32::consts::FRAC_PI_2, 0.2));
        world.scene[pivot].transform.rotation = Quat::from_rotation_y(std::f32::consts::PI);
        let blue = renderer.screenshot(&world).unwrap().pixel(16, 16);
        let still = renderer.last_stats().probe_refresh;
        assert_eq!((still.stale, still.submitted, still.blocking_completed), (1, 1, 1), "do not filter the obsolete red capture");
        assert!(blue[2] > 100 && blue[0] < 30, "expected the spot-lit reflection: {blue:?}");
        world.scene[pivot].transform.rotation = Quat::IDENTITY;
        let dark = renderer.screenshot(&world).unwrap().pixel(16, 16);
        assert!(dark[0] < 30 && dark[2] < 30, "spot turned away from the wall: {dark:?}");

        // The far face of the moving box (z=4.5) is the white wall. A small red pool of light on
        // it tests parallax: sampling as if the old cube came from the live centre misses the pool.
        world.scene[lamp].light = Some(Light::point(Color::rgb(1.0, 0.0, 0.0), 4.0, 1.3));
        let size = Vec3::new(4.0, 8.0, 5.0);
        world.reflection_probes.get_mut(id).unwrap().size = size;
        check_moving_box(&mut renderer, &mut world, |w, x| w.reflection_probes.get_mut(id).unwrap().position.x = x);
        // A teleport and undo before the next draw still cancel the in-flight and published images.
        world.reflection_probes.get_mut(id).unwrap().position.x = 8.0;
        world.reflection_probes.get_mut(id).unwrap().position.x = 0.5;
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.last_stats().probe_refresh.stale, 1);
        assert!(renderer.probes.captured[0].is_none());
        assert!(world.reflection_probes.remove(id));

        let node = world.spawn_empty();
        let parent = world.spawn_empty();
        world.scene[parent].transform.scale = Vec3::splat(0.01);
        world.scene.set_parent(node, Some(parent)).unwrap();
        let spec = spark_core::ReflectionProbeComponent { size, update: ProbeUpdate::Always, resolution: 32, ..Default::default() };
        world.scene[node].reflection_probe = Some(spec);
        world.scene[node].transform.position.z = 200.0;
        check_moving_box(&mut renderer, &mut world, |w, x| w.scene[node].transform.position.x = x * 100.0);

        // A remove/reattach on the same live ObjectId between draws invalidates both kinds of history.
        world.scene[node].reflection_probe = None;
        world.scene[node].reflection_probe = Some(spec);
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.last_stats().probe_refresh.stale, 1);
        assert!(renderer.probes.captured.iter().all(Option::is_none));

        // Move the spot into the main view. Its 90-degree cone covers 4.5 pixels of the cube
        // face in each direction; its range alone would cover the whole face. Concentric groups
        // of points make six adjacent pixels see 16, 8, 4, 2, 1 and 0 lights in a single draw.
        world.scene[node].reflection_probe = None;
        world.scene.camera.ortho = Some(2.0);
        world.render.msaa = 1;
        world.render.debug_view = DebugView::parse("light_complexity").unwrap();
        let px = 2.0 / 32.0;
        let center = Vec3::new(px * 0.5, -px * 0.5, 0.5);
        world.scene[pivot].transform.position = center + Vec3::Z * (4.5 * px);
        world.scene[lamp].light = Some(Light::spot(Color::WHITE, 1.0, 1.3, std::f32::consts::FRAC_PI_2, 0.2));
        for (number, radius) in [(8, 0.5), (4, 1.5), (2, 2.5), (1, 3.5)] {
            for _ in 0..number {
                let point = world.spawn_empty();
                world.scene[point].transform.position = center + Vec3::Z * (0.25 * px);
                world.scene[point].light = Some(Light::point(Color::WHITE, 1.0, radius * px));
            }
        }
        let black = world.spawn_empty();
        world.scene[black].light = Some(Light::point(Color::BLACK, 1.0, 2.0));
        let map = renderer.screenshot(&world).unwrap();
        let colors = [[255, 0, 0], [255, 255, 0], [0, 255, 0], [0, 255, 255], [0, 0, 255], [0, 0, 0]];
        for (x, [r, g, b]) in colors.into_iter().enumerate() {
            assert_eq!(map.pixel(16 + x as u32, 16), [r, g, b, 255], "light overlap at offset {x}");
        }
    }

    fn check_moving_box(renderer: &mut crate::Renderer, world: &mut World, move_to: impl Fn(&mut World, f32)) {
        // At x=2.25 the mirror centre is outside the box. Only the live box covers it.
        move_to(world, 2.25);
        renderer.draw_timed(world).unwrap();
        let key = renderer.probes.pending.as_ref().unwrap().key;
        assert!(renderer.probes.captured[key.slot].is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut x = 0.5;
        loop {
            assert!(std::time::Instant::now() < deadline, "continuous motion starved {key:?}");
            move_to(world, x);
            x = if x == 0.5 { 0.625 } else { 0.5 };
            renderer.draw_timed(world).unwrap();
            let refresh = renderer.last_stats().probe_refresh;
            assert_eq!((refresh.stale, refresh.failed), (0, 0));
            if refresh.completed != 0 {
                assert_eq!(renderer.probes.captured[key.slot], Some(key));
                assert!(refresh.pending, "Always must submit the next capture");
                break;
            }
        }
        // Read the actual interactive pass. screenshot() would mask the bug with a synchronous recapture.
        let encoder = renderer.device.create_command_encoder(&Default::default());
        let red = renderer.read_capture(encoder).unwrap().pixel(16, 16);
        assert!(red[0] > 100 && red[2] < 30, "expected the displaced red reflection from {key:?}: {red:?}");
    }

    #[test]
    fn a_scene_probe_reflects_the_wall_behind_the_camera_and_follows_its_owner() {
        use spark_core::reflection_probe::ReflectionProbeComponent;
        use spark_core::{Color, Material, MeshData};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        renderer.set_occlusion(false);
        renderer.set_gpu_culling(false);
        let mut world = World::new();
        world.render.shadows = false;
        world.scene.sun.intensity = 0.0;
        world.scene.ambient = Color::BLACK;
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::Z * 3.0;
        world.scene.camera.look_at(Vec3::ZERO);
        let cube = world.add_mesh(MeshData::cube(1.0));
        world.spawn(cube, Material::pbr(Color::WHITE, 1.0, 0.05));
        let wall = world.spawn(cube, Material::unlit(Color::RED));
        world.scene[wall].transform.position = Vec3::Z * 5.0;
        world.scene[wall].transform.scale = Vec3::new(12.0, 12.0, 1.0);

        let room = world.spawn_empty();
        let node = world.spawn_empty();
        world.scene.set_parent(node, Some(room)).unwrap();
        world.scene[room].transform.position = Vec3::Z;
        world.scene[node].transform.position = Vec3::Z * 0.5;
        let spec = ReflectionProbeComponent { resolution: 32, size: Vec3::splat(8.0), ..Default::default() };
        world.scene[node].reflection_probe = Some(spec);
        renderer.draw_timed(&world).unwrap();
        let key = renderer.probes.pending.as_ref().unwrap().key;
        assert_eq!(key.id, Scene(node));
        assert_eq!(renderer.probes.count, 0, "an unpublished cube must not enter the fragment loop");
        assert_eq!(renderer.probes.authored[key.slot].unwrap().probe.position, Vec3::Z * 1.5);

        // A parent motion invalidates the old readback. The still must use the new box on this very draw.
        world.scene[room].transform.position = Vec3::Z * 1.5;
        let reflected = renderer.screenshot(&world).unwrap().pixel(16, 16);
        let refresh = renderer.last_stats().probe_refresh;
        assert_eq!((refresh.stale, refresh.submitted, refresh.completed), (1, 1, 1));
        assert_eq!(renderer.probes.count, 1, "one high-slot scene probe needs exactly one record");
        assert!(reflected[0] > 120 && reflected[0] > reflected[1].saturating_add(60), "expected a red reflection: {reflected:?}");
        world.scene[wall].transform.position.x = 0.2;
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.last_stats().probe_refresh.submitted, 0, "an unrelated edit cannot dirty a Once probe");
        world.scene[room].visible = false;
        let hidden = renderer.screenshot(&world).unwrap().pixel(16, 16);
        assert!(hidden[0] < 30, "the hidden probe left its old reflection: {hidden:?}");
        assert_eq!(renderer.probes.count, 0);

        world.scene[room].visible = true;
        renderer.draw_timed(&world).unwrap();
        assert!(world.destroy_object(node));
        let replacement = world.spawn_empty();
        world.scene[replacement].reflection_probe = Some(spec);
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.last_stats().probe_refresh.stale, 1);
        assert_eq!(renderer.probes.pending.as_ref().unwrap().key.id, Scene(replacement));

        // Filling the budget at runtime displaces the scene capture, not a live script handle.
        let runtime = ReflectionProbe { resolution: 16, ..Default::default() };
        let ids = [(); MAX_REFLECTION_PROBES].map(|()| world.reflection_probes.add(runtime));
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.last_stats().probe_refresh.stale, 1);
        assert!(renderer.probes.authored.iter().all(Option::is_none));
        assert!(ids.iter().all(|&id| world.reflection_probes.get(id).is_some()));
        assert!(world.reflection_probes.remove(ids[0]));
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.probes.authored[0].unwrap().object, replacement);
        assert!(ids[1..].iter().all(|&id| world.reflection_probes.get(id).is_some()));
    }

    #[test]
    fn a_first_probe_sees_the_current_gpu_pose_even_behind_the_camera_with_cpu_culling() {
        use spark_core::animation::GpuSkinJob;
        use spark_core::model::{Primitive, SkinWeights};
        use spark_core::{Color, Material, MeshData, ModelData};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        if !renderer.supports_gpu_skinning() {
            crate::test_support::unavailable("the adapter cannot skin a probe subject");
            return;
        }
        renderer.set_gpu_culling(false);
        renderer.set_occlusion(false);
        let mut world = World::new();
        renderer.configure_skinning(&mut world);
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::ZERO;
        world.scene.camera.look_at(Vec3::NEG_Z);
        world.render.shadows = false;
        let cube = MeshData::cube(2.0);
        let count = cube.vertices.len();
        let mesh = world.add_mesh(cube);
        let skin = SkinWeights { joints: vec![[0; 4]; count], weights: vec![[1.0, 0.0, 0.0, 0.0]; count] };
        let prim = Primitive { mesh, material: Material::unlit(Color::WHITE), skin: Some(skin), morph_targets: vec![], lod: vec![] };
        let object = world.spawn(mesh, prim.material);
        world.scene.get_mut(object).unwrap().transform.position = Vec3::new(3.0, 0.0, 4.0);
        let model = world.assets.add_model(ModelData { meshes: vec![vec![prim]], ..Default::default() });
        world.animator.gpu_jobs.insert(
            object,
            GpuSkinJob { object, mesh, model, mesh_index: 0, primitive: 0, joints: vec![Mat4::from_translation(-3.0 * Vec3::X)] },
        );
        world.reflection_probes.add(ReflectionProbe { resolution: 16, ..Default::default() });
        renderer.draw_timed(&world).unwrap();
        assert_eq!(renderer.last_stats().draw_calls, 0, "probe-only objects leaked into the main pass");
        let ProbeJobState::Readback(readback) = renderer.probes.pending.take().unwrap().state else { panic!("no probe readback") };
        readback.ready.try_recv().unwrap().unwrap();
        let slice = readback.buffer.slice(..);
        let data = slice.get_mapped_range().unwrap();
        let faces = decode_faces(&data, readback.size, readback.padded, readback.format).unwrap();
        // Only the posed cube covers the centre of +Z. The bind pose and an empty first skin buffer do not.
        assert!(faces[4][8 * 16 + 8][0] > 0.9, "the probe did not see the deformed cube");
        drop(data);
        readback.buffer.unmap();
    }

    #[test]
    fn probe_records_fit_one_uniform_binding() {
        assert_eq!(std::mem::size_of::<ProbeRecord>(), 48);
        assert_eq!(BUFFER_SIZE, 384);
        const { assert!(BUFFER_SIZE <= 16 * 1024, "every GPU grants a 16 KiB uniform binding") };
    }

    #[test]
    fn a_capture_reads_back_every_face_row() {
        // Give every camera ray a different red value and include a whole row of padding.
        let size = 2;
        let padded = 16;
        let mut data = vec![0u8; (6 * size * padded) as usize];
        for face in 0..6u32 {
            for y in 0..size {
                for x in 0..size {
                    let i = (face * size + y) * padded + x * 4;
                    data[i as usize] = (face * 4 + y * 2 + x) as u8;
                }
            }
        }
        let faces = decode_faces(&data, size, padded, wgpu::TextureFormat::Rgba8UnormSrgb).expect("six faces");
        let cube = CubeSource::from_linear(size, faces).unwrap();
        for face in 0..6 {
            let (view, projection) = capture_view_proj(Vec3::ZERO, face);
            let inverse = (projection * view).inverse();
            for y in 0..2 {
                for x in 0..2 {
                    let ndc = Vec3::new(x as f32 - 0.5, 0.5 - y as f32, 0.5);
                    let direction = inverse.project_point3(ndc).normalize();
                    let red = cube.sample(direction.to_array())[0];
                    let expected = srgb8_to_linear((face * 4 + y * 2 + x) as u8);
                    assert!((red - expected).abs() < 1e-5, "face {face} at ({x}, {y}): {red} vs {expected}");
                }
            }
        }
    }
}

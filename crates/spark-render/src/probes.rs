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
    /// Captures a level change threw away since the last frame began.
    dropped: u32,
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
            dropped: 0,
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
        words[HEADER_WORDS..CAPTURE_INDEX_BASE].copy_from_slice(&[base, count as u32, 0, 0]);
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
        // Work dropped by a level change before the frame began is reported with this frame.
        self.refresh = ProbeRefresh { stale: std::mem::take(&mut self.dropped), ..Default::default() };
    }

    pub(crate) fn refresh(&self) -> ProbeRefresh {
        ProbeRefresh { pending: self.is_pending(), ..self.refresh }
    }

    pub(crate) fn level_changed(&mut self) {
        if self.pending.take().is_some() {
            self.dropped += 1;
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

    /// The pictures were taken at places that moved with the world.
    pub(crate) fn shift(&mut self, by: Vec3) {
        for key in self.captured.iter_mut().flatten().chain(self.pending.as_mut().map(|job| &mut job.key)) {
            key.origin += by;
        }
        for entry in self.authored.iter_mut().flatten() {
            entry.probe.position += by;
        }
        self.uploaded = None;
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

//! Frame-time accounting for `spark <game> --bench` and `spark report`: one implementation, so both print the same
//! object with the same numbers.

use std::collections::VecDeque;
use std::time::Duration;

use serde_json::{Value, json};
use spark_render::{DiffuseGi, FrameStats, GpuInfo, ProbeRefresh};

/// Keep the latest publications only, never a per-frame log in a running renderer. The counters cover the whole run.
const PROBE_SAMPLE_LIMIT: usize = 1024;

struct ProbeSample {
    started: usize,
    elapsed: Duration,
    frames: u64,
}

#[derive(Default)]
struct ProbeBench {
    submitted: u64,
    completed: u64,
    stale: u64,
    failed: u64,
    blocking_completed: u64,
    pending: bool,
    samples: VecDeque<ProbeSample>,
    evicted_start: Option<usize>,
}

impl ProbeBench {
    /// `index` counts measured draws, not the world's simulation frame (a restored game can start at any frame).
    fn observe(&mut self, index: usize, event: ProbeRefresh) {
        self.submitted += u64::from(event.submitted);
        self.completed += u64::from(event.completed);
        self.stale += u64::from(event.stale);
        self.failed += u64::from(event.failed);
        self.blocking_completed += u64::from(event.blocking_completed);
        self.pending = event.pending;
        let Some(elapsed) = event.async_latency else { return };
        let Some(started) = usize::try_from(event.async_frames).ok().and_then(|age| index.checked_sub(age)) else {
            return; // began before the measured run
        };
        if self.samples.len() == PROBE_SAMPLE_LIMIT {
            self.evicted_start = self.samples.pop_front().map(|sample| sample.started);
        }
        self.samples.push_back(ProbeSample { started, elapsed, frames: event.async_frames });
    }

    fn json(&self, skip: usize) -> Value {
        // A probe that started during shader warm-up and finished just afterwards is still a cold capture.
        let (ms, frames): (Vec<_>, Vec<_>) =
            self.samples.iter().filter(|s| s.started >= skip).map(|s| (s.elapsed.as_secs_f64() * 1000.0, s.frames as f64)).unzip();
        json!({
            "submitted": self.submitted,
            "completed": self.completed,
            "stale": self.stale,
            "failed": self.failed,
            "blocking_completed": self.blocking_completed,
            "pending": self.pending,
            "samples": ms.len(),
            "sample_limit": PROBE_SAMPLE_LIMIT,
            "truncated": self.evicted_start.is_some_and(|start| start >= skip),
            // An empty distribution is not an instantaneous refresh.
            "latency_ms": (!ms.is_empty()).then(|| measure(&ms)),
            "latency_frames": (!frames.is_empty()).then(|| measure(&frames)),
        })
    }
}

/// Peaks and totals include cold starts. Only active GI draws after warmup contribute to
/// the frame-thread distribution. Reflection captures have their own unrelated statistics.
#[derive(Default)]
struct GiBench {
    cpu: Vec<(usize, Duration)>,
    max_traced: u32,
    max_attempts: u32,
    max_streamed: u32,
    max_upload: u64,
    uploaded: u64,
    streamed: u64,
}

impl GiBench {
    fn observe(&mut self, index: usize, work: DiffuseGi) {
        if work.probes == 0 {
            return;
        }
        self.cpu.push((index, work.cpu));
        self.max_traced = self.max_traced.max(work.traced);
        self.max_attempts = self.max_attempts.max(work.stream_attempts);
        self.max_streamed = self.max_streamed.max(work.streamed);
        self.max_upload = self.max_upload.max(work.atlas_upload_bytes);
        self.uploaded += work.atlas_upload_bytes;
        self.streamed += u64::from(work.streamed);
    }

    fn json(&self, skip: usize) -> Value {
        let ms: Vec<_> = self.cpu.iter().filter(|(index, _)| *index >= skip).map(|(_, cpu)| cpu.as_secs_f64() * 1000.0).collect();
        json!({
            "active_draws": self.cpu.len(),
            "samples": ms.len(),
            "cpu_ms": (!ms.is_empty()).then(|| measure(&ms)),
            "trace_budget": DiffuseGi::TRACE_BUDGET,
            "request_budget": DiffuseGi::REQUEST_BUDGET,
            "stream_budget": DiffuseGi::STREAM_BUDGET,
            "atlas_bytes": DiffuseGi::ATLAS_BYTES,
            "max_traced": self.max_traced,
            "max_stream_attempts": self.max_attempts,
            "max_streamed": self.max_streamed,
            "max_atlas_upload_bytes": self.max_upload,
            "total_atlas_upload_bytes": self.uploaded,
            "total_streamed": self.streamed,
        })
    }
}

/// Diffuse probes for the last draw. No synchronous GPU counters or extra queries.
pub fn diffuse_gi_json(stats: DiffuseGi) -> Value {
    json!({
        "volumes": stats.volumes,
        "probes": stats.probes,
        "traced": stats.traced,
        "remaining": stats.remaining,
        "stream_attempts": stats.stream_attempts,
        "streamed": stats.streamed,
        "atlas_upload_bytes": stats.atlas_upload_bytes,
        "cpu_ms": round3(stats.cpu.as_secs_f64() * 1000.0),
    })
}

/// Frame times of a run, in milliseconds.
#[derive(Default)]
pub struct Bench {
    update: Vec<f64>,
    record: Vec<f64>,
    gpu: Vec<f64>,
    probes: ProbeBench,
    gi: GiBench,
}

impl Bench {
    /// One frame: game update, render recording and CPU wall time from submission through completion.
    pub fn add(&mut self, update: Duration, record: Duration, gpu: Duration) {
        for (list, d) in [(&mut self.update, update), (&mut self.record, record), (&mut self.gpu, gpu)] {
            list.push(finite(d.as_secs_f64() * 1000.0));
        }
    }

    /// One offscreen draw and its probe events. The renderer never waits for a probe to fill this counter.
    pub fn add_rendered(&mut self, update: Duration, record: Duration, gpu: Duration, refresh: ProbeRefresh) {
        self.probes.observe(self.update.len(), refresh);
        self.add(update, record, gpu);
    }

    /// Record both kinds of probe work, without changing the existing reflection-only API.
    pub fn add_draw(&mut self, update: Duration, record: Duration, gpu: Duration, stats: &FrameStats) {
        self.gi.observe(self.update.len(), stats.diffuse_gi);
        self.add_rendered(update, record, gpu, stats.probe_refresh);
    }

    /// The draw number is one-based within this capture, independent of restored simulation time.
    /// Keep all phase costs from the same draw: adding independent maxima invents a frame.
    fn draw_samples(&self, total: &[f64], skip: usize) -> Value {
        let sample = |i: usize| {
            json!({
                "draw": i + 1,
                "warmup": i < skip,
                "frame_ms": round3(total[i]),
                "update_ms": round3(self.update[i]),
                "record_ms": round3(self.record[i]),
                "submit_wait_ms": round3(self.gpu[i]),
            })
        };
        // max_by takes the last equal value. Reverse to report the earliest tied peak.
        let peak = |from: usize| (from..total.len()).rev().max_by(|&a, &b| total[a].total_cmp(&total[b])).map(sample);
        json!({
            "first": total.first().map(|_| sample(0)),
            "worst": peak(0),
            "worst_steady": peak(skip),
        })
    }

    /// The bench object. The first frames (a tenth, at least five) load things and are not counted in `update_ms` /
    /// `record_ms` / `gpu_ms` / `frame_ms`, while `all_frame_ms` and `all_update_ms` cover every frame.
    pub fn json(&self, gpu: &GpuInfo, stats: FrameStats, size: (u32, u32), objects: usize) -> Value {
        let skip = (self.update.len() / 10).max(5).min(self.update.len().saturating_sub(1));
        let total: Vec<f64> =
            self.update.iter().zip(&self.record).zip(&self.gpu).map(|((update, record), gpu)| finite(update + record + gpu)).collect();
        json!({
            "frames": self.update.len() - skip,
            "warmup_frames": skip,
            "width": size.0,
            "height": size.1,
            "objects": objects,
            "draw_calls": stats.draw_calls,
            "culled": stats.culled,
            "instances": stats.instances,
            "occluded": stats.occluded,
            "gpu_culled": stats.gpu_culled,
            "gpu_visible": stats.gpu_visible,
            "lights_dropped": stats.lights_dropped,
            "cluster_overflow": stats.cluster_overflow,
            "clusters": stats.clusters,
            "triangles": stats.triangles,
            "scene_residency": residency_json(stats.residency),
            "meshlet_lod": meshlet_json(stats.meshlets),
            "virtual_geometry": virtual_json(stats.virtual_geometry),
            "canvas_draw_calls": stats.canvas_draw_calls,
            "canvas_quads": stats.canvas_quads,
            "update_ms": measure(&self.update[skip..]),
            "record_ms": measure(&self.record[skip..]),
            "gpu_ms": measure(&self.gpu[skip..]),
            "frame_ms": measure(&total[skip..]),
            "all_frame_ms": measure(&total),
            "warmup_frame_ms": (skip > 0).then(|| measure(&total[..skip])),
            "draw_samples": self.draw_samples(&total, skip),
            "all_update_ms": measure(&self.update),
            "probe_refresh": self.probes.json(skip),
            "diffuse_gi": diffuse_gi_json(stats.diffuse_gi),
            "gi_budget": self.gi.json(skip),
            "total_frames": total.len(),
            "frames_over_60hz_budget": total.iter().filter(|&&ms| ms > 1000.0 / 60.0).count(),
            "steady_frames_over_60hz_budget": total[skip..].iter().filter(|&&ms| ms > 1000.0 / 60.0).count(),
            "gpu": gpu.to_string(),
            "adapter": {"name": gpu.name, "backend": gpu.backend, "device_type": gpu.device_type, "driver": gpu.driver},
            "timing_mode": "offscreen_cpu_submit_wait",
        })
    }
}

/// Keep `spark bench` and `spark report` on the same live device snapshot. The allocator includes
/// resources counted below: these measurements overlap and must never be added together.
pub fn resources_json(world: &spark_core::World, renderer: &spark_render::Renderer) -> Value {
    let (mesh_bytes, texture_bytes) = renderer.asset_memory_bytes();
    let allocator =
        renderer.allocator_memory_bytes().map(|(allocated, reserved)| json!({"allocated_bytes": allocated, "reserved_bytes": reserved}));
    json!({
        "mesh_bytes": world.assets.mesh_bytes(),
        "texture_bytes": world.assets.texture_bytes(),
        "gpu_mesh_bytes": mesh_bytes,
        "gpu_texture_bytes": texture_bytes,
        "gpu_particle_buffer_bytes": renderer.particle_memory_bytes(),
        "wgpu_allocator": allocator,
        "gpu_profile": renderer.gpu_profile().as_str(),
        "assets": world.assets.memory_by_path().into_iter()
            .map(|(path, bytes)| json!({"path": path, "bytes": bytes}))
            .collect::<Vec<_>>(),
    })
}

/// Terrain and static glTF selection counters. GPU counts are asynchronous, just like gpu_visible on the scene.
pub fn meshlet_json(stats: spark_render::MeshletStats) -> Value {
    json!({
        "chunks": stats.chunks,
        "imports": stats.imports,
        "preparing": stats.preparing,
        "candidates": stats.candidates,
        "budget_fallbacks": stats.budget_fallbacks,
        "reference_triangles": stats.reference_triangles,
        "gpu_visible": stats.gpu_visible,
        "gpu_coarse": stats.gpu_coarse,
        "gpu_triangles": stats.gpu_triangles,
        "buffer_bytes": stats.buffer_bytes,
        "tile_upload_bytes": stats.tile_upload_bytes,
        "pattern_upload_bytes": stats.pattern_upload_bytes,
    })
}

/// Virtual geometry; the counts of the GPU are a few frames old.
pub fn virtual_json(stats: spark_render::VirtualStats) -> Value {
    json!({
        "meshes": stats.meshes,
        "objects": stats.objects,
        "full_triangles": stats.full_triangles,
        "clusters": stats.clusters,
        "triangles": stats.triangles,
        "late_clusters": stats.late_clusters,
        "shadow_clusters": stats.shadow_clusters,
        "shadow_triangles": stats.shadow_triangles,
        "pages": stats.pages,
        "resident_pages": stats.resident_pages,
        "wanted_pages": stats.wanted_pages,
        "missing_pages": stats.missing_pages,
        "page_bytes": stats.page_bytes,
        "budget_bytes": stats.budget_bytes,
        "buffer_bytes": stats.buffer_bytes,
        "upload_bytes": stats.upload_bytes,
        "pixel_error": round3(f64::from(stats.pixel_error)),
    })
}

/// Actual host writes to the resident scene buffers in the last frame. GPU-internal clears,
/// compaction and copies do not cross the upload bus, so they are not counted as uploads.
pub fn residency_json(stats: spark_render::SceneResidency) -> Value {
    json!({
        "objects": stats.objects,
        "draw_indices": stats.draw_indices,
        "object_buffer_bytes": stats.object_buffer_bytes,
        "index_buffer_bytes": stats.index_buffer_bytes,
        "cull_buffer_bytes": stats.cull_buffer_bytes,
        "indirect_buffer_bytes": stats.indirect_buffer_bytes,
        "object_upload_bytes": stats.object_upload_bytes,
        "index_upload_bytes": stats.index_upload_bytes,
        "cull_upload_bytes": stats.cull_upload_bytes,
        "indirect_upload_bytes": stats.indirect_upload_bytes,
    })
}

/// The `stream` member of a bench/report: what `world.stream` did during the run. All zeros for a game that never
/// streamed a world (`active: false`).
pub fn stream_json(stats: &spark_core::StreamStats) -> Value {
    json!({
        "active": stats.active,
        "folder": stats.folder,
        "cell_size": round3(f64::from(stats.cell_size)),
        "radius": stats.radius,
        "budget": stats.budget,
        "cells_loaded": stats.cells_loaded,
        "cells_loading": stats.cells_loading,
        "cells_pending": stats.cells_pending,
        "loads": stats.loads,
        "unloads": stats.unloads,
        "errors": stats.errors,
        "max_cells_per_frame": stats.max_cells_per_frame,
    })
}

/// p50 / p95 / max of `values`: sorted, `at(q)` is `v[round((len-1)*q)]`, rounded to 3 decimals. An empty list is 0
/// (never a NaN).
pub fn percentiles(values: &[f64]) -> (f64, f64, f64) {
    let (p50, p95, _, max) = distribution(values);
    (p50, p95, max)
}

/// p50, p95, p99 and max. The editor and the command-line reports use the same rounding and rank convention.
pub fn distribution(values: &[f64]) -> (f64, f64, f64, f64) {
    let mut sorted: Vec<f64> = values.iter().map(|&v| finite(v)).collect();
    sorted.sort_by(f64::total_cmp);
    let at = |q: f64| sorted.get(((sorted.len().saturating_sub(1)) as f64 * q).round() as usize).copied().unwrap_or(0.0);
    (round3(at(0.5)), round3(at(0.95)), round3(at(0.99)), round3(at(1.0)))
}

fn measure(values: &[f64]) -> Value {
    let (p50, p95, p99, max) = distribution(values);
    json!({ "p50": number(p50), "p95": number(p95), "p99": number(p99), "max": number(max) })
}

/// A JSON number that cannot be NaN or infinity (which the format cannot represent).
pub fn number(v: f64) -> Value {
    serde_json::Number::from_f64(finite(v)).map_or(Value::Null, Value::Number)
}

/// `v` with NaN and the infinities replaced by 0.
pub fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// `v` rounded to 3 decimals, finite.
pub fn round3(v: f64) -> f64 {
    finite((finite(v) * 1000.0).round() / 1000.0)
}

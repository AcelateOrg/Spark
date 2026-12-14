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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_skips_the_first_frames() {
        let mut b = Bench::default();
        for i in 0..20 {
            let ms = Duration::from_millis(if i < 5 { 1000 } else { 2 });
            b.add(ms, ms, ms);
        }
        let info = GpuInfo { name: "a\"b".into(), backend: "x".into(), device_type: "y".into(), driver: "z".into() };
        let stats = FrameStats {
            draw_calls: 3,
            culled: 13,
            instances: 41,
            occluded: 7,
            gpu_culled: 11,
            gpu_visible: 30,
            lights_dropped: 5,
            cluster_overflow: 8,
            clusters: 12,
            canvas_draw_calls: 2,
            canvas_quads: 9,
            ..Default::default()
        };
        let json: Value = serde_json::from_str(&b.json(&info, stats, (640, 360), 7).to_string()).unwrap();
        assert_eq!((json["frames"].as_u64(), json["objects"].as_u64()), (Some(15), Some(7)));
        assert_eq!((json["warmup_frames"].as_u64(), json["steady_frames_over_60hz_budget"].as_u64()), (Some(5), Some(0)));
        assert_eq!(json["frames_over_60hz_budget"], 5);
        assert_eq!(json["frame_ms"]["p99"], 6.0);
        assert_eq!(json["warmup_frame_ms"]["p95"], 3000.0);
        assert_eq!(json["draw_samples"]["worst"]["draw"], 1);
        assert_eq!(json["draw_samples"]["worst_steady"]["draw"], 6);
        assert_eq!(json["timing_mode"], "offscreen_cpu_submit_wait");
        assert_eq!(json["adapter"], json!({"name":"a\"b","backend":"x","device_type":"y","driver":"z"}));
        assert_eq!(json["probe_refresh"]["samples"], 0);
        assert!(json["probe_refresh"]["latency_ms"].is_null());
        assert_eq!((json["update_ms"]["max"].as_f64(), json["frame_ms"]["p50"].as_f64()), (Some(2.0), Some(6.0)));
        assert_eq!((json["instances"].as_u64(), json["occluded"].as_u64()), (Some(41), Some(7)), "{json}");
        assert_eq!(json["culled"].as_u64(), Some(13), "frustum culling is reported: {json}");
        assert_eq!((json["gpu_culled"].as_u64(), json["gpu_visible"].as_u64()), (Some(11), Some(30)), "{json}");
        assert_eq!(
            (json["lights_dropped"].as_u64(), json["cluster_overflow"].as_u64(), json["clusters"].as_u64()),
            (Some(5), Some(8), Some(12)),
            "{json}"
        );
        assert_eq!((json["canvas_draw_calls"].as_u64(), json["canvas_quads"].as_u64()), (Some(2), Some(9)), "{json}");
        assert!(json["gpu"].as_str().unwrap().contains("a\"b"), "a quote in the driver name is escaped, not dropped");
    }

    #[test]
    fn peaks_keep_their_own_phases_and_a_short_run_does_not_invent_warmup() {
        let mut b = Bench::default();
        let info = GpuInfo { name: "test".into(), backend: "x".into(), device_type: "y".into(), driver: "z".into() };
        let report = |b: &Bench| b.json(&info, FrameStats::default(), (64, 64), 1);
        assert!(report(&b)["draw_samples"]["first"].is_null());
        let ms = Duration::from_millis;
        b.add(ms(12), ms(2), ms(3));
        let one = report(&b);
        assert!(one["warmup_frame_ms"].is_null());
        assert_eq!(one["draw_samples"]["first"]["warmup"], false);
        b.add(ms(1), ms(24), ms(1));
        for _ in 0..3 {
            b.add(ms(1), ms(1), ms(1));
        }
        b.add(ms(1), ms(1), ms(20));
        let rows = &report(&b)["draw_samples"];
        assert_eq!(rows["first"]["frame_ms"], 17.0);
        assert_eq!(
            rows["worst"],
            json!({"draw":2, "warmup":true, "frame_ms":26.0, "update_ms":1.0, "record_ms":24.0, "submit_wait_ms":1.0})
        );
        assert_eq!(rows["worst_steady"]["submit_wait_ms"], 20.0);
        assert_eq!(rows["worst_steady"]["frame_ms"], 22.0);
    }

    #[test]
    fn percentiles_are_finite_and_rounded() {
        assert_eq!(percentiles(&[]), (0.0, 0.0, 0.0));
        assert_eq!(percentiles(&[10.0, 1.0, 5.0]), (5.0, 10.0, 10.0));
        assert_eq!(percentiles(&[0.1234567]), (0.123, 0.123, 0.123));
        assert_eq!(percentiles(&[f64::NAN, 2.0, 4.0]), (2.0, 4.0, 4.0));
        assert_eq!(percentiles(&[f64::INFINITY, 1.0]), (1.0, 1.0, 1.0));
        let series: Vec<_> = (0..=100).map(f64::from).collect();
        assert_eq!(distribution(&series), (50.0, 95.0, 99.0, 100.0));
    }

    #[test]
    fn diffuse_gi_counts_cold_transfers_but_times_only_active_steady_draws() {
        let mut bench = Bench::default();
        for index in 0..10 {
            let mut stats = FrameStats::default();
            if index == 0 || index == 7 {
                let cold = index == 0;
                stats.diffuse_gi = DiffuseGi {
                    probes: 1024,
                    traced: if cold { 64 } else { 0 },
                    stream_attempts: u32::from(cold),
                    streamed: if cold { 0 } else { 1024 },
                    atlas_upload_bytes: if cold { 40960 } else { 0 },
                    cpu: Duration::from_millis(if cold { 99 } else { 2 }),
                    ..Default::default()
                };
            }
            bench.add_draw(Duration::ZERO, Duration::ZERO, Duration::ZERO, &stats);
        }
        let budget = bench.gi.json(5);
        assert_eq!(budget["active_draws"], 2);
        assert_eq!(budget["samples"], 1);
        assert_eq!(budget["cpu_ms"]["p99"], 2.0);
        assert_eq!(budget["max_traced"], 64);
        assert_eq!(budget["max_stream_attempts"], 1);
        assert_eq!(budget["total_streamed"], 1024);
        assert_eq!(budget["total_atlas_upload_bytes"], 40960);
        assert!(bench.gi.json(8)["cpu_ms"].is_null());
    }

    #[test]
    fn probe_latency_excludes_cold_stale_blocking_and_incomplete_work() {
        let mut b = Bench::default();
        for i in 0..16 {
            let event = match i {
                3 | 7 | 10 | 12 | 15 => ProbeRefresh { submitted: 1, pending: true, ..Default::default() },
                6 => ProbeRefresh { completed: 1, async_latency: Some(Duration::from_secs(2)), async_frames: 3, ..Default::default() },
                8 => ProbeRefresh { stale: 1, ..Default::default() },
                9 => ProbeRefresh { submitted: 1, completed: 1, blocking_completed: 1, ..Default::default() },
                11 => ProbeRefresh { failed: 1, ..Default::default() },
                14 => ProbeRefresh { completed: 1, async_latency: Some(Duration::from_millis(12)), async_frames: 2, ..Default::default() },
                _ => ProbeRefresh::default(),
            };
            b.add_rendered(Duration::ZERO, Duration::ZERO, Duration::ZERO, event);
        }
        let refresh = b.probes.json(5);
        assert_eq!(refresh["submitted"], 6);
        assert_eq!(refresh["completed"], 3);
        assert_eq!(refresh["stale"], 1);
        assert_eq!(refresh["failed"], 1);
        assert_eq!(refresh["blocking_completed"], 1);
        assert_eq!(refresh["pending"], true);
        assert_eq!(refresh["samples"], 1);
        assert_eq!(refresh["latency_ms"]["p99"], 12.0);
        assert_eq!(refresh["latency_frames"]["p95"], 2.0);
    }

    #[test]
    fn probe_samples_are_bounded_without_truncating_the_completion_counters() {
        let mut p = ProbeBench::default();
        for i in 0..=PROBE_SAMPLE_LIMIT {
            p.observe(
                i + 1,
                ProbeRefresh {
                    submitted: 1,
                    completed: 1,
                    async_frames: 1,
                    async_latency: Some(Duration::from_millis(if i == 0 { 9000 } else { 8 })),
                    ..Default::default()
                },
            );
        }
        let refresh = p.json(0);
        assert_eq!(refresh["completed"], PROBE_SAMPLE_LIMIT + 1);
        assert_eq!(refresh["samples"], PROBE_SAMPLE_LIMIT);
        assert_eq!(refresh["truncated"], true);
        assert_eq!(refresh["latency_ms"]["max"], 8.0);
        assert_eq!(p.json(1)["truncated"], false, "only warm-up data was evicted");
    }
}

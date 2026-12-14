"""Prevent unsupported counters and mismatched workloads from passing budgets."""
import unittest
from types import SimpleNamespace
from unittest.mock import patch

import gpu_budget as budget


class BudgetTests(unittest.TestCase):
    def setUp(self):
        self.opts = SimpleNamespace(backend="vulkan", scene="graphics/day-cycle", input=None,
                                    quality=None, max_worst_ms=None, max_warmup_misses=None, max_steady_misses=None,
                                    frames=120, size="320x180", match=None, max_p95_ms=None, max_p99_ms=None,
                                    max_allocated_mib=None, max_dedicated_mib=None, max_shared_mib=None, max_probe_p95_ms=None, max_gi_cpu_p95_ms=None, sweep=False)
        self.doc = {
            "command": "report", "ok": True, "exit_code": 0,
            "engine": {"name": "spark", "profile": "release", "version": "1.0.0"},
            "run": {"seed": 0, "input": None, "viewport": [320, 180], "runs": 1, "requested_frames": 120, "frames": 120},
            "render": {"internal_size": [320, 180]},
            "bench": {
                "probe_refresh": {"failed": 0, "samples": 0}, "stream": {"errors": 0}, "meshlet_lod": {},
                "total_frames": 120, "warmup_frames": 12, "frames": 108, "width": 320, "height": 180,
                "timing_mode": budget.TIMING,
                "adapter": {"name": "card", "driver": "30", "device_type": "DiscreteGpu", "backend": "Vulkan"},
                "all_frame_ms": {"p50": 6, "p95": 7, "p99": 18, "max": 100}, "frames_over_60hz_budget": 2,
                "frame_ms": {"p50": 6, "p95": 7, "p99": 9, "max": 10}, "steady_frames_over_60hz_budget": 0,
                "resources": {"wgpu_allocator": None, "gpu_particle_buffer_bytes": 0},
                "scene_residency": {}, "triangles": 6, "draw_calls": 1, "instances": 1,
            },
        }
        with patch.object(budget.verify, "WINDOWS", False):
            self.memory = budget.WindowsMemory()

    def capture(self):
        return budget.result(self.doc, self.opts, self.memory, "fixture", "binary")

    def test_catalog_move_keeps_the_reviewed_workload_key_but_not_for_changed_content(self):
        old = "showcase/day-cycle"
        self.assertEqual(budget.verify.example_name(old), self.opts.scene)
        baseline = self.capture()
        self.assertEqual(baseline["identity"]["scene"], old)
        self.opts.match, self.opts.max_p95_ms = baseline["match"], 8
        self.assertEqual(self.capture()["status"], "passed")
        changed = budget.result(self.doc, self.opts, self.memory, "other fixture", "binary")
        self.assertIn("hardware or workload key mismatch", changed["failures"])
        self.assertEqual(budget.workload_scene("2d/video-demo"), "video-demo")
        self.assertEqual(budget.workload_scene("new/day-cycle"), "new/day-cycle")

    def test_startup_spike_and_steady_misses_have_independent_budgets(self):
        capture = self.capture()
        self.assertEqual((capture["over_60hz_warmup"], capture["over_60hz_steady"]), (2, 0))
        self.opts.match = capture["match"]
        self.opts.max_warmup_misses, self.opts.max_steady_misses, self.opts.max_worst_ms = 2, 0, 100
        self.assertEqual(self.capture()["status"], "passed")
        self.opts.max_worst_ms = 99
        self.assertEqual(self.capture()["failures"], ["worst_ms exceeded 99"])
        self.opts.max_worst_ms, self.opts.max_warmup_misses = None, 1
        self.assertEqual(self.capture()["failures"], ["warmup_misses exceeded 1"])
        bench = self.doc["bench"]
        bench["frame_ms"]["max"] = 25
        bench["steady_frames_over_60hz_budget"] = 1
        self.assertEqual(self.capture()["failures"], ["steady_misses exceeded 0"])
        for total in (0, 14, True):
            with self.subTest(total=total), patch.dict(bench, frames_over_60hz_budget=total), self.assertRaises(ValueError):
                self.capture()
        bench["all_frame_ms"]["max"] = 20
        with self.assertRaises(ValueError):
            self.capture()

    def test_draw_details_preserve_legacy_keys_and_reject_mixed_samples(self):
        old = self.capture()
        bench = self.doc["bench"]
        first = dict(draw=1, warmup=True, update_ms=1.679, record_ms=21.4, submit_wait_ms=76.92, frame_ms=100)
        steady = dict(draw=18, warmup=False, update_ms=3, record_ms=5, submit_wait_ms=2, frame_ms=10)
        bench["resources"]["gpu_profile"] = "desktop"
        bench["warmup_frame_ms"] = dict(p50=9, p95=19, p99=100, max=100)
        bench["draw_samples"] = dict(first=first, worst=first.copy(), worst_steady=steady)
        current = self.capture()
        for key in ("draw_samples", "warmup_frame_ms"):
            self.assertEqual(current.pop(key), bench[key])
        self.assertEqual(current.pop("gpu_profile"), "desktop")
        self.assertEqual(current, old)
        for changed in ({"draw": 3}, {"warmup": True}, {"submit_wait_ms": 3}):
            with self.subTest(changed), patch.dict(steady, changed), self.assertRaises(ValueError):
                self.capture()

    def test_quality_requires_actual_scale_and_passes_and_pins_the_blur_plan(self):
        self.opts.sweep = True
        ordinary = self.capture()
        self.assertNotIn("quality", ordinary["identity"])
        self.opts.quality = "ultra"
        render = self.doc["render"]
        names = ["sun_shadow", "scene", "depth_resolve", "fx:taa:velocity", "fx:taa:resolve",
                 "fx:ssao:ao", "fx:ssao:composite", "fx:bloom:prefilter", "fx:bloom:blur",
                 "fx:bloom:blur", "fx:bloom:composite", "fx:tonemap"]
        render.update(post_passes=4, passes=[{"name": n} for n in names], pass_count=len(names))
        desktop = self.capture()
        self.assertNotEqual(desktop["match"], ordinary["match"])
        self.assertEqual(desktop["identity"]["quality"]["requested_ssao_samples"], 24)
        self.opts.match, self.opts.max_p95_ms = desktop["match"], 8
        self.assertEqual(self.capture()["status"], "passed")
        with patch.dict(render, internal_size=[160, 90]), self.assertRaises(ValueError):
            self.capture()
        render["passes"].pop(8)
        render["pass_count"] -= 1
        self.assertIn("hardware or workload key mismatch", self.capture()["failures"])
        render["passes"].pop(8)
        render["pass_count"] -= 1
        with self.assertRaises(ValueError):  # neither blur ran
            self.capture()

    def test_native_ceiling_does_not_follow_the_wrong_driver_or_software_device(self):
        capture = self.capture()
        self.assertEqual(capture["status"], "recorded")
        self.opts.match = capture["match"]
        self.opts.max_p95_ms, self.opts.max_p99_ms = 7, 9
        self.assertEqual(self.capture()["status"], "passed")
        self.opts.max_p99_ms = 8
        self.assertIn("p99_ms exceeded 8", self.capture()["failures"])
        self.opts.max_p99_ms = 9
        self.doc["bench"]["adapter"]["driver"] = "31"
        self.assertIn("hardware or workload key mismatch", self.capture()["failures"])
        self.doc["bench"]["adapter"]["device_type"] = "Cpu"
        self.opts.match = self.capture()["match"]
        self.assertEqual(self.capture()["status"], "failed")

    def test_optional_readings_are_not_zero_and_devices_are_not_summed(self):
        self.opts.match = self.capture()["match"]
        self.opts.max_allocated_mib, self.opts.max_dedicated_mib = 50, 80
        self.assertEqual(self.capture()["failures"], ["allocated_mib unavailable", "dedicated_mib unavailable"])
        self.doc["bench"]["resources"]["wgpu_allocator"] = {"allocated_bytes": 20 * budget.MIB, "reserved_bytes": 100 * budget.MIB}
        key = "luid_0x00000000_0x0000002a_phys_0"
        self.assertEqual(budget.adapter_rows([(f"pid_11_{key}", 0, 100), (f"pid_1_{key}", 1, 50),
                                              (f"pid_1_{key}", 2, 0)], 1), {key: 50})
        self.memory.peaks[key] = {"samples": 2, "dedicated": 70 * budget.MIB, "shared": 100 * budget.MIB}
        self.assertEqual(self.capture()["status"], "passed")
        self.opts.max_shared_mib = 90
        self.assertEqual(self.capture()["failures"], ["shared_mib exceeded 90"])
        self.opts.max_shared_mib = None
        self.memory.peaks["other"] = self.memory.peaks[key].copy()
        self.assertEqual(self.capture()["failures"], ["dedicated_mib unavailable"])

    def test_cheaper_internal_size_or_missing_probe_publications_cannot_pass_a_sweep(self):
        self.opts.scene, self.opts.sweep = "graphics/reflection-probes", True
        self.assertEqual(self.capture()["status"], "failed")
        self.doc["bench"]["probe_refresh"].update(samples=4, latency_ms={"p95": 36})
        self.opts.match = self.capture()["match"]
        self.opts.max_p95_ms = 8
        self.assertEqual(self.capture()["status"], "passed")
        self.doc["render"]["internal_size"] = [160, 90]
        self.assertIn("hardware or workload key mismatch", self.capture()["failures"])

    def test_diffuse_gi_budget_includes_startup_peak_and_rejects_missing_steady_samples(self):
        self.doc["bench"]["gi_budget"] = {
            "samples": 0, "cpu_ms": None, "trace_budget": 64, "request_budget": 2, "stream_budget": 4096,
            "atlas_bytes": 1_310_720, "max_traced": 64, "max_stream_attempts": 2, "max_streamed": 4097,
            "max_atlas_upload_bytes": 40_960,
        }
        self.assertIn("diffuse GI max_streamed outside stream_budget", self.capture()["failures"])
        self.doc["bench"]["gi_budget"]["max_streamed"] = 4096
        self.opts.match = self.capture()["match"]
        self.opts.max_gi_cpu_p95_ms = 1
        self.assertEqual(self.capture()["failures"], ["gi_cpu_p95_ms unavailable"])
        self.opts.scene = "graphics/gi-probes"
        self.assertIn("diffuse GI did not run on every steady frame", self.capture()["failures"])

    def test_motion_requires_more_than_cold_gi_uploads_and_a_live_final_draw(self):
        self.opts.scene, self.opts.sweep = "graphics/gi-probes", True
        bench = self.doc["bench"]
        peak = 204_800
        bench["gi_budget"] = {
            "samples": bench["frames"], "cpu_ms": {"p95": 1.0}, "trace_budget": 64,
            "request_budget": 2, "stream_budget": 4096, "atlas_bytes": 1_310_720,
            "max_traced": 64, "max_stream_attempts": 0, "max_streamed": 0,
            "max_atlas_upload_bytes": peak, "total_atlas_upload_bytes": peak * bench["warmup_frames"],
        }
        bench["diffuse_gi"] = {"volumes": 1, "probes": 4913, "traced": 64, "remaining": 4849}
        self.assertEqual(self.capture()["status"], "failed")
        bench["gi_budget"]["total_atlas_upload_bytes"] += peak  # one late transfer is not a sweep
        self.assertEqual(self.capture()["status"], "failed")
        bench["gi_budget"]["total_atlas_upload_bytes"] = peak * 80
        self.assertEqual(self.capture()["status"], "recorded")
        bench["diffuse_gi"].update(traced=0, remaining=0)
        self.assertEqual(self.capture()["status"], "failed")
        self.opts.sweep = False
        self.assertEqual(self.capture()["status"], "recorded")

    def test_backend_fallback_short_run_and_invalid_timings_are_rejected(self):
        for field, altered in (("adapter", {"backend": "Dx12"}), ("frames", 107),
                               ("frame_ms", {"p50": 5, "p95": 11, "p99": 9, "max": 12})):
            with self.subTest(field), patch.dict(self.doc["bench"], {field: altered}), self.assertRaises(ValueError):
                self.capture()


if __name__ == "__main__":
    unittest.main()

"""Pin a Spark desktop scene and its adapter before enforcing offscreen budgets.

Unlike a launch benchmark, this starts exactly one 'spark report' process. On
Windows only that PID contributes to the sampled GPU Process Memory counters.
"""
import argparse
import contextlib
import ctypes
import hashlib
import json
import math
import platform
import re
import subprocess
import sys
import tempfile
import time
from ctypes import wintypes
from pathlib import Path

import verify

MIB = 1024 * 1024
TIMING = "offscreen_cpu_submit_wait"

# These are benchmark workloads, not engine defaults or application build profiles.
# Internal scale, sun shadow edge (zero = off), SSAO samples (zero = off), bloom.
QUALITY = {
    "low": (0.5, 0, 0, False),
    "medium": (0.75, 1024, 0, False),
    "high": (1.0, 2048, 12, False),
    "ultra": (1.0, 2048, 24, True),
}


class CounterValue(ctypes.Structure):
    _fields_ = [("status", wintypes.DWORD), ("number", ctypes.c_int64)]


class CounterItem(ctypes.Structure):
    _fields_ = [("name", wintypes.LPWSTR), ("value", CounterValue)]


def adapter_rows(items, pid):
    """Do not sum devices, other processes, duplicate instances or invalid values."""
    pattern = re.compile(rf"pid_{pid}_(luid_0x[0-9a-f]+_0x[0-9a-f]+_phys_\d+)", re.I)
    readings = {}
    for name, status, value in items:
        match = pattern.fullmatch(name or "")
        if match and status in (0, 1) and value >= 0:
            key = match[1].lower()
            if key in readings:
                raise ValueError("ambiguous GPU counter instances")
            readings[key] = value
    return readings


class WindowsMemory:
    """Sampled OS process usage. Not an allocator report or device-wide VRAM."""
    def __init__(self):
        self.handle = wintypes.HANDLE()
        self.counters = {}
        self.peaks = {}
        self.error = None
        if not verify.WINDOWS:
            return
        try:
            self.api = ctypes.windll.pdh
            self.check(self.api.PdhOpenQueryW(None, 0, ctypes.byref(self.handle)))
            for key in ("Dedicated", "Shared"):
                counter = wintypes.HANDLE()
                path = rf"\GPU Process Memory(*)\{key} Usage"
                self.check(self.api.PdhAddEnglishCounterW(self.handle, path, 0, ctypes.byref(counter)))
                self.counters[key.lower()] = counter
        except (AttributeError, OSError, ValueError) as error:
            self.error = str(error)

    @staticmethod
    def check(code):
        if code:
            raise ValueError(f"PDH status: 0x{code & 0xFFFFFFFF:08X}")

    def close(self):
        if self.handle:
            self.api.PdhCloseQuery(self.handle)

    def read(self, counter, pid):
        size, count = wintypes.DWORD(), wintypes.DWORD()
        read = self.api.PdhGetFormattedCounterArrayW
        args = (counter, 0x400, ctypes.byref(size), ctypes.byref(count))  # PDH_FMT_LARGE
        code = read(*args, None)
        if code & 0xFFFFFFFF == 0x800007D5:  # no instances yet
            return {}
        if code & 0xFFFFFFFF != 0x800007D2:  # PDH_MORE_DATA
            self.check(code)
        if not size.value:
            return {}
        buffer = ctypes.create_string_buffer(size.value)
        self.check(read(*args, buffer))
        items = ctypes.cast(buffer, ctypes.POINTER(CounterItem))[:count.value]
        return adapter_rows(((i.name, i.value.status, i.value.number) for i in items), pid)

    def sample(self, pid):
        if self.error or not self.counters:
            return
        try:
            status = self.api.PdhCollectQueryData(self.handle)
            if status & 0xFFFFFFFF == 0x800007D5:
                return
            self.check(status)
            dedicated = self.read(self.counters["dedicated"], pid)
            shared = self.read(self.counters["shared"], pid)
            for key in dedicated.keys() & shared.keys():
                peak = self.peaks.setdefault(key, {"samples": 0, "dedicated": 0, "shared": 0})
                peak["samples"] += 1
                peak["dedicated"] = max(peak["dedicated"], dedicated[key])
                peak["shared"] = max(peak["shared"], shared[key])
        except (AttributeError, OSError, ValueError) as error:
            self.error = str(error)

    def peak(self, key):
        if self.error or len(self.peaks) != 1:
            return None
        peak = next(iter(self.peaks.values()))
        if peak["samples"] < 2 or not (peak["dedicated"] or peak["shared"]):
            return None
        return peak[key]


def workload_scene(name):
    """Keep recorded --match IDs independent of a catalog-only move.

    The full staged file digest (including replays), driver and timing settings
    still have to match. Never infer identity from a potentially shared basename.
    """
    aliases = verify.MATRIX["example_aliases"]
    return next((old for old, current in aliases.items() if current == name), name)


def add_sweep(project, scene):
    """Modify only the temporary scene; all changes are included in its workload hash."""
    main = project / "main.luau"
    source = main.read_text(encoding="utf-8")
    sweep = "motion_sweep.luau"
    if scene == "graphics/reflection-probes":
        marker = 'update = "once"'
        if source.count(marker) != 1:
            raise ValueError("the room no longer has the expected reflection probe")
        source = source.replace(marker, 'update = "always", resolution = 32')
    elif scene == "graphics/gi-probes":
        sweep = "gi_sweep.luau"
    elif scene != "graphics/day-cycle":
        raise ValueError("--sweep expects graphics/reflection-probes, graphics/gi-probes or graphics/day-cycle")
    script = Path(__file__).with_name(sweep).read_text(encoding="utf-8")
    main.write_text(source + "\n" + script, encoding="utf-8", newline="\n")


def add_quality(project, quality):
    """Apply a fixed workload after the selected scene and motion sweep have initialized."""
    scale, shadow, samples, bloom = QUALITY[quality]
    ao = f"{{ samples = {samples} }}" if samples else "false"
    with (project / "main.luau").open("a", encoding="utf-8", newline="\n") as main:
        main.write(f"""
local sweep_start = start
function start()
    sweep_start()
    graphics.render_scale = {scale}
    graphics.shadows = {str(bool(shadow)).lower()}
    graphics.shadow_size = {shadow or 256}
    graphics.ssao = {ao}
    graphics.bloom = {str(bloom).lower()}
    assert(graphics.taa and graphics.render_scale == {scale})
    assert((if graphics.shadows then graphics.shadow_size else 0) == {shadow})
    local ambient = graphics.ssao
    assert((if ambient then ambient.samples else 0) == {samples})
    assert((graphics.bloom ~= nil) == {str(bloom).lower()})
end
""")


def quality_identity(doc, name):
    """Check the final executed pass order, not GPU timestamps (unsupported adapters report zero)."""
    scale, shadow, samples, bloom = QUALITY[name]
    render = doc["render"]
    if render["internal_size"] != [int(n * scale + 0.5) for n in doc["run"]["viewport"]]:
        raise ValueError(f"{name}: wrong internal resolution")
    passes = [p["name"] for p in render["passes"]]
    relevant = [p for p in passes if p in ("sun_shadow", "scene") or p.startswith("fx:")]
    expected = ["sun_shadow"] if shadow else []
    expected += ["scene", "fx:taa:velocity", "fx:taa:resolve"]
    if scale < 1:
        expected.append("fx:taa:sharpen")
    if samples:
        expected += ["fx:ssao:ao", "fx:ssao:composite"]
    if bloom:
        # The downlevel plan uses one diagonal blur, desktop two separable passes.
        # Keep their keys distinct even when the requested profile is identical.
        expected += ["fx:bloom:prefilter", "fx:bloom:blur"]
        if relevant.count("fx:bloom:blur") == 2:
            expected.append("fx:bloom:blur")
        expected.append("fx:bloom:composite")
    expected.append("fx:tonemap")
    if (render["pass_count"] != len(passes) or render["post_passes"] != 2 + bool(samples) + bloom
            or relevant != expected):
        raise ValueError(f"{name}: unexpected final scene or effect passes: {relevant}")
    return {"name": name, "render_scale": scale, "requested_sun_shadow_size": shadow,
            "requested_ssao_samples": samples, "bloom": bloom, "pass_timings": True,
            "final_scene_and_fx": relevant}


def run(binary, project, options):
    env = verify.artifact_env(project.parent)
    env["WGPU_BACKEND"] = options.backend
    if options.quality:
        env["SPARK_PASS_TIMINGS"] = "1"
    cmd = [binary, "report", ".", "--json", "--seed", "0", "--frames", str(options.frames), "--size", options.size]
    if options.input:
        cmd.extend(["--input", options.input])
    with tempfile.TemporaryFile() as output, contextlib.closing(WindowsMemory()) as memory:
        with subprocess.Popen(cmd, cwd=project, env=env, stdout=output, stdin=subprocess.DEVNULL) as proc:
            deadline = time.monotonic() + 120
            try:
                while proc.poll() is None:
                    if time.monotonic() >= deadline:
                        raise ValueError("spark report exceeded 120 s")
                    memory.sample(proc.pid)
                    with contextlib.suppress(subprocess.TimeoutExpired):
                        proc.wait(timeout=0.1)
            finally:
                if proc.poll() is None:
                    proc.kill()
            if proc.returncode:
                output.seek(0)
                error = None
                with contextlib.suppress(ValueError, AttributeError):
                    error = json.load(output).get("error")
                raise ValueError(f"spark report exited with {proc.returncode}: {error or 'no diagnostic'}")
        output.seek(0)
        return json.load(output), memory


def checked_report(doc, options):
    bench, run_info = doc["bench"], doc["run"]
    frames = options.frames
    viewport = [int(n) for n in options.size.split("x")]
    warmup = max(5, frames // 10)
    if (doc["command"] != "report" or doc["ok"] is not True or doc["exit_code"] != 0
            or doc["engine"]["name"] != "spark" or run_info["runs"] != 1 or run_info["seed"] != 0
            or run_info["input"] != options.input or run_info["viewport"] != viewport
            or not run_info["frames"] == run_info["requested_frames"] == bench["total_frames"] == frames
            or bench["warmup_frames"] != warmup or bench["frames"] != frames - warmup
            or [bench["width"], bench["height"]] != viewport or bench["timing_mode"] != TIMING
            or bench["adapter"]["backend"].lower() != options.backend):
        raise ValueError("wrong renderer, timing mode or workload")
    for field in ("frame_ms", "all_frame_ms"):
        times = [bench[field][key] for key in ("p50", "p95", "p99", "max")]
        if (not all(type(v) in (float, int) and math.isfinite(v) and v > 0 for v in times)
                or times != sorted(times)):
            raise ValueError(f"invalid or empty {field} distribution")
    if bench["all_frame_ms"]["max"] < bench["frame_ms"]["max"]:
        raise ValueError("full-run peak was smaller than the steady peak")
    allocator = bench["resources"]["wgpu_allocator"]
    if allocator is not None:
        used, reserved = allocator["allocated_bytes"], allocator["reserved_bytes"]
        if type(used) is not int or type(reserved) is not int or not 0 <= used <= reserved:
            raise ValueError("invalid allocator byte counts")
    missed = bench["steady_frames_over_60hz_budget"]
    total_missed = bench["frames_over_60hz_budget"]
    internal = doc["render"]["internal_size"]
    if (type(missed) is not int or not 0 <= missed <= bench["frames"]
            or type(total_missed) is not int or not 0 <= total_missed - missed <= warmup
            or not isinstance(internal, list) or len(internal) != 2 or not all(type(v) is int and v > 0 for v in internal)):
        raise ValueError("invalid missed frame count or internal resolution")
    return bench


def draw_diagnostics(bench: dict) -> dict:
    """Optional report data; never a workload key, adapter type, or a hardware timestamp."""
    details = {}
    if "gpu_profile" in bench["resources"]:
        profile = bench["resources"]["gpu_profile"]
        if profile not in ("desktop", "limited"):
            raise ValueError("unknown renderer capability profile")
        details["gpu_profile"] = profile
    if "draw_samples" not in bench and "warmup_frame_ms" not in bench:
        return details  # Older reports have neither; do not estimate from all/steady percentiles.
    rows, warmup = bench["draw_samples"], bench["warmup_frame_ms"]
    times = [warmup[k] for k in ("p50", "p95", "p99", "max")]
    if (not all(type(t) in (float, int) and math.isfinite(t) and t >= 0 for t in times)
            or times != sorted(times) or max(times[-1], bench["frame_ms"]["max"]) != bench["all_frame_ms"]["max"]):
        raise ValueError("inconsistent warmup distribution")
    for name in ("first", "worst", "worst_steady"):
        row = rows[name]
        draw, total = row["draw"], row["frame_ms"]
        phases = [row[k] for k in ("update_ms", "record_ms", "submit_wait_ms")]
        # Spark rounds all four values independently to 0.001 ms.
        if (type(draw) is not int or not 1 <= draw <= bench["total_frames"]
                or row["warmup"] is not (draw <= bench["warmup_frames"])
                or not all(type(t) in (float, int) and math.isfinite(t) and t >= 0 for t in [total, *phases])
                or abs(sum(phases) - total) > 0.002000001
                or (name == "first" and (draw != 1 or total > times[-1]))
                or (name == "worst" and total != bench["all_frame_ms"]["max"])
                or (name == "worst_steady" and (row["warmup"] or total != bench["frame_ms"]["max"]))):
            raise ValueError(f"inconsistent {name} draw sample")
    return {**details, "draw_samples": rows, "warmup_frame_ms": warmup}


def result(doc, options, memory, fixture, binary):
    bench = checked_report(doc, options)
    adapter = bench["adapter"]
    identity = {
        "os": platform.system(), "arch": platform.machine(), "adapter": adapter, "scene": workload_scene(options.scene),
        "scene_sha256": fixture, "run": doc["run"], "profile": doc["engine"]["profile"], "timing_mode": TIMING,
        "internal_size": doc["render"]["internal_size"], "sweep": options.sweep,
    }
    if options.quality:
        identity["quality"] = quality_identity(doc, options.quality)
    key = hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
    allocator = bench["resources"]["wgpu_allocator"]
    refresh = bench["probe_refresh"]
    gi = bench.get("gi_budget")
    latency = refresh["latency_ms"]["p95"] if refresh["samples"] else None
    gi_time = gi["cpu_ms"]["p95"] if gi and gi["samples"] else None
    for measured in (latency, gi_time):
        if measured is not None and (type(measured) not in (int, float) or not math.isfinite(measured) or measured < 0):
            raise ValueError("invalid probe measurement")
    dedicated, shared = memory.peak("dedicated"), memory.peak("shared")
    steady_misses = bench["steady_frames_over_60hz_budget"]
    warmup_misses = bench["frames_over_60hz_budget"] - steady_misses
    metrics = {"worst_ms": bench["all_frame_ms"]["max"], "warmup_misses": warmup_misses, "steady_misses": steady_misses,
               "p95_ms": bench["frame_ms"]["p95"], "p99_ms": bench["frame_ms"]["p99"],
               "probe_p95_ms": latency, "gi_cpu_p95_ms": gi_time,
               "allocated_mib": allocator["allocated_bytes"] / MIB if allocator else None,
               "dedicated_mib": dedicated / MIB if dedicated is not None else None,
               "shared_mib": shared / MIB if shared is not None else None}
    limits = {name: v for name in metrics if (v := getattr(options, "max_" + name)) is not None}
    failures = []
    if options.scene == "graphics/gi-probes" and (not gi or gi["samples"] != bench["frames"]):
        failures.append("diffuse GI did not run on every steady frame")
    if options.sweep and options.scene == "graphics/gi-probes" and gi:
        # Ensure more than 5% of steady draws update the atlas, even if every warmup
        # draw hit the transfer peak. Otherwise p95 can measure only settled frames.
        # The emitter must also have woken the camera grid on the final draw.
        last = bench.get("diffuse_gi") or {}
        traced = gi["trace_budget"]
        peak, sent = gi["max_atlas_upload_bytes"], gi.get("total_atlas_upload_bytes")
        cold_and_tail = bench["warmup_frames"] + bench["frames"] // 20
        if (type(peak) is not int or type(sent) is not int or peak <= 0
                or not cold_and_tail * peak < sent <= bench["total_frames"] * peak
                or type(traced) is not int or traced <= 0 or gi["max_traced"] != traced
                or last.get("volumes") != 1 or last.get("probes") != 17 ** 3
                or last.get("traced") != traced or last.get("remaining") != 17 ** 3 - traced):
            failures.append("expected a moving 17x17x17 GI grid with steady uploads and a final live refresh")
    if gi:
        for peak, cap in (("max_traced", "trace_budget"), ("max_stream_attempts", "request_budget"),
                          ("max_streamed", "stream_budget"), ("max_atlas_upload_bytes", "atlas_bytes")):
            if type(gi[peak]) is not int or type(gi[cap]) is not int or not 0 <= gi[peak] <= gi[cap]:
                failures.append(f"diffuse GI {peak} outside {cap}")
    if refresh["failed"] or bench["stream"]["errors"]:
        failures.append("a probe capture or world stream failed")
    if options.sweep and options.scene == "graphics/reflection-probes" and not refresh["samples"]:
        failures.append("no steady-state async probe publication")
    if limits:
        if options.match != key:
            failures.append("hardware or workload key mismatch")
        if identity["profile"] != "release" or adapter["device_type"] not in ("IntegratedGpu", "DiscreteGpu"):
            failures.append("hardware limits require a release build on a native GPU")
        if not adapter["name"] or not adapter["driver"]:
            failures.append("hardware limits require adapter and driver identities")
        for name, limit in limits.items():
            if metrics[name] is None:
                failures.append(f"{name} unavailable")
            elif metrics[name] > limit:
                failures.append(f"{name} exceeded {limit}")
    return {
        "status": "failed" if failures else "passed" if limits else "recorded", "failures": failures,
        "match": key, "identity": identity, "spark_sha256": binary, "version": doc["engine"]["version"],
        "limits": limits, "metrics": metrics, "frame_ms": bench["frame_ms"], "steady_frames": bench["frames"],
        "all_frame_ms": bench["all_frame_ms"], "warmup_frames": bench["warmup_frames"],
        **draw_diagnostics(bench),
        "over_60hz_warmup": warmup_misses, "over_60hz_steady": steady_misses,
        "probe_refresh": refresh, "gi_budget": gi,
        "last_frame": {key: bench[key] for key in ("draw_calls", "triangles", "instances", "scene_residency", "meshlet_lod")},
        "wgpu_allocator_at_end": allocator, "particle_buffer_bytes": bench["resources"]["gpu_particle_buffer_bytes"],
        "windows_pid_sampled_peak_bytes": memory.peaks or None, "windows_counter_error": memory.error,
    }


def positive(text):
    number = float(text)
    if not math.isfinite(number) or number <= 0:
        raise argparse.ArgumentTypeError("expected a finite positive ceiling")
    return number


def nonnegative_count(text):
    number = int(text)
    if number < 0:
        raise argparse.ArgumentTypeError("expected a nonnegative frame count")
    return number


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("spark", type=Path)
    parser.add_argument("--scene", default="graphics/gi-probes", help="public or regression game ID (previous names also accepted)")
    parser.add_argument("--sweep", action="store_true", help="move the camera in reflection-probes, gi-probes or day-cycle")
    parser.add_argument("--quality", choices=QUALITY, help="instrumented --sweep workload, not an engine default")
    parser.add_argument("--input", help="relative replay file within the example")
    parser.add_argument("--backend", choices=("vulkan", "dx12"), default="vulkan")
    parser.add_argument("--size", default="960x540")
    parser.add_argument("--frames", type=int, default=180)
    parser.add_argument("--match", help="copy the key from a reviewed capture of this workload and device")
    for option in ("p95-ms", "p99-ms", "probe-p95-ms", "gi-cpu-p95-ms", "allocated-mib", "dedicated-mib", "shared-mib"):
        parser.add_argument("--max-" + option, type=positive)
    parser.add_argument("--max-worst-ms", type=positive, help="maximum frame time, including warmup")
    for period in ("warmup", "steady"):
        parser.add_argument(f"--max-{period}-misses", type=nonnegative_count,
                            help=f"maximum number of {period} frames over 1000/60 ms")
    options = parser.parse_args()
    if options.quality and (not options.sweep or options.input is not None):
        parser.error("--quality requires --sweep without --input")
    if any(v is not None for n, v in vars(options).items() if n.startswith("max_")) != bool(options.match):
        parser.error("limits and --match must be supplied together")
    if (not 120 <= options.frames <= 1200 or not re.fullmatch(r"[1-9]\d{1,3}x[1-9]\d{1,3}", options.size)
            or not all(64 <= n <= cap for n, cap in zip(map(int, options.size.split("x")), (3840, 2160)))):
        parser.error("use 120..1200 frames and 64x64..3840x2160")
    sources = verify.game_sources(verify.ROOT / "examples")
    options.scene = verify.example_name(options.scene)
    if options.scene not in sources:
        parser.error("expected a public game or regression fixture ID")
    binary = options.spark.resolve(strict=True)
    checksum = verify.checksum(binary)
    with tempfile.TemporaryDirectory(prefix="spark-gpu-") as tmp:
        project = Path(tmp) / "game"
        verify.copy_example(sources[options.scene], project)
        if options.sweep:
            add_sweep(project, options.scene)
        if options.quality:
            add_quality(project, options.quality)
        files = {f.relative_to(project).as_posix(): verify.checksum(f) for f in project.rglob("*") if f.is_file()}
        if options.input is not None and options.input not in files:
            parser.error("--input must name an existing file in the selected fixture")
        fixture = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
        doc, memory = run(binary, project, options)
        if verify.checksum(binary) != checksum:
            raise ValueError("the Spark executable changed during the run")
        output = result(doc, options, memory, fixture, checksum)
    print(json.dumps(output, indent=2, allow_nan=False))
    return int(bool(output["failures"]))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError) as exc:
        sys.exit(f"gpu_budget: {exc}")

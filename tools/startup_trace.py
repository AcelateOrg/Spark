"""Locate Spark's headless GI launch cost without changing or rebuilding Spark.

Use next to tools/verify.py and tools/gpu_budget.py. One direct child, no
preflight, replay, screenshot file or auto-retry. Arrival times include pipe and
scheduling latency; these are neither GPU timestamps nor shader timings.
The script_loaded to shutdown_complete interval includes all draws, a final
untimed still/readback and cleanup. Compiler selection does not imply cost.
"""
import argparse
import hashlib
import json
import math
import re
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import gpu_budget
import verify


SCENE = "graphics/gi-probes"
MARKERS = {
    "adapter_selected": r"GPU adapter selected via ",
    "device_requested": r"GPU profile \S+: requesting features ",
    "device_limits": r"GPU profile \S+: uniform binding ",
    "renderer_ready": r"Spark \S+ \(headless 480x270\) \| GPU: ",
    "script_loaded": r"script loaded: ",
    "shutdown_complete": r"run ended \(exit 0\): frame limit reached$",
    "bench_emitted": r"headless run done: 100 frames, \d+ objects$",
}


def marker(line):
    if line.startswith("[INFO ] "):
        for name, pattern in MARKERS.items():
            if re.match(pattern, line[8:]):
                return name
    return None


def dx12_compiler(line):
    # wgpu-hal 30.0.1, dx12/instance.rs. Only record an explicit line, never infer
    # a compiler from a DLL, driver version or elapsed time. Logs may be stripped.
    match = re.fullmatch(r"\[DEBUG\] Using (dynamic DXC|static DXC|FXC) for shader compilation", line)
    return match[1] if match else None


def intervals(events):
    if [name for name, _ in events] != [*MARKERS, "process_exited"]:
        raise ValueError("missing, repeated or reordered Spark log milestones")
    previous, parts = 0, {}
    for name, elapsed in events:
        if type(elapsed) is not int or elapsed < previous:
            raise ValueError("invalid monotonic timestamp")
        parts[name] = round((elapsed - previous) / 1e6, 3)
        previous = elapsed
    return parts


def validate(bench, backend):
    if (bench["adapter"]["backend"].casefold() != backend or bench["timing_mode"] != gpu_budget.TIMING
            or (bench["width"], bench["height"], bench["total_frames"], bench["warmup_frames"],
                bench["frames"]) != (480, 270, 100, 10, 90)
            or (bench["gi_budget"]["active_draws"], bench["gi_budget"]["samples"]) != (100, 90)
            or bench.get("measurement_warning") or bench.get("capture_draws", 0)):
        raise ValueError("wrong backend, scene activity, frame counts or instrumentation")
    for field in ("all_frame_ms", "frame_ms"):
        times = [bench[field][key] for key in ("p50", "p95", "p99", "max")]
        if (not all(type(t) in (float, int) and math.isfinite(t) and t > 0 for t in times)
                or times != sorted(times)):
            raise ValueError(f"invalid {field}")
    if not gpu_budget.draw_diagnostics(bench).get("draw_samples"):
        raise ValueError("requires a Spark build with first and worst draw samples")


def launch(binary, work, env):
    cmd = [binary, work / "game", "--headless", "--mute", "--bench", "--frames", "100", "--size", "480x270"]
    events, compilers = [], set()
    with tempfile.TemporaryFile(dir=work) as out:
        start = time.perf_counter_ns()
        with subprocess.Popen(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL,
                              stdout=out, stderr=subprocess.PIPE) as proc:
            limit = threading.Timer(120, proc.kill)
            limit.start()
            try:
                for raw in proc.stderr:
                    elapsed = time.perf_counter_ns() - start
                    line = raw.decode("utf-8", errors="replace").rstrip()
                    if compiler := dx12_compiler(line):
                        compilers.add(compiler)
                    key = marker(line)
                    if key is not None:
                        events.append((key, elapsed))
                code = proc.wait()
                end = time.perf_counter_ns() - start
            finally:
                limit.cancel()
                if proc.poll() is None:
                    proc.kill()
        if code:
            last = events[-1][0] if events else "start"
            raise ValueError(f"Spark failed or timed out (exit {code}); last marker: {last}")
        events.append(("process_exited", end))
        out.seek(0)
        bench = json.load(out)
    return events, bench, sorted(compilers)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("spark", type=Path)
    parser.add_argument("--backend", required=True, choices=["dx12", "vulkan"])
    parser.add_argument("--sha256", required=True, help="exact expected Spark executable SHA-256")
    parser.add_argument("--confirm-hardware-ready", action="store_true", help="explicit Windows opt-in")
    args = parser.parse_args()
    if verify.WINDOWS and not args.confirm_hardware_ready:
        parser.error("Windows hardware work requires explicit clearance")
    if args.backend == "dx12" and not verify.WINDOWS:
        parser.error("DX12 requires Windows")
    binary = args.spark.resolve(strict=True)
    checksum = verify.checksum(binary)
    if checksum != args.sha256.lower():
        parser.error("wrong Spark executable")
    with tempfile.TemporaryDirectory(prefix="spark-startup-") as tmp:
        work = Path(tmp)
        game = work / "game"
        verify.copy_example(verify.acceptance_dir() / "fixtures/games" / SCENE, game)
        files = {f.relative_to(game).as_posix(): verify.checksum(f) for f in game.rglob("*") if f.is_file()}
        fixture = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
        env = verify.artifact_env(work)
        env.update(WGPU_BACKEND=args.backend, RUST_LOG_STYLE="never", XDG_CACHE_HOME=str(work / "cache"),
                   RUST_LOG="info,wgpu_core=warn,wgpu_hal=error,naga=warn")
        if args.backend == "dx12":
            # Never enable debug on the DX12 device module: it prints entire shaders.
            env["RUST_LOG"] += ",wgpu_hal::dx12::instance=debug"
        events, bench, compilers = launch(binary, work, env)
        if verify.checksum(binary) != checksum:
            raise ValueError("Spark executable changed during capture")
    validate(bench, args.backend)
    receipt = {
        "scope": "one direct child; parent log arrival intervals, not GPU timestamps or release proof",
        "scene": SCENE, "scene_sha256": fixture, "spark_sha256": checksum,
        "wall_ms": round(events[-1][1] / 1e6, 3), "since_previous_ms": intervals(events),
        "dx12_compiler": compilers[0] if args.backend == "dx12" and len(compilers) == 1 else None,
        "bench": bench,
    }
    print(json.dumps(receipt, indent=2, allow_nan=False))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, AttributeError) as exc:
        sys.exit(f"startup_trace: {exc}")

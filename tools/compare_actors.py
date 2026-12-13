"""Measure the same 576 scene-node edits in Spark and Godot 4. No automatic ranking.

Default: time only the update loop, without counting engine startup or drawing.
--windowed also records callback intervals; these are neither GPU timestamps nor FPS.
"""
import argparse
import json
import math
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import verify

WARMUP = 30
SAMPLES = 180
FRAMES = WARMUP + SAMPLES + 1  # final callback records the last interval
VIEW = "960x540"
SCENE = Path(__file__).with_name("actors")


def expected_state():
    """Reference hash of the final transforms, independent of both scripts."""
    state = 0
    for i in range(576):
        x, y = 2 * (i % 32) - 31, 2 * (i // 32) - 17
        z = (17 * i + FRAMES - 1) % 64
        state = (state * 31 + x + 32 * y + 1024 * z) % 1000003
    return state


def distribution(values):
    samples = sorted(map(int, values.split(",")))
    if len(samples) != SAMPLES or samples[0] <= 0:
        raise ValueError("missing samples or a clock too coarse for this scene")
    return {f"p{p}": samples[math.ceil(p * SAMPLES / 100) - 1] / 1000 for p in (50, 95, 99)}


def capture(text, engine, identity, windowed):
    rows = re.findall(r"ACTORS (\d+) (\d+x\d+) ([\d,]+) ([\d,]+)\s*$", text, re.M)
    if len(rows) != 1 or int(rows[0][0]) != expected_state():
        raise ValueError(f"{engine}: missing or divergent final node state")
    _, size, edits, intervals = rows[0]
    if windowed and size != VIEW:
        raise ValueError(f"{engine}: wrong physical window size {size} (use 100% desktop scaling)")
    result = {"engine": engine, "viewport": size, "edit_ms": distribution(edits)}
    if engine == "godot":
        build = re.findall(r"^GODOT_BUILD (editor|export) (debug|release)\s*$", text, re.M)
        if len(build) != 1:
            raise ValueError("Godot build type unavailable")
        result["build"] = " ".join(build[0])
    if windowed:
        adapter = identity["adapter"]
        if engine == "spark":
            presented = f"window run done: {FRAMES} logic, {FRAMES} drawn, 0 splash"
            selected = "{name} ({backend}, {device_type}, driver: {driver})".format(**adapter)
            if presented not in text or f"| GPU: {selected}" not in text:
                raise ValueError("Spark changed device, skipped a frame, or lacks window counters")
        else:
            renderer = re.findall(r"^RENDERER vulkan forward_plus (.+)$", text, re.M)
            if len(renderer) != 1 or renderer[0].strip().casefold() != adapter["name"].casefold():
                raise ValueError("Godot did not use Forward+ on the same Vulkan adapter")
        result["callback_interval_ms"] = distribution(intervals)
    return result


def launch(cmd, cwd, env):
    proc = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True,
                          encoding="utf-8", errors="replace", timeout=90)
    if proc.returncode or "SCRIPT ERROR:" in proc.stderr:
        raise ValueError(f"{Path(cmd[0]).name} failed: {proc.stderr[-900:]}")
    return proc


def measure(spark, godot, work, windowed):
    env = verify.artifact_env(work)
    env.update(WGPU_BACKEND="vulkan", RUST_LOG="info,wgpu_core=warn,wgpu_hal=error,naga=warn")
    spark_dir, godot_dir = work / "spark", work / "godot"
    spark_dir.mkdir()
    godot_dir.mkdir()
    shutil.copyfile(SCENE / "main.luau", spark_dir / "main.luau")
    shutil.copyfile(SCENE / "main.gd", godot_dir / "main.gd")
    (spark_dir / "game.toml").write_text('title = "Moving actors"\nvsync = false\n', encoding="utf-8")
    (godot_dir / "project.godot").write_text('config_version=5\n[application]\nconfig/name="Moving actors"\n', encoding="utf-8")
    version = launch([godot, "--version"], godot_dir, env).stdout.strip()
    if not version.startswith("4."):
        raise ValueError("expected Godot 4.x")
    build = json.loads(launch([spark, "--version", "--json"], spark_dir, env).stdout)
    preflight = json.loads(launch([spark, "report", ".", "--size", VIEW, "--frames", "4", "--json"], spark_dir, env).stdout)
    bench = preflight["bench"]
    if (preflight["ok"] is not True or preflight["render"]["internal_size"] != [960, 540]
            or (bench["objects"], bench["instances"], bench["triangles"]) != (576, 576, 6912)
            or bench["adapter"]["backend"] != "Vulkan"):
        raise ValueError("Spark preflight: wrong backend, geometry or resolution")
    identity = {"spark": build, "profile": preflight["engine"]["profile"], "adapter": bench["adapter"],
                "godot": version, "os": platform.system(), "arch": platform.machine()}
    if windowed and bench["adapter"]["device_type"] not in ("IntegratedGpu", "DiscreteGpu"):
        raise ValueError("a physical Vulkan adapter is required for the windowed comparison")
    commands = {
        "spark": ([spark, ".", "--mute", "--seed", "0", "--frames", str(FRAMES), "--size",
                   VIEW if windowed else "64x64", "--no-vsync" if windowed else "--headless"], spark_dir),
        "godot": ([godot, "--script", "main.gd", "--audio-driver", "Dummy"] +
                  (["--windowed", "--resolution", VIEW, "--rendering-driver", "vulkan", "--rendering-method",
                    "forward_plus", "--disable-vsync", "--max-fps", "0"] if windowed else ["--headless", "--fixed-fps", "60"]), godot_dir),
    }
    inputs = [spark, godot, spark_dir / "main.luau", godot_dir / "main.gd"]
    hashes = [verify.checksum(p) for p in inputs]
    captures = []
    for name in ("spark", "godot", "godot", "spark"):
        cmd, cwd = commands[name]
        proc = launch(cmd, cwd, env)
        captures.append(capture(proc.stdout + "\n" + proc.stderr, name, identity, windowed))
    if [verify.checksum(p) for p in inputs] != hashes:
        raise ValueError("executable or fixture changed during the comparison")
    return {"scope": "window callbacks and edits" if windowed else "script edits only; no rendering comparison",
            "identity": identity, "sha256": dict(zip(("spark", "godot", "luau", "gdscript"), hashes)),
            "warmup": WARMUP, "samples_per_run": SAMPLES, "actors": 576, "state": expected_state(), "runs": captures}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("spark", type=Path)
    parser.add_argument("godot", type=Path)
    parser.add_argument("--windowed", action="store_true", help="also measure window callbacks on hardware Vulkan")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="spark-actors-") as tmp:
        result = measure(options.spark.resolve(strict=True), options.godot.resolve(strict=True), Path(tmp), options.windowed)
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.TimeoutExpired) as exc:
        sys.exit(f"compare_actors: {exc}")

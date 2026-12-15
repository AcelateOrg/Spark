"""One gameplay and packaging pass for development, never evidence of a stable release."""
import argparse
import json
import math
import os
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

import verify


SCENES = ("contact-shadows", "gi-probes", "foggy-street", "glass", "temporal-upscale")


def gameplay_projects(examples):
    """Keep the relative path: games in different categories may share a basename."""
    return [Path(name) for name, project in verify.game_sources(examples).items()
            if verify.has_release_scenario(project, example_root=examples)]


def gameplay(spark, game, work, env):
    project = work / "games" / verify.project_slot(game)
    source = verify.game_sources(verify.ROOT / "examples")[game.as_posix()]
    verify.copy_example(source, project)
    result = json.loads(verify.run(spark, "test", project, "tests/release_play.luau", "--ci", "--json",
                                   cwd=work, capture=True, env=env, timeout=45))
    tests = result.get("tests") if isinstance(result, dict) else None
    if (not isinstance(tests, list) or len(tests) != 1 or not isinstance(tests[0], dict)
            or tests[0].get("test") != "tests/release_play.luau" or tests[0].get("ok") is not True
            or result.get("passed") != 1 or result.get("failed") != 0 or result.get("ok") is not True):
        raise ValueError(f"{game.as_posix()}: expected exactly one successful release_play scenario: {result}")
    return tests[0]


def frame_times(spark, work, env):
    """Report steady-state frame costs, not a universal performance threshold or a VRAM estimate."""
    game = work / "timing" / env["WGPU_BACKEND"]
    verify.copy_example(verify.acceptance_dir() / "fixtures/games/graphics/gi-probes", game)
    result = json.loads(verify.run(spark, "bench", game, "--frames", "100", "--size", "480x270", "--json",
                                   cwd=work, capture=True, env=env, timeout=120))
    bench = result.get("bench") if isinstance(result, dict) else None
    if (not isinstance(bench, dict) or result.get("ok") is not True or result.get("command") != "bench"
            or (bench.get("frames"), bench.get("warmup_frames"), bench.get("total_frames")) != (90, 10, 100)
            or (bench.get("width"), bench.get("height")) != (480, 270) or not bench.get("gpu")):
        raise ValueError("missing or incomplete GPU benchmark")
    times = bench.get("frame_ms")
    misses = bench.get("steady_frames_over_60hz_budget")
    if (not isinstance(times, dict)
            or any(type(times.get(k)) not in (int, float) or not math.isfinite(times[k]) for k in ("p50", "p95", "p99"))
            or not 0 <= times["p50"] <= times["p95"] <= times["p99"]
            or type(misses) is not int or not 0 <= misses <= bench["frames"]):
        raise ValueError(f"invalid frame distribution: {times}, missed: {misses}")
    return {k: bench[k] for k in ("frames", "warmup_frames", "width", "height", "gpu", "frame_ms",
                                   "steady_frames_over_60hz_budget")}


def identity(spark, work, env, expected_revision):
    version = tomllib.loads((verify.ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    cli = json.loads(verify.run(spark, "--version", "--json", cwd=work, env=env, timeout=30, capture=True))
    if (not isinstance(cli, dict) or cli.get("version") != version
            or (expected_revision and cli.get("revision") != expected_revision)):
        raise ValueError(f"not the requested Spark build: {cli}")
    return {"version": version, "revision": cli.get("revision"), "sha256": verify.checksum(spark)}


def sky_controls(spark, images, env):
    """Replay the actual showcase controls at a fixed frame. Retain all three images for review."""
    project = images / "day-cycle"
    verify.copy_example(verify.acceptance_dir() / "fixtures/games/graphics/day-cycle", project)
    captures = {}
    for label, key in (("day", None), ("clouds", "c"), ("night", "n")):
        controls = []
        if key:
            replay = images / f"{label}.txt"
            replay.write_text(f"1 key down {key}\n2 key up {key}\n", encoding="ascii")
            controls = ["--input", replay]
        frame = images / f"{label}.png"
        verify.run(spark, "screenshot", project, "--frames", "8", "--size", "480x270", "--out", frame, *controls,
                   cwd=images, env=env, capture=True, timeout=60)
        captures[label] = verify.checksum(verify.file(frame))
    if len(set(captures.values())) != len(captures):
        raise ValueError("the day, cloud and night controls did not produce three distinct images")
    return captures


def play(gate, spark, games, work, env):
    sources = verify.game_sources(verify.ROOT / "examples")
    for game in games:
        gate.check(f"game/{game.as_posix()}", lambda: gameplay(spark, game, work, env))
    backends = ("vulkan", "dx12") if verify.WINDOWS else ("metal",) if sys.platform == "darwin" else ("vulkan",)
    for backend in backends:
        images = gate.dist / backend
        images.mkdir()
        gpu = {**env, "WGPU_BACKEND": backend}
        if not gate.check(f"{backend}/adapter", lambda: verify.probe_gpu(spark, work, gpu, gate, backend)):
            continue
        gate.check(f"{backend}/lamp", lambda: verify.local_contact_probe(spark, images, gpu))
        gate.check(f"{backend}/day-cycle controls", lambda: sky_controls(spark, images, gpu))
        for scene in SCENES:
            name = f"graphics/{scene}"
            golden = verify.golden_path(name)
            gate.check(f"{backend}/{scene}", lambda: verify.compare_golden(spark, images, gpu, sources[name], golden))
        gate.check(f"{backend}/gi-probes timing", lambda: frame_times(spark, work, gpu))
    primary = {**env, "WGPU_BACKEND": backends[0]}
    gate.check("packed game saves across processes", lambda: verify.pack_and_restart_save_demo(spark, work, primary))
    gate.check("packed game streams world cells", lambda: verify.pack_and_stream_world(spark, work, primary))


def package_snapshot(jobs):
    """The exported commit pins its exact offline acceptance suite before digesting the snapshot."""
    sha = verify.head_sha()
    with verify.snapshot_root(sha) as dest:
        env = {**os.environ, "CARGO_TARGET_DIR": str(verify.TARGET / "playcheck-build" / sha[:16]),
               "SPARK_GATE_ROOT": str(verify.TARGET), "SPARK_GATE_DIGEST": verify.source_digest(dest),
               "CARGO_INCREMENTAL": "0", "CI": "1"}
        env.pop("SPARK_BLESS", None)
        return subprocess.run([sys.executable, "-B", dest / "tools/playcheck.py", "--package", "--jobs", str(jobs)],
                              cwd=dest, env=env, check=False).returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("spark", type=Path, nargs="?", help="existing CLI for a working-tree check")
    source.add_argument("--package", action="store_true", help="build, install and play a preview of committed HEAD")
    parser.add_argument("--jobs", type=int, default=verify.default_jobs(), help="Cargo jobs for --package")
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    if args.package and not (verify.ROOT / verify.SNAPSHOT).is_file():
        try:
            return package_snapshot(args.jobs)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            parser.error(str(error))

    gate = verify.Gate("desktop-playcheck" if args.package else "playcheck")
    verify.TARGET.mkdir(parents=True, exist_ok=True)
    verify.GATE_ROOT.mkdir(parents=True, exist_ok=True)
    gate.dist = Path(tempfile.mkdtemp(prefix="playcheck-", dir=verify.GATE_ROOT))
    gate.report.update(release_evidence=False, independent_host_confirmed=False)
    print(f"Development check only. Artifacts in {gate.dist}", flush=True)
    gate.save()
    if args.package:
        if not gate.check("snapshot of HEAD", lambda: verify.clean(gate.report["sha"])):
            return gate.finish()
    if not gate.check("pinned catalog", verify.check_catalog):
        return gate.finish()
    examples = verify.ROOT / "examples"
    games = gameplay_projects(examples)
    if not gate.check("gameplay coverage", lambda: verify.check_gameplay(len(games))):
        return gate.finish()

    with verify.artifact_workspace("spark playcheck ") as work:
        work = Path(work)
        env = {}
        if not gate.check("isolated profile without Rust", lambda: env.update(verify.artifact_env(work))):
            return gate.finish()
        if args.package:
            archive, packaged = verify.build_archive(gate, ("cargo", f"+{verify.PIN}"), ("-j", str(args.jobs)), os.environ)
            if not packaged:
                return gate.finish()
            install = work / "installed Spark"
            if not gate.check("install release archive", lambda: verify.install_archive(archive, install, work, env)):
                return gate.finish()
            gate.check("portable install verification kit", lambda: verify.make_install_kit(archive, gate))
            spark = install / verify.FILES[0]
        else:
            spark = args.spark.resolve()
        revision = gate.report["sha"] if args.package else None
        if gate.check("CLI identity", lambda: identity(spark, work, env, revision)):
            play(gate, spark, games, work, env)
    if args.package:
        gate.check("snapshot unchanged", lambda: verify.clean(gate.report["sha"]))
    return gate.finish()


if __name__ == "__main__":
    sys.exit(main())

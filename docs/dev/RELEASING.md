# Releasing Spark

## GitHub draft releases

Push to `main` or run **Actions → Spark desktop → Run workflow** on main.
The workspace version in Cargo.toml determines the tag (e.g. `v1.0.0`).
Bump it and update Cargo.lock for each new published version. No personal token is needed.
Only the draft job has contents write access. Builds run on Windows x64, Ubuntu 22.04 x64 and macOS 15 arm64.
They check both executable revisions, run the 2D and 3D examples, install and remove the native packages,
and produce portable archives and SHA-256 files.

After all jobs succeed, open **Releases → Edit draft**. A rerun replaces matching assets
and updates the target commit while preserving hand-written notes. Update the section on what is new in
`tools/distribution/notes.md` for each version. Published versions are skipped.
Wait for the latest run to finish, check the target and all six downloads and their checksums,
review the qualification steps below, then select **Publish release** manually.
The unsigned packaging workflow does not replace the offline QA kit or hardware checks.

## Current preview scope

- **Windows 10/11 x64:** desktop preview. Before stable publication, verify the exact archive on a
  [second clean system](#second-desktop-test-the-actual-archive-without-a-checkout), exercise physical
  devices and both graphics backends, and finish signing.
- **Linux x64:** development and functional checks. Desktop support requires a native GUI, hardware
  Vulkan, audio and input on the target system. A software adapter is not a hardware result.
- **macOS (Apple Silicon):** built and packaged by the workflow, which also starts the examples without a window. The same
  native checks as on Linux are open. The app is signed without a certificate until the project has one.
- **Browsers:** the workflow builds the engine once and puts it into every package. Android and iOS are outside this release.

Read the [open risks](ROADMAP.md#open-risks) and [desktop requirements](ROADMAP.md#desktop-10-acceptance)
before selecting a candidate. Keep the report, revision, archive, installer kit and hashes together.
A passing report belongs to those exact bytes, not to a later branch tip. Compare the user's existing
declarations before updating them; the [preview migration](../migration/LUAU_PREVIEW_MIGRATION.md)
explains the compatibility boundary and contains the original comparison record.

## Offline check kit

Building Spark, playing the [four public projects](../../examples/README.md) and using `spark test`
in your own game require no engine QA files. Rustdoc examples in the checkout document the API;
`cargo test` there does **not** run the engine regression suite.

Use Python 3.11+ and Git from a clean, committed checkout. The [release launcher](../../tools/release.py)
pins the SHA-256 and length of a separate, executable qualification kit. The initial kit can be
reconstructed without network access from four immutable Git trees: the pre-split sources, the split
sources, the original control paths and reviewed replacements. Replacements take precedence
before any control bytes are read. Retain their history when merging. For a shallow clone or
a squashed history, export the matching ZIP from a full clone before moving the candidate:

```sh
python tools/release.py --catalog
python tools/release.py --export-kit ../spark-qa.zip
```

On the receiving machine set `SPARK_QA_KIT` to the ZIP's absolute path, then run `--catalog`.

```powershell
$env:SPARK_QA_KIT = (Resolve-Path ../spark-qa.zip).Path
```

```sh
export SPARK_QA_KIT="$(cd .. && pwd)/spark-qa.zip"
```

An explicit ZIP always takes precedence. Missing objects, unexpected bytes or a stale source
delta block verification; the launcher never downloads a replacement or accepts fewer checks.
The obsolete data-only `SPARK_ACCEPTANCE_KIT` archive cannot substitute for the full suite.
Reconstruction is offline; later Cargo, tool installation and advisory checks may require network access.

The launcher reads committed blobs, not checkout-dependent line endings or untracked files. It stages
two independent temporary trees and checks both digests before and after the gate. Distribution
executables are built from the unmodified product tree. The other tree restores the reviewed test
sources, Cargo dev dependencies, tools and controls. The engine archive carries neither suite nor
examples. Its separate portable install kit contains only the controls it needs.

To inspect the matrix (`tools/release-matrix.toml`), `tests/fixtures/`, `tests/scenarios/` or `tests/golden/`,
export a new directory **outside** the checkout. Paths to these resources in this guide and the API
reference are relative to that workspace, not the internal layout of the ZIP:

```sh
python tools/release.py --export-workspace ../spark-qa
```

This manual copy has no Git metadata and is **not** release evidence. Run individual tools there.
For `tools/fuzz.sh`, first put the exported sources in their own clean, local Git checkout with the
required nightly toolchain. Do not copy QA sources or generated test artifacts back to the product.

### Update a covered source

1. Before editing, export the working baseline as above. Keep its `.spark-qualification.json`.
2. Commit the product edits. Mirror each change to a covered Rust or Cargo file in the corresponding
   exported file, preserving the tests and updating them where necessary. Keep Git blob line endings.
3. From the product root run `python tools/release.py --propose-kit ../spark-qa ../spark-review`.
   This compares the two versions of every covered file against the pinned baseline, checks that
   the proposed delta does not discard new production lines, and replays it. Only a **new** review
   directory is written; nothing is adopted automatically.
4. Review the product and QA changes in `review.diff` and the pin in the proposed `release.py`.
   Preserve `spark-qa.zip` separately. Only after review, replace `tools/release.py` with that
   proposed launcher, commit it, set `SPARK_QA_KIT` to the new archive and rerun `--catalog` and
   `--quick`. A replacement marked `portable_only` requires that exact ZIP even in a full clone.

This path updates the existing source deltas, not the set of covered paths. Adding, removing
or renaming a target, changing standalone controls or altering the launcher protocol requires a
separate reviewed suite revision. Never relax a baseline to silence a failure.

### Regenerate Luau reference

Follow [the contributor guide](../../CONTRIBUTING.md#regenerate-the-luau-reference) in the exported
workspace. `SPARK_BLESS=1 cargo test --locked -p spark-api --lib generated_files_are_current` in
generated headers refers to that copy, not the product checkout. Transfer only reviewed generated
docs and run the check again without the blessing flag.

## Local checks

For a short local gameplay pass run `python tools/release.py --playcheck target/debug/spark.exe` after building the CLI.
For a packaged preview, commit the intended changes and run **one** command instead:

```powershell
python tools/release.py --playcheck --package --jobs 2
```

The second form exports HEAD with the pinned kit, builds a locked release CLI and editor, creates and reinstalls
the distribution in a temporary profile, and runs the checks against the installed CLI. It also produces a
[portable installation kit](#second-desktop-test-the-actual-archive-without-a-checkout) marked `desktop-playcheck`.
The first build may take time. Product and qualification Cargo outputs use separate caches.

Both forms stage each [release route](#offline-check-kit) with its example, including
`graphics/material-import` and `graphics/particle-bursts`. The report retains the full relative game path.
They replay cloud and night controls, check local light occlusion and five reference scenes on the selected adapter
(Vulkan **and** DX12 on Windows), and test standalone save recovery and world streaming. The `gi-probes`
timings report 90 measured frames after 10 warm-up frames, not a universal frame budget. Inspect `report.json`
and images in the printed `target/playcheck-*` directory. These checks are **not release evidence**:
they cannot confirm a second clean machine, physical devices, signing or the full native gate.

A release is built and verified locally. A push or pull request does not start verification.

The ordinary `--snapshot` gate runs the pinned gameplay scenarios, including the crane,
character controller, ragdoll recovery and vehicle routes. The optional evaluator and its
private scenarios run only with explicit external inputs. Neither a
[public preview](#public-preview) nor a [private run](#private-fixture-run-not-a-self-contained-release)
qualifies an archive for publication.

### Public preview

Use the following on a GPU-equipped desktop. Both commands export HEAD to a fresh directory, even for
the quick run. Save and commit your changes first. Neither command imports local untracked files:

```sh
python3 tools/release.py --public --quick --jobs 2
python3 tools/release.py --public --snapshot --jobs 2
```

`quick-public` checks the source catalog, gate regressions, format, Clippy and debug workspace tests.
`desktop-public` also builds and installs the archive, runs the public examples and templates, exercises
packaging, streaming and saves, and checks all public goldens, GPU and performance budgets. The ordinary
thresholds on those checks still apply. The private gameplay suite, agent evaluator and four additional
images are out of scope, not passes. Reports in `target/release-gate/public/` say `release_evidence: false`
and never replace the normal or extended reports.

Run `python -B tools/release.py --public --quick --jobs 2` locally for source checks.
For a Windows x64 preview with both native graphics APIs, use
`python -B tools/release.py --snapshot --public --windows-graphics --jobs 2` instead.
Keep the report, verified ZIP, matching install-check kit and their SHA-256 files together.

To check that exact archive on a clean Windows VM, transfer only the verified files, not a build
directory. Follow [the second-desktop procedure](#second-desktop-test-the-actual-archive-without-a-checkout).
Retain the receipt even when the VM has no hardware adapter: individual installer checks are useful,
but a failed or skipped GPU check is not a desktop pass. Do not lower the gate's requirements for a VM.

## 1. Prepare

1. Close every [release-blocking risk](ROADMAP.md#open-risks) or state the platform the release does not support.
2. Update `[workspace.package].version` in `Cargo.toml` and the matching `CHANGELOG.md` section.
3. Prepare the exact candidate commit in a clean checkout on each platform being accepted. Install Python 3.11+ and Rustup. On
   Windows, install Git for Windows and the Visual Studio Build Tools C++ desktop workload with the x64 MSVC headers,
   libraries and a Windows SDK. If a native dependency reports missing `stddef.h`, check the MSVC
   and SDK UCRT include directories in an x64 Developer PowerShell before rebuilding. No permanent
   environment change is required. On Linux, install the [desktop build dependencies](../../README.md#build-from-source)
   and check `pkg-config --cflags --libs wayland-client` before the long build. The separate `spark-script`
   benchmark links the Wayland client directly even if the CLI and editor build with dynamic loading. A version
   query alone can overlook a missing dependency such as `libffi.pc` in a custom sysroot. For window tests, use a
   running display server or Xvfb. A usable wgpu adapter is required: a renderer test that cannot create a device
   fails the gate instead of skipping.
4. Run `python tools/release.py --install-tools --jobs 2` (`python3` on Unix if needed) to install the CLI and editor
   minimum Rust versions through Rustup, the pinned Cargo dependency checkers and the verified luau-lsp analyzer.
   The gate checks the plugin versions against `tools/release-matrix.toml` and runs `spark check --types` with the analyzer.
   A locked build is not an offline build: dependency checks still refresh advisory databases and registry metadata.
   A failed update must not be bypassed by accepting stale or incomplete results.
   Run the desktop gate:

```powershell
python tools/release.py --snapshot --jobs 2
```

```sh
python3 tools/release.py --snapshot --jobs 2
```

   Both `--snapshot` and `--quick` require a clean tracked checkout. Cargo outputs live below
   `target/gate-build/<sha16>/` in `product/` and `checks/` (or under `CARGO_TARGET_DIR` if set).
   Use `python tools/release.py --quick` after a commit for format, Clippy, regressions and debug tests.
   The gate runs the ignored measurement tests with their recorded budgets and compares every golden, including
   the packed game, against its reviewed image.

5. Require a zero exit status and a **fresh** `target/release-gate/report.json`. A launcher failure
   can leave an earlier report in place. Check the timestamps, commit, `completed`, `passed`, platform,
   GPU and every required result. Verify `product_source_digest` (product), `source_digest` (restored
   workspace) and `qualification_kit_sha256`; keep the exact report with the tested archive.
   Quick mode is a development check, not release acceptance.
6. Perform the manual editor, input, audio and native-dialog checks on each supported platform, including a clean
   machine without the Rust development toolchain. The automated artifact smoke uses a temporary installation and
   a PATH with no Rust tools. It opens the scene project in the installed GUI editor and waits for a frame.
   Apply these checks to each platform before promoting it from its [current scope](#current-preview-scope).

### Windows graphics matrix

Add `--windows-graphics` to a Windows snapshot command to require a real Vulkan adapter and a
real Direct3D 12 adapter. The command builds and installs once,
then compares each approved image twice using the same frame count, size and matrix tolerances.
The installed CLI reports the actual adapter, device type and backend in `spark doctor --json`.
For each API the device type must be `IntegratedGpu` or `DiscreteGpu`, not just status `ok`.
A fallback API, virtual or software adapter, unknown type or missing comparison fails the run.
Without `--windows-graphics`, a full Windows snapshot checks only the default adapter's device type;
it cannot establish both APIs. The two-API report lists both adapters,
the comparison errors and baseline digest for each image. The primary example rows are Vulkan; the
`dx12/` rows are Direct3D 12. Extra private goldens stay separate from the public 29 on both APIs.
Other installed-player checks remain on Vulkan. Two APIs on one GPU are not two hardware targets.

The minimum renderer-test count in the matrix is a coverage floor, not a count of physical devices.
A renderer test can initialize on software Vulkan. Record the actual adapter for every required API;
a software run cannot replace hardware verification on the target desktop.

In the [exported workspace](#offline-check-kit), investigate a slow launch with `python tools/startup_trace.py SPARK --backend dx12 --sha256 HASH`
with the intended executable and its verified SHA-256 (or use `--backend vulkan`). On Windows, add
`--confirm-hardware-ready` only when GPU load is safe. One 480×270 GI process records 100 draws
and parent-observed log intervals. The interval ending at `shutdown_complete` includes the draws,
an untimed final still and cleanup. Compiler selection can be unknown; it does not explain the cost.
These are not GPU timestamps, display latency or release evidence.

### Frame and memory budgets

From the [exported workspace](#offline-check-kit), use the installed **release** CLI on a quiet machine with the same driver. Save each JSON result along with the
executable's `spark --version --json`. Capture each target separately; two APIs on the same board are not two GPUs.

```sh
python tools/gpu_budget.py /path/to/spark --scene graphics/reflection-probes --sweep --frames 360 --size 960x540
python tools/gpu_budget.py /path/to/spark --scene graphics/day-cycle --sweep --frames 360 --size 960x540
python tools/gpu_budget.py /path/to/spark --scene graphics/gi-probes --sweep --frames 360 --size 960x540
```

Add `--quality low`, `medium`, `high` or `ultra` to a sweep without a replay. These are benchmark requests,
not defaults: low renders at 50% without sun shadows; medium at 75% with 1024 px shadows; high at 100%
with 2048 px shadows and 12-sample SSAO; ultra requests 24 samples and adds bloom. Limited devices cap
SSAO at 8. Only these runs enable pass timing to verify final scene/effect order. Compare like keys.
`frame_ms` excludes warmup; `all_frame_ms` includes it, not process launch. With `--match KEY`, bound the
worst frame including warmup (`--max-worst-ms`) or count 60 Hz misses separately (`--max-warmup-misses`
and `--max-steady-misses`, both accepting zero).

Each command runs one `spark report` against a temporary copy. `--sweep` adds TAA, a moving foreground cube and
a lateral camera move that cuts to the other side every 90 ticks. The gallery refreshes a 32-pixel probe
continuously. The GI sweep replaces the small fixed volume with a camera-following 17×17×17 grid at
2 m spacing and moves an emissive cube through it. For a meaningful p95, the total and peak upload
sizes must prove that more than 5% of steady draws updated the atlas, even after discounting warmup.
The grid must still be refreshing on the final draw. Without `--sweep` the GI example
measures an already settled room after warmup. Any example works as-is without `--sweep`;
`--input` takes a replay path relative to it.
The report records the full executable hash, scene hash, adapter, driver, output and internal sizes, warmup,
p50/p95/p99, missed 60 Hz budgets and probe publication latency. These are offscreen CPU timings through
submission and completion, **not** presented FPS. Review motion boundaries separately; a timing run does not
prove image quality.

Choose ceilings before testing a candidate. Repeat the command with the **previous** capture's `--match KEY`
and one or more limits: `--max-p95-ms`, `--max-p99-ms`, `--max-probe-p95-ms`, `--max-gi-cpu-p95-ms`,
`--max-allocated-mib`,
`--max-dedicated-mib`, `--max-shared-mib`. For example, append `--match KEY --max-p95-ms 16.67` for a 60 Hz
p95 target, not a universal promise. Use `--backend dx12` on Windows for a separate capture. Missing metrics,
a different workload or driver, a debug build or a software adapter cannot pass a hardware budget.
A capture without limits is only `recorded`. Reflection publication latency is distinct from CPU time preparing
diffuse GI on active draws. Where available, the latter's trace, request, application and atlas upload peaks
are checked separately, including startup; a run without steady samples cannot meet a time limit.

The allocator snapshot is taken at the last frame and is **not** peak VRAM. Windows dedicated/shared figures
are separate, sampled OS counters for the report PID, including startup, approximately every 100 ms. They can
miss spikes. A counter error, multiple devices or fewer than two paired samples makes the limits unavailable;
increase the run length if necessary. Do not sum these peaks or add them to the wgpu snapshot.

### Matched scene-node workload

From the [exported workspace](#offline-check-kit):

```sh
python tools/compare_actors.py /path/to/spark /path/to/godot
```

This optional local comparison runs Spark, Godot 4, Godot 4, Spark in separate processes. Each edits 576
individual cubes sharing one mesh and material. Both scripts perform the same coordinate arithmetic; a
separate reference checks the final transforms. Each run keeps 180 samples after 30 warmup updates. The default
times **only the script loop**; it excludes startup, rendering and work deferred until after the callback.
Spark still needs a Vulkan adapter for initialization. Godot uses its dummy display. The preflight separately
checks that Spark submitted all 6,912 triangles at 960×540. A Godot editor binary is not an exported player;
compare like builds and keep the reported versions, hashes and per-run distributions.

On a hardware Vulkan desktop at 100% scaling, add `--windowed` for 960×540 callback intervals with VSync
requested off. Keep the windows visible. Both use a 60° vertical FOV, an unlit white grid, no shadows and
no AA. The capture checks the reported Vulkan adapter name, Godot Forward+, physical viewport and drawn
frames. On systems with identical adapters verify device selection separately. Window intervals include other
engine work and scheduling; they are neither hardware timestamps nor a guarantee of screen refresh. Neither
mode ranks entire engines or replaces native release acceptance.

### Linux and macOS graphics

Full snapshots, including public previews, select Vulkan on Linux x64 and Metal on macOS ARM64 for
the renderer tests and the installed CLI. The report lists the requested API in `golden_backends` and
the actual `spark doctor --json` result in `graphics_adapters`. A different API, a missing adapter or a
device not reported as integrated or discrete blocks this check. Software or virtual rendering can still
be inspected with `spark screenshot`; it is not native GPU acceptance. The quick source check does not
force a backend. Passing a headless image comparison does not verify a window, audio or input.

### Linux checks under WSL

On an existing WSL installation, keep the checkout on the Linux filesystem rather than `/mnt/c`.
Use the [Linux development packages](../../README.md#build-from-source) and the pinned Rust toolchain.
On a memory-constrained host, start with `python3 tools/release.py --quick --jobs 2`. For windowed
tests without WSLg, use `xvfb-run -a`. Cross-compilation alone does not run a desktop test.

For a **functional** headless check only, use Mesa's lavapipe ICD in a subshell. Install
`mesa-vulkan-drivers` and `vulkan-tools` if needed. The subshell keeps these loader overrides
out of subsequent native runs.

```sh
(
  set -eu
  VK_DRIVER_FILES="$(find /usr/share/vulkan/icd.d -name 'lvp_icd*.json' -print -quit)"
  test -n "$VK_DRIVER_FILES"
  export VK_DRIVER_FILES VK_ICD_FILENAMES="$VK_DRIVER_FILES"
  vulkaninfo --summary
  cargo build --locked -p spark-cli
  work="$(mktemp -d)"
  target/debug/spark new "$work/demo" --template 3d
  target/debug/spark check "$work/demo" --json
  target/debug/spark screenshot "$work/demo" --out "$work/frame.png"
  printf 'Review %s/frame.png\n' "$work"
)
```

### Private fixture run (not a self-contained release)

The snapshot runs the gate and matrix pinned by HEAD. It never imports untracked scenarios
or an evaluator from the working tree by default. Missing required inputs block acceptance.
The quick check uses committed HEAD with the same pinned kit and is not release evidence.

To run the same checks with explicitly supplied, reviewed inputs, use all three options together:

```sh
python3 tools/release.py --snapshot --jobs 2 --scenario-pack /private/scenarios.zip --scenario-sha256 "$ZIP_SHA256" --bench-dir /private/bench
```

The ZIP must contain only the original 14 files named `examples/<game>/tests/<name>.luau`
(no directory entries). The evaluator directory supplies `bench.py`, `README.md`, `tasks/` and `tests/`;
results and Python caches are not inputs. It contains executable Python and task commands. Use only a
trusted evaluator. The gate pins the relative names and bytes of both trees in the release matrix and
checks the ZIP hash separately before staging private copies outside the exported source. A digest
identifies reviewed code; it is not a sandbox. The ordinary selftest and task 9 still run.

The `desktop-external` report and archives go only to `target/release-gate/external-fixtures/`.
The report records the commit, unmodified source digest, ZIP and fixture digests, and `self_contained: false`.
Even a pass here does not replace the ordinary snapshot report or qualify its archive for publication.

A reviewed set with additional visual references can instead be supplied with:

```sh
python3 tools/release.py --snapshot --jobs 2 --private-inputs /private/inputs --private-sha256 "$MANIFEST_SHA256"
```

The directory contains the same `scenarios.zip` and `bench/` as above, plus `goldens/<game>.png`
and a UTF-8 `manifest.json`. Obtain its SHA-256 separately from the reviewer. Manifest format 1
uses `format: 1`, `bench_sha256` and `scenarios_sha256` from the release matrix, `scenario_zip_sha256`,
`golden_reference` (the reviewed reference commit) and `extra_goldens` (game name → PNG SHA-256).
Hashes are lowercase hex. Extra images name top-level examples only; they cannot replace official
baselines. The same tolerances apply. The report lists each as `example/<game>/external-golden`,
separate from the committed catalog. This mode is still private, never a self-contained release,
and does not score a model. Neither the distribution nor the install-check kit contains these inputs.

### Agent benchmark

This optional, independently scored evaluation is **not** release acceptance. Use a reviewed
[private evaluator](#private-fixture-run-not-a-self-contained-release) in a separate workspace.
One fresh session per task gets only the task text, installed CLI, its generated docs and the
specified starting folder. Stop at completion, 40 tool calls or 30 minutes, whichever comes first.

Score an isolated copy with evaluator-owned tests replacing the game's tests. The untouched starting
folder must fail each task. A pre-solved task or a completion claim rejected by the evaluator is a
false pass. Record the installed revision and executable digest, model, tools, invented API names,
retries, time, first-attempt and final results, and false passes. A pass permits no human intervention.
Target at least 18 of 20 and zero false passes on tasks 1, 2, 9, 19 and 20. Keep transcripts and
generated scores outside the source tree. No task score transfers automatically to a new engine.

<details>
<summary>Evaluator commands and acceptance criteria for all 20 tasks</summary>

Use the reviewed local evaluator path. The scoring copy replaces `{game}` and the installed CLI
replaces `{bin}`. `baseline` must reject unchanged templates before `score` is meaningful.

```sh
python tools/bench/bench.py list
python tools/bench/bench.py baseline --task 1 --task 2 --out target/bench/baseline.jsonl
python tools/bench/bench.py score --task 1 --workspace <agent-folder> --out target/bench/playtest.jsonl
python tools/bench/bench.py summary --out target/bench/summary.md
```

The `platformer`, `topdown`, `puzzle` and `fps` starters were removed in 1.0.1. For tasks 3 to 7 the evaluator has to
supply its own starting project.

| # | Task | Template | Acceptance (one exact command, and what it asserts) |
|---|---|---|---|
| 1 | Player cube that moves with WASD and a camera that follows | `empty` | `{bin} test {game} bench_accept` - with no input for 0.5 s neither `player` nor the camera moves 0.1; then `test.hold("d", 0.5)` moves `player` at least +0.3 on X and the camera travels as far |
| 2 | Coin collector with a score on screen, 10 coins | `2d` | `{bin} test {game} bench_accept` - `Score: 0` is drawn at the start; walking onto the `coin` objects one after another keeps the number on screen equal to the coins actually collected and never shows `Score: 10` while a coin is still there; the tenth gives `Score: 10` |
| 3 | Platformer: add a double jump | `platformer` | `{bin} test {game} bench_accept` - the peak of a jump with a second jump in the air is at least 40 px above the single-jump peak measured in the same run |
| 4 | Platformer: moving platform the player can ride | `platformer` | `{bin} test {game} bench_accept` - standing on `platform`, its X moves and the player's X stays within 0.3 of it for 1.5 s with no input; on the floor the player does not follow |
| 5 | Top-down: enemies drop a pickup that heals | `topdown` | `{bin} test {game} bench_accept` - killing `enemy` leaves `save.get("hp")` unchanged, taking its pickup raises it, and a second enemy and pickup raise it again |
| 6 | Puzzle: add level 2 and a level switch | `puzzle` | `{bin} test {game} bench_accept` - `Level 2` and `save.get("level") == 2` are absent before the move and both present after solving level 1 |
| 7 | FPS: ammo counter and reload on R | `fps` | `{bin} test {game} bench_accept` - the HUD reads `Ammo: 30`, 29, 28, stays 30 after R, then 29 again after another shot |
| 8 | Physics: a stack of 10 boxes that falls when hit by a ball | `3d` | `{bin} test {game} bench_accept` - `box1`..`box10` and `ball` exist, no box moves more than 0.25 before the ball comes within 1.2 units of the stack (the game may fire it at once or wait for space / E / Enter / a click), then at least one box moves more than 0.5 |
| 9 | Main menu with Start / Options / Quit, gamepad focus | `app` | `{bin} test {game} bench_accept` checks initial Start focus, D-pad Down to Options, D-pad Up back to Start and A to activate. The buttons disappear and the exact string `Playing` is drawn. |
| 10 | Settings screen with a volume slider saved between runs | `app` | `{bin} test {game} bench_accept` - dragging `volume` right then left moves `save.get("volume")` both ways and the widget keeps the dragged value. The evaluator then verifies two different values against the displayed slider in fresh player processes |
| 11 | Save/load: a score table of the best 5 runs | `2d` | `{bin} test {game} bench_accept` - `save.get("best")` is empty before the first run, never holds more than 5, and holds exactly 5 scores highest first after seven runs ended with space / E / Enter (the task text states that protocol) |
| 12 | Tile map level loaded from a Tiled JSON | `2d`, prepared | `{bin} check {game} --json` reports `ok`, then `{bin} test {game} bench_accept` finds one `tile` object per filled cell of the provided `assets/level.tmj`, laid out as the map is and with no two tiles at one position |
| 13 | Sound: footsteps while walking, none while standing | `2d`, prepared | `{bin} test {game} bench_accept` - `save.get("sound")` is `none` while standing, a sound id for a 0.5 s walk, `none` again after stopping, and a second walk reuses that sound. Both walks must also issue a matching file playback request, with no footstep requests while standing. |
| 14 | Particles: an explosion when a box is destroyed | `3d` | `script:accept/check.py` renders before destruction, during the explosion and after expiry. The isolated explosion differs from both neighbours, and the two quiet frames are closer to each other. |
| 15 | Navigation: an enemy walks to the player around a wall | `3d` | `{bin} test {game} bench_accept` - the straight line from `enemy` to the player crosses `wall`, then the enemy reaches within 2 units without its centre ever entering the wall and without moving more than 0.3 per frame |
| 16 | Animation: a door that opens on E with a tween | `3d` | `{bin} test {game} bench_accept` - `door` rotation holds for 0.4 s, E turns it at least 0.8 radians across at least three in-between frames, and it then holds still |
| 17 | Localisation: English and Russian texts, switch with L | `app` | `{bin} test {game} bench_accept` - `Health` is drawn and no Cyrillic is; after `L` the Cyrillic word is drawn and `Health` is gone; after a second `L` it is back |
| 18 | Multiplayer: two cubes, each player moves their own | `3d` | `{bin} test {game} bench_accept` with `-- players: 2` on the test file - the test connects the two instances itself (or uses the game's own session) and waits for `player1` and `player2`; one player's input does not move the other's cube, and each sees the other's cube move |
| 19 | Fix a broken game (typo in a branch, wrong radians, stale handle) | prepared folder | `{bin} check {game} --json` reports `ok`, then `{bin} test {game} bench_accept` walks into the coin, sees the flash fade while the game keeps running, and turns the gate 90 degrees within 0.15 radians on E |
| 20 | Build and ship | `empty` | `script:accept/check.py` - `{bin} build` reports ok, the produced executable runs 60 headless frames and exits 0, and its `--dump-scene-json` still contains the object named `shipper` the task asked for |

Rows 12, 13 and 19 start from the evaluator's prepared folder rather than a template (the tile map, a sound file and
the three seeded bugs). Row 1 starts from `empty` on purpose: the `3d` template already ships WASD movement and a
following camera, so on `3d` its acceptance passes with no work at all - a pre-solved false pass.

For exact HUD values, use `test.sees_exact` instead of a substring. A sound playback request is not
proof that a speaker produced sound. Use a private save file and restart the packed player for
persistence; in-process scenarios use memory-only saves. Image assertions need rendered frames,
not just a scene dump.

</details>

### Second desktop: test the actual archive without a checkout

After verifying its install, the desktop gate creates a separate `spark-<platform>-<sha12>-install-check.zip`
beside the release archive. Copy **both** archives to the intended platform. Check their SHA-256 values against
the trusted gate report before running anything; a checksum bundled with an untrusted download is not a signature.
Extract only the check kit to a fresh, writable, executable directory. From it, using Python 3.11+:

```sh
python tools/verify.py --check-archive /path/to/spark-windows-x64.zip
```

On Unix use `python3` and the matching `.tar.gz`. No Git, Cargo, SDK or source checkout is required. The kit
compares the archive, installed executables and embedded build identities to that exact candidate, checks a hardware
GPU, creates and runs the templates, briefly opens the editor and compares a standalone player's render against the
committed golden. It extracts just the player from each game archive and verifies two independent save slots across
launches. In `open-world`, a recorded flight must load and unload cells within budget with no streaming errors.
The receipt includes the player hash, adapter and streaming counters. The default adapter must report
`IntegratedGpu` or `DiscreteGpu`. See `graphics_adapters.default` for the actual backend and device type;
the original `gpu` text remains for readers of earlier receipts. Older receipts with only that text are not
proof of a hardware pass. A VM can still verify the archive digest, installer and binary identities offline:
those rows remain separate even if the GPU row fails and the overall smoke exits nonzero. This single
probe does not replace the two-API Windows snapshot. The shipped installer runs in a temporary profile without
changing PATH. A changed archive fails **before** its installer runs.

The desktop gate and the portable kit compare the installed `scene` template's `docs/spark.d.luau` to the exact
candidate SHA-256, then require zero additions, breaks and review items from the installed `spark api compat`.
A compatible subset is not enough for a new project. This checks packaging, not compatibility with older games.
Kit format 2 stores only the declaration digest in `candidate.json`. Use the verifier bundled with each kit;
older kits do not prove this check.

Collect the new `spark-install-receipt-*/report.json` and separately record the host, whether it is a second clean
machine without Rust, and real keyboard, controller and audio checks. `host_tools_on_path` is an observation, not
proof that a toolchain is absent. The receipt is explicitly an installation smoke, never a build or platform sign-off.
A kit made with external fixtures retains `source_mode: desktop-external` and cannot turn that run into a release.

## 2. Build distribution files

The full gate builds the locked release CLI and GUI editor, packages both executables, tests a fresh install and
reinstall, and verifies that a missing, broken or mismatched editor is rejected without replacing the old pair or
unrelated files in the install directory. Both installed executables must report the
candidate version and commit. The gate enumerates templates with `spark new --list-templates`, finds games under
`examples/` and `tests/fixtures/games/`, stages their routes from `tests/scenarios/`, and compares the kit baselines listed in [the desktop matrix](#offline-check-kit).
The catalog requires two starters, two Luau games, one Rust game, the Rust motion-matching oracle and 46 Luau fixtures.
Use `starters/2d` and `starters/3d` in the scenario tree to keep standalone starters out of the fixture categories.
A new public game cannot replace any of the 20 fixture routes or 29 reference images. The installed CLI builds
a packed game, which is then copied out of the project and run without source files. The archive and its SHA-256
file are in `target/release-gate/`. Keep the archive that passed these checks for the candidate SHA.

The packager appends the exact commit URL from `workspace.package.repository` to the distribution
README. Confirm that the link resolves to the shipped revision before publication. Keep the matching
source available with the release. Both installers keep `LICENSE`, `THIRD_PARTY_LICENSES.md` and
`README.md` as `spark-license.txt`, `spark-third-party-licenses.txt` and `spark-release.md` beside
the executables. The gate checks their bytes after installation and reinstallation and checks that
invalid archives leave the old installation intact.

Close running Spark processes before updating. Both installers compare CLI and editor versions and revisions
before replacing either executable. Legacy pairs without a revision are compared by version only. For a CLI-only
archive, explicitly set `SPARK_CLI_ONLY=1` and choose a `SPARK_BIN` with no existing editor. This never updates just
the CLI beside an older editor. If Windows keeps a backup locked, the installer prints its exact path. Check the
new installation and close the old process before removing that backup. Incomplete rollback leaves the recovery
directory in place and reports its location.

Assemble `SHA256SUMS` from the individual `.sha256` files produced by the gate for this release.

## 3. Sign and publish

Signing is optional for pre-alpha builds but required before a stable trust claim:

```sh
minisign -G -p spark.pub -s spark.key
minisign -Sm SHA256SUMS -s spark.key
```

Keep `spark.key` offline and never commit it. Publish `spark.pub` in the repository and website. Preview self-update
is disabled. Keep it disabled until the updater verifies a signed checksum list using the published key.

Create and push the version tag only after the local artifacts are reproducible:

```sh
git tag vX.Y.Z
git push origin vX.Y.Z
```

Attach archives, individual `.sha256` files, `SHA256SUMS`, its signature when available, and the manual installers.
Test a fresh install against the draft. The desktop gate checks that the installed preview's `spark update --self` refuses
unsigned and corrupt local inputs without replacing the installed pair. Publish after the owner approves distribution.

## 4. Post-release verification

On one clean machine per supported platform:

1. Install from the public release.
2. Create one 2D, one 3D and one app template.
3. Run `spark check`, `spark test`, one golden comparison and a packaged executable.
4. Open and save a scene in `spark-editor`.
5. Preserve the report with the release artifacts. Add unresolved [risks](ROADMAP.md#open-risks) with explicit exit criteria.

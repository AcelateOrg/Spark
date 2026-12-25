# Spark roadmap

Priorities and acceptance criteria for the next desktop release. For current behavior see the
[runtime guide](ARCHITECTURE.md#runtime-guide); for verification see the [release checklist](RELEASING.md).

Spark is an AI-first engine: an agent must be able to build, check and ship a game without a human in the loop. Every
item below is judged by two questions: can a game author (or an agent) use it, and does it render, simulate and run at
the quality and speed of a mainstream engine.

## Rules for every change

1. Observable behaviour first: a feature is done when a game can use it from Luau or a scene file.
2. Determinism: same seed, input and frame count give the same state and image.
3. One way to do a thing: one scripting language, one UI, one input system, one scene format, one frame loop.
4. Errors explain themselves: a stable `SPK-` code, the file, the cause and the fix.
5. `spark-core` owns simulation and knows no GPU, window, sound device or Luau VM.

## Desktop 1.0 acceptance

These checks determine release readiness. The longer-term feature list below is not a reason to call an
unverified build stable or to hold the preview for work on unrelated platforms.

| Area | Evidence required |
|---|---|
| Windows candidate | Full desktop gate on an export of the exact commit. Install that archive on a second Windows machine without Rust; check both build identities, GPU rendering, editor launch, packaging and a player's save after a restart. |
| 3D authoring | Import a rig and a non-flat level, edit a scene with multiple prefab instances, isolate one override, play both embedded and externally, diagnose a moving object and run the packed player independently. |
| 2D authoring | Paint a platform in Tiled JSON, undo/redo and save it, verify changed collisions in Play, keyboard and controller input, an animated character, settings and a persistent score in a second process. |
| Rendering | Compare an interior and an outdoor camera sweep with moving geometry. Inspect motion boundaries, cuts and probe refresh; record p95/p99, sample counts, build and GPU. |
| Agent workflow | Verify the installed CLI, generated documentation, starter scenarios and packaging. Independent model scoring is optional research. |
| Multiplayer | Verify ownership, leave/rejoin and continued play under latency and loss, then repeat multi-process play across native hosts. A localhost run does not cover routing, sleep or device migration. |
| Extensions | Version the editor/import/export data contract. Verify edited settings, diagnostics and failure without modifying unrelated artifacts. Native in-process code is not part of this contract. |
| Desktop portability | Before shipping a Linux desktop, pass its locked gate with real graphics, input and sound. The development CLI is not a desktop release. The same holds for macOS, which does not gate this preview. |

## 1. Architecture and tooling (now)

| ID | Work |
|---|---|
| W3-WORLD | Frame retirement journal, batched subtree cleanup and accessors for both physics backends, navigation, animation, particles and audio. Left: migrate remaining direct audio and animation field callers ([ADR 0014](adr/0014-world-phases.md)) |
| AGENT-DX | One entry point for an agent (AGENTS.md → AI_GUIDE.md); `spark new` games carry everything an agent needs and nothing of the engine repo |

## 2. Rendering quality

Target: the look of a modern Unreal/Blender Eevee scene out of the box, at 60 fps on a mid-range desktop GPU.

| ID | Work |
|---|---|
| R-DEBUG | `graphics.debug_view` and `spark screenshot --debug-view` expose albedo, normals, roughness, metallic, lighting, SSR, local light complexity, indexed triangle edges (`wireframe`) and potential mesh overlap before depth rejection (`overdraw`) |
| R-GI | Screen-space GI (`graphics.ssgi`), moving diffuse probes with overlap reuse and box-projected reflections. `spark bake-gi --room N` and `graphics.gi_stream` support bounded asynchronous room loads with live fallback. Nearest-room admission, sliced cache uploads and dirty atlas pages. `probe_coverage` shows effective weight. `bench.gi_budget` records work peaks and CPU p95/p99 separately from reflection refresh. Left: hardware-specific scene profiles |
| R-VOLUME | Sun shafts, height fog and bounded point/spot scattering. Local shadows in fog use the allocated light shadow cubes |
| R-SHADOW | PCSS sun, Poisson point-light and screen-space contact shadows done. Screen-space contacts also cover point and spot lights with a two-ray local budget per pixel |
| R-MATERIAL | Clear coat, RGB sheen (independent transforms and rigid/skinned glTF UV channels with sparse and external buffers), transmission and subsurface. `graphics/material-import` pairs glTF lacquer, glass and fabrics with native controls. Left: alternate UVs for morph targets, generated LOD and wider asset parity |
| R-AA | Temporal upscaling, MSAA, opaque and deformed motion vectors, depth-history rejection and two-frame reactive masks for blended 3D surfaces. Left: extended comparisons of moving sequences across GPUs |
| R-GPU | Stable GPU object records, shared pass indices, resident cull bounds and indirect templates expose host writes via `scene_residency`. Opt-in `graphics.meshlet_lod` culls and stitches terrain tiles and selects detail per patch for supported static glTF draws. Virtual geometry ([ADR 0019](adr/0019-virtual-geometry.md)) covers instanced static meshes with streamed clusters, also in shadows. Left: deforming meshlets and broader hardware profiling |
| R-PARTICLES | `Particles:set_compute` advances persistent local/world streams with variable lifetimes, overlapping bursts, gravity and drag. Seeded births, recovery and alpha ordering stay on CPU. `burst_gpu` remains the single-shower path |
| R-SKY | Physical atmosphere follows the sun. Clouds, stars and moon are optional; try C and N in the [offline kit](RELEASING.md#offline-check-kit) scene `graphics/day-cycle` |

## 3. Animation and physics

| ID | Work |
|---|---|
| A-LAYERS | Masked and additive layers on authored states persist across scene and snapshot round trips |
| A-IK | Two-bone, look-at, foot placement and scripted multi-target `full_body_ik`. Left: authored IK nodes |
| A-RETARGET | `retarget_humanoid` transfers clips across bind axes and body proportions; explicit bone maps remain available |
| A-MOTION | Root-motion locomotion with blend spaces and timed horizontal `motion_warp` targets |
| A-TIMELINE | Runtime `Cutscene` cues coordinate camera, animated clips, audio and events on a shared timeline (see the [offline kit](RELEASING.md#offline-check-kit) scene `gameplay/cutscene`). The editor can place events on imported clips, not edit a whole cut-scene timeline |
| P-JOINTS | Ragdolls with cone/twist limits, powered drive and recovery to animation. Long rigid chains use multibody joints with impulse fallback for unsupported configurations |
| P-CLOTH | Compliant cables and Verlet cloth. `pin_to` follows a skeletal joint or object on a separate cloth mesh, not a reskinned garment |

## 4. Platforms

| ID | Work |
|---|---|
| X-LINUX | Development CLI tested. Run the full native desktop gate on Linux x64 and verify installation, graphics, audio and input before shipping |
| X-MAC | Built and packaged by the workflow. Before calling it supported, run the full desktop gate on Apple Silicon and verify installation, Metal, audio and input |
| X-WEB | Experimental WebGPU export: wasm32 runtime, browser VFS, `spark build --web` ([ADR 0016](adr/0016-experimental-web-target.md)). Browsers join network games but cannot host them. Left: browser CI gate, threads, device recovery, mobile browsers |
| X-MOBILE | Future work, not shipped: Android, then iOS. Touch input, ASTC textures, lifecycle and mobile packaging |

## 5. Ecosystem

| ID | Work |
|---|---|
| E-PACKAGES | Package registry index (git-backed), `spark add NAME`, versioned dependencies |
| E-ASSETS | Register and import project-owned models, textures and sounds. Use primitive geometry while prototyping; the engine does not install a character pack |
| E-TEMPLATES | The CLI ships 12 templates and all starter games include a scenario. The empty skeleton has no game scenario. Left: rpg, rts, card game |
| E-WORLD | Scene streaming in 32 m cells with a background loader; seeded level generation with a completability check |

## 6. Editor and authoring

The desktop editor and the command layer ship together. A component needs more than an inspector row: a saved scene
must activate it in a running game, and undo, replacement and reload must preserve or remove it consistently.

| ID | Work |
|---|---|
| ED-WORKFLOW | Keep a single edit target across Scene, Game, Code and the side panels. Include a split layout and a short Project dock. Starting from a new game and an existing project, follow an imported resource through selection, component changes, a script error, Play / Pause / Stop, undo / redo, save and a separately launched build. Verify both cancelled and accepted changes; never count a screenshot as evidence of all input paths. |
| ED-HOOKS | Scene components include vehicles, cloth, trails, splines, decals and probes. The editor, importer and both exporters share the v1 texture and glTF LOD profile. Nested instance fields support comparison and one-property revert; whole replacements are read-only in the comparison. Left: full nested component overrides, visual editing parity, extension points beyond import settings and stable asset browser/profiler APIs |
| ED-2D | Finite orthogonal Tiled JSON maps: paint and flood fill, layered previews, undo, drafts, conflict checks, multiple embedded and shared `.tsj` atlases and Play. Tiles inside aligned nested groups keep their paths and inherited visibility and lock state. Edit points and unrotated rectangles in object layers. Left: editing group structure or the tileset descriptor, shifted tile layers, infinite maps, rotated objects and polygons |
| ED-STUDIOS | Studio material preview, skeletal clip events and startup clip, atlas particles and an authored terrain brush use the live document. Left: arbitrary animation key curves, multi-track sequencing, material graphs, paintable terrain blends and external heightmap live refresh |
| ED-DISPLAY | Check the native editor at multiple operating-system DPIs, narrow panels and both languages. A screenshot taken at a UI zoom factor is not a system-DPI test |

## Open risks

| ID | Risk | Closes when |
|---|---|---|
| XPLAT-01 | Linux and macOS desktops are built but remain unverified on hardware | Native desktop, filesystem, hardware graphics, audio and input checks pass on each platform before shipping it |
| NET-03 | Local socket tests cannot establish replication order or reconnect across desktop hosts | Run the [ADR 0010](adr/0010-replication-ordering.md) matrix on native targets |
| PKG-01 | Package installs are untested against power loss | Fault-injection plan passes on each OS |
| FUZZ-01 | Coverage-guided fuzzing cannot link on Windows | Every target runs 1 h on a Linux/macOS host |
| AUDIO-01 | Simulated device loss does not verify audible recovery | Exercise the manual device matrix on each supported OS |
| SYMLINK-01 | On an unprivileged Windows host the packer's symlink test asserts a link-free tree | Gate run with `SPARK_REQUIRE_SYMLINKS=1` on a privileged host |
| GOLD-01 | `physics-rigs`, `cutscene`, `desktop-task-board`, `strategy-navmesh` have only private references; the tracked matrix still covers 29 | Approve the four images and include them in the tracked matrix |
| GIT-01 | The Windows package lock test can fail while launching the Git shell (0xC0000022) | Repeat `git_packages_are_pinned_by_the_lock` on a clean Windows host |
| AGENT-01 | Independent agent scores are not installed-engine checks | Meet the [benchmark protocol](RELEASING.md#agent-benchmark) on fresh installations across models and machines |
| WEB-01 | Web export is experimental; no threads, `net.*`, `storage.*` or device recovery | Verify browser support on a WebGPU host after the missing systems land |

## External blockers

The [Windows preview](RELEASING.md#current-preview-scope) still needs a clean installation, device-loss checks
and power-loss acceptance. Linux desktop support needs native hardware graphics and audio. The postponed macOS
release needs equivalent checks on its own hardware.

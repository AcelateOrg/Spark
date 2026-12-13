# Spark roadmap

What gets built next, in order. One line per item; the commit that lands an item records the evidence. What already
works is in [STATUS](STATUS.md).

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
| Agent workflow | On installed binaries without engine sources, score independent tasks with multiple models and machines. Target ≥18/20 first attempts and no false successes on critical tasks. Starter failures and authored reference successes are not model results. |
| Multiplayer | Verify ownership, leave/rejoin and continued play under latency and loss, then repeat multi-process play across native hosts. A localhost run does not cover routing, sleep or device migration. |
| Extensions | Version the editor/import/export data contract. Verify edited settings, diagnostics and failure without modifying unrelated artifacts. Native in-process code is not part of this contract. |
| Desktop portability | Pass the same locked desktop gate on Linux x64 and macOS arm64 with real rendering, input and sound. Headless checks establish compile and CPU coverage only. |

## 1. Architecture and tooling (now)

| ID | Work |
|---|---|
| W3-WORLD | Subsystems with `ObjectId` tables (2D physics, animation, particles, navigation, audio) behind accessors, cleaned by one list of destroyed ids per frame instead of scene scans ([ADR 0014](adr/0014-world-phases.md)) |
| AGENT-DX | One entry point for an agent (AGENTS.md → AI_GUIDE.md); `spark new` games carry everything an agent needs and nothing of the engine repo |

## 2. Rendering quality

Target: the look of a modern Unreal/Blender Eevee scene out of the box, at 60 fps on a mid-range desktop GPU.

| ID | Work |
|---|---|
| R-DEBUG | Done: albedo, normals, roughness, metallic, lighting, SSR (`graphics.debug_view`, `spark screenshot --debug-view`). The light-complexity view counts clustered local lights whose range and cone reach the surface. Left: wireframe, overdraw |
| R-GI | Screen-space GI (`graphics.ssgi`), runtime diffuse probes and box-projected reflection probes. The CLI records refresh p95/p99. Left: measured scene budgets, offline baking, volumes, streaming and coverage visualization |
| R-VOLUME | Sun shafts, height fog and point/spot lights in the fog done. Left: light shadows inside the fog |
| R-SHADOW | PCSS sun, Poisson point-light and screen-space contact shadows done. Left: contact shadows for point lights |
| R-MATERIAL | Clear coat, sheen, transmission and subsurface are implemented. Left: parity tests for glTF material extensions and representative production assets |
| R-AA | Temporal upscaling and MSAA; opaque rigid, CPU-deformed and skinned motion vectors with depth-history rejection. Left: reactive masks for translucent effects and extended comparisons of moving sequences across GPUs |
| R-GPU | GPU culling and indirect draws. Left: profiling with many unique meshes and materials, GPU-resident scene data, streaming budgets and meshlet LOD |
| R-SKY | Physical atmosphere that follows the sun (time of day) done. Left: clouds, stars and moon at night |

## 3. Animation and physics

| ID | Work |
|---|---|
| A-LAYERS | Layered animation with bone masks and additive layers, authorable in the scene |
| A-IK | Two-bone and look-at IK done; foot placement on uneven ground in progress. Left: full-body IK as animator nodes |
| A-RETARGET | Retargeting between humanoid skeletons |
| A-MOTION | Root-motion driven locomotion with blend spaces and motion warping |
| A-TIMELINE | The editor can place events on an imported character clip. Left: a cut-scene timeline with coordinated animation, camera, audio and event tracks |
| P-JOINTS | Ragdolls with cone/twist limits, powered drive and recovery to animation done. Left: a multibody solver for long chains |
| P-CLOTH | Verlet cloth (`cloth.attach`) done. Left: soft ropes, cloth on skinned characters |

## 4. Platforms

| ID | Work |
|---|---|
| X-LINUX | Linux desktop passes `python tools/verify.py` (needs a Linux host or working CI) |
| X-MAC | macOS desktop passes the same gate (needs a Mac or working CI) |
| X-WEB | Experimental WebGPU export: wasm32 runtime, browser VFS, `spark build --web` ([ADR 0016](adr/0016-experimental-web-target.md)). Left: browser CI gate, threads, `net.*`/`storage.*`, device recovery, mobile browsers |
| X-MOBILE | Android, then iOS: touch input, ASTC textures, lifecycle, `spark build --android` |

## 5. Ecosystem

| ID | Work |
|---|---|
| E-PACKAGES | Package registry index (git-backed), `spark add NAME`, versioned dependencies |
| E-ASSETS | The optional Courier kit adds a skinned character, 2D parcel and sound to any template. Left: a broader selection of 3D props, materials and animation sets |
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

## External blockers

Linux and macOS need native runners with working graphics and audio. No result from a Windows development host
substitutes for a clean installation, device-loss checks or power-loss acceptance.

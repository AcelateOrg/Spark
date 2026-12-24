//! The game guide split into pages under `docs/api/`, the router that replaces the old monolith, the item index and
//! `llms.txt`.
//!
//! `docs/api/_guide.md` is the repo-only source: the narrative of the old `SPARK_API.md`, one `##` section per system.
//! [`PAGES`] maps every section to exactly one page and every registry item to exactly one page, so a page is a slice of
//! the source plus a compact reference block for the items it owns. The router, the index and `llms.txt` are all
//! generated from that one table; no list of sections is written twice.
//!
//! `tests/generated.rs` writes these files when `SPARK_BLESS=1` is set and fails when they are stale. The pages are
//! shipped by `spark_project::template::DOCS`; `_guide.md` is not.

use std::fmt::Write;

use crate::{Api, Member, Namespace};

/// One `##` section of [`GUIDE`] and the one-line summary the router shows for it.
pub struct Section {
    pub title: &'static str,
    pub summary: &'static str,
}

/// One page under `docs/api/`.
pub struct Page {
    /// File stem: `docs/api/{id}.md`.
    pub id: &'static str,
    pub title: &'static str,
    /// One line for the router page list and `llms.txt`.
    pub summary: &'static str,
    /// The source sections, in the order they are rendered.
    pub sections: &'static [Section],
    /// Registry items (`fn:spawn`, `table:physics`, `class:Object`, `type:BodySpec`, `value:camera`),
    /// in the order they are rendered.
    pub items: &'static [&'static str],
}

const fn section(title: &'static str, summary: &'static str) -> Section {
    Section { title, summary }
}

/// The narrative source. Repo-only: not shipped into games.
pub const GUIDE: &str = include_str!("../../../docs/api/_guide.md");

pub const PAGES: &[Page] = &[
    Page {
        id: "getting-started",
        title: "Getting started",
        summary: "Create, run, check and build a game; conventions; script callbacks; a complete example.",
        sections: &[
            section("Running", "The commands that create, run, check, test, build, serve and update a game."),
            section("Conventions", "Y-up metres and radians in Luau, -Z forward, and the few places that use degrees or pixels."),
            section("Script structure", "The lifecycle callbacks (`start`, `update`, `fixed_update`, `render`, ...) and the frame order."),
            section("Example", "A complete small game that uses meshes, physics, input, sound and UI."),
        ],
        items: &[],
    },
    Page {
        id: "game-structure",
        title: "Game structure, time and events",
        summary: "The game folder and modules; timers, tasks and waits; events; vectors and math.",
        sections: &[
            section("Game structure (modules)", "The game folder, `game.toml`, `main.luau`, modules under `src/`, assets and hot reload."),
            section("Scheduler (timers and tasks)", "Timers, frames, tasks and waits in game time; results do not depend on frame rate."),
            section("Events", "Named events with `on`, `emit`, priorities, owners and one-shot listeners."),
            section("Math", "Vectors, scalar helpers, easing and random numbers."),
        ],
        items: &[
            "fn:vec3",
            "fn:length",
            "fn:normalize",
            "fn:dot",
            "fn:cross",
            "fn:distance",
            "fn:lerp",
            "fn:vec2",
            "table:Vec2",
            "table:Quat",
            "class:Quat",
            "table:Curve",
            "class:Curve",
            "table:Gradient",
            "class:Gradient",
            "table:Noise",
            "class:Noise",
            "type:NoiseOptions",
            "fn:after",
            "fn:every",
            "fn:next_frame",
            "fn:after_frames",
            "fn:task",
            "fn:wait",
            "fn:wait_frames",
            "fn:wait_until",
            "fn:wait_event",
            "fn:on",
            "fn:once",
            "fn:emit",
            "fn:emit_later",
            "fn:off",
            "class:Timer",
            "class:Task",
            "class:Listener",
            "type:ListenerOptions",
        ],
    },
    Page {
        id: "objects",
        title: "Objects",
        summary: "Spawning, grouping, transforms, tags and finding objects (the camera is on the camera page).",
        sections: &[
            section("Objects", "`spawn`, `group`, transforms, hierarchy, visibility and finding objects by name."),
            section("Tags", "Free labels on objects, saved in scenes and prefabs and queryable with `find_all_tagged`."),
        ],
        items: &[
            "fn:spawn",
            "fn:group",
            "fn:light",
            "fn:find",
            "fn:find_all",
            "fn:find_all_tagged",
            "fn:destroy",
            "fn:dump_scene",
            "class:Object",
            "type:SpawnProps",
        ],
    },
    Page {
        id: "ik",
        title: "IK and foot placement",
        summary: "Limb, look-at and full-body IK on a model's bones, and feet planted on uneven ground.",
        sections: &[section(
            "IK and foot placement",
            "`obj:ik` aims a bone; `obj:full_body_ik` solves multiple goals; `obj:foot_ik` plants feet.",
        )],
        items: &["type:IkSpec", "type:BodyIkTarget", "type:FullBodyIkSpec", "type:FootIkSpec", "type:FootChain"],
    },
    Page {
        id: "motion-matching",
        title: "Motion matching",
        summary: "A pose database built from the clips, searched for the desired trajectory and blended to the best pose.",
        sections: &[section(
            "Motion matching",
            "`obj:motion_matching` builds the pose database; `obj:motion_target(velocity, facing)` steers the search every frame.",
        )],
        items: &["type:MotionMatchingSpec"],
    },
    Page {
        id: "camera-rigs",
        title: "Camera and camera rigs",
        summary: "The camera, camera objects, and follow / orbit rigs with damping, collision, transitions and shake.",
        sections: &[
            section("The camera and camera objects", "The `camera` global and scene objects with a camera component stay in step."),
            section("Camera rigs", "`camera.rig` follows or orbits an object, frame-rate independent and seeded."),
            section("Several cameras", "`cameras.add` draws the scene again: monitors, mirrors, minimaps and split screen."),
        ],
        items: &[
            "class:Camera",
            "value:camera",
            "class:CameraRig",
            "type:CameraRigSpec",
            "table:cameras",
            "class:ExtraCamera",
            "type:CameraOptions",
        ],
    },
    Page {
        id: "decals",
        title: "Decals",
        summary: "Images projected onto surfaces: bullet holes, footprints, scorch marks, road markings.",
        sections: &[section(
            "Decals",
            "`decals.add` presses an image onto the opaque surfaces inside a box. Move a live projection with `mark.position = hit.point` instead of allocating a new decal every frame.",
        )],
        items: &["table:decals", "class:Decal", "type:DecalSpec"],
    },
    Page {
        id: "reflection-probes",
        title: "Reflection probes",
        summary: "Box-shaped scene captures that make a mirror in a room reflect the room, not the sky.",
        sections: &[section("Reflection probes", "`reflection_probe` captures the scene inside a box and blends it into reflections.")],
        items: &["fn:reflection_probe", "class:ReflectionProbe", "type:ReflectionProbeSpec"],
    },
    Page {
        id: "object-scripts",
        title: "Object scripts and type checking",
        summary: "Per-object scripts with props and callbacks; static type checking with luau-lsp.",
        sections: &[
            section("Object scripts", "One module per object with props and callbacks; every instance gets its own state."),
            section("Type checking", "`spark check --types` and luau-lsp against the shipped `spark.d.luau`."),
        ],
        items: &[],
    },
    Page {
        id: "rendering",
        title: "Meshes, materials, camera and lights",
        summary: "Meshes, textures, materials, colors, the camera, lights and graphics settings.",
        sections: &[
            section("Meshes, textures, materials, colors", "Primitive meshes, shared instances, textures, materials and colors."),
            section("Camera, lights", "Camera fields and methods, sun and ambient light, point/spot lights and shadows."),
            section("Labels, sprites and outlines", "Text in the world, pictures that face the camera and lines around objects."),
        ],
        items: &[
            "table:Mesh",
            "table:Texture",
            "table:Material",
            "table:Color",
            "table:Shader",
            "table:GpuBuffer",
            "table:Font",
            "fn:sun",
            "fn:ambient",
            "fn:background",
            "fn:fog",
            "fn:sky",
            "fn:label",
            "type:LabelOptions",
            "type:Layers",
            "class:Color",
            "class:Mesh",
            "class:Texture",
            "class:Material",
            "class:Shader",
            "class:GpuBuffer",
            "class:GpuRead",
            "class:Font",
            "class:LightRef",
            "type:ColorLike",
            "type:BlendMode",
            "type:MeshOptions",
            "type:LightOptions",
            "type:LightSpec",
        ],
    },
    Page {
        id: "render-settings",
        title: "Render settings, post effects and shaders",
        summary: "Shadows, SSAO, bloom, tone mapping, post effects and custom WGSL shaders.",
        sections: &[section("Render settings and shaders", "Shadows, SSAO, bloom, tone mapping, post effects and custom WGSL.")],
        items: &[
            "table:graphics",
            "type:VirtualStats",
            "type:SkySpec",
            "type:BloomSettings",
            "type:AutoExposureSettings",
            "type:SsaoSettings",
            "type:GiProbesSettings",
            "type:CloudsSettings",
            "type:HdrSettings",
            "type:GiVolumeSettings",
            "type:MotionBlurSettings",
            "type:DofSettings",
            "type:ColorGradingSettings",
            "type:ChromaticAberrationSettings",
            "type:FilmGrainSettings",
            "type:VignetteSettings",
            "type:LutSettings",
            "type:LensFlareSettings",
            "type:DynamicResolutionSettings",
            "table:fog_zones",
            "class:FogZone",
            "type:FogZoneSpec",
            "table:post_zones",
            "class:PostZone",
            "type:PostZoneSpec",
        ],
    },
    Page {
        id: "animation",
        title: "Models, animation, particles and tweens",
        summary: "glTF models and clips, particles, cut-scene timelines and tweens.",
        sections: &[
            section("3D models and animation (glTF)", "Loading glTF models, clips, cross-fades, bones, IK and animation state."),
            section("Particles", "`obj:particles(spec)`: rates, life, shapes, gravity, textures, bursts and limits."),
            section("Sequences", "`obj:sequence()`: saved tracks of properties, clips, sounds, events and cameras on one clock."),
            section("Cut-scene timeline", "`timeline(cues)`: camera shots, animation, audio, events and property changes in game time."),
            section("Tweens", "`tween(target, to, seconds, ease)`: interpolate object, camera and light properties."),
        ],
        items: &[
            "table:Model",
            "class:Model",
            "class:Particles",
            "class:SequencePlayer",
            "class:Tween",
            "class:Timeline",
            "table:Cutscene",
            "fn:tween",
            "fn:timeline",
            "type:Ease",
            "type:LodLevel",
            "type:TweenOptions",
            "type:TimelineCue",
            "type:CameraShot",
            "type:ParticleSpec",
            "type:ParticleForce",
            "type:SpringBonesSpec",
            "type:BoneConstraintSpec",
            "type:SequenceSpec",
            "type:SequenceTrackSpec",
            "type:LipsOptions",
            "type:AnimStates",
            "type:AnimTransition",
            "type:AnimSpec",
        ],
    },
    Page {
        id: "fbx",
        title: "FBX models",
        summary: "Loading Autodesk FBX 7.x: nodes, meshes, skins, animation stacks and PBR sets found by name.",
        sections: &[section(
            "FBX models",
            "FBX 7.x binary and ASCII: hierarchy, meshes, skins, animation stacks, PBR sets discovered by file name, and what is ignored.",
        )],
        items: &[],
    },
    Page {
        id: "animation-machine",
        title: "Animation machines in a scene",
        summary: "A node's animator component: states, transitions, blend spaces and event payloads, authored in the scene file.",
        sections: &[section(
            "Animation machines in a scene (animator)",
            "A node's `animator` component: states, transitions, blend spaces, events with payloads, and the error a bad machine reports.",
        )],
        items: &[],
    },
    Page {
        id: "physics-3d",
        title: "3D physics",
        summary: "Rigid bodies, colliders, joints, raycasts, queries and layers.",
        sections: &[section("Physics", "rapier 3D: bodies, colliders, joints, raycasts and `physics.sweep` queries on fixed ticks.")],
        items: &[
            "table:physics",
            "fn:raycast",
            "fn:pick",
            "type:BodyType",
            "type:ColliderPart",
            "type:BodySpec",
            "type:Hit",
            "type:CollisionInfo",
            "type:SurfaceSpec",
            "type:JointAxis",
            "type:QueryOptions",
            "type:ShapeQueryOptions",
            "type:QueryShape",
            "type:RagdollOptions",
            "class:Ragdoll",
        ],
    },
    Page {
        id: "navigation",
        title: "Navigation and agents",
        summary: "Bake grids and meshes, find paths, steer walkers, mark areas and cross runtime links.",
        sections: &[section(
            "Navigation (nav)",
            "Bake a navigation grid or mesh, find paths, move agents, mark areas and cross runtime links.",
        )],
        items: &["table:nav", "type:NavMode", "type:NavArea", "type:NavLink"],
    },
    Page {
        id: "destruction",
        title: "Destruction",
        summary: "Pre-fractured objects that break into physical debris when a hit is strong enough.",
        sections: &[section(
            "Destruction",
            "`obj:destructible` fractures an object into chunks; `obj:shatter` and hard contacts break it into debris.",
        )],
        items: &["type:DestructibleSpec"],
    },
    Page {
        id: "character",
        title: "Character controller",
        summary: "Move a kinematic capsule like Unreal CharacterMovement: steps, slopes, platforms, pushing, jumping, crouching.",
        sections: &[section(
            "Character controller",
            "`physics.character` adds gravity, coyote time, jump buffering, air control, platform carry and crouching to `obj:move`.",
        )],
        items: &["class:Character", "type:CharacterOptions"],
    },
    Page {
        id: "ai",
        title: "Game AI",
        summary: "Behavior trees, perception with line of sight and memory, and movement helpers on top of nav.",
        sections: &[section(
            "AI (behavior trees, perception, steering)",
            "Behavior trees with a per-agent blackboard, sight/hearing perception with memory, and nav steering helpers.",
        )],
        items: &[
            "table:ai",
            "class:BehaviorTree",
            "class:StateTree",
            "type:StateRule",
            "type:StateSpec",
            "class:Perception",
            "type:BehaviorNode",
            "type:PerceptionSpec",
            "type:PerceptionSight",
            "type:PerceptionHearing",
            "type:SeparationSpec",
        ],
    },
    Page {
        id: "ropes-articulations",
        title: "Ropes and articulated joints",
        summary: "`physics.rope` winches and cables, and the `multibody` / `softness` joint options.",
        sections: &[section(
            "Ropes and articulations",
            "A physical rope of capsule segments (`physics.rope`), and joints solved as one articulation.",
        )],
        items: &["type:RopeOptions", "class:Rope", "type:JointOptions", "class:Joint"],
    },
    Page {
        id: "water",
        title: "Water and buoyancy",
        summary: "Water volumes with buoyancy, drag, flow, waves, `in_water` and enter/exit events.",
        sections: &[section("Water", "`physics.water` makes a volume; a body's mass decides whether it floats, sinks or rights itself.")],
        items: &["class:Water", "type:WaterSpec", "type:WaterLook", "type:WaveSpec"],
    },
    Page {
        id: "terrain",
        title: "Terrain",
        summary: "Scene heightmaps and `terrain.create`: chunked LOD, height sampling, sculpting and collision.",
        sections: &[
            section("Terrain", "Load `[node.terrain]` with the scene, or use `terrain.create` for script-owned, layered ground."),
            section("Levels from pieces", "A `blocks` component builds a level from the pieces of a palette on a 3D grid."),
            section("Levels from solids", "A `solid` component is a form of flat faces that is pulled, cut and painted."),
            section(
                "Instances and foliage",
                "Thousands of copies in a few draw calls: placed by hand, or grass and forests grown by a rule.",
            ),
            section("Crowds", "Thousands of animated people that walk past each other, bent by the graphics card."),
        ],
        items: &[
            "table:terrain",
            "class:Terrain",
            "type:TerrainSpec",
            "type:TerrainLayer",
            "type:TerrainHeight",
            "type:TerrainHills",
            "table:Blocks",
            "class:BlockLevel",
            "type:BlocksSpec",
            "type:BlockCell",
            "type:BlockHit",
            "table:Solid",
            "class:SolidShape",
            "class:SolidPart",
            "type:SolidSpec",
            "type:SolidPaint",
            "type:SolidHit",
            "table:instances",
            "table:foliage",
            "class:Instances",
            "table:crowd",
            "class:Crowd",
            "type:CrowdOptions",
            "type:CrowdPerson",
            "type:InstanceOptions",
            "type:InstanceItem",
            "type:FoliageRule",
            "type:FoliageOptions",
            "type:PlantKind",
            "type:PlantOptions",
        ],
    },
    Page {
        id: "vehicles",
        title: "Vehicles",
        summary: "Raycast-wheel cars: wheels and springs, engine and gearbox, tyres, grip and per-wheel telemetry.",
        sections: &[section("Vehicles", "`vehicle.attach` puts a raycast-wheel car on a dynamic body and reads its wheel state.")],
        items: &[
            "table:vehicle",
            "class:Vehicle",
            "type:VehicleSpec",
            "type:TracksSpec",
            "type:BalanceSpec",
            "type:VehicleControl",
            "type:ThrusterSpec",
            "type:WingSpec",
            "type:WheelSpec",
            "type:WheelState",
            "type:DrivetrainSpec",
            "type:TireSpec",
            "type:TorquePointSpec",
        ],
    },
    Page {
        id: "cloth",
        title: "Cloth",
        summary: "Deterministic Verlet flags, capes and curtains: pins, wind, gusts, sphere colliders and particle readback.",
        sections: &[
            section("Cloth", "`cloth.attach` replaces an object's mesh with a simulated grid and returns its handle."),
            section("Clothes on a character", "`cloth.wear` gives weight to a cape, a skirt or a coat of a skinned model."),
        ],
        items: &["table:cloth", "class:Cloth", "type:ClothSpec", "class:Garment", "type:GarmentOptions"],
    },
    Page {
        id: "hair",
        title: "Hair and fur",
        summary: "Strands that grow on a mesh or come from a file: simulated guides, wind, curls, fur, colors and highlights.",
        sections: &[section("Hair and fur", "`hair.grow` covers a mesh with strands, `hair.fur` with a short coat.")],
        items: &["table:hair", "class:Hair", "type:HairSpec"],
    },
    Page {
        id: "soft-bodies",
        title: "Soft bodies",
        summary: "Jelly, rubber, clay and balloons: meshes that bend, squash and spring back, with pins, pushes and pressure.",
        sections: &[section("Soft bodies", "`soft.attach` makes the mesh of an object bend and spring back, and returns its handle.")],
        items: &["table:soft", "class:SoftBody", "type:SoftSpec", "type:SoftPin"],
    },
    Page {
        id: "trails",
        title: "Trails, lines and splines",
        summary: "Camera-facing and ground ribbons, standalone polylines, smooth splines, path following and extruded meshes.",
        sections: &[section(
            "Trails, lines and splines",
            "Trails and lines drawn as ribbons, splines sampled by parameter or distance, `path.follow` and `Mesh.extrude`.",
        )],
        items: &[
            "table:trail",
            "class:Trail",
            "table:line",
            "class:Line",
            "table:Spline",
            "class:Spline",
            "table:path",
            "class:PathFollow",
            "type:TrailSpec",
            "type:LineSpec",
            "type:TrailAlign",
            "type:SplineKind",
        ],
    },
    Page {
        id: "physics-2d",
        title: "2D physics",
        summary: "The XY solver: Y-down gravity, bodies, joints and queries.",
        sections: &[section("2D physics (physics2d)", "The independent XY solver: Y-down gravity, bodies, joints, queries and layers.")],
        items: &[
            "table:physics2d",
            "class:Joint2d",
            "type:ColliderPart2d",
            "type:Body2dSpec",
            "type:ShapeQueryOptions2d",
            "type:QueryShape2d",
            "type:JointOptions2d",
        ],
    },
    Page {
        id: "drawing",
        title: "2D drawing and pictures",
        summary: "2D drawing, Tiled tile and object layers, the virtual screen, screenshots and inspection.",
        sections: &[
            section(
                "2D drawing (draw, screen, Font)",
                "Sprites, text, tiles and the virtual screen. Find Tiled markers with `map:objects` and `map:object`.",
            ),
            section("Pictures and inspection", "`spark screenshot` and `spark inspect`: render a frame and read the game state."),
        ],
        items: &[
            "table:draw",
            "type:RectOptions",
            "type:NineOptions",
            "type:Gradient2d",
            "type:BoxShadow",
            "table:Tilemap",
            "table:screen",
            "table:particles2d",
            "table:Skeleton2d",
            "class:Tilemap",
            "type:TileObject",
            "type:TileObjectOptions",
            "type:TileCell",
            "type:TileReach",
            "type:TileWalkOptions",
            "class:Emitter2d",
            "class:Skeleton2d",
            "type:TextOptions",
        ],
    },
    Page {
        id: "ui",
        title: "UI widgets",
        summary: "Immediate-mode widgets, text editing, tabs, modals, lists, tables and jobs.",
        sections: &[
            section("UI widgets (ui)", "Immediate-mode widgets with stable ids, layout, text input, views and themes."),
            section(
                "Application widgets, text editing and jobs",
                "Tabs, dropdowns, modals, lists, tables, trees, text fields and background jobs.",
            ),
        ],
        items: &[
            "table:ui",
            "table:jobs",
            "table:http",
            "type:HttpOptions",
            "type:HttpRequest",
            "class:Socket",
            "table:dialogs",
            "table:clipboard",
            "type:Align",
            "type:WidgetId",
            "type:UiRect",
            "type:UiSpan",
            "type:UiAnchor",
            "type:UiViewValue",
            "type:UiViewEvent",
            "type:UiTheme",
            "type:UiStyleFields",
            "type:UiViewChange",
            "type:UiSurfaceOptions",
        ],
    },
    Page {
        id: "ui-layout",
        title: "UI layout",
        summary: "Flex rows and columns: grow, shrink, basis, gap, padding, alignment and wrapping.",
        sections: &[
            section("UI layout (ui.flex)", "The ui.flex solver: item growth, limits, gaps, padding, alignment and wrapping."),
            section("Retained view layout", "The same flex keys on retained-view row and column children and container styles."),
        ],
        items: &["type:UiFlexItem", "type:UiFlexOptions", "type:UiViewStyle", "type:UiViewNode"],
    },
    Page {
        id: "input-audio",
        title: "Input, time and sound",
        summary: "Keyboard, mouse, gamepad and IME input; time; sound and buses.",
        sections: &[
            section("Input and time", "Keys, `input.text()` and `input.repeated(key)`, mouse, gamepad, `time` and frame timing."),
            section("Sound", "Playing, looping, fading and spatialising wav/ogg/mp3/flac through buses."),
        ],
        items: &[
            "table:input",
            "type:PadMotion",
            "table:time",
            "table:sound",
            "table:mic",
            "class:Sound",
            "class:Synth",
            "class:ReverbZone",
            "class:Music",
            "class:SoundEmitter",
            "class:Playlist",
            "class:Bus",
            "type:Key",
            "type:MouseButton",
            "type:PadButton",
            "type:PadAxis",
            "type:SoundOptions",
            "type:SoundFalloff",
            "type:SoundFile",
            "type:SynthPatch",
            "type:Wave",
            "type:Pitch",
            "type:SoundSpec",
            "type:SoundEmitterSpec",
            "type:MusicSection",
            "type:ReverbZoneOptions",
            "type:PlayOptions",
        ],
    },
    Page {
        id: "video",
        title: "Video playback",
        summary: "Engine-native `.spv` clips with an optional soundtrack: load, draw on a material, seek, loop and end.",
        sections: &[section(
            "Video",
            "`Video.load` decodes a `.spv` clip in pure Rust; the current frame is a Texture and playback follows the simulation clock.",
        )],
        items: &["table:Video", "class:Video", "type:VideoOptions"],
    },
    Page {
        id: "networking",
        title: "Networking and Discord",
        summary: "Multiplayer join, peer identities, reconnects, messages, the dedicated server and Discord presence.",
        sections: &[
            section("Networking (net)", "Host/join, named messages, ownership, interpolation and the dedicated server."),
            section("Discord Rich Presence", "What the player is doing on Discord, over local IPC with no SDK."),
        ],
        items: &["table:net", "table:voice", "type:VoiceOptions", "table:discord"],
    },
    Page {
        id: "assets",
        title: "Assets, scenes and localization",
        summary: "Asset ids, texture import profiles, scenes and prefabs, localization and loading.",
        sections: &[
            section("Scenes and prefabs", "`.scene` and `.prefab` files: loading, saving, instantiating and spawning a node."),
            section("Assets and their ids", "`spark.assets.toml`, stable ids, renaming, missing-asset errors and `asset()`."),
            section("Localization", "`locale.load` from CSV or JSON, language lookup, plural forms, voice-over and subtitles."),
        ],
        items: &[
            "fn:asset",
            "fn:tr",
            "table:scene",
            "table:locale",
            "table:subtitles",
            "type:SubtitleOptions",
            "class:Loading",
            "type:SceneLoadOptions",
        ],
    },
    Page {
        id: "world-streaming",
        title: "Streamed worlds",
        summary: "A folder of `.scene` cells loaded around the camera: split a level, budget loading, cell events, stats and a moving origin for huge maps.",
        sections: &[section(
            "Streamed worlds",
            "`world.stream({ folder = \"world\", radius = 2 })` loads cells around the camera and unloads them beyond a margin.",
        )],
        items: &["table:world", "type:WorldCell", "type:WorldStreamOptions", "type:WorldStreamStats"],
    },
    Page {
        id: "save-misc",
        title: "Saving, window and platform",
        summary: "Save slots, concurrent writes, `--save-file`, platforms, the window, the debug overlay and remaining globals.",
        sections: &[
            section("Saving", "Persistent key/value storage: isolated slots, migration, backups and flushing."),
            section("Platforms and versions", "The same API on Windows, Linux and macOS, and what `spark build` produces."),
            section("Web", "A game in the browser: how to build it, put it on a site, and what differs."),
            section("Window", "Fullscreen, title, size, resize and minimum size."),
            section("Data files", "Weapons, items and levels as tables with typed columns: `data.load`."),
            section(
                "Achievements and leaderboards",
                "Goals the player reached and tables of the best results, on this computer or on a server.",
            ),
            section("Mods", "What players add to a finished game: folders and `.sparkmod` files."),
            section("Native code", "Modules of a game in C, C++ or Rust."),
            section("FMOD and Wwise", "Banks and events of FMOD Studio or Wwise, with your own libraries."),
            section("Console", "Commands and settings to type into the running game."),
            section("Debug overlay", "F1 metrics, the `debug` table and the standard Luau debug library."),
            section("Misc", "`print`, `dump_scene`, `quit` and the remaining globals."),
        ],
        items: &[
            "table:middleware",
            "class:SoundEvent",
            "class:SoundEventBus",
            "type:SoundEventOptions",
            "table:save",
            "table:data",
            "table:console",
            "type:ConsoleCommandOptions",
            "type:ConsoleSettingOptions",
            "table:window",
            "type:WindowOptions",
            "type:MonitorInfo",
            "class:GameWindow",
            "table:storage",
            "table:crashes",
            "table:recording",
            "table:achievements",
            "type:AchievementOptions",
            "type:Achievement",
            "table:leaderboard",
            "type:Score",
            "class:Leaderboard",
            "class:OnlineLeaderboard",
            "table:mods",
            "table:native",
            "type:ModInfo",
            "table:debug",
            "fn:quit",
            "fn:restart",
        ],
    },
    Page {
        id: "tooling",
        title: "Diagnosis and scenario tests",
        summary: "Diagnosis codes, the scene map and headless scenario tests.",
        sections: &[
            section(
                "Snapshots: save a frame, restore it (spark state-diff --restore)",
                "Save the simulation state of one frame, restore it and print the canonical state hash - the time-travel check.",
            ),
            section("The scene as a map (spark map)", "Objects grouped by role or a compact --summary, plus loaded scene files."),
            section("Diagnosis (spark diagnose)", "Stable `SPK-` codes that explain why an object is invisible, still or lost."),
            section(
                "Scenario tests (spark test)",
                "Drive keyboard, mouse or gamepad; check state, drawn text and sound requests in headless scenarios.",
            ),
            section(
                "Merging scenes (spark merge)",
                "Git merges scenes and prefabs object by object; what is left as a conflict and how to choose.",
            ),
        ],
        items: &["table:test", "type:TestWidget"],
    },
    Page {
        id: "editor-extensions",
        title: "Editor extensions",
        summary: "Scripts that extend the editor: commands, panels, inspector sections, marks and handles in the scene view.",
        sections: &[section(
            "Editor extensions",
            "`*.editor.luau` files with the global `editor`: change the open scene in one undo step, add windows and tools.",
        )],
        items: &[],
    },
    Page {
        id: "collaborate",
        title: "Editing a project together",
        summary: "Several editors in one project at the same time: a host, an invite, shared scenes and files.",
        sections: &[section(
            "Editing a project together",
            "Host or join a session, what is shared, own undo, locks, merging, lost connections and leaving.",
        )],
        items: &[],
    },
    Page {
        id: "lint",
        title: "Lint (spark lint)",
        summary: "Static warnings for code that compiles but does nothing: key/action mix-ups, use after destroy, noisy light without TAA and more.",
        sections: &[section(
            "Lint (spark lint)",
            "The warning-only static scan and its stable `SPK-11xx` codes, run by `spark lint` and printed by `spark check`.",
        )],
        items: &[],
    },
    Page {
        id: "bench-report",
        title: "Benchmarks and render counters",
        summary: "Frame times, resources and what the 3D pass and the 2D canvas drew.",
        sections: &[section(
            "Benchmarks and render counters (spark bench, spark report)",
            "`spark bench` frame times and `spark report`'s render counters, including the separate 2D canvas counts.",
        )],
        items: &[],
    },
];

/// Every page, in the order the router and the index list them.
pub fn pages() -> &'static [Page] {
    PAGES
}

/// The page that owns a registry item (`kind` is `fn`, `table`, `class`, `type` or `value`).
pub fn page_of(kind: &str, name: &str) -> Option<&'static str> {
    let key = format!("{kind}:{name}");
    PAGES.iter().find(|p| p.items.contains(&key.as_str())).map(|p| p.id)
}

/// The generated files under `docs/api/`: path relative to the repository and content.
pub fn generated_pages(api: &Api, version: &str) -> Vec<(String, String)> {
    PAGES.iter().map(|page| (format!("docs/api/{}.md", page.id), page_markdown(api, page, version))).collect()
}

/// `docs/SPARK_API.md`: the router. One `##` per source section, each with a summary and the page that owns it, so
/// `spark_guide` section lookup keeps working and every page is one hop away.
pub fn guide_markdown(_api: &Api, version: &str) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "# Spark game API guide\n");
    let _ = writeln!(o, "Spark {version}. This is the router, not the guide: open the page for the system you need. Every page is under");
    let _ = writeln!(o, "`docs/api/`. `spark api search <word>` finds a name; `spark api show <name>` prints its signature, field");
    let _ = writeln!(o, "defaults and units. `spark check . --json` after an edit, `spark test . --json` for a scenario. Start with the");
    let _ = writeln!(o, "[short game guide](AI_GUIDE.md); the [API index](API_REFERENCE.md) lists every global, table, class and type.\n");
    o.push_str("**Pages**\n\n");
    for page in PAGES {
        let _ = writeln!(o, "- [{}](api/{}.md) - {}", page.title, page.id, page.summary);
    }
    o.push('\n');
    for title in section_titles() {
        let page = page_for_section(title).unwrap_or_else(|| panic!("section `{title}` is not in a page"));
        let section = page.sections.iter().find(|s| s.title == title).expect("section in its page");
        let _ = writeln!(o, "## {title}\n");
        let _ = writeln!(o, "{}\n", section.summary);
        let _ = writeln!(o, "[Read {}](api/{}.md#{}).\n", page.title, page.id, slug(title));
    }
    o
}

/// `docs/API_REFERENCE.md`: every global, table, class, type and value by name, with the page that describes it. The
/// full signatures and member docs are on the pages; `spark api show` prints one item.
pub fn reference_index(api: &Api, version: &str) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "# Spark Luau API reference\n");
    let _ =
        writeln!(o, "Generated from `docs/spark.d.luau` for Spark {version}; edit it and run `SPARK_BLESS=1 cargo test -p spark-api`.\n");
    for page in PAGES {
        let _ = writeln!(o, "## {}\n", page.title);
        let _ = writeln!(o, "[{}](api/{}.md) - {}\n", page.title, page.id, page.summary);
        for key in page.items {
            let _ = writeln!(o, "{}", item_index(api, key));
        }
        if !page.items.is_empty() {
            o.push('\n');
        }
    }
    o
}

fn item_index(api: &Api, key: &str) -> String {
    let (kind, name) = key.split_once(':').expect("kind:name");
    match kind {
        "fn" => {
            let f = api.function(name).unwrap_or_else(|| panic!("`{name}` is not a function"));
            let doc = first_line(&f.doc);
            format!("- `{}` - global function{}", f.signature(""), suffix(&doc))
        }
        "table" => {
            let n = api.namespace(name).unwrap_or_else(|| panic!("`{name}` is not a table"));
            format!("- `{name}` (table){}", suffix(&first_line(&n.doc)))
        }
        "class" => {
            let c = api.class(name).unwrap_or_else(|| panic!("`{name}` is not a class"));
            format!("- `{name}` (class){}", suffix(&first_line(&c.doc)))
        }
        "type" => {
            let a = api.aliases.iter().find(|a| a.name == name).unwrap_or_else(|| panic!("`{name}` is not a type"));
            format!("- `{name}` (type){}", suffix(&first_line(&a.doc)))
        }
        "value" => {
            let v = api.values.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("`{name}` is not a value"));
            format!("- `{}: {}` (value){}", v.name, v.ty, suffix(&first_line(&v.doc)))
        }
        other => panic!("unknown item kind `{other}`"),
    }
}

fn suffix(doc: &str) -> String {
    if doc.is_empty() { String::new() } else { format!(" - {doc}") }
}

fn first_line(doc: &str) -> String {
    let line = doc.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= 160 {
        line.to_string()
    } else {
        let mut s: String = line.chars().take(157).collect();
        s.push_str("...");
        s
    }
}

fn page_markdown(api: &Api, page: &Page, version: &str) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "# {}\n", page.title);
    let _ = writeln!(o, "> {}\n", page.summary);
    let _ = writeln!(o, "Spark {version}. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the");
    let _ = writeln!(o, "source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:");
    let _ = writeln!(o, "[API_REFERENCE.md](../API_REFERENCE.md).\n");
    let anchors = anchors();
    for section in page.sections {
        let body = source_section(section.title).unwrap_or_else(|| panic!("missing `## {}` in docs/api/_guide.md", section.title));
        let body = rewrite_links(body.trim_end(), page.id, &anchors);
        let _ = writeln!(o, "{body}\n");
    }
    let _ = writeln!(o, "## API reference\n");
    let _ = writeln!(o, "Signatures, field names, defaults and units for the items on this page. The full declarations are in");
    let _ = writeln!(o, "[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.\n");
    for key in page.items {
        item_block(&mut o, api, key);
    }
    o
}

fn item_block(o: &mut String, api: &Api, key: &str) {
    let (kind, name) = key.split_once(':').expect("kind:name");
    match kind {
        "fn" => {
            let f = api.function(name).unwrap_or_else(|| panic!("`{name}` is not a function"));
            let _ = writeln!(o, "### `{name}` (function)\n");
            let _ = writeln!(o, "```luau\n{}\n```\n", f.signature(""));
            if !f.doc.is_empty() {
                let _ = writeln!(o, "{}\n", f.doc);
            }
        }
        "table" => {
            let n = api.namespace(name).unwrap_or_else(|| panic!("`{name}` is not a table"));
            let _ = writeln!(o, "### `{name}` (table)\n");
            if !n.doc.is_empty() {
                let _ = writeln!(o, "{}\n", n.doc);
            }
            namespace_block(o, n);
        }
        "class" => {
            let c = api.class(name).unwrap_or_else(|| panic!("`{name}` is not a class"));
            let _ = writeln!(o, "### `{name}` (class)\n");
            if !c.doc.is_empty() {
                let _ = writeln!(o, "{}\n", c.doc);
            }
            let var = crate::render::lower_first(&c.name);
            let _ = writeln!(o, "```luau");
            for f in &c.fields {
                let _ = writeln!(o, "{var}.{}: {}", f.name, f.ty);
            }
            for m in &c.methods {
                let _ = writeln!(o, "{}", m.signature(&format!("{var}:")));
            }
            let _ = writeln!(o, "```\n");
            let docs: Vec<String> = c
                .fields
                .iter()
                .map(|f| (f.name.as_str(), f.doc.as_str()))
                .chain(c.methods.iter().map(|m| (m.name.as_str(), m.doc.as_str())))
                .filter(|(_, d)| !d.is_empty())
                .map(|(n, d)| format!("- `{n}`: {}", d.replace('\n', " ")))
                .collect();
            if !docs.is_empty() {
                let _ = writeln!(o, "{}\n", docs.join("\n"));
            }
        }
        "type" => {
            let a = api.aliases.iter().find(|a| a.name == name).unwrap_or_else(|| panic!("`{name}` is not a type"));
            let _ = writeln!(o, "### `{name}` (type)\n");
            let _ = writeln!(o, "```luau\ntype {} = {}\n```\n", a.name, a.def);
            if !a.doc.is_empty() {
                let _ = writeln!(o, "{}\n", a.doc);
            }
            if let Some(fields) = &a.fields {
                for f in fields {
                    let doc = f.doc.replace('\n', " ");
                    if doc.is_empty() {
                        let _ = writeln!(o, "- `{}`: `{}`", f.name, f.ty);
                    } else {
                        let _ = writeln!(o, "- `{}`: `{}` - {doc}", f.name, f.ty);
                    }
                }
                o.push('\n');
            }
        }
        "value" => {
            let v = api.values.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("`{name}` is not a value"));
            let _ = writeln!(o, "### `{name}` (value)\n");
            let _ = writeln!(o, "```luau\n{}: {}\n```\n", v.name, v.ty);
            if !v.doc.is_empty() {
                let _ = writeln!(o, "{}\n", v.doc);
            }
        }
        other => panic!("unknown item kind `{other}`"),
    }
}

fn namespace_block(o: &mut String, n: &Namespace) {
    let _ = writeln!(o, "```luau");
    for m in &n.members {
        match m {
            Member::Function(f) => {
                let _ = writeln!(o, "{}", f.signature(&format!("{}.", n.name)));
            }
            Member::Field(f) => {
                let _ = writeln!(o, "{}.{}: {}", n.name, f.name, f.ty);
            }
        }
    }
    let _ = writeln!(o, "```\n");
    for m in &n.members {
        if !m.doc().is_empty() {
            let _ = writeln!(o, "- `{}`: {}", m.name(), m.doc().replace('\n', " "));
        }
    }
    if n.members.iter().any(|m| !m.doc().is_empty()) {
        o.push('\n');
    }
}

/// `llms.txt`: the index an LLM reads first (https://llmstxt.org). Every shipped page is reachable from here.
pub fn llms_txt(version: &str) -> String {
    let mut o =
        format!("# Spark\n\n> Spark {version} is a native game engine with Luau scripting, a desktop editor and command-line tools.\n\n");
    o.push_str("## Start here\n\n");
    o.push_str("- [Build a game with Spark](docs/AI_GUIDE.md) explains the edit, check, test and screenshot loop.\n");
    o.push_str("- [API router](docs/SPARK_API.md) lists every topic with the page that covers it.\n");
    o.push_str("- [API index](docs/API_REFERENCE.md) names every global, table, class, type and value.\n");
    o.push_str("- [Game recipes](docs/GAME_RECIPES.md) show complete working examples.\n");
    o.push_str("- [Contracts](docs/CONTRACTS.md) give the units, axes, `kind`/`type` field names and expected errors.\n");
    o.push_str("- [Scene format](docs/SCENE_FORMAT.md) describes scene and prefab files.\n");
    o.push_str("- [Shader guide](docs/SPARK_SHADERS.md) covers custom WGSL.\n");
    o.push_str("\n## By task\n\n");
    for page in PAGES {
        let _ = writeln!(o, "- [{}](docs/api/{}.md): {}", page.title, page.id, page.summary);
    }
    o.push_str("\n## For AI agents\n\n");
    o.push_str("- [Debugging](docs/DEBUGGING.md) shows breakpoints, stepping and values, in Spark Editor and through `spark debug`.\n");
    o.push_str("- [MCP server](docs/MCP.md) lists every `spark mcp` tool, its arguments and the build, check and diagnose loop.\n");
    o.push_str("- [Pitfalls](docs/PITFALLS.md) names the mistakes agents make most in this engine and the fix for each.\n");
    o.push_str("\n## For tools\n\n");
    o.push_str("- [Luau definitions](docs/spark.d.luau) for luau-lsp and `spark check --types`.\n");
    o.push_str("- [API registry](docs/api.json) for programs that consume the API.\n");
    o
}

fn section_titles() -> Vec<&'static str> {
    GUIDE.lines().filter_map(|line| line.strip_prefix("## ").map(str::trim_end)).collect()
}

fn page_for_section(title: &str) -> Option<&'static Page> {
    PAGES.iter().find(|p| p.sections.iter().any(|s| s.title == title))
}

/// The lines of `## {title}` up to (not including) the next `## ` heading.
fn source_section(title: &str) -> Option<&'static str> {
    let marker = format!("## {title}\n");
    let start = match GUIDE.find(marker.as_str()) {
        Some(0) => 0,
        Some(i) if GUIDE.as_bytes()[i - 1] == b'\n' => i,
        _ => return None,
    };
    let rest = &GUIDE[start..];
    let body = &rest[marker.len()..];
    let end = body.find("\n## ").map_or(rest.len(), |i| marker.len() + i + 1);
    Some(&rest[..end])
}

/// GitHub's heading anchor for these ASCII titles: lowercase, punctuation removed, spaces to `-`.
fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if c == '-' || c == ' ' || c == '_' {
            // The space before a CLI flag and both literal hyphens are part of its Markdown anchor.
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Every heading anchor in the source, with the page that owns it, so a moved section's link lands on its page.
fn anchors() -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    let mut current: Option<&'static str> = None;
    for line in GUIDE.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            current = page_for_section(title.trim_end()).map(|p| p.id);
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        if (2..=4).contains(&level) {
            let Some(page) = current else { continue };
            let title = line[level..].trim_start();
            out.push((slug(title), page));
        }
    }
    out
}

fn rewrite_links(text: &str, from: &str, anchors: &[(String, &str)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("](") {
        out.push_str(&rest[..open + 2]);
        rest = &rest[open + 2..];
        let Some(close) = rest.find(')') else {
            out.push_str(rest);
            return out;
        };
        let target = rest[..close].trim();
        out.push_str(&rewrite_target(target, from, anchors));
        out.push(')');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

fn rewrite_target(target: &str, from: &str, anchors: &[(String, &str)]) -> String {
    if let Some(anchor) = target.strip_prefix('#') {
        return match anchors.iter().find(|(slug, _)| slug.as_str() == anchor) {
            Some((_, page)) if *page != from => format!("{page}.md#{anchor}"),
            _ => target.to_string(),
        };
    }
    // Both _guide.md and the generated pages live in docs/api. Only local
    // anchors can move: another "../" would point outside a scaffold's docs.
    target.to_string()
}

//! The registry of the `SPK-` codes an AI agent (or a person) sees.
//!
//! This module is the single source of truth for *what a code means* and *what to do about it*. The strings are the
//! ones the engine actually emits; `crates/spark-api/tests/codes.rs` scans the emitter sources and fails when a literal
//! is missing here, when a code is listed twice, or when a code here has no emitter. A code is therefore never
//! invented, duplicated or documented with the wrong fix.
//!
//! ## Range layout
//!
//! Codes are grouped by the surface that emits them. Existing numbers are never renumbered; a new code takes the next
//! free number in its range.
//!
//! | Range | Surface | Emitted by |
//! |---|---|---|
//! | `SPK-10xx` | runtime script | `spark_script::names::classify`, surfaced by `spark check`, `spark test` and object scripts |
//! | `SPK-11xx` | static analysis | `spark check` (syntax, `--types`, asset references and unknown API names) and `spark lint` |
//! | `SPK-12xx` | scene load | `spark check` while loading every `.scene` / `.prefab` |
//! | `SPK-13xx` | packages | `spark check` and `spark test` (package health and `spark.lock`) |
//! | `SPK-14xx` | CLI tools | any command that cannot run (`1400`), `spark logs` (`1401`), `spark state-diff` (`1402`), `spark map` (`1403`), `spark build --web` (`1406`-`1408`) and `spark build --for` (`1409`) |
//! | `SPK-15xx` | render device | `spark_render::init` (the GPU is refused at startup) and `spark_render::resources` (a frame over the instance binding) |
//! | `SPK-1404`/`1405` | snapshot | `spark state-diff --restore` (a snapshot from another build, an unreadable file) |
//! | `SPK-16xx` | assets | `spark assets --validate`, `spark import` and `spark build` (cache, GUID, registry, shipping and profile errors) |
//! | `SPK-17xx` | MCP | `spark mcp` tool errors (bad arguments `1700`, a missing game or scene `1701`, a runtime failure `1702`) |
//! | `SPK-<AREA>-<NAME>` | diagnose | `spark diagnose` findings (mnemonic, not numbered) |
//!
//! The runtime block is `10xx` because it is the original one; `11xx` onward were added later. Do not move it to `12xx`
//! just to match a diagram: a code means the same thing in every engine version that knows it.
//!
//! ## Order
//!
//! [`codes`] returns every code in one stable order: the numbered codes first (ascending), then the diagnose mnemonics
//! (alphabetical). [`lookup`] binary-searches that slice, so it allocates nothing.

use serde_json::{Value, json};

/// Where a code is emitted. The value in JSON is the lower-case name used by `spark schema`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Surface {
    /// A Luau error at run time (`SPK-10xx`).
    Runtime,
    /// A static finding of `spark check` (`SPK-11xx`).
    Check,
    /// A `.scene` or `.prefab` that cannot load (`SPK-12xx`).
    SceneLoad,
    /// Package health (`SPK-13xx`).
    Packages,
    /// A finding of `spark diagnose` (`SPK-<AREA>-<NAME>`).
    Diagnose,
    /// A CLI command that could not run at all (`SPK-1400`).
    Cli,
    /// `spark logs` (`SPK-14xx`).
    Logs,
    /// `spark state-diff` (`SPK-14xx`).
    StateDiff,
    /// Asset validation (`SPK-16xx`): `spark assets --validate` and the packer's refusal.
    Assets,
    /// Snapshots and `state-diff --restore` (`SPK-14xx`).
    Snapshot,
    /// `spark map` (`SPK-14xx`).
    Map,
    /// GPU bring-up and per-frame render limits (`SPK-15xx`).
    Render,
    /// A `spark mcp` tool call that could not run (`SPK-17xx`).
    Mcp,
}

impl Surface {
    /// The stable token `spark schema` prints for this surface.
    pub const fn as_str(self) -> &'static str {
        match self {
            Surface::Runtime => "runtime",
            Surface::Check => "check",
            Surface::SceneLoad => "scene-load",
            Surface::Packages => "packages",
            Surface::Diagnose => "diagnose",
            Surface::Cli => "cli",
            Surface::Logs => "logs",
            Surface::StateDiff => "state-diff",
            Surface::Map => "map",
            Surface::Render => "render",
            Surface::Assets => "assets",
            Surface::Snapshot => "snapshot",
            Surface::Mcp => "mcp",
        }
    }
}

macro_rules! define_codes {
    ($( $variant:ident => $code:literal, $surface:ident, $title:literal, $cause:literal, $fix:literal; )+) => {
        /// One stable Spark error code.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum SpkCode {
            $($variant),+
        }

        impl SpkCode {
            /// The literal an agent branches on, e.g. `SPK-1102`.
            pub const fn code(self) -> &'static str {
                match self {
                    $(Self::$variant => $code),+
                }
            }

            /// The surface that emits this code.
            pub const fn surface(self) -> Surface {
                match self {
                    $(Self::$variant => Surface::$surface),+
                }
            }

            /// A short name for a table or a tooltip.
            pub const fn title(self) -> &'static str {
                match self {
                    $(Self::$variant => $title),+
                }
            }

            /// What went wrong, in the words an agent can use to find the offending line.
            pub const fn cause(self) -> &'static str {
                match self {
                    $(Self::$variant => $cause),+
                }
            }

            /// What to do next. Every code has one; this is the part a caller acts on.
            pub const fn fix(self) -> &'static str {
                match self {
                    $(Self::$variant => $fix),+
                }
            }
        }

        const CODES: &[SpkCode] = &[$(SpkCode::$variant),+];
    };
}

define_codes! {
    ScriptOther => "SPK-1000", Runtime,
        "Unclassified script error",
        "A script error that matches no more specific code: indexing nil, division by zero, error(), or a failed assertion.",
        "Read the message and the first `file:line` in the traceback and fix that line; `spark check` reruns it headless.";

    UnknownGlobal => "SPK-1001", Runtime,
        "Unknown global",
        "A global is read before it is ever assigned, usually a typo or a missing `local`.",
        "Declare it (`local name = ...`) or assign it before the read; use the suggested name when the message has one.";

    UnknownCallback => "SPK-1002", Runtime,
        "Misspelled callback",
        "A callback uses another engine's spelling (`Update`, `fixedUpdate`, `draw2d`, `on_start`) instead of Spark's lowercase snake_case name.",
        "Rename it to `start`, `update`, `fixed_update`, `late_update` or `render`; object scripts use their own callback names.";

    UnknownEvent => "SPK-1003", Runtime,
        "Unknown built-in event",
        "`on`, `once` or `obj:on` names a near miss of a built-in event (`colision` instead of `collision`).",
        "Use the suggested built-in event; any other name is a custom event and is valid.";

    UnknownField => "SPK-1004", Runtime,
        "Unknown object field",
        "A read or write names a field that does not exist on that object, usually a typo or a field from another component.",
        "Use the suggested field; `spark schema` and `spark api show <field>` list the real fields.";

    ScriptTooLong => "SPK-1005", Runtime,
        "Script ran too long",
        "A callback or task ran for more than 5 seconds without returning, usually an infinite loop.",
        "Break the loop or yield: wrap long work in `task(function() ... end)` and call `wait()` inside it.";

    DestroyedObject => "SPK-1006", Runtime,
        "Destroyed object used",
        "An object handle is used after `destroy()` removed the object.",
        "Check `obj:exists()` before using the handle, and stop holding it after a destroy.";

    ReadonlyTable => "SPK-1007", Runtime,
        "Built-in table modified",
        "A write targets a read-only library or API table (`math.sin = nil`, `Mesh.cube = f`, `setmetatable(string, ...)`).",
        "Keep your data in your own table or local; Spark's libraries and API tables are read-only.";

    ScriptProp => "SPK-1008", Runtime,
        "Bad object-script prop",
        "A script prop is not declared in the module's `props`, has the wrong type, or is named like an Object member.",
        "Declare the prop and its default in `props`, pass the declared type, and rename a prop that collides with an Object field.";

    NavEmpty => "SPK-1009", Runtime,
        "Empty navigation bake",
        "nav.bake or nav.bake_mesh found 0 walkable cells inside min..max (usually because floor objects lack a static physics body).",
        "Give floor/ground objects a static collider (`body = \"static\"`) and verify nav.bake min/max bounds cover the playable area.";
    Syntax => "SPK-1100", Check,
        "Syntax error",
        "A `.luau` file does not compile, whether or not the run reaches it.",
        "Fix the reported file and line; `spark check` compiles every script, not just the ones the game requires.";

    Type => "SPK-1101", Check,
        "Type error",
        "`spark check --types` (luau-lsp against `docs/spark.d.luau`) reports a type mismatch or an undefined name.",
        "Follow the reported type; refresh the game's definitions with `spark docs .` if they are missing or stale.";

    ApiName => "SPK-1102", Check,
        "Unknown API name",
        "A script uses a `Namespace.member` or `:method()` that the API does not define, even in code no frame reaches.",
        "Use the suggested name; `spark api show <name>` and `spark schema` show the real API.";

    MissingAsset => "SPK-1103", Check,
        "Missing asset",
        "A string in a script, scene, prefab or manifest names an asset file that does not exist.",
        "Point it at the real file or use the suggested path; `spark assets --update` refreshes the registry after a rename.";

    Manifest => "SPK-1104", Check,
        "game.toml is invalid",
        "`game.toml` is not valid TOML, or a key has the wrong type or is unknown; nothing else is checked until it loads.",
        "Fix the reported line (the message lists the allowed keys for an unknown one); `spark new` shows a valid game.toml.";

    KeyAction => "SPK-1105", Check,
        "Action passed to a key function",
        "`input.pressed`, `input.down`, `input.released` or `input.repeated` gets an action name bound with `input.bind`; those functions take a raw key, so the call is always false.",
        "Use `input.action_pressed`, `input.action`, `input.action_released` or `input.strength` for a bound action, or pass the real key.";

    UseAfterDestroy => "SPK-1106", Check,
        "Object used after destroy",
        "A handle is used after `destroy()` without an `exists()` guard, usually in a later line or the next frame.",
        "Guard the use with `obj:exists()`, or clear/reassign the handle after `destroy()`; a destroyed object cannot come back.";

    LintManifestSpark => "SPK-1107", Check,
        "game.toml has no engine version",
        "`game.toml` has no `spark = \"...\"` line, so a run with a different engine version cannot warn about API changes.",
        "Add `spark = \"<version this game was written for>\"`; `spark new` writes it, and `spark docs .` keeps the API docs in step.";

    NoisyWithoutTaa => "SPK-1108", Check,
        "SSGI or volumetric light without TAA",
        "`graphics.ssgi`, `graphics.rt_gi` or `graphics.volumetric_light` is on while `graphics.taa` is off, so the rays are visible as noise.",
        "Set `graphics.taa = true`; it smooths the rays, and the effect is subtle at low values.";

    DecalNoDepth => "SPK-1109", Check,
        "Decal box without depth",
        "`decals.add` gets a `size` whose depth is 0, so the box contains no surface and nothing is drawn.",
        "Give depth above 0: `size = vec3(width, height, depth)` (or pass one number).";

    OrbitDamping => "SPK-1110", Check,
        "Damping on an orbit rig",
        "`camera.rig({ mode = \"orbit\" })` also sets `damping`, `look_damping` or `look_ahead`; an orbit rig turns with its target every frame, so the option is rejected.",
        "Smooth the orbit target yourself, or use `mode = \"follow\"` with `damping`.";

    PhysicsNoBody => "SPK-1111", Check,
        "Joint or vehicle without a body",
        "`physics.joint`, `physics2d.joint`, `vehicle.attach` or `vehicle.of` uses an object spawned without a `body`, so it takes part in no simulation.",
        "Pass `body = \"static\"` or a dynamic BodySpec to `spawn`, or call `obj:add_body(...)` before the joint or vehicle.";

    AssetCase => "SPK-1112", Check,
        "Asset path with the wrong letter case",
        "A script, scene, prefab or `game.toml` names an asset whose path differs from the file on disk only in letter case.",
        "Write the path exactly as the file is named; on a case-sensitive filesystem the current path is missing.";

    UnreadableText => "SPK-1113", Check,
        "File that is not text",
        "A script, scene, prefab or `game.toml` is not UTF-8 or cannot be opened, so `spark lint` checked nothing in it.",
        "Save the file as UTF-8, or make it readable.";

    SceneLoad => "SPK-1200", SceneLoad,
        "Scene or prefab cannot load",
        "A `.scene` or `.prefab` fails to parse, instantiate or resolve a nested prefab, model or script, even when the game does not use it.",
        "Open the reported file and line (the chain names each instance) and fix the bad value, override or reference.";

    Package => "SPK-1300", Packages,
        "Package out of sync",
        "A declared package is missing or differs from `spark.lock`, or an earlier install was interrupted.",
        "Run `spark install` to restore the locked packages, or `spark install --recover` after an interrupted operation; `spark packages` shows their health.";

    CliUsage => "SPK-1400", Cli,
        "Command could not run",
        "A `spark` command got arguments it cannot use, or its environment is missing something (a file, a folder, a GPU, a tool). The `error` text names what.",
        "Read the `error` field, fix the argument or the environment it names, and run the command again; `spark <command> --help` lists the arguments.";

    LogsNotGame => "SPK-1401", Logs,
        "Not a game folder (logs)",
        "`spark logs` was given a path without `main.luau` (a wrong path, or the game never ran).",
        "Pass the game folder that contains `main.luau`, then run the game or `spark check .` once so it writes logs.";

    StateDiffInput => "SPK-1402", StateDiff,
        "Bad state-diff input",
        "`spark state-diff` cannot read its input, it is not JSON, or it is not an `inspect --json` report (no `objects` array).",
        "Save both sides with `spark inspect . --json > state.json` at the frames you want and compare those files.";

    MapNotGame => "SPK-1403", Map,
        "Not a game folder (map)",
        "`spark map` was given a folder that does not exist, or one without `main.luau`.",
        "Pass the folder that contains `main.luau`, or create the game with `spark new NAME`.";

    SnapshotFromAnotherBuild => "SPK-1404", Snapshot,
        "Snapshot was taken by another engine version",
        "The snapshot file records an engine version other than this build's, so restoring it could reinterpret serialized state that changed meaning.",
        "Re-take the snapshot with this build, or restore it with the build that wrote it.";

    SnapshotCorrupt => "SPK-1405", Snapshot,
        "Snapshot file is unreadable",
        "The file is not a Spark snapshot, was truncated, or fails its magic/version check, so there is no state to restore.",
        "Point `state-diff --restore` at a snapshot this build wrote; `--snapshot-out` writes a fresh one.";

    WebSourcesMissing => "SPK-1406", Cli,
        "No engine for browsers",
        "`spark build --web` found no `web` folder of the same Spark version next to the program (a release has one), and no Spark sources to compile it from.",
        "Install a release of Spark, or set `SPARK_SOURCE_DIR` to a checkout of the sources.";

    WebEmscriptenMissing => "SPK-1407", Cli,
        "Emscripten SDK not found for `spark build --web`",
        "The web export compiles Luau (C++ with exceptions) with Emscripten's clang; no SDK was found in `SPARK_EMSDK`, `EMSDK` or `~/.spark-agents/emsdk`.",
        "Install the Emscripten SDK (emsdk) and set `SPARK_EMSDK` to its root, or place it at `~/.spark-agents/emsdk`.";

    WebBindgenMissing => "SPK-1408", Cli,
        "wasm-bindgen 0.2.129 not found for `spark build --web`",
        "The web export needs the wasm-bindgen CLI that matches the engine's crate; it was not on `PATH`, in `SPARK_WASM_BINDGEN` or in `target/tmp/wbg`.",
        "Install it with `cargo install wasm-bindgen-cli --version 0.2.129`, or set `SPARK_WASM_BINDGEN` to the executable.";

    PlayerMissing => "SPK-1409", Cli,
        "No Spark program for the system of the build",
        "`spark build --for` packs the game behind the `spark` program of the other system, and neither that program nor its release archive was found.",
        "Download the archive the message names from the release of the same Spark version and put it into one of the folders it lists.";

    DeviceRefused => "SPK-1501", Render,
        "GPU cannot run Spark",
        "The 3D pass needs 6 storage buffers per shader stage, a 2709536-byte storage binding and 26 sampled textures per stage. The current wgpu OpenGL backend exposes only 16 sampled textures.",
        "Clear WGPU_BACKEND, update the GPU driver and run `spark doctor`. Use Vulkan on Linux, DirectX 12 or Vulkan on Windows, Metal on macOS, a browser with WebGPU for a web build. A host opening its own GPU device must request sufficient limits.";

    InstanceBudget => "SPK-1502", Render,
        "Frame exceeds the instance binding",
        "One frame needs more instance records (color, shadow cascade and light-cube passes share one buffer) than the single instance storage binding holds, so binding it would be a validation error that draws nothing reliable.",
        "Reduce the visible objects or the shadow casters (fewer shadow cascades or light shadows, a shorter shadow distance), then draw again; the message carries the granted and needed numbers.";

    AssetCacheMissing => "SPK-1601", Assets,
        "Import cache row whose file is gone",
        "A row in `spark.import_cache` names a source file that no longer exists, so a `guid:` reference to it cannot resolve.",
        "Run `spark assets . --update` to drop the row of the vanished file; restore the asset first if it is supposed to exist.";

    AssetCacheStale => "SPK-1602", Assets,
        "Import cache row stale or in another format",
        "An import cache row is not what the files say: its SHA-256 is stale, the cache is in another format (or malformed, or names one file twice), or the cache is missing while a scene names a `guid:` reference.",
        "Run `spark assets . --update`: it rewrites the cache in the current format and re-hashes every row.";

    AssetGuidUnknown => "SPK-1603", Assets,
        "A guid reference has no import cache row",
        "A scene or prefab names an asset as `guid:<32 hex>` and the import cache has no row for that guid, so the asset cannot be loaded at all.",
        "Run `spark assets . --update` to re-register the files (a guid derived from a path comes back), or point the reference at a path that exists; `spark assets . --validate` names the file, the line and the guid.";

    AssetGuidDuplicate => "SPK-1604", Assets,
        "Two cache rows claim one guid",
        "Two rows, in `spark.import_cache` or in `spark.assets.toml`, claim one guid, so every reference to it is ambiguous and one of the assets can never load.",
        "Edit the file to drop or re-mint one row, then run `spark assets . --update`; a cache with duplicate guids cannot be loaded, so the repair is manual.";

    AssetKindMismatch => "SPK-1605", Assets,
        "Registry row kind does not match its extension",
        "The asset registry says a file is a texture/model/sound while its extension says otherwise, so the importer and the loader disagree about it.",
        "Fix the kind in `spark.assets.toml` (or rename the file) and re-run `spark assets --update`.";

    AssetNotShipped => "SPK-1606", Assets,
        "A required asset is omitted from the build",
        "An exported source loads a file that exists locally but is missing from this build's file list. The game could pass a local check and fail on another machine.",
        "Move the asset to a shipped folder such as `assets/` and update its reference, or remove the matching `game.toml` exclude. Rebuild and test the exported game separately.";

    BuildScriptChanged => "SPK-1607", Assets,
        "A script changed while exporting the game",
        "A checked Luau script was added, removed or saved again while the player was being prepared. The checked code no longer matches the export.",
        "Save the project and run `spark build` again. The previous player is unchanged.";

    AssetImportProfile => "SPK-1608", Assets,
        "Invalid project import profile",
        "Spark could not read `spark.import.toml`, or a version, path, texture or model rule conflicts with the accepted settings.",
        "Check `spark schema --json` under `import_profile`, use exact paths from `spark assets .` and resolve the reported conflict. Run `spark import . --check` to inspect caches without writing.";

    AmbiguousAssetMove => "SPK-1609", Assets,
        "An asset move has more than one possible match",
        "Missing and newly discovered files share one digest. An update cannot infer which copy should inherit a referenced asset ID or GUID.",
        "Restore the original paths, then use `spark assets . --rename OLD NEW` for each intended move. Add other copies separately and run `spark assets . --update`.";

    McpBadArguments => "SPK-1700", Mcp,
        "MCP tool call has unusable arguments",
        "A `spark mcp` tool got arguments it cannot use: a missing or empty argument, a path that starts with `-`, an unknown tool, or a `spark_guide` page or topic that does not exist.",
        "Read the `error` text, fix the argument it names (`spark_guide` with topic `pages` lists the page ids), and call the tool again.";

    McpNotFound => "SPK-1701", Mcp,
        "Game or scene not found (MCP)",
        "A tool that needs an existing game folder or `.scene` file was given a path where it does not exist: no `main.luau` for a game, or no file for a scene.",
        "Pass the folder that contains `main.luau` (or an existing `.scene` file), create a game with `spark new NAME`, or fix the `path` the message names.";

    McpRuntime => "SPK-1702", Mcp,
        "MCP tool could not run",
        "The tool started but could not finish: its child process could not start, printed nothing and exited non-zero, timed out, or the attached game rejected a command or did not answer.",
        "Read the `error`/`stderr` text and fix the environment or the game it names, then call the tool again; a check that finds a game bug is a normal result, not this error.";

    AnimNoClip => "SPK-ANIM-NO-CLIP", Diagnose,
        "Animation machine has no clip",
        "The animation instance is in a state whose clip the model does not have, so the skeleton keeps its bind pose (or no clip is playing at all).",
        "Name a clip the model owns in the animator state, or load the model that has it.";

    AnimNoInstance => "SPK-ANIM-NO-INSTANCE", Diagnose,
        "Object is not an animation instance",
        "The object carries an authored `animator` component that never became a spawned model instance, so no clip, machine or IK runs on it.",
        "Spawn the model through `models.spawn` (a plain mesh or a model child never becomes an instance).";

    AnimPaused => "SPK-ANIM-PAUSED", Diagnose,
        "Animations cannot advance",
        "The game's time scale is 0, so no clip, machine transition or IK solve advances even though the animator is playing.",
        "Resume the clock (`time.set_paused(false)`) or stop setting the time scale to 0.";

    AnimSpeedZero => "SPK-ANIM-SPEED-ZERO", Diagnose,
        "Animation speed is zero",
        "The animator or the machine state it is in has speed 0, so its clip holds one pose.",
        "Set the animation speed above 0 (`obj:play` with speed > 0).";

    CameraFov => "SPK-CAM-FOV", Diagnose,
        "Camera field of view is unusable",
        "`camera.fov` is 0, negative, 180 or more, so the projection cannot show the scene.",
        "Set `camera.fov` to a value between 1 and 179 degrees.";

    CameraOutside => "SPK-CAM-OUTSIDE", Diagnose,
        "Outside the camera view",
        "The object is visible and drawable but outside this frame's camera frustum, which is normal for a pickup or a door the player has not reached yet.",
        "Nothing to do when the player will reach it; aim the camera at it only if it should be on screen (`spark inspect . --json` shows both transforms).";

    DiagUnknownObject => "SPK-DIAG-UNKNOWN-OBJECT", Diagnose,
        "Diagnose asked about an unknown or ambiguous object",
        "`spark diagnose --why --object` named nothing the scene dump contains, or a partial name that matches more than one object, so no answer is correct.",
        "Run `spark inspect . --json` and pass one exact object name.";

    DuplicateNode => "SPK-DOC-DUP-NODE", Diagnose,
        "Duplicate persistent node id",
        "Two or more objects share the `node_id` a scene saves by, so edits overwrite each other.",
        "Give every object a unique node id (duplicate the scene through the editor rather than copying nodes by hand).";

    DrawsNothing => "SPK-DRAW-NOTHING", Diagnose,
        "Object draws nothing",
        "A visible object has no mesh, light or script and no children, so it cannot affect the picture.",
        "Give it a mesh or light, attach a script, or delete it.";

    MissingParent => "SPK-HIER-ORPHAN", Diagnose,
        "Parent is missing",
        "An object's `parent` names an id that is not in the scene.",
        "Clear the parent or recreate the missing parent object before relying on its world transform.";

    MeshWithoutBounds => "SPK-MESH-NO-BOUNDS", Diagnose,
        "Mesh has no bounds",
        "A mesh has no bounds, so `in_view` is unknown and frustum culling cannot work.",
        "Re-import the mesh, or use a primitive (`Mesh.cube`, `Mesh.sphere`, ...) that has bounds.";

    PhysBlocked => "SPK-PHYS-BLOCKED", Diagnose,
        "Body is held by a collider",
        "A contact recorded this frame holds the body against another collider at almost no speed, so it does not move.",
        "Move it clear of the collider, make the contact a sensor, or apply an impulse to break the contact.";

    PhysicsIdle => "SPK-PHYS-IDLE", Diagnose,
        "Dynamic body never moves",
        "A dynamic body starts with zero velocity and has no script, so it only moves when something hits it.",
        "Add a script that applies force or impulse, or set an initial velocity, if it should move on its own.";

    PhysNoBody => "SPK-PHYS-NO-BODY", Diagnose,
        "Object has no physics body",
        "The object has a script but no 3D or 2D body, so any velocity or impulse the script writes is ignored.",
        "Add a body component (`body = { kind = \"dynamic\" }`).";

    PhysNoGravity => "SPK-PHYS-NO-GRAVITY", Diagnose,
        "Gravity has no effect on the body",
        "Physics is disabled for the body's world, that world's gravity is zero on every axis, or the body's gravity_scale is 0, so nothing pulls it down or speeds it up.",
        "Enable physics, set a gravity vector, or set the body's gravity_scale to 1.";

    PhysNoImpulse => "SPK-PHYS-NO-IMPULSE", Diagnose,
        "No impulse reached the body",
        "A dynamic body is at rest with no script and no contact ever recorded for it, so nothing gave it a velocity this run.",
        "Add a script that applies an impulse or force, or set an initial velocity on the body.";

    PhysSleeping => "SPK-PHYS-SLEEPING", Diagnose,
        "Body is asleep at rest",
        "A dynamic body is at rest against a collider it touched on an earlier frame, so the solver skips it until something wakes it.",
        "Apply an impulse or set a velocity when it should move; a resting body never starts on its own.";

    RenderAlpha => "SPK-RENDER-ALPHA", Diagnose,
        "Material is fully transparent",
        "The material color's alpha is 0, so the object draws nothing even when it is in view and every other field is right.",
        "Set the material color alpha above 0 (`obj.material.color = Color.new(r, g, b, 1)`).";

    RenderCulled => "SPK-RENDER-CULLED", Diagnose,
        "Culled by the frustum or by occlusion",
        "The mesh is visible and every ancestor is visible, but it was outside the camera frustum or hidden behind geometry this frame.",
        "Move it in front of the camera or into open view, or check what occludes it (`spark inspect . --json` shows in_view and the occlusion count).";

    RenderLod => "SPK-RENDER-LOD", Diagnose,
        "Level of detail collapsed to nothing",
        "The LOD level chosen at this distance (or the base mesh when no level is reached) has no geometry, so nothing draws.",
        "Fix the object's LOD distances and meshes, or drop the LOD list.";

    ScriptError => "SPK-SCRIPT-ERROR", Diagnose,
        "Object script failed",
        "An object script raised a runtime error, so its callbacks stopped; the finding carries the error code and the file:line of the first traceback frame.",
        "Fix the reported line and rerun `spark check .`.";

    ScriptNone => "SPK-SCRIPT-NONE", Diagnose,
        "Object has no script",
        "Something that simulates on its own (a body, an animator) has no script attached, so nothing of its own applies impulses or plays animation.",
        "Attach a script to the object, or drive it from another object's code.";

    ScriptReplaced => "SPK-SCRIPT-REPLACED", Diagnose,
        "Object was replaced",
        "A script failure was recorded for this node id or name before the object was replaced (scene load or hot reload), so it explains an earlier object, not the script attached now.",
        "Re-acquire the object after the reload; `spark inspect . --json` lists the objects that exist now.";

    NonFiniteTransform => "SPK-TRS-NONFINITE", Diagnose,
        "Non-finite transform",
        "`position` or `scale` is NaN or infinite, so the object cannot be saved or rendered.",
        "Reset the transform in the scene or guard the script math (division by zero, `sqrt` of a negative number).";

    ZeroScale => "SPK-TRS-ZERO-SCALE", Diagnose,
        "Zero scale collapses object",
        "At least one scale component is effectively zero, so the object collapses to nothing.",
        "Set every scale component away from zero (use 1.0 for the default size).";

    Hidden => "SPK-VIS-HIDDEN", Diagnose,
        "Object is hidden",
        "The object's `visible` is false; it is an error for a mesh or light and a note for an empty parent.",
        "Set `visible = true`, or remove the code or parent that hides it.";

    ParentHidden => "SPK-VIS-PARENT-HIDDEN", Diagnose,
        "A parent is hidden",
        "The object is visible, but an ancestor has `visible = false`, so it is culled.",
        "Make the hidden parent visible.";
}

/// Every code, in the stable order documented at the top of this module.
pub fn codes() -> &'static [SpkCode] {
    CODES
}

/// The code with this exact literal, or `None`. This never guesses a near miss: an unknown string is not a code.
pub fn lookup(code: &str) -> Option<SpkCode> {
    CODES.binary_search_by(|candidate| candidate.code().cmp(code)).ok().map(|index| CODES[index])
}

/// The `codes` section of `spark schema --json`: one object per code, in [`codes`] order.
///
/// ```text
/// [{"code":"SPK-1000","title":"...","surface":"runtime","cause":"...","fix":"..."}, ...]
/// ```
pub fn codes_json() -> Value {
    Value::Array(
        codes()
            .iter()
            .map(|code| {
                json!({
                    "code": code.code(),
                    "title": code.title(),
                    "surface": code.surface().as_str(),
                    "cause": code.cause(),
                    "fix": code.fix(),
                })
            })
            .collect(),
    )
}

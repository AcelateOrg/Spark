# Assets, scenes and localization

> Asset ids, texture import profiles, scenes and prefabs, localization and loading.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Scenes and prefabs

A level is a `.scene` file and a reusable group of objects is a `.prefab` file (plain TOML, written by hand, by an agent or
by the editor; format in `docs/SCENE_FORMAT.md`).

```lua
local roots = scene.load("levels/arena.scene", { replace = true })   -- the level's root objects
local door = spawn("prefabs/door.prefab", { position = vec3(4, 0, -2) })
find("Leaf").color = "red"                                           -- a change to a prefab's object...
scene.save("levels/arena.scene")                                     -- ...is saved as an override
```

- `scene.load(path, opts?)` -> list of root Objects. `opts.replace = true` deletes every current object first (if the file
  cannot be loaded, nothing changes; scripts of the old objects get `on_destroy` while those still exist) and applies the file's environment (sun, ambient, background, fog, sky). Without it the
  objects are added, the environment stays and a node id already in use is renamed. A prefab instance in the file counts as
  one root.
- `spawn("x.prefab", props?)` -> the instance's root Object; `props` are the usual spawn props (`position`, `name`, `parent`, ...).
- `scene.save(path)` -> list of warnings. Writes every object and the environment; a prefab instance is written as
  `prefab = "..."` plus only what differs from a fresh instance (`[node.overrides]`), so a property set back to the prefab's
  value disappears from the file. Not available in a packed game (`spark build`); an object that cannot be saved (a mesh from
  `Mesh.custom`, a texture handle) is an error that names it. A removed prefab object, one moved
  inside its instance and a removed component are saved with the instance; the warnings list what a file cannot hold: a
  prefab object moved out of its instance. If another Spark writer changes the destination during the call,
  the save raises an error without replacing its bytes. The comparison is with the file at the start of `scene.save`,
  not the file at an earlier `scene.load`.
- Paths are relative to the game folder and cannot leave it. A missing or invalid file raises an error with the path (and the
  line, for a file that does not parse).
- Nested prefabs (format v2): a prefab may contain instances of other prefabs, to any depth. A node inside nested instances is
  addressed by the path of node ids through the instances (`"d1/handle/knob/material.color"` as an override key,
  `parent = "h1/d1/handle/knob"` for an added child). A prefab that contains itself is an error that shows the chain; instances
  nest at most 256 deep and expand to at most 200000 nodes. `spawn` and `scene.load` errors name the file, the node and the
  chain of instances.
- Hot reload: when a prefab file that the game read changes on disk, every live instance that uses it, directly or inside other
  prefabs, is rebuilt in place (same node ids; scene overrides, run-time changes and added children are kept; its objects are
  new). A file that does not parse, or no longer has a node an override names, is logged and the instances keep running.

## Assets and their ids

**Use your own model.** Put a skinned GLB in `assets/character.glb` inside your game. Run:

```text
spark assets . --update
spark import . --json
```

The first command registers the files. The second prepares import caches and lists each model's
`import.animations` with clip names and durations in seconds. `import.clips` is the count.
Replace `idle` below with a clip name from your file. For a static model, omit the `play` call.

```lua
function start()
    local character = spawn("assets/character.glb")
    character:play("idle")
    camera.position = vec3(2, 1.8, 4)
    camera:look_at(vec3(0, 0.9, 0))
end
```

`spark assets` lists the files of a game (textures, models, shaders, sounds, videos, fonts, tile maps, scenes, prefabs) with a SHA-256 and a stable id
(`a0001`) in `spark.assets.toml`; `spark assets --update` writes it, `spark assets --rename OLD NEW` moves a file and rewrites every
 reference, `spark check` reports a string that names a missing asset (`SPK-1103`). In a script `asset("a0001")` returns the current path of
 that id, so `Texture.load(asset("a0001"))` keeps working after the file is renamed or moved. An unknown id is an error with the closest
 id. The registry file is packed into builds like any other game file.

When you move a file outside Spark, the updater reuses its identity only for a unique match. If multiple
new or missing copies have the same bytes, the preview shows removals and additions. `SPK-1609` stops
the update rather than assigning a referenced ID to an arbitrary copy. Restore the original paths,
move each intended file with `spark assets . --rename OLD NEW`, then add any additional copies.

**Validation.** `spark assets --validate [--json]` reads the files, `spark.assets.toml` and `spark.import_cache` and reports every
defect with a stable code, the file (and line), the cause and a repair, in one call with a summary count:
`SPK-1601` (an import cache row whose file is gone), `SPK-1602` (a row whose SHA-256 is not the file's, a cache in another
format, or a missing cache while a scene names a `guid:`), `SPK-1603` (a `guid:<32 hex>` reference with no cache row),
`SPK-1604` (two rows claiming one GUID), `SPK-1605` (a registry row whose kind is not the kind of its extension) and
`SPK-1103` (a path reference to a file that does not exist). `spark assets . --update` is the repair for the
cache classes; a wrong kind or a duplicate GUID is a manual row edit. For missing or excluded dependencies, `target` is the referenced path;
`file` and `line` identify its source. For other findings `target` is null. A `--json` report is bounded: `items` stops at 100 findings,
`shown` and `truncated` say so, and `findings`, `errors` and `checked` always count everything. `spark build` refuses to pack a game
with an error-severity finding (it names the code and the file and exits non-zero); `--allow-broken` packs it anyway and says so.

Asset calls use the **game root**, even in a module. In `src/hud.luau`, `sound.play("./assets/bell.wav")` loads
`assets/bell.wav`. By contrast `require("./helper")` looks next to `src/hud.luau`. Rename can update a literal
asset path but cannot safely rewrite a computed expression. Inspect `--dry-run` before moving a file.

**Export.** Before running the game, use `spark assets . --export-plan` to list the inputs to a default
build. It does not evaluate Luau, create `dist/` or write a registry. It checks the asset corpus, selected
files and locked packages, then checks required import caches if those inputs are valid. Add `--json` for
`export_plan.files` and `export_plan.skipped_links`, each with `count`, `paths` (at most 100) and `truncated`.
The plain listing is complete. A custom build destination can change the selection, and this preview does
not check player launch, execution or output permissions. Run `spark build` and exercise the actual player.

`SPK-1606` means a file exists locally but a shipped source will not find it. For example, a sound in
`tools/` may play locally but that folder is left out of the player. Move it into `assets/` and update the call,
or fix the corresponding `exclude` entry in `game.toml`. Updating the registry alone cannot change what ships.
Native and web builds check direct literal loads, `require` and `:attach_script` calls, model buffers, images, Tiled sheets,
and recognized scene fields against the selected files. Dynamic paths and indirect calls need a scenario:
copy the exported game away from the project and exercise the action that loads the file.

`Texture.load` and `Model.load` (and the async ones) take such an id wherever they take a path: `Texture.load("a0001")`.

**Asset identity.** The engine keeps one 16-byte id (a GUID) per asset file in `spark.import_cache`, beside the registry;
`spark assets --update` writes it with each asset's path and SHA-256. A `.scene` or `.prefab` may name an asset by its id —
`guid:<32 hex>` — anywhere it may name a path, and a path is the alias that keeps working forever. Renaming or moving the
file keeps the id: the engine finds the file again by its content hash, so a scene written against the old path or the id
still loads. A path-based file migrates on load rather than being rewritten in a hurry: the id is recorded, and a re-save
writes `guid:` where the cache knows the asset. Two references to one asset share one copy, and unloading an asset drops it
(a later reference loads it again).

**Loading in the background.** `Texture.load_async(path)` and `Model.load_async(path)` return a `Loading` handle with
`ready`, `progress` (0..1), `failed`, `error`, `:cancel()` and `:get()`. The engine reads and decodes on up to four workers.
It publishes at most one prepared model per frame. GPU uploads can still add time to that frame. The queue holds up to
256 pending jobs. Cancelling discards the result and an active decode keeps its worker slot until it exits. Check failure as
well as readiness when polling: `wait_until(function() return handle.ready or handle.failed end)`.

`spark inspect` and `spark bench --json` report CPU vertex/index bytes, CPU texture pixels and per-path totals for
registered textures and models. Model totals include decoded embedded textures. `spark bench` also reports timings with
the initial frames included, counts frames over the 60 Hz budget and reports GPU mesh and texture payload bytes.
Set `asset_memory_limit_kib` in `game.toml` to enforce a per-asset decoded CPU budget for textures, cubemaps and models.

Run `spark import . --bc3 --lod` to bake PNG, JPEG, BMP and WebP mip chains and glTF/GLB geometry, tangent frames and animation data into
`spark-import/`. `--bc3` adds compressed color mips for compatible images and GPUs; normal maps (a file whose name ends in one of the words
`normal`, `nrm`, `norm` or `n` after `_`, `-` or `.`, like `rock_normal.png` or `rock.normal.png`) are then stored as BC5.
BC5 stores x and y and the shader rebuilds z. BC3, BC5 and BC7 each use 16 bytes per 4×4 block. `--bc7` stores color as BC7 instead of BC3 (slower to bake, far closer
to the source). `--no-bc5` leaves normal maps uncompressed, `--bc5` compresses them on their own. The cache records the
codec it holds: `spark import` prints the choice per file (`imported (bc5)`), a second run reports `current`, and a re-run
with other flags rebuilds the entry. A GPU without BC texture support, and an image whose size is not a multiple of 4,
load the uncompressed chain (the second one is printed as `(none: size not a multiple of 4)`). `--lod` simplifies eligible
static meshes.
`--check` checks the same options and source/dependency hashes without writing. `--force` rebuilds the artifacts.
Select one cache with `spark import . --asset "art/green stone.png" --bc7` or
`spark import . --asset models/bridge.glb --lod --check --json`. Give a path relative to the game, matching
the case from `spark assets`. The importer validates the entire import profile before writing and only reads
the selected asset and its dependencies. A missing, unsupported or wrongly cased selector fails; it never
falls back to reimporting everything. Repeat the same codec and LOD options when checking a cache.
The loader uses matching artifacts in both directory projects and packed builds. It falls back to original sources when a
cache entry is missing or stale. A packed source never borrows a cache from the host directory.
`spark build` emits stable archive order, timestamps and permissions.

Put `spark.import.toml` next to `game.toml` to override 2D texture roles, formats or glTF level-of-detail settings.
This optional file is UTF-8 TOML (at most 1 MiB), not executable plugin code. Tools can read `import_profile` in
`spark schema --json` or MCP `spark_schema` for the version, accepted keys, extensions and `textures.codecs_by_role`.
Use the exact case and slash-separated paths from `spark assets .`:

```toml
format_version = 1
require_on_export = true

[textures]
"art/hull.png" = { role = "normal", codec = "bc5" }
"ui/banner_n.png" = { role = "color", codec = "none" }
"art/rock.png" = { role = "normal" }

[models]
"models/bridge.glb" = { lod = true }
"models/sign.gltf" = { lod = false }
```

A role without a codec follows the import flags. Pin `none` for uncompressed pixels, `bc3` or `bc7` for color,
or `bc5` for normals. A BC5 pin conflicts with `--no-bc5`. The importer checks spelling, roles and all paths before
writing. `spark import . --json` reports `role`, `role_source`, `requested_format` and `codec_source` for texture overrides.

Preview changes with `spark import . --check --json` and the same flags you plan to use for import. The top-level
`import_profile` reports the effective version and export policy. On a rule's asset, `required_on_export` distinguishes
a required cache from a role-only override. A rejected profile yields `SPK-1608`, `file` and `fix` before any cache
writes, even with `--asset`. A valid rule with an out-of-date cache instead reports an error on the asset: reimport it.

For a `.gltf` or `.glb`, `lod = true` requests simplified levels even without `--lod`; `false` keeps the base mesh
even with `--lod`. Models with no rule still follow the flag. This only affects eligible static meshes, not
skinned or morph-target geometry. `--json` reports `requested_lod` and `lod_source` on each pinned model. Check `import.lod_levels`
for the actual result: a small mesh may need no extra levels.
`virtual = true` (or `--virtual` for all models) builds [virtual geometry](render-settings.md) for the static meshes with
1024 triangles and more; `import.virtual_meshes` counts them. The clusters go to a `.spvgm` file next to the `.spmdl` in
the import cache and into the build. Keys may be combined: `{ lod = true, virtual = true }`; a key left out means false. After changing a rule, refresh just that model
with `spark import . --asset models/bridge.glb` and verify with the same command plus `--check`.

Run `spark import .` after saving the profile. `require_on_export` defaults to false. When true, a build checks the
source and current cache of every **pinned codec and model** in the staged player, even with `--skip-check`.
This includes the uncompressed fallback for images not divisible by four. External glTF buffers and images
must match what was packed, not just the author's local files. Missing, stale or excluded pins stop export;
the profile itself stays in the project. This controls import settings, not the material slots that use the texture.
Model material images (including external URIs) and cubemap strips do not use the 2D import cache. Streamed
cells use the same validated `.spmdl` as a direct model load. A missing or stale cache falls back to the source;
if a saved scene requires a specific simplified mesh, reimport before loading that scene.

## Localization

- `locale.load("locales/texts.csv")`: first line `key,en,ru`, one text per row; plural forms are rows `coins#one`, `coins#few`, `coins#other`
- `locale.load("locales/ru.json")`: one language (the file name); groups nest (`{ "menu": { "play": "..." } }` = `menu.play`), an object
  with `other` holds plural forms
- `locale.language = "ru"`; a missing text comes from the base language (`pt` for `pt-BR`), then `locale.fallback` (`"en"`), then the key itself
  (logged once and reported as a `spark check` note if the key is reached during the check)
- `tr("coins", { count = 3 })`: `{count}` in the text is replaced, `count` picks the plural form; `{{` is a brace
- `locale.languages()`, `locale.has(key)`
- Files per language: `locale.asset("voice/hi.ogg")` finds `voice/ru/hi.ogg` or `voice/hi.ru.ogg`; `sound.play("voice/hi.ogg", { voice = true })`
  does it by itself and shows the `hi.srt` next to the recording

### Subtitles

```lua
function start()
    subtitles.show("Who goes there?", { speaker = "Guard", seconds = 2 })
    subtitles.show("[footsteps]", { caption = true, from = vec3(-8, 0, 0) })   -- an arrow shows the side
    subtitles.size, subtitles.background = 32, 0.8                             -- the settings of the player
end
```

`subtitles.play("cutscenes/intro.srt")` shows the lines of an `.srt` or `.vtt` file, with `{ sound = handle }` along with that sound. A sound
with a `caption` (in `sound.define`, `sounds.toml` or the options of `sound.play`) shows it whenever it is heard. `subtitles.enabled` and
`subtitles.captions` turn speech and sounds off.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `asset` (function)

```luau
asset(id: string) -> string
```

The path of an asset by its stable id in spark.assets.toml (written by `spark assets --update`), e.g. `Texture.load(asset("a0001"))`.
Renaming the file keeps the id, so the game does not break. Raises an error for an unknown id.

### `tr` (function)

```luau
tr(key: string, params: { [string]: any }?) -> string
```

The text of a key in the current language; `{name}` is replaced by `params.name`, `params.count` picks the plural form.

### `scene` (table)

```luau
scene.load(path: string, opts: SceneLoadOptions?) -> { Object }
scene.save(path: string) -> { string }
scene.snapshot() -> string
scene.restore(text: string) -> { Object }
```

- `load`: Creates the objects of a `.scene` and returns its root objects. `replace = true` deletes the current objects first and applies the file's sun / ambient / background / fog / sky; the default adds to the scene.
- `save`: Writes every object and the environment to a `.scene` (not in a packed game). Returns warnings about changes to prefab instances that a file cannot hold (empty when there are none); anything else that cannot be saved is an error. Refuses to overwrite a concurrent Spark save; compares with the destination at the start of this call, not at scene.load.
- `snapshot`: The current scene as text, e.g. for `save.set("slot1", scene.snapshot())`; `restore` replaces the scene with it.

### `locale` (table)

Texts of the game in several languages.

```luau
locale.language: string
locale.fallback: string
locale.load(path: string, language: string?)
locale.languages() -> { string }
locale.has(key: string) -> boolean
locale.asset(path: string) -> string
```

- `language`: "en" until changed; "pt-BR" falls back to "pt", then to `fallback`
- `load`: A `.csv` (key,en,ru,...) or a `.json` of one language (its name, or `language`).
- `asset`: the file of an asset in the current language: for "voice/hi.ogg" in Russian "voice/ru/hi.ogg" or "voice/hi.ru.ogg", then the same in the fallback language, then the path itself

### `subtitles` (table)

Lines at the bottom of the screen, over everything. Texts may be keys of `locale`. The fields are the settings of the player.

```luau
subtitles.show(text: string, opts: SubtitleOptions?) -> number
subtitles.play(path: string, opts: SubtitleOptions?) -> number
subtitles.stop(id: number) -> boolean
subtitles.playing(id: number) -> boolean
subtitles.clear()
subtitles.lines() -> { { id: number, text: string, speaker: string, left: number, caption: boolean } }
subtitles.reset()
subtitles.enabled: boolean
subtitles.captions: boolean
subtitles.speakers: boolean
subtitles.size: number
subtitles.background: number
subtitles.width: number
subtitles.bottom: number
subtitles.rows: number
subtitles.color: ColorLike
```

- `play`: the lines of an `.srt` or `.vtt` file, in the current language (see locale.asset)
- `lines`: what is shown now, oldest first
- `reset`: the settings a game starts with
- `enabled`: false: nothing is drawn; `lines` still works for a game that draws its own
- `background`: how dark the box behind a line is, 0..1
- `width`: widest line and distance from the bottom, as parts of the screen
- `rows`: most lines at once

### `SubtitleOptions` (type)

```luau
type SubtitleOptions = { seconds: number?, speaker: string?, color: ColorLike?, from: (vector | Object)?, caption: boolean?, sound: Sound?, }
```

- `seconds`: `number?` - how long it stays (default: as long as it takes to read)
- `speaker`: `string?`
- `color`: `ColorLike?`
- `from`: `(vector | Object)?` - where it comes from: an arrow shows the side while that is out of view
- `caption`: `boolean?` - a sound and not speech: hidden while `subtitles.captions` is off
- `sound`: `Sound?` - subtitles.play only: goes along with this sound

### `Loading` (class)

A texture or model that is loading in the background (`Texture.load_async`, `Model.load_async`).

```luau
loading.ready: boolean
loading.progress: number
loading.failed: boolean
loading.cancelled: boolean
loading.error: string?
loading.path: string
loading.kind: "texture" | "model" | "virtual mesh" | "text" | "compute" | "https" | "storage" | "dialog"
loading:cancel() -> boolean
loading:get() -> any
```

- `ready`: true when `get()` returns the asset
- `progress`: 0 when queued, 1 when ready
- `error`: why it failed (also "cancelled")
- `cancel`: stops a job that has not finished; true when it was stopped
- `get`: the loaded Texture or Model; an error while it is loading or after it failed

### `SceneLoadOptions` (type)

```luau
type SceneLoadOptions = { replace: boolean? }
```

Levels and prefabs (`.scene` / `.prefab` files, see docs/SCENE_FORMAT.md). `spawn("prefabs/door.prefab", props)` makes
an instance of a prefab: the second argument is the props table.

- `replace`: `boolean?`


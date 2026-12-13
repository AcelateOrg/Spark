# Spark Editor

Scene editor, project manager, code editor, game runner and live debugger for Spark games (egui / eframe).
A game can be all code, or keep its levels in `.scene` / `.prefab` files that you build here with the mouse.

![Scene editor](../../docs/assets/scene-editor.png)

## Start or recover a project

Choose a template or press Ctrl+N to start a game. **Editable scene** gives you a level and an
attached script; **Blank script** starts with callbacks and no scene. Ctrl+O opens a game folder.
If a game moved, expand **Unavailable projects** and choose **Locate folder**. Select the folder
containing `main.luau` to keep the previous session's relative tabs. Removing a recent entry does
not delete any files.

**File → Editor Preferences** (Ctrl+,) affects all projects on this machine. Search by label or key,
for example `check_on_save`, then choose **Apply**. **File → Project Settings** changes the game's
window in `game.toml`, not the editor's size. Resolve any pending manifest edits or recovery draft
first. **Extensions** shows the data-only `spark.import.toml` rules, not executable plugins.

## Switch between editing and running

Use **Alt+1** for Scene, **Alt+2** for Game and **Alt+3** for code. Switching to Game alone does not
start the player. **F5** starts embedded Play, **F6** pauses or resumes, **F7** advances one paused
frame and **Shift+F5** stops. Stop returns from Game to the editing tab you left. While the player
has keyboard capture, release it before using editor shortcuts.

To inspect setup or a moving object without chasing the Pause button, choose **Game → Start paused
on the first frame** (Ctrl+F7) while stopped. This follows the same save rules as Play. The game runs
its startup callback and one 1/60 s step, then waits in Game. Inspect the live hierarchy and
properties, step with **F7**, or continue with **F6**.

Play saves changes to the authored scene first. With `save_before_run` enabled, Play also saves the
other edited documents. A failed save stops the launch. Inspect the running game's objects in Game;
return to Scene to edit the source. Stopping is not a way to copy a simulated transform back into the file.

**Ctrl+J** folds or restores the bottom dock. **Ctrl+Shift+E** brings back Project and focuses its
search. Select the tree or tile view explicitly: shortening the dock does not choose a different view.
Project remembers its view and dock sizes per recent project; resetting the layout does not close your files.

## Fix a script error

Click a diagnostic in **Problems** or open the warning menu in a code tab to jump to the file and
line. The file menu in the code toolbar lists the open buffers by relative path. The function list
navigates named Luau and WGSL declarations. **Ask about this line** prepares an assistant message
for review; it does not send it.

- Ctrl+F finds exact text. F3 and Shift+F3 repeat the search. Ctrl+G jumps to a line. Esc returns to code.
- Ctrl+/ toggles line comments for Luau, WGSL and TOML. Ctrl+Z undoes the change.
- Ctrl+Enter in Luau saves only this script and checks the **on-disk** project. Changes in other tabs
  are not part of that check. Use F8 to save everything and check the whole project.

## Find a file in a large project

Type a filename in **Project** to search across folders, or include part of a path such as `enemies/icon`
to distinguish it from `hud/icon.png`. Both slash styles work. Results show the game-relative path.
Start with `type:prefab front door` to find only matching prefabs, or `type:model` to see every
model. The view menu lists the types in this project. Select a type again to remove just that
filter. Drag the result onto a scene while holding Shift to place a prefab on a surface.
Right-click and choose **Copy path** for Luau or **Copy absolute path** for a desktop tool. Creating or
renaming a file clears the search and scrolls the browser to the result. From the command line,
`spark editor assets/terrain/valley.tmj` opens the map directly in its project.

Use **↓** to move from search into the results, **Enter** to open a file or folder, and **F2** to
rename the selected entry. The extension stays outside the initial text selection. Pressing Delete in
the list asks for confirmation; typing in the search box does not issue file commands.

Drop files from the desktop into Project or choose the import action from its menu. Review the
destination and remove any unwanted entries before confirming. The editor checks up to 512 files
(128 MiB total) before copying. It accepts individual media files and self-contained GLB/glTF models,
never infers sidecars, and does not replace existing files. For a model with external buffers or
textures, copy the complete folder into the project with relative paths intact. If a late write fails,
Project reports how many files it already copied. Import settings and refreshing a baked cache are
separate operations.

## Add a first character, sprite and sound

Choose **File → Add Courier starter assets** or search for **Courier** with Ctrl+K. Review the destination
and three paths. Cancel writes nothing. Confirm to create `assets/starter/courier/` without changing your
game code. An existing folder, even a partly edited kit, is never merged or replaced. Open an asset in
**Project** and use **Inspector** to copy its path or Luau load expression. The character has `idle`,
`walk` and `reach` animations. The built-in assistant can preview an installation, not approve it.

## Try a material before changing the scene

Select one mesh, open **Material Workbench** from its material in Inspector and switch between
**Original** and **Draft**. Start from that surface, choose **New PBR** or **Copy from…**, then pick a
texture in this project. Drag across the roughness/metallic square to compare finishes. These controls
adjust the preview, not the scene. **Discard** cancels the draft.

In **Draft**, choose **Apply** to commit just the changed fields as one undoable edit, then **Save scene**
to write the scene. If you selected another object, return to the original target first. If the scene
or texture has changed, review a fresh preview instead of applying stale data. This edits the mesh's
material, not the source model, image or an external material file.

## Compare a prefab with its source

Select the prefab instance in the scene and expand **Prefab changes** in Inspector. Compare **Prefab**
with **Instance**, including paths to nested members. **Revert** restores that one property from the
version the scene accepted. Ctrl+Z undoes it. A whole component replacement is shown for comparison,
not silently converted to individual overrides. Accept or reject a pending prefab reload before relying
on changes made externally.

## Time events to a character’s motion

Open a scene and choose **View → Previews → Animation**. Drag an animated GLB or glTF from **Project** onto
the timeline to add the full rig in one undo step. For an existing rig, select its root and open
**Animation timeline** in the Animator section of the Inspector. A single mesh without its joints
can preview clips, but it cannot store events for the character.

Choose a clip and click **Set as start** if the game should start there. Scrub to a footfall, click
**+**, type `footstep` and press Enter. Drag a diamond to move the event, then apply or cancel with
Esc. The event list also works when multiple markers overlap. Start playback before the marker to
see its name as it fires; scrubbing alone never emits an event.

Ctrl+Z / Ctrl+Y undo and redo the edit. Ctrl+S saves the scene, not the source animation. The game
receives `name, clip, seconds, payload` through `runner:on("animation_event", callback)` when
`runner` is the animated root loaded from that scene. Editing an event preserves its payload.

## See what the player will include

New games exclude the exact generated helper documents and starter scenario from the player.
In an older project, **Project Settings** can suggest individual unchanged starter files to exclude.
Review the paths and save only if you want to change `game.toml`. This leaves files on disk.
Remove a path from `exclude` to include it again. Custom helper scripts under `tests/` are not
excluded just because they are in that directory.

Choose **File → Preview export** or search for it with Ctrl+K. The editor checks the files **on disk**,
not unsaved drafts. It lists files in the default build, skipped links, and findings with the source
location and repair. Each section shows up to 100 entries and the total. For a complete listing, run
`spark assets . --export-plan` in the project folder. This preview does not save the game, execute its
scripts or prepare a player. After fixing any errors, save and build to test the actual exported game.

## Choose texture roles and model detail in the project browser

Open an image, sound or glTF model in the main dock. **Location** selects its file or folders in the project.
**Inspector** shows decoded metadata and lets you copy the game-relative path or a Luau expression
(`Texture.load`, `sound.play` or `Model.load`) without opening the system file browser. A GIF, TGA or HDR
preview does not offer a `Texture.load` expression. If the preview shares a split with a scene, game or
document, the side panels stay with that work area.

Open a project PNG, JPEG, BMP or WebP. The image preview shows whether the role comes from its name.
Select **Color** or **Normal** to override it, and select **Auto** to follow the import flags or a compatible
codec to pin the format. **Uncompressed** is an explicit choice, not Auto. Click the lock to remove the override.

Edits go into an unsaved `spark.import.toml` tab. `Profile *` opens that buffer for review; existing settings
and comments are retained. Ctrl+S on the image saves just the profile. Resolve a recovery draft or an external
edit before applying more changes. In **Inspector**, click **Refresh cache** to import only this texture.
This runs `spark import . --asset ./path/to/image.png` in the game folder without saving any tabs.
**Auto** here means the CLI default (uncompressed), not flags from an earlier import. Pin a codec to keep it.
**Console** reports the result, including any fallback. Another import or build must wait until this one finishes.

For a `.gltf` or `.glb` preview, use **Inspector → LOD**. **On** requests simplified meshes for
distant views, **Off** disables them even for an import with `--lod`, and **Auto** removes only this
model's rule. Ctrl+S saves the shared profile, not the model or any other open document. Resolve any
unsaved glTF source edits before importing. Check the LOD setting next to **Refresh cache**.
Clicking it runs `spark import . --asset ./path/to/model.glb` for just this model. Auto here means
**without LOD**, even if a previous command used `--lod`. The source model is never rewritten.

Use `spark import .` to import the whole project, or `spark import . --check` to verify without writing.
Set `require_on_export = true` at the top of the profile if missing or
stale pinned caches should stop a build. See [the import rules](../../docs/api/assets.md).

## Paint a playable 2D level

Run `spark new Cliffside --template platformer`, then `spark editor Cliffside`. Open
`assets/terrain/valley.tmj` in **Project**. Pick a layer and a tile, then drag to paint.
Right-drag erases. Middle-click samples the tile and its flip flags. Layers locked in Tiled are visible but read-only. Choose **Fill** or Shift-click to
replace a connected area with the same tile and transform (Shift-right-click erases it). **Current only**
previews a layer without changing visibility in the file. The inspector shows the brush and last cell.
Use **Fit**, **+** and **−** to zoom;
scroll to pan (Shift+wheel for horizontal scrolling). Ctrl+Z and Ctrl+Y undo and redo a whole stroke.
Ctrl+S saves only the changed cell IDs. If Tiled changed the file first, review the conflict before saving.

Try painting the first brush across the runner's starting position two rows above the floor.
Press F5: the runner now lands on that platform. Both rock brushes are solid; grass is decoration.
Switch to **markers** in the layer list. Pick the blue runner, erase the original with right-click and paint
one new start in open space. Add coins with the gold brush or remove them all for a free run. Save and press
F5 again. The layer has the Tiled boolean property `spark.markers`: scripts read the cells, but the game does
not draw the editor icons a second time. Switching back to **terrain** selects its sheet.
Hover a cell to compare its zero-based Tiled position and GID with its one-based Luau call and result.
Ctrl+middle-click (Cmd on Mac) copies the expression, assuming the tilemap is called `map` in the script.
Use A/D or the stick to run, Space or gamepad A to jump, Esc/Start for settings, C/Y for contrast and R/X to retry.
For a persistent, isolated record run `spark Cliffside --save-file ./cliffside-slot.json`.

To share an atlas between maps, save the tileset as a **Tiled JSON tileset** (.tsj) inside the project.
For example, `maps/shore.tmj` can reference `../sets/terrain.tsj`, which can use `../art/sand.png`.
The inspector shows the linked filename. Hover over the brush to compare its Tiled GID with the number
returned by `Tilemap:get`. A map with `firstgid: 7` stores GID 8 for tile 2. Painting only changes the map:
the reference and the shared tileset are left intact. Save changes to the tileset or its image to refresh
the palette. If a replacement removes a tile the map or undo history still needs, restore it and retry.

You can mix embedded tilesets and linked `.tsj` files. Choose a set next to **Erase**, or middle-click
a cell to select its set, tile and orientation. Keep `firstgid` ranges in increasing order without overlap.
ID gaps are preserved: if the first set starts at 7 and the next at 12, its first tile is 6 in Luau.
Refreshing one image keeps the others in memory. An invalid replacement leaves the current map intact.

The visual view accepts finite orthogonal JSON maps. Nested groups keep their Tiled order, names
(such as `Harbor/Water` in `map:get`), tint, visibility, opacity, locks and `spark.markers`. Edit the
tile layers inside a group; its object and image layers remain untouched in the JSON. Groups with
offsets still open as text. Use one image per set (up to 4096×4096, 96 MiB of
decoded RGBA across distinct images), explicit columns and tile count, matching tile dimensions with no
offset, optional margin and spacing, and aligned, uncompressed tile layers (up to 262,144 cells including hidden
layers). The external .tsj must be at most 8 MiB. Image collections, nested sets and XML .tsx are not supported.
Other maps open in the text editor with an explanation. The JSON button switches to the source; switch back
with **Tile editor**. Editing the raw source replaces the visual undo history. This does not change the
formats that the runtime can load.

## Scene editor

The main dock holds the scene, game and documents. The right dock stacks Hierarchy and Inspector.
Project, console, problems, debugger, profiler and live scene share the bottom dock.
While the embedded game is visible, Hierarchy and Inspector show its live objects read-only. Switch back to
Scene to edit the document. For a separate player, **Show in scene** links an object in Live Scene to its
matching authored node. This selects the node without copying runtime transforms into the file.
Press Ctrl+Shift+A to insert a shape, floor, light, camera or empty node.

- **Ctrl+K**: the command palette. Every command, every file of the project and every object of the open scene in one
  fuzzy search (`pl` finds "Point light").
- **Ctrl+Shift+A**: insert an object: shapes, lights, cameras and the `.prefab` files of the project, placed where the
  scene view looks.

- **Ctrl+L**: the **Assistant**. Start from the selected object, a line of code or a problem. The
  reference appears in an editable draft; you decide whether to send it. Tool details are collapsed
  under each step. Review the proposed scene operations or file diff before applying or rejecting
  them. If the underlying document changed, request a fresh edit. Undo groups uninterrupted scene
  operations within one answer; it does not revert separate file writes. Stop cancels a pending
  proposal, not edits you already accepted. An in-flight network request can still finish, but Stop
  prevents retries and a late response from starting another edit. Closing the workspace also stops
  the turn. In a short Assistant dock, **+** contains references and local Check / Play actions,
  leaving the conversation and composer visible. Changing providers starts a separate conversation
  when you send, keeping an unsent draft. Assistant test runs compare snapshots without creating or
  replacing baselines; use the
  CLI yourself when you mean to update one. The assistant uses the same scene commands as
  `spark mcp scene_apply` and checks the game with the engine's own MCP tools (`spark mcp`:
  check, test, screenshot, lint, diagnose, API search, guides). Sign in once with `ant auth login`, or set
  `ANTHROPIC_API_KEY`; the editor stores no key. If the presets are unavailable, select **Custom model ID**
  and enter an identifier supported by your account. The ID lasts for the current workspace session. Custom IDs
  use the same Messages endpoint and tools without forcing the preset's effort, thinking or fallback options.
  The **OpenAI-compatible** provider runs the same assistant on
  DeepSeek, TokenRouter or any other `/chat/completions` endpoint: base URL and model in the panel (presets included),
  the key in an environment variable (`SPARK_AI_API_KEY` by default). A busy free model is retried before the chat
  reports it.

Open any `.scene` / `.prefab` from the Project panel (a project opens `scenes/main.scene` by itself; new games made
in the editor start from `spark new --template scene`).

- **Hierarchy**: create (+ / right click), rename (F2), duplicate (Ctrl+D), delete (Del), drag to reparent or
  reorder, Ctrl / Shift multi-select, search. Drop a `.prefab` from the Project panel to place an instance.
  Click a row to give the tree keyboard focus. Up/Down move between visible rows, Left/Right close or
  expand a branch and navigate its parent or children, and Enter frames the object.
- **Scene view**: the document drawn by the engine, with floating toolbars: the tools on the left (Q select,
  W / E / R move / rotate / scale gizmos, F frame), World / Local, snapping, grid and colliders on the right.
  RMB + WASD fly, MMB pan. Drag a prefab from Project to the ground plane. Hold **Shift**
  during the drop to put its pivot on the nearest visible mesh, without a physics collider.
  For repeated placements choose **Snap → Drop prefabs on surfaces**; Shift then goes back to
  the ground for one drag. No visible hit means no placement in surface mode. The authored
  rotation and scale stay intact. A model with a pivot at its centre will straddle the surface:
  place the pivot at its base if the object should stand on the ground.
  Turn on **Colliders** to see the selected bodies' collision shapes (green for solids, purple for sensors).
- **Inspector**: generated from the component registry: every field of transform, mesh, material, body, light,
  camera, script (props too) with ranges and units, one card per component; vectors show their X / Y / Z in the gizmo
  colors; a filter finds a component by its name or a field; **Add component** searches the registry; nothing
  selected = the environment. Filter by a property path such as `transform.position.x`, or right-click
  a card header to copy a path. Adding a component to a mixed selection changes only objects that
  lack it. Adding Script asks for the project script. Open the linked file from its card.
  Select one body to add, edit or remove its collider parts. The original `shape` is inactive while the list has
  parts and takes effect again when you remove the last part. A part's size or position drag is one undo step.
- **Undo / redo** for every edit (Ctrl+Z / Ctrl+Y; a gizmo drag is one step), **Ctrl+S** writes the canonical
  file (the same bytes `scene.save` and `spark mcp` would write), a `*` marks unsaved changes.
- **Live**: while the game runs in a separate window, every edit and undo is also sent to it as a devtools command.

Every action is a `spark_core::Command` through one `History` (`src/scene/document.rs`): the same commands an AI
agent sends over `spark mcp scene_apply`.

Scenario (checked on Linux, Xvfb + lavapipe): new project -> the scene opens -> click the crate -> drag the X arrow
-> Ctrl+S (file updated) -> Del -> Ctrl+S (node gone) -> Ctrl+Z -> Ctrl+S (node back) -> `spark check` / `spark test` pass.

```
spark-editor               welcome screen: recent projects, new game, open folder
spark-editor path/to/game  open a game (usually started as `spark editor .`)
```

Needs Rust 1.95+ (egui 0.36); the engine itself stays on 1.89. Build and start:

```
cargo build --release -p spark-cli -p spark-editor
target/release/spark editor path/to/game
```

`spark editor` looks for `spark-editor` next to the `spark` executable (override with `SPARK_EDITOR`).
The editor runs games with the `spark` that started it (`SPARK_EXE`).

## Layout of the code

| Module | Role |
|---|---|
| `app` | screens (welcome / workspace), settings, global window state |
| `welcome` | project manager: recent projects, new project, open, settings |
| `workspace/` | an open game: dockable panels - explorer, documents (code editor), console, problems, game / debugger, assets (previews), viewport; `chrome` (top bar, ribbon, status bar), `palette` (Ctrl+K, insert picker) |
| `scene/` | the scene editor: `document` (world + history + selection + files), `gizmo` (math), `hierarchy`, `inspector`, `view`, `live` |
| `ai/` | the assistant: `claude` (Messages API over HTTPS), `mcp` (client of `spark mcp`), `panel` (the chat); the editor tools are answered in `workspace/assistant` |
| `process` | child processes: the game (`spark --devtools ADDR`), `spark check`, `spark build` |
| `logcap` | the logger; copies engine messages of the in-editor game to the console |
| `i18n` + `locales/*.toml` | every UI string (English and Russian) |
| `syntax`, `theme`, `toasts`, `settings`, `os`, `brand` | Luau highlighting, look and feel (colors, Phosphor icons, shared toolbar widgets), notifications, persisted settings, OS helpers, logo |

## How it talks to the game

- **Run in separate window** starts the game in its own process. The editor listens on a localhost TCP
  port and passes it with `--devtools 127.0.0.1:PORT`; the game connects back
  (protocol: crate `spark-devtools`, JSON lines, versioned).
- **F5 (Play in viewport)** links the engine in-process (`engine = spark`): the game is drawn on egui's own wgpu device
  (`Renderer::from_device` + `render_to_view`), with a fly camera (RMB + WASD) and Play / Pause / Step / Stop.
- **Logs** are read from the game's stdout / stderr, not through the devtools link.

For visual regression review set `SPARK_EDITOR_SCREENSHOT` to an output PNG and launch the editor with a project path.
`SPARK_EDITOR_SHOT_SIZE=1366x768`, `SPARK_EDITOR_SHOT_LANG=ru` and `SPARK_EDITOR_SHOT_SCALE=1.5` exercise a compact Russian
layout. This sets the editor UI scale, not the operating system DPI. Use `SPARK_EDITOR_SHOT_STATE=select`
for a selected scene node, `select,components` for the picker, `drawer_short` or `drawer_tree` for Project,
`preferences` or `project_settings` for an unapplied settings form, `assistant_demo` for an offline
sample conversation, `tilemap:assets/terrain/valley.tmj` in the platformer, `asset:path/to/image.png` for a project preview,
`play` for the embedded session,
`play,profiler` for live CPU measurements, `game,play,profiler_gpu` for optional GPU timing, `courier` to preview
the kit without installing, `export_plan` to preview the shipping inputs, or `external` to start the separate player.
These runs use isolated editor settings and request an inactive editor window where the OS supports it.
Use a disposable project for Play: it runs the game's real scripts.

During embedded Play, open **Profiler**, let the scene warm up, then press **Reset**. The tab records the most
recent 512 CPU render submissions and up to 512 asynchronous reflection updates. Each line shows its own sample
count. p95 appears after 20 samples and p99 after 100. CPU submission does not wait for GPU completion; probe
latency includes readback and filtering. Pausing or hiding the tab excludes updates that span the gap.

Enable **GPU** on adapters with timestamp support to measure the sum of render graph passes during Play.
This is not whole-frame time: it excludes the editor UI and off-graph work such as probe captures. A separate
TAA velocity row, when present, is already included in the sum. The editor reads at most three queued results
asynchronously. If those slots are busy, it skips the observation rather than waiting for the GPU. Each row
has its own sample count and percentile thresholds. Switching GPU timing off clears its history.

**Phases · JSON** copies the same format as `spark profile --json`. **Render · JSON** copies a separate snapshot
with timings in milliseconds, instance and draw counts, and pending, discarded and failed reflection captures.
Check `gpu_supported`, `gpu_enabled`, `gpu_passes_ms`, `taa_velocity_ms` and `gpu_samples_skipped`. Missing
percentiles are `null`, not zero. For steady-state measurements use `spark bench` on a release build.

## Adding a UI string

Add the key to both `locales/en.toml` and `locales/ru.toml`; look it up through `i18n`. Missing keys fall back to English.

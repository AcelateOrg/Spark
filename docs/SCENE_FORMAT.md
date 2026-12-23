# Scene and prefab files

A Spark level is a `.scene` file and a reusable group of objects is a `.prefab` file. Both are plain
[TOML](https://toml.io) (UTF-8, LF line endings), made to be edited by hand, by a script or by an AI agent with ordinary
text edits, and to produce small diffs: changing one property changes one line.

Spark writes every file in one canonical form (see "What the writer does"), so saving a file that is already
canonical gives back the same bytes.

## A scene

```toml
# Arena: first test level
[scene]
format_version = 2
name = "Arena"

[environment]
ambient = "#59616f"
background = "#141a1f"

[environment.sun]
direction = [-0.5, -1, -0.25]
intensity = 1.2

[[node]]
id = "crate"
name = "Crate"

[node.transform]
position = [0, 0.5, 0]

[node.mesh]
primitive = "box"
size = [1, 1, 1]

[node.material]
color = "#d8a45a"
pbr = true
roughness = 0.6

[node.body]
mass = 4.0
bounciness = 0.2
```

- `[scene]` (or `[prefab]` for a prefab) is the header. `format_version` is required; `name` is optional.
- `[environment]` is the scene's lighting and background: `ambient`, `background`, and the tables `[environment.sun]`
  (`direction`, `color`, `intensity`), `[environment.fog]` and `[environment.sky]`. A prefab has none. Commands (editor, devtools, MCP `scene_apply`) edit it with `{"op":"set","node":"@environment","path":"sun.intensity","value":2.0}`; paths are the field names above (`ambient`, `sun.color`, `fog.far`, `sky.top`, ...), and `@environment` is rejected by every other command.
- Every object is a `[[node]]`. The nodes form a **flat list**; the hierarchy is given by `parent`.

## Nodes

| Key | Meaning |
|---|---|
| `id` | Required. Unique in the file: 1 to 32 characters of `a-z`, `0-9`, `_`, `-`. Spark generates 8 hex digits (`"a1f3c09e"`); you may write your own (`"door_leaf"`). |
| `parent` | The `id` of the parent node. Missing = a root. A parent that does not exist, a duplicate id and a parent cycle are load errors with a line number. |
| `name` | Name shown in the editor and used by `find(name)`. |
| `visible` | `false` hides the node and its children. Default `true`. |
| `prefab` | A prefab instance: `"prefabs/door.prefab"` (see "Prefabs"). `parent = "door1/leaf"` attaches to a node inside the instance `door1`. |
| `tags` | A list of strings (`Object.tags`, `find_all_tagged`): non-empty, at most 64 bytes, no duplicates. |

`[node.camera]` makes the node a camera: `fov` (degrees, default 60), `near`, `far`, `ortho` (meters visible vertically; missing = perspective) and `active` (default `true`). Its position and rotation are the node's transform. The scene renders with the first active camera node in file order; a scene without one keeps the free camera. A script's `camera.position = ...` moves the node, so the saved file has the new pose.

Siblings keep their order in the file. Ids are never reused as references to something else, so renaming or moving a node
does not break anything that points at it.

## Components

A component is a sub-table of the node: `[node.transform]`, `[node.mesh]`, `[node.material]`, `[node.body]`, `[node.body2d]`,
`[node.terrain]`, `[node.vehicle]`, `[node.cloth]`, `[node.hair]`, `[node.soft_body]`, `[node.trail]`, `[node.spline]`, `[node.light]`, `[node.camera]`, `[node.particles]`,
`[node.animator]`, `[node.reflection_probe]`, `[node.nav_agent]`, `[node.nav_obstacle]` and `[node.script]`. A missing
component means the node does not have it; a missing field means the default. `transform` and `material` are always
there, so writing them is only needed to change something.

The fields, ranges and validation match the Luau API, but some keys differ: a body's kind is `kind` in a file and
`type` in a Luau table. The [field-name table](CONTRACTS.md#field-names-files-and-luau) lists each such pair.
`spark api show` and the inspector list the fields; a wrong name is reported with a suggestion:

```
line 8: unknown field `masss` on Body; did you mean `mass`? (node 'crate', [node.body])
```

### Value forms

| Kind | In the file |
|---|---|
| Vector | `[x, y, z]` |
| Angle | degrees (`rotation = [-20, 0, 0]`: pitch, yaw, roll). The Luau API uses radians; files and the inspector use degrees. |
| Color | `"#rrggbb"` or `"#rrggbbaa"`; `[r, g, b, a]` (0 to 1) for colors that are not exactly a byte value |
| Enum | `kind = "static"`, or with data `kind = { type = "spot", angle = 50.0, softness = 0.4 }` |
| Asset | a project-relative path with forward slashes (`"assets/hero.glb"`) or a GUID reference `"guid:<32 lowercase hex>"` (see "Asset ids and renames"); `{ path = "..." }` is also read |
| Number | integers for integer fields; `1.0` style for float fields (an integer is accepted there, too) |

### Reflection probes

Put a node near the middle of a room to capture its opaque surroundings for glossy surfaces. The box is
axis-aligned: its centre follows the node's world position, while its dimensions are world metres independent
of node rotation or scale. Hiding the node or an ancestor releases its slot.

```toml
[[node]]
id = "gallery_probe"
name = "Gallery Probe"
[node.transform]
position = [0, 3, 2]
[node.reflection_probe]
size = [12, 7, 12]
blend = 1.0
update = "Once"
resolution = 128
```

In files the spellings are `"Once"`, `"Always"`, `"Manual"`; in Luau they are lowercase. A scene component
captures on first use and after edits. `"Always"` also follows changes to the room over time. For a manual
refresh button, create the probe in Luau instead and call `p:update()`: components have no script handle.
The eight slots are shared with Luau probes, which have priority. Resolution in a file is 32–512; the current
renderer rounds down to a power of two and caps each face at 128 px. Keep a probe still during capture.

### Compound bodies

`colliders` is an array of parts on the same rigid body. A nonempty array takes precedence over the body's `shape`.
Each part has its own shape, offset and rotation. Offsets and shapes are in the object's local space; rotation is in degrees.

```toml
[node.body]
kind = "static"
colliders = [
    { shape = { type = "box", size = [0.5, 3, 1] }, position = [-1, 1.5, 0] },
    { shape = { type = "cylinder", radius = 0.25, height = 2.0 }, position = [0, 3, 0], rotation = [0, 0, 90] },
]
```

Parts without a `shape` are unit boxes. `friction`, `bounciness`, `sensor`, `layer` and `mass` belong to the body, not
individual parts. See the [Luau guide](api/physics-3d.md#compound-colliders) for the matching script API.

### Planar bodies

`[node.body2d]` replaces `[node.body]` on an XY object; the two cannot be present on the same node. Sizes and
offsets have two components, and a part's rotation is one angle in degrees. Shape types are `box`, `circle`, and
`capsule`. They do not inherit visual scale. See [2D physics](SPARK_API.md#2d-physics-physics2d).

```toml
[node.body2d]
kind = "static"
layer = "terrain"
shape = { type = "box", size = [160, 24] }
```

### Vehicles

`[node.vehicle]` is a raycast-wheel car on a node with a dynamic body; the physics step reads it every fixed tick.

```toml
[node.vehicle]
wheels = [
    { position = [-0.8, 0, -1.4], steer = true, drive = true },
    { position = [0.8, 0, -1.4], steer = true, drive = true },
    { position = [-0.8, 0, 1.4], brake = true },
    { position = [0.8, 0, 1.4], brake = true },
]
engine_force = 9000.0
brake_force = 13000.0
max_steer = 35.0
grip = 0.9
```

- `wheels`: one entry per wheel with its local mount `position`; each also has `radius`, `suspension_rest`, `stiffness`,
  `damping` and the flags `steer`, `drive`, `brake`. Their order is the order of the wheel state.
- `engine_force` (N), `brake_force` (N), `max_steer` (degrees, like every angle in a file) and `grip` tune the car.
- `tracks = { speed = 14, turn = 60 }` makes a tank, `balance = {}` a motorcycle; `thrusters = [{ position, direction, force, top_speed,
  medium, control, swing }]` and `wings = [{ position, up, area, aspect, stall, angle, control, swing }]` make boats and planes.
- The driver inputs and the per-wheel contact state are runtime state: they are never written and cannot be set here.
  A script drives a loaded car through `vehicle.of(obj)`; see [Vehicles](api/vehicles.md).

### Cloth

`[node.cloth]` is a deterministic Verlet cloth; it replaces the node's mesh with its grid when the world first runs.

```toml
[node.cloth]
width = 2.5
height = 1.5
columns = 10
rows = 8
pins = [{ col = 0, row = 0 }, { col = 9, row = 0 }]
stiffness = 0.8
damping = 0.05
wind = [1.0, 0.0, 0.5]
gust = 0.2
gravity_scale = 0.9
```

- The grid is `width x height` metres of `columns x rows` particles (2..128 each) in the node's local XY plane.
- `pins` lists the particles that follow the node (row 0 is the top). Omitted keys keep their defaults.
- Colliders (they name objects) and the simulated particles are runtime state: a script sets colliders through
  `cloth.of(obj)`, and the particles are never written.

### Soft bodies

`[node.hair]` grows hair or fur on the node's mesh. Its keys are those of `HairSpec` in the script API; a node may have one.

```toml
[node.hair]
count = 30000
guides = 200        # simulated strands; 0 is fur
length = 0.35
density_map = "textures/scalp.png"
color = "#2b1a10"
```

`[node.soft_body]` makes the node's mesh bend and spring back. It takes the place of a body.

```toml
[node.soft_body]
kind = "solid"
detail = 6
mass = 20.0
stiffness = 4.0
damping = 0.2
pins = [{ point = [0.0, 0.5, 0.0], radius = 0.1 }]
```

- The keys and defaults are those of `soft.attach`; see [Soft bodies](api/soft-bodies.md). `pins` are in the node's space.

### Trails and lines

`[node.trail]` gives a node a ribbon that follows its world position. The samples and the drawn ribbon are runtime
state; the file keeps the look.

```toml
[node.trail]
length_seconds = 0.5
width = 0.25
width_end = 0.0
color = "#66ccff"
color_end = "#66ccff00"
min_distance = 0.05
align = "view"            # "view" = camera-facing, "up" = flat on the ground
```

- `length_seconds` is how long a sample stays; `width` and `width_end` are the widths at the head and the tail.
- `texture` is a project-relative path (U across the ribbon, V along it); omitted = plain white.
- A trail saved from a running game keeps its component but starts without samples.

A line is made by `line.create` in a script and has no scene component: a polyline whose points and look are runtime
state.

### Splines

`[node.spline]` is a smooth curve through points; both kinds pass through every authored point.

```toml
[node.spline]
points = [[-6, 0, 0], [-2, 3, 0], [2, 3, 0], [6, 0, 0]]
closed = false
kind = "catmull"          # "catmull" or "bezier"
```

- `points` is a list of positions in the node's local space; at least two are needed.
- `closed = true` joins the last point back to the first.
- A script reads an authored spline with `Spline.of(obj)`, which applies the node's world transform and returns a
  copy in world space; the component drives nothing by itself.

### Terrain

```toml
[[node]]
id = "ridge"
name = "Ridge"
[node.terrain]
width = 64
depth = 48
height_scale = 12.75
chunk_size = 16
heightmap = "assets/terrain/ridge.png"
```

The node is the center of the grid in local X and Z. Here the first sample (top left) lies at
X=-32, Z=-24; the last is at X=32, Z=24. Red channel 0 gives local Y=0, 255 gives Y=12.75.
The scene loader builds the visible ground and its static collision shape together. A ray hit
returns the terrain node, not an internal chunk. Do not duplicate the ground with a body or
a second `terrain.create` call. See [Terrain](api/terrain.md#terrain) for sizing and editing.

### Meshes

A mesh is a recipe, not vertices:

```toml
[node.mesh]
primitive = "sphere"          # cube, box, plane, quad, sphere, cylinder, triangles
radius = 0.5
segments = 24
lod = [{ distance = 30.0, primitive = "sphere", radius = 0.5, segments = 8 }]
```

or a mesh of a loaded model: `asset = "assets/door.glb"`, `node = "Frame"` and, for a node with several materials,
`part = 1` (the primitive index, default 0). A mesh recipe always lists its parameters. A mesh made by `Mesh.custom`
has no recipe and cannot be saved (see "Saving").

For duplicate mesh node names, a plain name still picks the first match. Spark qualifies later occurrences
in saved recipes only (for example, `Panel@spark-node:2` for the second `Panel`). Literal names take priority;
the writer appends `@` as needed to avoid collisions. Object and animation names do not change. Keep the order
of same-named mesh nodes in the source model stable across re-exports, or give them unique names. An older
scene that already stored two different parts under the same bare name cannot distinguish them; re-add the
affected part from the model.

An imported LOD mesh uses the same `asset`, `node` and optional `part` plus `level` (zero-based among the
**simplified** levels; omit `level` for the original mesh). For example:

```toml
[node.mesh]
asset = "models/bridge.glb"
node = "Deck"
part = 1
level = 0
```

The player needs the matching imported mesh. Set `lod = true` for that model in `spark.import.toml`, then
run `spark import . --asset models/bridge.glb --json`. A tiny mesh or one with skinning or morph targets
may have no simplified levels. Keep the base recipe when no compatible level is available.

### Solids

A `solid` is a shape of flat faces that is written into the scene itself: walls, floors, ramps, rooms. The Shape tool of
the editor makes them. The mesh and the collider are built from the faces, so the node has no `mesh`.

```toml
[node.solid]
tile = 2.0        # metres per repeat of a texture
smooth = 40.0     # edges flatter than this many degrees are shaded round
paints = [{ name = "brick", color = "#c05a40", texture = "brick.png", surface = "brick" }]
shape = [
  "p 0 0 0", "p 2 0 0", "p 0 0 -2", "p 0 2 0",
  "f 0 2 1", "f 0 1 3", "f 1 2 3 paint=1", "f 2 0 3 shift=0.5,0 turn=90 scale=2,2",
]
```

- `p x y z` is a point. `f a b c ...` is a face: the numbers of its points, counted from 0, against the clock seen from
  outside. `paint=1` gives it the first entry of `paints`; without it the face has the material of the node.
- `shift`, `turn` (degrees) and `scale` place the texture on that face.
- `mode` of a solid whose parent is a solid: `"separate"` (its own body, the default), `"join"`, `"cut"` (a hole in the
  parent) or `"common"` (only what both share is left). Move the child to move the hole.

### Animation machines

`[node.animator]` is the animation state machine of a model node: the states it plays, the transitions between them and
the event markers of their clips. A script starts the same machine with `obj:animate`; the file keeps the authored one.

- `initial`: the state it starts in.
- `states`: one entry per state, `{ name = "idle", clip = "Idle" }` or `{ name = "move", blend_space = { ... } }`, plus
  `speed` and `looping` when they are not `1.0` and `true`. A blend space is
  `{ x = "speed", y = "turn", samples = [{ x = 1.0, y = 1.0, clip = "Run" }, ...] }`: each sample is a place on the axes
  and the clip played there, and a space without `y` blends along `x` alone.
- `transitions`: `{ from = "idle", to = "move", when = ["speed > 0.1"], after = 1.0, fade = 0.2 }`. `from` absent
  means from any state; `when` holds conditions such as `"speed > 0.1"`, `"grounded"` and `"!grounded"`; `after`
  is the share of the state that must have played (1 = its end); `fade` is the cross-fade in seconds.
- `triggers`: parameters that go back to 0 when a transition uses them (`["jump"]`).
- `events`: markers `{ clip = "Attack", time = 0.42, name = "hit", payload = [...] }`, `time` in seconds from
  the start of the clip. Each payload value is `{ name = "damage", number = 0.8 }`, with exactly one of `number`,
  `text`, `flag` or `vector` set.

As everywhere else in the format, a field equal to its default is left out, and each list is written on one line (a list
of inline tables). This is the canonical text of a two-state machine, as the writer prints it:

```toml
[node.animator]
initial = "attack"
states = [{ name = "attack", clip = "Attack", looping = false }, { name = "move", blend_space = { x = "speed", y = "turn", samples = [{ clip = "Idle" }, { x = 1.0, y = 1.0, clip = "Run" }, { x = 2.0, y = -1.0, clip = "Strafe" }] }, speed = 1.5 }]
transitions = [{ from = "attack", to = "move", when = ["grounded"], after = 1.0 }, { from = "move", to = "attack", when = ["jump"], fade = 0.1 }, { to = "attack", after = 1.0 }]
triggers = ["jump"]
events = [{ clip = "Attack", time = 0.42, name = "hit", payload = [{ name = "damage", number = 0.8 }, { name = "hand", text = "left" }, { name = "heavy", flag = false }, { name = "at", vector = [0, 0.5, 0] }] }]
```

A machine is checked when the file is read: a `to` that names no state, two samples at the same place or a payload
value with two kinds set is an error at that field, not a machine that plays only partly:

```
line 10, column 35: transitions[0].to: 'sprint' is not a state (states: attack) (node 'hero', [node.animator])
```

## Prefabs

A `.prefab` has a `[prefab]` header and one root node (the first `[[node]]`, without `parent`); the other nodes name their
parent as in a scene. An instance in a scene is a node with `prefab = "prefabs/door.prefab"` (a path relative to the game
folder):

```toml
[[node]]
id = "door1"
name = "Door A"                       # replaces the prefab root's name
prefab = "prefabs/door.prefab"

[node.transform]                      # replaces the prefab root's transform (a whole component)
position = [4, 0, -2]

[node.overrides]                      # changes the other nodes of the prefab
"leaf/transform.rotation" = [0, 90, 0]
"leaf/material.color" = "#8a3b2f"

[[node]]
id = "lamp"
parent = "door1"                      # a node added in the scene: a child of the instance's root...
name = "Lamp"

[[node]]
id = "knob"
parent = "door1/leaf"                 # ...or of a node inside the prefab ("<instance id>/<node id in the prefab>")
name = "Knob"
```

- **Instance node**: `name`, `visible = false`, `tags` and any component table on it replace the prefab root's. A component
  is replaced whole: fields you leave out are the defaults, not the prefab's. A component you do not write comes from the
  prefab, so changing the prefab changes every instance that does not override it.
- **`[node.overrides]`** keys are `"<node id in the prefab>/<component>.<field>"` (`"leaf/material.color"`; the root has an id
  too, `"root/body.mass"`). The value has the form of the field (`"#rrggbb"`, `[x, y, z]` in degrees for a rotation, ...). A
  whole component is replaced or added with `"<node>/<component>"` (`"frame/body" = { mass = 2.0 }`; a mesh is always whole:
  `"leaf/mesh" = { primitive = "sphere", radius = 0.5, segments = 12 }`). `node` is a component name for `name` and
  `visible` and `tags` of a prefab node (`"frame/node.name" = "Post"`, `"leaf/node.tags" = ["wood", "opens"]`). An override to a node, component or field that does not exist is
  an error with the line (unknown component or field) or with the prefab's node list.
- **Saving**: Spark compares each instance with a fresh one made from its prefab. Field edits, including edits to the
  instance root, normally leave other fields inherited. Clearing an inherited texture, map or shader is an exception:
  TOML has no null override, so Spark saves that node's whole material. Later prefab material edits no longer affect
  that node in this instance. Other instances keep their own overrides and inheritance.
  A field restored to the prefab value is omitted, except inside an explicit whole-component replacement, which is
  kept as written. Overrides follow the order of the prefab's nodes. Nodes added to an
  instance are saved as normal nodes with `parent = "<instance id>"` or `"<instance id>/<node id>"`. The ids of the prefab's
  nodes in a running scene are derived from the instance, they are not written.
- **Nested prefabs (format v2)**: a prefab may contain instances (`prefab = "..."` nodes with their own components and
  `[node.overrides]`), to any depth. A node inside nested instances is addressed by the path of node ids through the instances:
  `"d1/handle/knob/material.color" = "#ff0000"` in a scene overrides the `knob` of the prefab that the node `handle` of
  `door.prefab` stands for, and `parent = "d1/handle/knob"` attaches a child to it. A prefab that contains itself is an error that
  shows the chain; instances nest at most 256 deep (the hierarchy depth limit) and expand to at most 200000 nodes. Errors name the
  file, the node and the chain of instances.
- **Hot reload**: Spark stages the dependent instance replacements together. Unchanged parts of the scene keep their
  objects; surviving nodes in replaced subtrees keep their `NodeId` but get new runtime handles. The editor rebases
  local edits and both undo/redo stacks, including deleted instances that can be restored. If a replacement cannot be
  applied, the previous instances and history stay in use. Snapshots, saves and new instances continue to use the last
  accepted prefab versions until the change can be applied.
- **Shape of an instance**: three more fields of `node` change what the instance is made of. Saving a scene writes them by itself.
  - `"leaf/node.removed" = true` leaves the node out, with everything below it. It stays valid when the prefab loses the node.
  - `"knob/node.parent" = "frame"` puts the node under another node of the same prefab (`"root"`: under the root).
  - `"frame/node.without" = ["body"]` takes components away. The root can lose components too.
- **Limits**: a prefab node can move inside its instance only. When a game moves one out of it and saves, the save reports a
  warning and the node is back in its place on load. A prefab must have exactly one root.

## What the writer does

- One blank line before every table, one final newline, TOML 1.0 constructs only.
- Node keys in the order `id`, `parent`, `name`, `visible` (only when `false`), `prefab`, `tags`; then the component
  tables in the order `transform`, `mesh`, `material`, `body`, `body2d`, `vehicle`, `light`, `camera`, `particles`,
  `animator`, `script`, `overrides`.
- Fields in the order the API documents them; fields equal to their default are left out; a present optional component with
  only defaults is written as an empty table (`[node.body]`); runtime-only fields (velocity) are never written.
- Numbers use the shortest text that reads back as the same value. A float scalar always has a decimal point (`12.0`),
  vector components do not (`[0, 3, 8]`). `-0` is written `0`. Rotations are rounded to 4 decimals of a degree.
- A leading `# ...` comment block at the top of the file is kept. Other comments are lost when Spark rewrites a file.

## Saving

The editor (including **Open as text**), offline MCP, `spark migrate` and asset renames compare the exact file bytes
before writing. Spark holds a shared per-directory `.spark-write.guard` lock through the comparison and atomic
replacement. Keep that file in place while working; it is not a project asset. For an existing project you can ignore
`.spark-write.guard` and `.spark-write-*.tmp` in Git. The lock coordinates these Spark tools, not writes from external
editors, manual file operations, or other tools that do not take the lock. It does not lock a scene's dependencies
together with the scene or make a multi-file rename durable across a crash. Saves do not replace symbolic links.

On a conflict in the editor, the winning bytes stay on disk and the pending edit stays open. A rejected save also
tries to write a recovery draft immediately. Reopen the file in the same mode to recover the draft from Spark's local
data folder. Restoring a stale draft does not permit overwriting; **Keep mine** acknowledges only the version on disk
when you choose it. Reloading from disk or discarding edits to switch files removes the old draft only after the
replacement opens successfully. MCP clients can protect an edit between requests with `expected_revision`. A conflict
(`changed_on_disk`) returns the unchanged input batch in `rejected_commands`: read the current file, rebase those
commands and retry with the fresh revision.

Texture, cubemap, shader and compatible model updates do not reopen the document or clear its history. If a changed
asset cannot be read, the previous asset remains in use.

Textures and shaders of a material are asset references: `texture`, `normal_map`, `orm_map`, `emissive_map`,
`sheen_color_map`, `sheen_roughness_map`, `shader`
(`texture = "assets/wall.png"`; `"assets/robot.glb#2"` is the third texture inside a model), and `cubemap` in
`[environment.sky]`. A file that is missing is an error when the scene is loaded.

The two sheen slots can have independent mappings, including when both use one packed image.
Each mapping is an inline table, for example `sheen_color_uv = { offset = [0, 1], scale = [1, -1] }` or
`sheen_roughness_uv = { rotation = 1.5707964 }`. Rotation is in radians, as in glTF. The shader scales
the mesh's fabric coordinates (UV0 by default), rotates around the top left and adds the offset.
Identity mappings are omitted. Rigid and skinned glTF/GLB meshes may supply a separate dense or sparse UV set for each
fabric map. The original model and its mesh reference carry these sets, not the material table.

`map_uvs` holds the coordinates of the other maps of an imported material whose maps do not all share the mesh's UVs:
`normal`, `metallic_roughness`, `occlusion` and `emissive`, each `{ second = true, u = [1, 0, 0], v = [0, 1, 0] }` (read the
mesh's second UV set or not; `u` and `v` are the rows of a matrix applied to `(x, y, 1)`), and `normal_scale`. The importer
writes it; it is omitted when every map uses the mesh's own coordinates.

### Asset ids and renames

An asset reference is a project path or a GUID reference: `"guid:"` and the asset's id, 32 lowercase hex digits
(`texture = "guid:0f3a4b5c6d7e8091a2b3c4d5e6f70819"`). The GUID is the identity of the asset, so it survives a rename or a
move of the file; a path is the alias of the same asset and is accepted everywhere, so both spellings load. A `guid:`
token is only an asset reference: a `prefab`, a node `id` and a script's `path` are file paths and reject it.

Spark writes `guid:` only for an asset whose id the game folder's import cache already knows. That cache is
`spark.import_cache` at the game folder's root: tab-separated text with a `version 1` header and one asset per line (its
32 hex digit id, its relative path, the sha256 of the file or `-`), sorted by id, written by `spark assets --update` and
safe to commit. Loading a scene that names a path registers that asset's id in the cache in memory (no file changes); after
`spark assets --update` the next save of the scene writes the reference as `guid:<hex>`. The cache also finds an asset
that moved: when a recorded path no longer exists, Spark loads the file with that sha256 (or, with no sha256, the only
file with the same name under the game folder) and rewrites the path in memory. No `format_version` changes for any of
this: version 2 text is valid with paths, with `guid:` references, or with both.

Some things have no file form: a mesh, texture, shader or cube map made by code (`Mesh.custom`, `Texture.checker`,
`Shader.new`). Saving reports them by node and component instead of dropping them silently:

```
2 thing(s) cannot be saved to a scene file:
  node 'a1f3c09e' ("Custom"), mesh: the mesh was made by code ... and has no recipe ...
```

Use a primitive or a model for the mesh to make the node saveable.

## Versions and `spark migrate`

`format_version` is the version of this format (currently **2**; 2 added nested prefabs, a version 1 file is a valid version 2 file and `spark migrate` only changes the number). A file with an older version still loads: Spark upgrades
it in memory and says so. A file with a newer version than your Spark is refused with the version it needs ("update Spark").

```
spark migrate levels/                 # rewrite every .scene / .prefab under levels/ to the current version
spark migrate --check .               # change nothing; exit code 1 if a file needs migration (for CI)
spark migrate --json levels/arena.scene
```

Files that are already current are never touched. Migrated files are written in the canonical form, so comments other
than the leading block are not kept.

Version history:

| Version | Change |
|---|---|
| 1 | First released format. (Version 0 was the draft: data-carrying enum tables named their variant with `kind` instead of `type`.) |
| 2 | Nested prefabs (see "Prefabs"). An asset reference may also be written as `guid:<hex>`; that needs no version of its own, because a path stays an alias of the same asset (see "Asset ids and renames"). |

## Git

Two people can change the same scene. `spark merge` joins the versions node by node and field by field instead of line by line,
so moving one object and painting another never collide, and neither does changing two fields of the same object. New games
come with the `.gitattributes` lines for it; for an older one run `spark merge --install` once in the repository. The Git
panel of the editor needs no setup.

```text
*.scene merge=spark
*.prefab merge=spark
```

A conflict is left only where both sides gave the same field different values, or one side deleted a node the other changed.
The file stays a valid scene with your values, and Git marks it as unmerged. Choose the values in the Git panel of the editor,
or take one side whole: `spark merge BASE OURS THEIRS --side theirs`.

`spark diff a.scene b.scene` lists the objects and fields that differ.

## For tools

`spark_scene::merge` has the three-way merge (`merge`, `merge_files`) and the comparison (`diff`).

The document model (`SceneFile`, `FileNode`, `capture`, `instantiate`) is in `spark-core` (`spark_core::doc`) and has no
parser; the `spark-scene` crate reads and writes the text (`spark_scene::parse`, `spark_scene::to_string`).

Prefabs: `spark_scene::expand` turns the instances of a parsed scene into the nodes of their prefabs (every expanded node has a
`member`), `spark_scene::collapse` does the reverse for a captured world. For a whole world use `spark_scene::load_scene`,
`spark_scene::save_scene` and `spark_scene::spawn_prefab`, with a `PrefabSource` (`FsLoader` reads a game folder).
`World::prefab_instances()` lists the live instances, which is how a save finds them.

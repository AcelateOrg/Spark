# Contracts of the first supported API areas

What a game may rely on when it crosses a system boundary: units, coordinate spaces, lifetime, defaults and the
errors it can expect. `docs/SPARK_API.md` lists the names and signatures; this page states the rules behind them.
The engine's contract tests run these claims in a real game, so a change that breaks one fails the gate.

## Units, axes and angles

| Surface | Lengths and positions | Axes | Angles |
|---|---|---|---|
| 3D world and Luau (`position`, `scale`, `body`, `light`) | meters; 1 unit = 1 meter | Y up, right-handed; an object looks along its local -Z | radians |
| `.scene` and `.prefab` files | meters; vectors are `[x, y, z]` | Y up, the same axes as the 3D world | degrees: `rotation` is `[pitch about X, yaw about Y, roll about Z]`, applied Y-X-Z |
| 2D physics (`body2d`, `physics2d.*`, `move2d`) | world units of the game in the XY plane; the templates use virtual pixels | X right, Y **down**; default gravity is `(0, 9.81)` | radians about Z in Luau; degrees in a file |
| 2D drawing and UI (`draw.*`, `ui.*`, `screen`, mouse) | virtual pixels: 720 units tall by default, as wide as the window | origin top-left, X right, Y **down** | radians, clockwise on screen |
| Camera lens (`camera.fov`) | degrees, 1 to 179 (vertical) | - | - |
| Spot light cone (`light.angle`) | degrees, 1 to 179 | the light shines along the object's -Z | - |

A file is typed by a person, so it writes angles as degrees; Luau writes radians. `camera.fov` and a spot light's
`angle` are the exceptions: degrees on both surfaces. Nothing converts a number written in a script:
`rotation = vec3(0, 90, 0)` in Luau is 90 radians (write `math.rad(90)`), while `rotation = [0, 90, 0]` in a
`.scene` is 90 degrees. Color channels are 0 to 1 in Luau and in a file (`"#rrggbb"`, `"#rrggbbaa"` or
`[r, g, b, a]`).

## Field names: files and Luau

A component has one key in a `.scene` / `.prefab` file and another in a Luau table. Use the column of the surface you
are writing, and do not mix the two spellings inside one table.

| What | In a `.scene` / `.prefab` file | In Luau (`spawn`, `add_body`, `light`, `obj.*`) | Accepted strings |
|---|---|---|---|
| Body kind | `[node.body] kind = "static"` | `body = { type = "static" }`, or `body = "static"` | `"dynamic"`, `"static"`, `"kinematic"`; Luau also reads `"fixed"` as `"static"` |
| 2D body kind | `[node.body2d] kind = "static"` | `body2d = { type = "static" }`, or `body2d = "static"` | `"dynamic"`, `"static"`, `"kinematic"`; Luau also reads `"fixed"` as `"static"` |
| Light kind | `[node.light] kind = "point"`, or `kind = { type = "spot", angle = 50.0, softness = 0.4 }` | `light = { type = "spot", angle = 50 }`, or `light = "spot"` | `"point"`, `"spot"` |
| Collision shape | `shape = { type = "box", size = [1, 1, 1] }` | `shape = "box"` next to `size`, `radius` and `height` | 3D: `"auto"`, `"box"`, `"sphere"`, `"capsule"`, `"cylinder"`; 2D: `"box"`, `"circle"`, `"capsule"` |
| Blend mode | `[node.material] blend = "alpha"` | `blend = "alpha"` | `"auto"`, `"opaque"`, `"alpha"`, `"additive"`; Luau also reads `"transparent"` and `"add"` |
| Mesh primitive | `[node.mesh] primitive = "sphere"` | `Mesh.sphere(...)` | `"cube"`, `"box"`, `"plane"`, `"quad"`, `"sphere"`, `"cylinder"`, `"triangles"` |

Inside a file the variant of a table (a light's `kind`, a shape's `shape`) is named by its `type` key; version 0 files
used `kind` there instead and are migrated to `type` when loaded. In a Luau 3D body table the parser also accepts
`kind` as an alias of `type`; a 2D body accepts only `type`. A mesh `primitive` names a generated shape; a model is
`asset = "path"` with `node` / `part`, never `primitive` (see [Scene format](SCENE_FORMAT.md)).

## Scenes and prefabs

| | Contract |
|---|---|
| Units and space | Paths are relative to the game folder and cannot leave it. Node positions and rotations are relative to the parent, in meters and radians. A prefab instance counts as one root object. |
| Lifetime | `scene.load` adds objects and keeps the environment; `replace = true` removes the current objects only after the file parsed, and their scripts get `on_destroy`. A failed load changes nothing. A live prefab instance is rebuilt in place when its file changes. |
| Defaults | `replace` is off. Only a replacing load applies the file's environment (sun, ambient, background, fog, sky). `scene.save` writes every object and the environment. |
| Errors | A missing or invalid file names the path (and the line that does not parse). Paths outside the game folder, a wrong extension and unknown options are errors. `scene.save` refuses a destination another writer changed during the call and is not available in a packed game. |

## Transforms

| | Contract |
|---|---|
| Units and space | Y is up, right-handed, 1 unit = 1 meter. Angles are radians. An object looks along its local -Z. `position`, `rotation` and `scale` are relative to the parent; `world_position()`, `forward()`, `right()`, `up()` and `bounds()` are in world space. |
| Lifetime | A transform belongs to its object and moves with it; children follow their parent. Using a destroyed object is an error. |
| Defaults | Position `(0, 0, 0)`, rotation `(0, 0, 0)`, scale 1, visible. |
| Errors | Numbers must be finite. An unknown object field is an error with the closest name. A destroyed object reports `SPK-1006`. |

## Physics

| | Contract |
|---|---|
| Units and space | Meters, seconds and radians; velocities in m/s, gravity in m/s². The simulation steps at a fixed 1/60 s in `fixed_update`. Rays, impulses, forces and `move` deltas are in world space. Default gravity is `(0, -9.81, 0)`. |
| Lifetime | A body belongs to its object. A joint goes away with either object (its `alive` is false as soon as one is destroyed) and is never saved in a scene. Queries synchronize colliders first, so they see bodies created or destroyed this frame. |
| Defaults | `body` is absent until given. A body is dynamic, its shape is fitted to the mesh (`auto`). Without `mass` it weighs its collider volume at density 1: a 1 m cube is 1 kg, so set `mass` when a collision has to move something heavy. Keys left out keep the engine default. |
| Errors | Unknown body types, shapes, layers and option keys are errors (an unknown layer lists the known ones). `velocity` on a kinematic body and `impulse`/`force` without a body are errors. |

## Input and time

| | Contract |
|---|---|
| Units and space | Mouse positions and deltas are in pixels. Pad axes are -1..1 (triggers 0..1). Keys are physical positions with US layout names, the same on every OS. Time is in seconds. |
| Lifetime | `pressed` and `released` are true for one frame; `down` lasts while held. Actions are forgotten by `restart()` and hot reload, so bind them in `start()`. A press during a pause is seen by `update`, never by `fixed_update` after it. |
| Defaults | Mouse button `"left"`. Pads are 1-based; omitting the pad accepts any connected pad. `time.scale` is 1 and `time.fixed_dt` is 1/60. |
| Errors | An unknown key is an error that lists every key. An unknown action lists the bound actions and suggests the closest one. Unknown pad buttons and axes list their names. |

## UI widgets

| | Contract |
|---|---|
| Units and space | Virtual pixels with the top-left origin, the same coordinates as `draw`. Widgets never change `draw.layer` or the draw transform. |
| Lifetime | Call widgets every frame from `render()` or `update()`. A click is a press and a release over the widget in different frames; an id must stay the same every frame. `ui.hovered()` covers this and the previous frame. |
| Defaults | A slider runs from 0 to 1, a label is 16 px and white, navigation is off, and only the left mouse button interacts. |
| Errors | A bad split direction or size, and an unknown text-field option, are errors that name the accepted values. |

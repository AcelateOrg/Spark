# Editor extensions

> Scripts that extend the editor: commands, panels, inspector sections, marks and handles in the scene view.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Editor extensions

A file whose name ends with `.editor.luau`, anywhere in the project, extends the editor of this project: it adds commands, panels,
sections of the inspector, and marks with handles in the scene view. It runs in the editor only: a build leaves it out and the game
cannot require it. **Extensions > New extension** makes one with an example of each.

```lua
-- tools/scatter.editor.luau
local scene = editor.scene

editor.command("Drop to the ground", function()
    for _, node in scene.selection() do
        local low = node:bounds()
        local from = node.world_position
        node.visible = false -- the ray must not hit the object itself
        local hit = scene.raycast(from, vec3(0, -1, 0))
        node.visible = true
        if low and hit then node.world_position = vec3(from.x, hit.point.y + from.y - low.y, from.z) end
    end
end, { key = "Ctrl+Alt+D", icon = "magnet" })

editor.panel("Trees", function(ui)
    local s = editor.settings
    s.count = ui:slider("Count", s.count or 20, 1, 200, { step = 1 })
    s.prefab = ui:file("Tree", s.prefab, ".prefab")
    if ui:button("Plant", { primary = true, enabled = s.prefab ~= nil }) then
        for i = 1, s.count do
            scene.prefab(s.prefab, { position = vec3(math.random(-50, 50), 0, math.random(-50, 50)) })
        end
    end
end, { icon = "plant" })
```

All names are in [`docs/editor.d.luau`](../editor.d.luau). Of the game API an extension has only `vec3`, `Quat`, `Color` and the
vector functions; there is no `spawn` and no `update`.

- **Undo.** What one call changes (a click on a command, a button of a panel, an event) is one undo step. If the function fails, its
  changes are taken back. `scene.edit("Plant trees", function() ... end)` names the step.
- **Panels.** The function runs every frame while the panel is seen. A widget takes the present value and returns the new one:
  `count, changed = ui:slider("Count", count, 1, 100)`. `ui:row`, `ui:group`, `ui:scroll` and `ui:grid` take a function that draws
  what is inside with the same `ui`. `ui:canvas(height, function(canvas) ... end)` is a rectangle for a chart or a map.
- **Objects.** `node.position`, `node.name`, `node.parent`..., and every field of the [scene file](../SCENE_FORMAT.md) by its path:
  `node:get("light.intensity")`, `node:set("material.color", "orange")`, `node:add("body", { mass = 5 })`. An unknown path is an error
  that names the closest one.
- **Inspector.** `editor.inspector("Patrol", "nav_agent", function(ui, node, nodes) ... end)` adds a section for objects with that
  component; `nil` in place of the name means every object.
- **Scene view.** `editor.gizmo(function(draw) ... end)` draws over the scene: lines, boxes, texts, and handles to drag:

```lua
editor.gizmo(function(draw)
    for _, node in editor.scene.nodes({ tag = "spawner" }) do
        draw:circle(node.world_position, 3, { color = "lime" })
        local top, held = draw:handle(node.id, node.world_position, { plane = vec3(0, 1, 0) })
        if held then node.world_position = top end -- the whole drag is one undo step
    end
end)
```

- **Events.** `editor.on("selected", fn)`, also `opened`, `changed`, `saved`, `files` (changed on disk), `play` and `stop`;
  `editor.every(seconds, fn)` for a timer.
- **Files.** `editor.files(".png")`, `editor.read`, `editor.write` work inside the project folder only. `require("lib/util")` loads a
  module of the project by its path from the project folder.
- **Settings.** `editor.settings.name = value` is remembered on this computer, for this project.

`print` and errors go to the console of the editor. A panel or a mark that failed is off until its file is saved again; saving reloads
the extensions at once. A call that takes longer than five seconds is stopped.

The editor asks once before it runs the extensions of a project, because they can change its scenes and files. They reach nothing
else: there is no access to other folders, to programs or to the network.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.


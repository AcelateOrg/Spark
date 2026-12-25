# Destruction

> Pre-fractured objects that break into physical debris when a hit is strong enough.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Destruction

Pre-fractured objects: `obj:destructible(spec)` splits a mesh into chunks now, and a strong hit replaces it with
dynamic debris. The split is deterministic - the same seed and bounds give the same chunks - so a wall breaks the same
way on every run.

```lua
local wall = spawn(Mesh.cube(4), "#a5503c", { position = vec3(0, 2, 0), body = { mass = 80 } })
wall:destructible({ pieces = 24, strength = 300, debris_life = 8, seed = 7, inside = "#8a8078" })
wall:on("broken", function(info) sound.play("sounds/crash.wav") end)

function update(dt)
    if input.pressed("fire") then
        local hit = raycast(camera.position, camera:forward(), 100)
        if hit then hit.object:shatter(hit.point, 800) end
    end
end
```

- `obj:destructible(spec?)` pre-fractures the object with everything below it that has no body of its own: a vase, a statue
  or a whole spawned model. The chunks keep the surface, the textures and the materials, and get caps where they broke:
  `inside` is their material. The mesh has to be closed; an open one breaks like the box around it (`shape = "box"` asks for
  that). A large mesh takes a moment, so call it while loading. Other keys:
  `pieces` (whole number 2..64, default 12), `strength` (default 100), `seed` (default 1), `debris_life` seconds
  (default 10; 0 keeps the debris) and `impulse_scale` (default 1). Calling it twice on the same object is an error.
- `obj:shatter(point?, force)` (or `obj:shatter(force)`, which uses the object's position) breaks it when `force` is
  strictly above `strength` and returns `true` when it broke now, `false` when it was already broken or the force was
  too low. `point` is the world-space hit point the chunks fly away from.
- A contact breaks a destructible too: the force is the reduced mass of the two bodies times `info.speed`
  (`m1*m2/(m1+m2)`, or `m1` against static/kinematic geometry). Sensors never break anything. A heavy, slow body and a
  light, fast one can carry the same force: raise `strength` for a wall that should only give way to a cannonball.
- The original object stays in the scene after it breaks - `obj:on("broken", ...)` listeners stay alive - but it turns
  invisible and loses its mesh and body. Chunks are transient objects with dynamic convex bodies (they never overlap); their mass is split
  by chunk volume and they inherit the original body's velocity, so a moving object's pieces keep moving.
  `debris_life` removes them after that many seconds (0 keeps them for the rest of the level).
- Event: `obj:on("broken", fn(info))` with `info.point` (world space) and `info.force`, or global
  `on("broken", fn(object, info))`. A break made by `obj:shatter` is delivered at once; a contact break is delivered at
  the start of the next `fixed_update` / `update`.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `DestructibleSpec` (type)

```luau
type DestructibleSpec = { pieces: number?, shape: ("mesh" | "box")?, inside: (Material | Texture | ColorLike)?, strength: number?, seed: number?, debris_life: number?, impulse_scale: number?, }
```

Options of `obj:destructible`: how many chunks an object breaks into, how hard a hit must be, how long debris stays.
The fracture is built now from the mesh and the meshes below the object; the same seed always gives the same chunks.

- `pieces`: `number?` - How many chunks the object breaks into; a chunk that falls apart by itself counts once. Default 12.
- `shape`: `("mesh" | "box")?` - "mesh": the chunks keep the surface of a closed mesh. "box": they are cut from the box around the object, which is also what happens to an open mesh. Default "mesh".
- `inside`: `(Material | Texture | ColorLike)?` - What the breaks look like: a material, a texture or a colour. Default the material of the surface.
- `strength`: `number?` - Impact force that breaks it. A contact uses the reduced mass times its impact speed; the hit breaks it only when the force is strictly above this. Default 100.
- `seed`: `number?` - Seed of the fracture pattern: the same seed gives the same chunks. Default 1.
- `debris_life`: `number?` - Seconds until the debris is removed (0 keeps it). Default 10.
- `impulse_scale`: `number?` - Multiplier of the speed chunks fly away from the hit point. Default 1.


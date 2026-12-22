# Cloth

> Deterministic Verlet flags, capes and curtains: pins, wind, gusts, sphere colliders and particle readback.

Spark 1.0.1. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Cloth

A deterministic Verlet cloth is a component on an object. `cloth.attach` replaces the object's mesh with a
`columns x rows` grid and returns a handle. Flags, capes, curtains and banners are the same call with different pins.

```luau
local pole = spawn(Mesh.cylinder(0.06, 3), "gray", { position = vec3(0, 1.5, 0) })
local flag = spawn(Mesh.plane(1, 1), "red", { position = vec3(1.1, 2.4, 0) })
local cloth_handle = cloth.attach(flag, {
    width = 2, height = 1.2,
    columns = 20, rows = 12,
    pin = "left",
    wind = vec3(0, 0, 6),
    gust = 0.4,
})
```

- The grid spans `width x height` metres in the object's local XY plane (normal +Z, UVs 0..1). `columns` and `rows`
  are 2..128 (default 20 x 12). `stiffness` is 0..1 (default 0.9) and `damping` is the share of velocity lost per fixed
  step (default 0.02).
- `pin` is `"top"` (the top row), `"left"` (the left column), or a list of `{ col, row }` particles. Pins follow the
  object's current transform, so moving or rotating the pole moves the flag. Omitted, nothing is pinned.
- Every fixed step the grid is written back into the object's mesh (positions, normals and UVs), so it is drawn and
  picked like any other mesh. The ground plane `y = 0` always collides. `colliders` adds spheres: pass an object (its
  radius comes from its mesh bounds, or 0.5 m when it has none) or `{ center = vec3(...), radius = ... }`.
- `wind` (m/s) pushes every particle along its world-space direction at 4 m/s² per m/s; `gust` adds deterministic
  noise so a still flag ripples. A flag pinned along one edge cannot stretch along that edge, so give the wind a
  component across the sheet (a +Z wind on an XY flag) to make it billow. Both are writable on the handle. `particles` is a read-only list of world-space positions, row-major.
- `h:pin(col, row, on)` pins or unpins one particle (false outside the grid), `h:reset()` returns to the rest pose in
  the object's current space, and `h:detach()` removes the simulation. The mesh keeps its last pose; the handle then
  raises a stale-handle error.
- To make a cape, attach the cloth to a **separate** object near the shoulders, not to the skin mesh. For example,
  `h:pin_to(0, 0, assert(actor:find("shoulder.L")), vec3(0, 0, 0.05))` binds the top-left corner to a bone. Bind
  the other corner to the other shoulder. The target can be any object; the optional offset is in its local space
  and defaults to zero. Both indices start at zero. An out-of-range index returns false.
- Bound pins follow the final animation, IK or ragdoll pose on the same frame. Simulation still advances at the
  fixed rate. `h:pin(col, row, false)` releases a binding; `true` replaces it with an ordinary local pin.
  Destroying a target restores the particle's previous local pin state. Bindings are runtime-only; rebind on spawn.
- The solver is deterministic: the same spec, positions and fixed steps give the same particle positions, and a
  NaN or infinite wind, gust or particle write is an error and leaves the value unchanged; a non-finite step resets the
  cloth instead of poisoning later frames. Unknown spec keys are errors.
- Cost is linear in particles: about 3.5 ms per fixed step for 32 x 32 and 15 ms for 64 x 64 on a GTX 1660-class
  desktop CPU. Keep one big cloth at 48 x 48 or less for 60 fps; 128 x 128 (the maximum) runs near 16 fps.
- `cloth.attach` on an object that already has a cloth replaces it, and older handles of that object then point at the
  new cloth. `particles` is a copy: write positions with `pin` / `reset`, not by assigning into the list.
- The engine reclaims replaced cloth meshes automatically. A detached object keeps displaying its last pose.
  A saved `obj.mesh` handle, another object or an LOD keeps that geometry alive. Do not call `mesh:free()` on it.
- A scene file authors a cloth as `[node.cloth]` (see SCENE_FORMAT.md): it gets its mesh on the first step and
  settles from its rest pose. `cloth.of(obj)` returns the handle of the cloth an object already has.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `cloth` (table)

Deterministic Verlet cloth drawn as the object's mesh: flags, capes, curtains and banners.

```luau
cloth.attach(obj: Object, spec: ClothSpec) -> Cloth
cloth.of(obj: Object) -> Cloth
```

- `attach`: Replaces `obj`'s mesh with a simulated cloth and returns its handle. Unknown keys are errors.
- `of`: The handle of the cloth an object already has: authored as [node.cloth] or attached earlier. Errors if it has none.

### `Cloth` (class)

A cloth returned by `cloth.attach`. `wind` and `gust` are writable; the particles and the grid belong to the solver.

```luau
cloth.wind: vector
cloth.gust: number
cloth.particles: { vector }
cloth:pin(col: number, row: number, on: boolean?) -> boolean
cloth:pin_to(col: number, row: number, target: Object, offset: vector?) -> boolean
cloth:reset()
cloth:detach()
```

- `wind`: World-space wind in m/s; NaN and infinity are errors.
- `gust`: Strength of the deterministic gusts added to `wind`; clamped to 0 or more.
- `particles`: World-space particle positions, row-major. Read-only.
- `pin`: Pins or unpins one grid particle; false when (col, row) is outside the grid.
- `pin_to`: Bind a grid particle to a bone or object, with an optional target-local offset. False outside the grid.
- `reset`: Puts the cloth back at its rest pose in the object's current space.
- `detach`: Removes the cloth; the mesh keeps its last pose. Saved mesh handles stay valid, but this cloth handle goes stale.

### `ClothSpec` (type)

```luau
type ClothSpec = { width: number?, height: number?, columns: number?, rows: number?, pin: (string | { { col: number, row: number } })?, stiffness: number?, damping: number?, wind: vector?, gust: number?, gravity_scale: number?, colliders: { (Object | { center: vector, radius: number }) }?, }
```

Options of `cloth.attach`. Omitted keys use the defaults below.

- `width`: `number?` - Width in metres. Default 2.
- `height`: `number?` - Height in metres. Default 1.2.
- `columns`: `number?` - Particles across the width, 2..128. Default 20.
- `rows`: `number?` - Particles down the height, 2..128. Default 12.
- `pin`: `(string | { { col: number, row: number } })?` - Pins: "top" pins the top row, "left" the left column, or a list of { col, row }. Default none.
- `stiffness`: `number?` - Constraint stiffness, 0..1. Default 0.9.
- `damping`: `number?` - Share of the velocity lost per fixed step, 0..1. Default 0.02.
- `wind`: `vector?` - World-space wind velocity in m/s. Default vec3(0, 0, 0).
- `gust`: `number?` - Strength of the deterministic gusts added to the wind, 0 or more. Default 0.
- `gravity_scale`: `number?` - Multiplier of scene gravity. Default 1.
- `colliders`: `{ (Object | { center: vector, radius: number }) }?` - Spheres the cloth is pushed out of: objects (radius from their mesh bounds) or { center, radius }.


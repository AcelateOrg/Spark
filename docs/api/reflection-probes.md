# Reflection probes

> Box-shaped scene captures that make a mirror in a room reflect the room, not the sky.

Spark 1.0.0. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Reflection probes

`reflection_probe({ position = ..., size = ... })` captures the scene from a box and makes the surfaces inside it
reflect that capture instead of the sky. Polished floors, mirrors and glass in a room then show the room's own walls and
lamps, not the horizon.

```lua
reflection_probe({ position = vec3(0, 2, 0), size = vec3(12, 4, 8) })              -- once, 128 px faces
reflection_probe({ position = vec3(0, 2, 0), size = 12, blend = 0.6, update = "always" })
```

The box is `size` (width, height, depth; one number = a cube), centred on `position`. A probe only applies to surface
points inside its box; the reflection ray is intersected with the box, so the reflection stays anchored to the room as
the camera moves (parallax correction). `blend` (0 to 1, default 1) mixes between the sky and the probe where several
overlap. At `blend = 0` the probe keeps its slot but skips captures; raising it again requests a fresh image.
`update` decides when the scene is captured again. `"once"` (default) captures on first sight and after a field changes.
`"always"` keeps refreshing as capture capacity permits, including for moving objects or lamps. A continuously
moving probe can display a recent capture while its original centre remains inside the live box. Projection
uses the captured origin, not the new centre. A teleport beyond the box, replacement, scene change or a change
to the probe settings invalidates pending work. This tolerance does not apply to `"once"` or `"manual"`. `"manual"` also
supports explicit refresh with `p:update()`. Interactive frames rotate between eligible probes, starting at most one
capture per draw. A screenshot takes a fresh `"always"` capture instead of waiting for a superseded one. `resolution`
(16 to 128 pixels, default 128) trades detail for capture cost; it is rounded down to a power of two. Probes capture the
opaque scene without SSR, GI, fog or other probes. Each capture uses the sun, diffuse sky light and up to 16 local
point or spot lights, including lights behind the main camera. Lights whose ranges reach the probe centre come first;
ties go to nearer lamps. Capture lighting is unshadowed, so it can leak through a wall. Main-view light and shadow
budgets are unchanged. At most 8 probes exist; adding one more drops the oldest, and `alive` turns
false for a handle pushed out. Script-created probes are cleared on restart. A scene can also supply a
[`[node.reflection_probe]` component](../SCENE_FORMAT.md#reflection-probes): scripts have priority within the same
eight slots. A component does not create a Luau handle. `p.position`, `p.size`,
`p.blend`, `p.mode` and `p.resolution` read and write the live probe; `p:remove()` drops it.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `reflection_probe` (function)

```luau
reflection_probe(spec: ReflectionProbeSpec) -> ReflectionProbe
```

A box-shaped capture of the scene, reflected by the surfaces inside it: a mirror in a hallway reflects the hallway
instead of the sky. Outside every box, and where `blend` leaves room, surfaces keep reflecting the sky. At most 8
probes exist at once; adding one more drops the oldest. Not saved with the scene.
Captures include up to 16 nearby point/spot lights, even off camera, with no shadows. Use "always" for moving lights.

### `ReflectionProbe` (class)

```luau
reflectionProbe.alive: boolean
reflectionProbe.position: vector
reflectionProbe.size: vector
reflectionProbe.blend: number
reflectionProbe.mode: string
reflectionProbe.resolution: number
reflectionProbe:update() -> boolean
reflectionProbe:remove() -> boolean
```

- `alive`: false once removed or pushed out by newer probes
- `mode`: "once", "always" or "manual"
- `update`: marks the capture stale, so a "manual" probe captures again (a "once" probe also re-captures)
- `remove`: removes it; false when it was already gone

### `ReflectionProbeSpec` (type)

```luau
type ReflectionProbeSpec = { position: vector, size: (vector | number)?, blend: number?, update: string?, resolution: number?, }
```

- `position`: `vector` - centre of the box (required): the scene is captured from here
- `size`: `(vector | number)?` - width, height, depth of the box in meters, or one number for a cube; default 10
- `blend`: `number?` - how much the probe replaces the sky in a reflection: 0 = sky only, 1 = the probe only; default 1
- `update`: `string?` - "once" (default): on first sight and when the probe changes; "always": refresh as capture capacity permits; "manual": on update() or field changes
- `resolution`: `number?` - capture side in pixels, 16 to 128 (rounded down to a power of two); default 128


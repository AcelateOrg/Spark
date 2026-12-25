# Decals

> Images projected onto surfaces: bullet holes, footprints, scorch marks, road markings.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Decals

`decals.add(opts)` presses an image onto whatever opaque surfaces are inside a box: bullet holes, footprints, scorch
marks, road markings. The decal is lit, shadowed and reflected like the surface it lies on.

```lua
local hit = raycast(origin, dir, 100)
if hit then
    decals.add({ texture = "assets/hole.png", position = hit.point, normal = hit.normal, size = 0.15,
                 rotation = math.random(0, 359) })
end
decals.add({ texture = "assets/arrow.png", position = vec3(0, 0, 5), size = vec3(1.2, 2, 0.3) })   -- on the road
```

The box is `size` (width, height, depth along `normal`; one number = a square half as deep). It must contain the
surface: put `position` on it (a raycast hit point is exactly right) and give the box some depth, or nothing shows. Surfaces facing away from
`normal` fade out, so a decal at a corner does not smear along the other wall. At most `decals.max` (4096) exist; adding
one more removes the oldest. `decals.max` is read-only: assigning to it is `SPK-1007`, and 4096 is the fixed limit - there
is no supported way to raise it. At most 16 different images are shown at once (each is resized to 256x256); extra images
draw as plain `color`. Decals are not part of the scene file and are cleared on restart. `d:remove()`, `decals.clear()`,
`decals.count()`; `d.alive` is false once it is gone. Custom surface shaders and blended materials do not get decals.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `decals` (table)

Images pressed onto surfaces (bullet holes, footprints, scorch marks, road markings): every opaque surface of the
default shader inside the box shows it, lit like the surface. Not saved with the scene; at `decals.max` the oldest goes.

```luau
decals.add(opts: DecalSpec) -> Decal
decals.clear()
decals.count() -> number
decals.max: number
```

- `max`: read only: the fixed limit of live decals (4096); assigning to it is SPK-1007

### `Decal` (class)

```luau
decal.alive: boolean
decal.position: vector?
decal.color: ColorLike
decal.layers: Layers?
decal:remove() -> boolean
```

- `alive`: false once removed, cleared, or pushed out by newer decals
- `position`: World-space centre. Set a vector to move the projection; reads nil after removal.
- `color`: write only: multiplied with the image
- `remove`: removes it; false when it was already gone

### `DecalSpec` (type)

```luau
type DecalSpec = { position: vector, texture: (Texture | string)?, normal: vector?, size: (vector | number)?, rotation: number?, color: ColorLike?, layers: Layers?, }
```

- `position`: `vector` - the point on the surface (required)
- `texture`: `(Texture | string)?` - image or image path; alpha is coverage. Without one the decal is a solid `color` rectangle
- `normal`: `vector?` - the direction the decal faces, out of the surface (default up)
- `size`: `(vector | number)?` - width, height, depth of the box in meters, or one number for a square (depth = half its width); default 1
- `rotation`: `number?` - degrees around `normal`; at 0 the image's top points up on walls and towards +Z on floors
- `color`: `ColorLike?` - multiplied with the image; alpha fades the decal
- `layers`: `Layers?` - render layers of the surfaces it marks (default all)


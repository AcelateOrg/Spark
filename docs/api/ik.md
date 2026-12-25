# IK and foot placement

> Limb, look-at and full-body IK on a model's bones, and feet planted on uneven ground.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## IK and foot placement

- `hero:ik("foot", { upper = "thigh.L", lower = "shin.L", tip = "foot.L", target = point, pole = point?, weight = 1 })` bends a limb to a
  target; `hero:ik("head", { bone = "head", target = enemy, axis = vec3(0, 0, -1), limit = 1.2 })` turns a bone to it. Set again to move the
  target; `hero:ik("foot", nil)` removes it.
- `hero:ik("tail", { root = "tail.1", tip = "tail.9", target = point, pole = point?, weight = 1 })` bends a chain of any length (tails,
  tentacles, spines, cranes) so that its last bone reaches the target; the bones between lean to `pole`.
- `hero:ik("rope", { root = "bone.1", tip = "bone.20", spline = curve, offset = 0, twist = 0 })` lays a chain along a `Spline` in world
  space. The first bone moves to the curve, `offset` metres from its start, and the bones keep their lengths; a chain longer
  than the curve goes on straight. Raise `offset` every frame and the chain crawls along the curve.
- `hero:foot_ik({ left = { upper = "thigh.L", lower = "shin.L", tip = "foot.L" }, right = { ... }, pelvis = "hips" })` plants the
  feet on stairs and slopes every frame: a ray from each animated foot finds the ground (physics bodies, `layers` to
  filter), the foot moves there (`foot_height` above, default 0.08 m) and tilts to the slope, and the pelvis lowers so the
  far leg reaches. A foot with no ground within `max_step` (0.5 m) stays as animated; changes ease in at any frame rate.
  `hero:foot_ik(nil)` removes it.
- `hero:full_body_ik({root = "hips", targets = {{bone = "hand.R", target = grip}, {bone = "foot.L", target = planted}}, max_shift = 0.1})`
  solves hands, feet and their shared ancestors together after limb IK. Each world-space target (vector or object position
  sampled at the call) may have a `weight` from 0 to 1. Call again for moving goals. Supply 1..16 distinct descendants
  of the root (up to 128 bones total); `iterations` is 1..24 (default 12). The optional `limit` is each joint's maximum
  turn from the animated pose, in radians (default pi). Only the root bone may translate, by at most `max_shift` metres
  (default 0); the game object never moves. Unreachable goals keep the best bounded pose. `hero:full_body_ik(nil)` releases it.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `IkSpec` (type)

```luau
type IkSpec = { target: (vector | Object)?, weight: number?, upper: string?, lower: string?, tip: string?, pole: (vector | Object)?, bone: string?, axis: vector?, limit: number?, root: string?, spline: Spline?, offset: number?, twist: number?, }
```

- `target`: `(vector | Object)?`
- `weight`: `number?`
- `upper`: `string?`
- `lower`: `string?`
- `tip`: `string?`
- `pole`: `(vector | Object)?`
- `bone`: `string?`
- `axis`: `vector?`
- `limit`: `number?`
- `root`: `string?` - the first bone of a chain of any length that ends at `tip` (up to 128 bones)
- `spline`: `Spline?` - lays the chain `root`..`tip` along this curve in place of `target`; the curve is read at the call
- `offset`: `number?` - metres from the start of the spline to the first bone (default 0)
- `twist`: `number?` - radians the chain turns about the spline from its first bone to its last (default 0)

### `BodyIkTarget` (type)

```luau
type BodyIkTarget = { bone: string, target: vector | Object, weight: number? }
```

- `bone`: `string`
- `target`: `vector | Object`
- `weight`: `number?`

### `FullBodyIkSpec` (type)

```luau
type FullBodyIkSpec = { root: string, targets: { BodyIkTarget }, max_shift: number?, limit: number?, iterations: number?, }
```

- `root`: `string`
- `targets`: `{ BodyIkTarget }`
- `max_shift`: `number?`
- `limit`: `number?`
- `iterations`: `number?`

### `FootIkSpec` (type)

```luau
type FootIkSpec = { left: FootChain?, right: FootChain?, pelvis: string?, max_step: number?, foot_height: number?, weight: number?, layers: (string | { string })?, }
```

Automatic foot placement: rays from each animated foot find the ground; feet are planted on it (foot_height above),
tilted to its slope, and the pelvis lowers so the far leg reaches. A foot with no ground within max_step stays as animated.

- `left`: `FootChain?`
- `right`: `FootChain?`
- `pelvis`: `string?` - bone lowered by the larger foot drop (usually the hips)
- `max_step`: `number?` - meters a foot may be moved up or down to reach the ground (default 0.5)
- `foot_height`: `number?` - meters from the ground to the tip bone (default 0.08)
- `weight`: `number?` - 0..1 share of the planted pose (default 1)
- `layers`: `(string | { string })?` - collision layer(s) that count as ground (default all)

### `FootChain` (type)

```luau
type FootChain = { upper: string, lower: string, tip: string }
```

- `upper`: `string`
- `lower`: `string`
- `tip`: `string`


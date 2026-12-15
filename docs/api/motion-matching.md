# Motion matching

> A pose database built from the clips, searched for the desired trajectory and blended to the best pose.

Spark 1.0.0. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Motion matching

Motion matching picks the next pose from the clips themselves instead of a state machine: it builds a database of poses
and each search finds the one that best continues the path the game wants.

```lua
hero:motion_matching({
    clips = { "walk_forward", "walk_left", "walk_right", "turn_left", "turn_right", "stop", "idle" },
    features = { "foot.L", "foot.R", "pelvis" },   -- places and speeds, relative to the root
    trajectory = { 0.33, 0.66, 1.0 },                -- compare the path 1/3, 2/3 and 1 s ahead
})

function update(dt)
    local move = input.vector("left", "right", "down", "up")   -- -1..1
    local forward = camera:forward()                           -- where the character should go
    local right = camera:right()
    local velocity = (right * move.x + forward * -move.y) * walk_speed
    hero:motion_target(velocity, forward)
end
```

- `obj:motion_matching(spec)` samples every clip (`sample`, default 1/30 s) and keeps, for each sample, the places and
  speeds of the `features` bones relative to `root` plus the root's future places and directions at the `trajectory`
  times. Build it once when the clips are loaded; `obj:motion_matching(nil)` stops matching.
- `obj:motion_target(velocity, facing?)` is the desired velocity in world units per second. `facing` is where the
  character should face at the end of the trajectory window: pass the camera forward and the path curves towards it; a
  zero velocity asks for a stop. `root` defaults to a node named `root` or `hips`, else the first bone a clip moves.
- Every `search` seconds (default 0.1) the engine compares the desired path (and the pose that plays now) with every
  sample and cross-fades to the best one over `blend` seconds (default 0.15). Clips must loop. The search is
  deterministic and visits at most `MAX_MOTION_SAMPLES` poses, so its cost is fixed by the database size.
- `obj:play` and `obj:stop` end motion matching, like they end a state machine. Root motion and IK still apply.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `MotionMatchingSpec` (type)

```luau
type MotionMatchingSpec = { clips: { string }, features: { string }, trajectory: { number }, root: string?, sample: number?, search: number?, blend: number?, }
```

- `clips`: `{ string }` - clips the pose database is built from (animation names)
- `features`: `{ string }` - bones whose places and speeds are compared (model node names, e.g. the feet and the hips)
- `trajectory`: `{ number }` - seconds ahead where the future path is compared (ascending, e.g. { 0.33, 0.66, 1 })
- `root`: `string?` - bone whose movement is the path (default: "root", then "hips", then the first bone a clip moves)
- `sample`: `number?` - seconds between database poses (default 1/30)
- `search`: `number?` - seconds between searches (default 0.1)
- `blend`: `number?` - seconds to blend to a matched pose (default 0.15)


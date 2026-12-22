# Animation machines in a scene

> A node's animator component: states, transitions, blend spaces and event payloads, authored in the scene file.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Animation machines in a scene (animator)

The machine can also be part of the level: a node carries the `animator` component, so it plays from the moment the scene
loads, the inspector edits it and the file saves it, and a script still drives it with `set_param` / `trigger`. A state
plays a `clip` or a `blend_space`, and `events` are the markers of a clip, with the values they carry:

```toml
[node.animator]
initial = "idle"
states = [
    { name = "idle", clip = "idle" },
    { name = "walk", clip = "walk" },
]
transitions = [{ to = "walk", when = ["speed > 0.1"] }]   # no "from": starts anywhere
events = [
    { clip = "walk", time = 0.5, name = "footstep",
      payload = [{ name = "damage", number = 10 }, { name = "surface", text = "gravel" }] },
]
```

- `blend_space = { x = "speed", samples = [{ x = 0, clip = "idle" }, { x = 2, clip = "walk" }] }` mixes the clips of one
  state by a parameter; `y = "strafe"` with a `y` in every sample gives it two axes, the same points `blend2d` takes.
  A `clip` and a `blend_space` in one state is an error; the machine is checked when the level loads, and an unknown
  clip or state names what the model has.
- `parent = "move"` puts a state into the group `move`, a state without a clip; `start` and `remember` work as in `obj:animate`.
  `inertial = true` in a transition keeps the speed of the body. `place = [x, y]` is where the editor's State graph draws the state.
- `springs` and `constraints` take the lists of `obj:spring_bones` and `obj:constrain_bones`; an entry without a bone does nothing.
- Each state can carry `layers = [{ name = "arm", clip = "reach", mask = ["hand.R"], weight = 0.5, order = 2 }]`.
  A layer starts on state entry, not on every frame, and ends on exit. Layers accept `speed`, `looping`, `fade`
  (seconds to fade in), `additive`, `mask` (bone subtrees, empty means the whole rig), `weight` and `order`.
  Play a script layer with the same name to override it until stopped. Use at most 32 names per state, 256 layers
  per machine. Scenes and snapshots keep these definitions, not the current playback time.
- The markers of the component fire exactly like the ones of `obj:animation_events`, so one
  `on("animation_event", function(name, clip, time, payload) ... end)` listener sees both, payload included;
  `obj:animation_state()` reports the state the authored machine runs. `obj:animate` replaces it for that object.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.


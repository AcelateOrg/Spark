# Game AI

> Behavior trees, perception with line of sight and memory, and movement helpers on top of nav.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## AI (behavior trees, perception, steering)

Enemies and any other agents: a behavior tree picks what to do, perception says what the agent knows, and steering
moves it on the navigation surface. Everything is deterministic: trees advance by the `dt` you pass, and perception
uses `time.elapsed`, never the wall clock.

```lua
local guard = spawn(Mesh.cube(), "#c84a4a", { position = vec3(-5, 0.9, 0), body = { type = "kinematic", shape = "capsule", radius = 0.3, height = 1.8 } })
local player = spawn(Mesh.cube(0.5), "blue", { position = vec3(-5, 0.5, 6) })
local eyes = ai.perceive(guard, { sight = { range = 15, fov_deg = 120, targets = { player }, memory = 2 } })
local PATROL = { vec3(-5, 0, -3), vec3(-5, 0, 3) }
local brain = ai.tree({ "selector",
    { "sequence",
        { "condition", function(agent) return eyes:sees(player) end },
        { "action", function(agent) ai.move_to(agent, player, 4) return "running" end },
    },
    { "sequence",
        { "condition", function(agent, board) return eyes:last_known(player) ~= nil end },
        { "action", function(agent, board)
              local at = eyes:last_known(player)
              if at == nil or not ai.move_to(agent, at, 3) then return "failure" end
              return "running"
          end },
    },
    { "action", function(agent) ai.patrol(agent, PATROL, 2) return "running" end },
})
function update(dt) brain:tick(guard, dt) end
```

Behavior trees (`ai.tree(node) -> BehaviorTree`):

- A node is a table whose first entry names its type. Composites: `{ "selector", ... }` tries children from the first
  on every tick until one runs or succeeds (a running child below is skipped, so a higher-priority branch interrupts
  it), `{ "sequence", ... }` runs them in order until one fails (a running action resumes; the condition children above
  it are re-checked each tick, so a `sees` gate ends the branch when it turns false), `{ "parallel", ... }` ticks every
  child and succeeds when all have. Decorators take one child: `{ "inverter", child }`, `{ "succeeder", child }` (never fails),
  `{ "repeat", n, child }` (n passes, one per tick; 0 = forever), `{ "cooldown", seconds, child }` (returns failure
  while cooling down; the cooldown starts when the child finishes), `{ "wait", seconds, child? }` (running until the
  time passes, then ticks the child; without one it succeeds).
- Leaves: `{ "condition", fn }` returns true/false, `{ "action", fn }` returns `"running"`, `"success"` or
  `"failure"`. A bare function is an action. Actions receive `(agent, board, dt)`.
- `tree:tick(agent, dt)` returns the root status and keeps the running step of a sequence, wait/cooldown timers and
  a blackboard per agent; a selector re-tests its children from the first one every tick, so a higher-priority
  condition (the player became visible) can take over a lower branch that was running (patrol). A sequence re-tests the
  conditions it already passed, so a running branch stops (the player hid behind a wall) and the selector falls through
  to the next branch. `tree:blackboard(agent)` returns that table, `tree:reset(agent?)` drops the state. Pass the agent
  the tree controls; a tree can be shared by a whole group.

State trees (`ai.states(root) -> StateTree`) fit logic that stays in one state for a while: bosses, doors, quests, rounds.

```lua
local BOSS = ai.states({
    { name = "sleep", go = { { to = "fight", on = "hurt" } } },
    { name = "fight", pick = "score",
        go = { { to = "rage", when = function(boss, board) return board.health < 30 end } },
        { name = "swing", score = function(boss, board) return board.near and 2 or 0 end,
          enter = function(boss, board) boss:play("swing") end,
          go = { { to = "fight", after = 1.2 } } },
        { name = "chase", run = function(boss, board) ai.move_to(boss, board.target, 4) end,
          go = { { to = "fight", after = 0.5 } } },
    },
    { name = "rage", enter = function(boss, board) boss:play("roar") end },
})
function update(dt)
    BOSS:blackboard(boss).health = health
    BOSS:tick(boss, dt)
end
function on_hit() BOSS:send(boss, "hurt") end
```

- A state may have states inside; the innermost one and all its parents are active together. A state is entered through
  its first inner state whose `when` allows it, or with `pick = "score"` through the one with the highest `score`.
- `enter` runs once, `run` every tick, `exit` once. `run` ends the state by returning `"success"` or `"failure"`.
- `go` lists where to go, checked after `run`, the innermost state first: `on` (`"success"`, `"failure"`, `"done"` or an event
  from `tree:send`), `after` seconds, `when`. A rule whose target may not be entered now is passed over. Parents that both
  states share are neither left nor entered again. A state that ends without a rule for it makes the tree choose from the top.
- One tree serves any number of agents; each has its own `tree:blackboard(agent)`. `tree:state(agent)` is a path such as
  `"fight/chase"`, `tree:is_in(agent, "fight")` is true for the inner states too.

Perception (`ai.perceive(obj, { sight = ..., hearing = ... })`):

- `sight = { range = 20, fov_deg = 90, layers = "level", memory = 6, targets = { obj }, tag = "perceivable" }`.
  `per:sees(target)` checks distance, the cone around `obj:forward()` and a `raycast` line of sight (the first hit
  must be the target). A sighting stores its position; `per:last_known(target)` returns it until `memory` seconds
  pass, then nil. `per:visible()` lists what is seen now: `targets`, or every object with `tag`.
- `hearing = { range = 10, memory = 6 }`: `ai.noise(position, loudness = 1)` reaches perceivers within
  `range * loudness` and returns how many heard it; `per:heard()` lists those positions (with loudness) until they
  decay. `per:forget(target?)` clears memory.

Steering (on top of `nav`):

- `ai.move_to(obj, point_or_object, speed = 3)` follows a nav route and slows down over the last 2 m; it re-plans when
  the goal moves or the route ends. Returns false when there is no route (the object stays put).
- `ai.flee(obj, from, speed = 3, distance = 8)` picks the nearest walkable point away from `from` and moves there.
- `ai.patrol(obj, points, speed = 3)` walks a cycle of vectors or objects, advancing when it arrives; returns the
  current goal (or nil when no point is reachable). Pass the same list every frame.
- `ai.separate(objects, { radius = 1.2, strength = 1 })` keeps a group apart: kinematic bodies use `obj:move`, dynamic
  bodies get an impulse, plain objects shift `position`. `nav` also separates its own walkers.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `ai` (table)

Behavior trees, perception and steering for game agents.

```luau
ai.tree(root: BehaviorNode) -> BehaviorTree
ai.states(root: StateSpec) -> StateTree
ai.perceive(object: Object, spec: PerceptionSpec) -> Perception
ai.noise(position: vector, loudness: number?) -> number
ai.move_to(object: Object, point: vector | Object, speed: number?) -> boolean
ai.flee(object: Object, from: vector | Object, speed: number?, distance: number?) -> boolean
ai.patrol(object: Object, points: { vector | Object }, speed: number?) -> vector?
ai.separate(objects: { Object }, opts: SeparationSpec?)
```

- `tree`: Builds a tree from a BehaviorNode; invalid nodes are errors. Tick it every frame with the agent it controls.
- `states`: Builds a tree of states for game logic: characters, bosses, quests, rounds. Tick it every frame.
- `perceive`: Senses for one object. `sight` tests range, cone and a raycast; `hearing` receives `ai.noise`.
- `noise`: Makes a noise heard by every perceiver in range; loudness scales that range. Returns how many heard it.
- `move_to`: Follows a nav route with arrival slowing; false when there is no route.
- `flee`: Runs from a point (or object) to a walkable place away from it; false when there is no route.
- `patrol`: Walks a cycle of points (or objects), advancing on arrival. Returns the current goal; pass the same list each call.
- `separate`: Pushes close objects apart: kinematic bodies use move, dynamic bodies get an impulse, plain objects shift position.

### `BehaviorTree` (class)

A behavior tree with its own per-agent state and blackboard. Actions get `(agent, blackboard, dt)`.

```luau
behaviorTree:tick(agent: Object, dt: number?) -> ("success" | "failure" | "running")
behaviorTree:blackboard(agent: Object) -> { [string]: any }
behaviorTree:reset(agent: Object?)
```

- `tick`: One step for `agent`; the tree keeps its running nodes, wait timers and blackboard per agent.
- `blackboard`: The agent's blackboard table, created on first use; the actions share it.
- `reset`: Drops the agent's tree state and blackboard (or every agent's when omitted).

### `StateTree` (class)

A state tree with its own state and blackboard for every agent.

```luau
stateTree:tick(agent: Object, dt: number?) -> string?
stateTree:send(agent: Object, event: string, data: any?)
stateTree:go(agent: Object, name: string) -> boolean
stateTree:state(agent: Object) -> string?
stateTree:is_in(agent: Object, name: string) -> boolean
stateTree:blackboard(agent: Object) -> { [string]: any }
stateTree:reset(agent: Object?)
```

- `tick`: One step for `agent`; returns the active state with its parents, such as "combat/attack". nil = none may be entered.
- `send`: An event the rules with `on` see at the next tick, once.
- `go`: Goes to a state now, whatever its `when` says; false when none of its inner states may be entered.
- `state`: The active state with its parents; nil before the first tick.
- `is_in`: Is this state, or one inside it, active?
- `reset`: Forgets the agent (or every agent); `exit` is not called.

### `StateRule` (type)

```luau
type StateRule = { to: string, on: string?, after: number?, when: ((agent: Object, board: { [string]: any }, data: any) -> boolean)?, }
```

When a state tree goes to another state. All conditions given must hold.

- `to`: `string`
- `on`: `string?` - "success", "failure" or "done" (either) of this state's `run`, or the name of an event from `states:send`
- `after`: `number?` - seconds this state has lasted
- `when`: `((agent: Object, board: { [string]: any }, data: any) -> boolean)?` - the data of the event comes third

### `StateSpec` (type)

```luau
type StateSpec = { name: string?, when: ((agent: Object, board: { [string]: any }) -> boolean)?, score: ((agent: Object, board: { [string]: any }) -> number)?, enter: ((agent: Object, board: { [string]: any }) -> ())?, run: ((agent: Object, board: { [string]: any }, dt: number) -> any)?, exit: ((agent: Object, board: { [string]: any }, next: string?) -> ())?, go: { StateRule }?, pick: ("first" | "score")?, [number]: StateSpec, }
```

A state of a state tree; the states inside it stand in the list part of the table.

- `name`: `string?` - unique in the tree; the outermost table may leave it out
- `when`: `((agent: Object, board: { [string]: any }) -> boolean)?` - may the state be entered?
- `score`: `((agent: Object, board: { [string]: any }) -> number)?` - how good the state is, for a parent with `pick = "score"`
- `enter`: `((agent: Object, board: { [string]: any }) -> ())?`
- `run`: `((agent: Object, board: { [string]: any }, dt: number) -> any)?` - every tick while the state is active; "success" or "failure" ends it
- `exit`: `((agent: Object, board: { [string]: any }, next: string?) -> ())?` - `next` is the state that takes its place
- `go`: `{ StateRule }?` - where to go from here, the first rule that holds
- `pick`: `("first" | "score")?` - which inner state to enter: the first that may be entered (default) or the one with the best score
- `[number]`: `StateSpec`

### `Perception` (class)

Perception for one object: what it sees now and what it remembers.

```luau
perception.sight: PerceptionSight?
perception.hearing: PerceptionHearing?
perception:sees(target: Object) -> boolean
perception:visible() -> { Object }
perception:last_known(target: Object) -> vector?
perception:heard() -> { { position: vector, loudness: number } }
perception:forget(target: Object?)
```

- `sees`: Range, cone and an unobstructed raycast to the target; a sighting refreshes its last-known position.
- `visible`: The targets seen now (from `sight.targets` or the `sight.tag` search).
- `last_known`: Where the target was last seen, or nil once `sight.memory` seconds have passed.
- `heard`: Noise positions heard recently, with their loudness.
- `forget`: Forgets one target, or every sighting and noise when called without one.

### `BehaviorNode` (type)

```luau
type BehaviorNode = any
```

One node of a behavior tree. A node is a table whose first entry names it:
`{ "selector", child1, child2, ... }`, `{ "sequence", ... }`, `{ "parallel", ... }`; a decorator has one child:
`{ "inverter", child }`, `{ "succeeder", child }`, `{ "repeat", n, child }`, `{ "cooldown", seconds, child }`,
`{ "wait", seconds, child? }`; a leaf is `{ "condition", fn }` or `{ "action", fn }` (a bare function is an action).
Actions return "running", "success" or "failure"; conditions return true/false (or the same strings).
A selector re-tests from its first child each tick; a running sequence resumes its action and re-checks the condition children above it.

### `PerceptionSpec` (type)

```luau
type PerceptionSpec = { sight: PerceptionSight?, hearing: PerceptionHearing? }
```

- `sight`: `PerceptionSight?`
- `hearing`: `PerceptionHearing?`

### `PerceptionSight` (type)

```luau
type PerceptionSight = { range: number?, fov_deg: number?, layers: (string | { string })?, memory: number?, targets: { Object }?, tag: string?, }
```

- `range`: `number?` - how far the agent sees (m) Default 20.
- `fov_deg`: `number?` - horizontal field of view, degrees (360 = all around) Default 90.
- `layers`: `(string | { string })?` - physics layers a line of sight is tested against, as in raycast (nil = all layers)
- `memory`: `number?` - seconds a last-known position stays in memory after the target disappears Default 6.
- `targets`: `{ Object }?` - objects `visible()` checks; without a list it uses every object tagged `tag`
- `tag`: `string?` - tag `visible()` looks for when `targets` is absent Default "perceivable".

### `PerceptionHearing` (type)

```luau
type PerceptionHearing = { range: number?, memory: number?, }
```

- `range`: `number?` - how far a noise of loudness 1 carries (m); louder noises carry proportionally farther Default 10.
- `memory`: `number?` - seconds a heard position stays in `heard()` Default 6.

### `SeparationSpec` (type)

```luau
type SeparationSpec = { radius: number?, strength: number?, }
```

- `radius`: `number?` - groups push each other apart inside this distance (m) Default 1.2.
- `strength`: `number?` - how hard the push is (0 = none) Default 1.


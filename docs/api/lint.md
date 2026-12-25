# Lint (spark lint)

> Static warnings for code that compiles but does nothing: key/action mix-ups, use after destroy, noisy light without TAA and more.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Lint (spark lint)

```
spark lint path/to/game [--json]
```

`spark lint` reads the game without running it and reports the traps an agent falls into: code that compiles and starts
but does nothing, or does less than it looks like. Every finding has a stable `SPK-11xx` code, the file and line, what is
wrong, and a one-line `fix`:

```json
{"command":"lint","ok":true,"warnings":1,"files":3,"findings":[{"code":"SPK-1105","file":"src/controls.luau","line":12,"message":"input.pressed(\"jump\"): 'jump' is a bound action, not a key, so this is always false","fix":"use `input.action_pressed(\"jump\")` (actions: input.action, action_pressed, action_released, strength)"}]}
```

Findings are warnings: the exit code is `0` and `ok` stays `true` even when the list is not empty. `spark check` runs
the same scan and prints each finding as a note (`lint: file:line: CODE message (fix: ...)`), so the usual loop needs no
extra command.

| code | what it finds | the fix |
|---|---|---|
| `SPK-1105` | an action name bound with `input.bind` is passed to `input.pressed`, `input.down`, `input.released` or `input.repeated`, which take a raw key | use `input.action_pressed`, `input.action`, `input.action_released` or `input.strength` |
| `SPK-1106` | a handle is used after `destroy()` without an `exists()` guard | guard with `obj:exists()`, or clear the handle |
| `SPK-1107` | `game.toml` has no `spark = "..."` line | add the engine version the game was written for |
| `SPK-1108` | `graphics.ssgi`, `graphics.rt_gi` or `graphics.volumetric_light` is on while `graphics.taa` is off | set `graphics.taa = true` |
| `SPK-1109` | a `decals.add` box has depth 0, so it contains no surface | give `size` a depth above 0 |
| `SPK-1110` | an orbit rig (`mode = "orbit"`) sets `damping`, `look_damping` or `look_ahead` | smooth the target yourself, or use `mode = "follow"` |
| `SPK-1111` | a joint or vehicle is attached to an object spawned without a `body` | pass `body = "static"` or a dynamic BodySpec to `spawn`, or call `obj:add_body` first |
| `SPK-1112` | an asset path differs from the file on disk only in letter case | write the path exactly as the file is named |
| `SPK-1113` | a script, scene, prefab or `game.toml` is not UTF-8 or cannot be opened, so nothing in it was checked | save it as UTF-8, or make it readable |

The scan is deliberately conservative. An action name built at run time, a handle passed to another function, a path
from save data and a `spawn` whose props come from a variable are left alone: a finding names real code, so a clean
report is not proof that every rule holds. Asset case is checked in `.luau`, `.scene`, `.prefab` and `game.toml` strings
that look like a relative path with an asset extension. The MCP server offers the same scan as `spark_lint`.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.


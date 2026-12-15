# Moving a strict Luau game between the 1.0 previews

The [comparison record](luau-preview-migration.json) covers the exact declarations in `243a1f0` (the
previous `main`) and `18fceb8`. The latter CLI reported **67 additions, 5 breaking reads and 6 changes
for review**. `spark api compat` exits **1**, not 0. This record is evidence, not an exception to compatibility checks.

## Release boundary

The older changelog called 1.0 the first stable line, while the README described an unpublished
desktop preview. No public 1.0 tag or release was present when this comparison was recorded. A
`1.0.0` version string alone does not establish a stable release or make these previews compatible.

The 1.x guarantee applies from the first **published stable** 1.x release. Before that release, review
the changes below and explicitly select and preserve its exact declarations. After publication, compare
against the stable contract as well as the pull request base. A breaking Luau API change then requires
a new major version. Do not silently advance a baseline, discard review items or count this comparison
as passing. This note does not choose a tag or approve a release.

## Migrate a game

1. Back up the game, including its **old** `docs/spark.d.luau`. In the game folder, use the candidate
   executable to run `spark api compat docs/spark.d.luau --json` **before** `spark docs .`.
2. Inspect your actual result. The two preview hashes in the record may differ from your installed copy.
   A successful `spark check . --types` against old definitions does not establish compatibility.
3. Refresh with `spark docs .`, adapt the game, then run `spark check . --types` and play the affected
   scenes. Keep the backup until both the analyzer and the game agree.

**Five nullable reads.** With no 3D body, `obj.mass`, `obj.layer` and `obj.gravity_scale` are absent.
Automatic mass is also absent even with a body. Point lights have neither `angle` nor `softness`.
Guard a local copy before using it. Do not substitute zero for an unknown mass or a default spot angle
for a point light. Only assert a value when the game requires it.

**Six review items.** For `SpawnProps.body`, use `true`, a body type or a spec; omit the key when disabled.
Branch instead of passing a boolean variable to `obj:add_body`. Remove an existing body explicitly.
A numeric array is still a valid `SpawnProps.data` input, but `obj.data` reads named channels, not array
indices. Within `SpawnProps.light` use `LightOptions`; put the transform and name on the object.
`save.delete(key)` returns a boolean. Existing statement calls may ignore it.

Here is a disposable `main.luau` for `spark check . --types --frames 1`. Its assertions check the
runtime contract, including automatic mass, rather than casting away optional types.

```luau
--!strict
local function setBody(obj: Object, enabled: boolean)
    if enabled then
        if obj.body == nil then obj:add_body() end
    elseif obj.body ~= nil then
        obj:remove_body()
    end
end

function start()
    local channels: { number } = { 1, 2, 3, 4 }
    local lamp: LightOptions = { type = "spot", angle = 60, softness = 0.25 }
    local props: SpawnProps = { body = true, data = channels, light = lamp, position = vec3(3, 1, 0) }
    local obj = spawn(Mesh.cube(), nil, props)
    local data = obj.data
    assert(data.x == channels[1] and data.y == 2 and data.z == 3 and data.w == 4)
    local spot = assert(obj.light)
    assert(math.abs(assert(spot.angle) - 60) < 0.001 and spot.softness == 0.25)
    local point = assert(light().light)
    assert(point.angle == nil and point.softness == nil)

    assert(obj.body ~= nil and obj.mass == nil)
    setBody(obj, false)
    assert(obj.mass == nil and obj.layer == nil and obj.gravity_scale == nil)
    setBody(obj, true)
    assert(obj.layer == "default" and obj.gravity_scale == 1 and obj.mass == nil)
    obj.mass = 2
    local explicit: number = assert(obj.mass)
    assert(explicit == 2)

    save.set("sample.unlocked", true)
    local removed: boolean = save.delete("sample.unlocked")
    assert(removed and not save.delete("sample.unlocked"))
end
```

The installed CLI check (`tools/e2e/typecheck.py` in the [exported workspace](../dev/RELEASING.md#offline-check-kit)) also exercises these cases. On the `18fceb8`
Windows CLI with luau-lsp 1.70.1, the example above completed one frame with no diagnostics.

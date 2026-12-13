"""Installed-CLI acceptance for `spark check --types`: the pinned analyzer catches what names cannot."""

import json
import os
import subprocess
import sys
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check(spark, work, analyzer):
    analyzer = Path(analyzer).resolve()
    env = os.environ.copy()
    env["PATH"] = str(analyzer.parent) + os.pathsep + env.get("PATH", "")

    def run(*argv, code=0, env=env, cwd=work):
        proc = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, encoding="utf-8", errors="replace", timeout=60)
        require(proc.returncode == code,
                f"{subprocess.list2cmdline(argv)}: wanted {code}, got {proc.returncode}\n{proc.stdout}\n{proc.stderr}")
        return proc

    game = work / "type game"
    run(spark, "new", game, "--template", "empty")

    # Both files are valid names and valid runtime code, so the static and startup checks pass. Only the
    # type checker knows that `pressed` wants a Key, not any string, and that a Color is not a number.
    # `Key` and `ParticleSpec` are exported aliases: a game can annotate them, and a wrong value is caught.
    broken = """--!strict
local key: Key = "nope"
local spec: ParticleSpec = { rate = "fast" }
local c: Color = 5
local s = "space"
if false and input.pressed(s) then end
local function unsafeReads(obj: Object, lamp: LightRef)
    local mass: number = obj.mass
    local layer: string = obj.layer
    local scale: number = obj.gravity_scale
    local angle: number = lamp.angle
    local softness: number = lamp.softness
end
function update(dt) end
"""
    (game / "main.luau").write_text(broken, encoding="utf-8")
    # A module under a directory containing .luau must not lose its diagnostic
    # just because the analyzer also reported a problem in main.luau.
    module = game / "src" / "widgets.luau" / "buttons.luau"
    module.parent.mkdir(parents=True, exist_ok=True)
    module.write_text('--!strict\nlocal size: number = "wrong"\nreturn size\n', encoding="utf-8")

    plain = json.loads(run(spark, "check", game, "--frames", "0", "--json", code=0).stdout)
    require(plain["ok"] is True, f"the static check already failed: {plain}")

    bad = json.loads(run(spark, "check", game, "--types", "--frames", "0", "--json", code=1).stdout)
    require(bad["ok"] is False, f"the type checker accepted a broken game: {bad}")
    types = bad["types"]
    require(types["requested"] is True and types["ran"] is True and types["tool"] == "luau-lsp",
            f"the report does not say which analysis ran: {types}")
    require(types["version"], f"the analyzer version is missing: {types}")
    # Match each diagnostic to its expression: a number error elsewhere is not evidence that
    # the analyzer caught the bad particle option, or that it knows a body field can be nil.
    for expr, detail in [("local key:", "Expected this to be"), ("local spec:", "ParticleSpec"),
                         ("local c:", "Color"), ("input.pressed", "string"),
                         ("obj.mass", "number?"), ("obj.layer", "string?"), ("obj.gravity_scale", "number?"),
                         ("lamp.angle", "number?"), ("lamp.softness", "number?")]:
        line = next(i for i, text in enumerate(broken.splitlines(), 1) if expr in text)
        require(any(e["code"] == "SPK-1101" and e["file"] == "main.luau" and e["line"] == line and detail in e["message"]
                    for e in bad["errors"]),
                f"expected {detail} diagnostic for {expr}: {bad}")
    require(any(e["code"] == "SPK-1101" and e["file"] == module.relative_to(game).as_posix() and e["line"] == 2
                for e in bad["errors"]), f"the nested module lost its own diagnostic: {bad}")

    clean = """--!strict
local key: Key = "space"
if input.pressed(key) then end
local spec: ParticleSpec = { rate = 1, ["local"] = true }
local _ = spec
local c: Color = Color.rgb(1, 0, 0)
local _ = c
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
    on("pass", function() end)
    once("pass", function() return false, true end)
    obj:on("reply", function() end)
    obj:once("reply", function() return true, false end)
    assert(not emit("pass") and obj:emit("reply") and not obj:emit("reply"))
    assert(obj.body ~= nil and obj.mass == nil)
    setBody(obj, false)
    assert(obj.mass == nil and obj.layer == nil and obj.gravity_scale == nil)
    setBody(obj, true)
    assert(obj.mass == nil and obj.layer == "default" and obj.gravity_scale == 1)
    obj.mass = 2
    local mass: number = assert(obj.mass)
    local layer: string = assert(obj.layer)
    local scale: number = assert(obj.gravity_scale)
    assert(mass * scale == 2 and layer == "default")
    local point = assert(light().light)
    assert(point.angle == nil and point.softness == nil)
    local spot = assert(obj.light)
    assert(math.abs(assert(spot.angle) - 60) < 0.001 and spot.softness == 0.25)
    save.set("sample.unlocked", true)
    local removed: boolean = save.delete("sample.unlocked")
    assert(removed and not save.delete("sample.unlocked"))
end
function update(dt) end
"""
    (game / "main.luau").write_text(clean, encoding="utf-8")
    module.write_text("--!strict\nreturn 42\n", encoding="utf-8")
    good = json.loads(run(spark, "check", "main.luau", "--types", "--frames", "1", "--json", cwd=game).stdout)
    require(good["ok"] is True and good["types"]["ran"] is True and good["frames"] == 1,
            f"the typed game did not run: {good}")

    # A missing analyzer is an error, never a silent green check.
    empty = work / "no-analyzer"
    empty.mkdir(exist_ok=True)
    missing = json.loads(run(spark, "check", game, "--types", "--frames", "0", "--json", code=1,
                             env={**env, "PATH": str(empty)}).stdout)
    require(missing["types"]["ran"] is False, f"a missing analyzer reported a run: {missing}")
    require(any("luau-lsp" in error["message"] for error in missing["errors"]),
            f"a missing analyzer was not an error: {missing}")


if __name__ == "__main__":
    check(sys.argv[1], Path(sys.argv[2]), sys.argv[3])

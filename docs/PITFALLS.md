# Pitfalls when an AI makes a game with Spark

These are the seven traps that cost an agent the most time when it builds a game with Spark: each one compiles, looks
right, and fails later — on a frame no scenario reached, in a test that matched the wrong text, or against a save file
that does not exist. Every entry gives the wrong thing, the reason it looked correct, code that works, and the command
that proves the difference. Each claim is checkable on this engine with `spark check . --json`, `spark test . --json`,
`spark api search <word>` and `spark schema`.

## A property-name typo is runtime-only

**What goes wrong** Unknown keys are checked where they are read, never when the module compiles, so a game loads, runs,
and fails on the frame that reaches the line:

```lua
spawn(Mesh.cube(), "red", { colour = "#ffcc00" })   -- main.luau:12
```

```text
unknown property 'colour' (did you mean 'color'?) (allowed: name, visible, position, rotation, scale, color, data, blend,
double_sided, cast_shadow, pbr, metallic, roughness, emissive, alpha_cutoff, parent, shader, lod, normal_map, orm_map,
emissive_map, body, body2d, light)
```

**Why it looks right** Luau accepts any table key, and `spark check` compiles every `.luau` file before it runs a single
frame, so a green check reads as "the name is correct".

**The right way** Take the name from the schema, and note that a field write reports the other code:

```lua
local crate = spawn(Mesh.cube(), "red", { color = "#ffcc00", position = vec3(0, 0.5, 0) })
crate.visible = true      -- an object field typo is SPK-1004; a props-table typo is SPK-1000
```

**How to see it**

```sh
spark check . --frames 0 --json   # ok:true, "profile":"startup" — only start() ran, the typo was never executed
spark check . --json              # an error at main.luau:12 with "code":"SPK-1000"; the profile becomes "frames"
spark schema                      # every real property name, with its type, unit and default
```

A typo behind `input.pressed` survives even 60 frames of `spark check` (a check run has no player input); the scenario
that presses the key in `spark test` is what reaches it. `spark check . --json --types` catches the field form
statically when luau-lsp is installed.

## A draw game has no objects for test.find

**What goes wrong** A game drawn with the canvas API spawns no objects, so `test.find` matches nothing and the scenario
fails after 5 s of game time:

```lua
local player = test.find("player")   -- test failed: timed out after 5 s waiting for object 'player'
```

**Why it looks right** `test.find` opens every 3D example, and a 2D game still has a "player" — but it is a Lua table in
the game's own state, and UI widgets are not objects either (they are reachable through `test.widgets()`).

**The right way** Assert what the canvas produced and what the game keeps in its globals:

```lua
test.expect(test.sees("Coins: 0"))          -- a string the canvas drew
test.hold("d", 0.5)
test.frames(1)                              -- sees() reads the last finished frame
test.snapshot("hud", { coins = coins })     -- the camera plus your own state (a global, not a local)
```

Pixels are not available to `spark test` (it needs no GPU) and there is no `test.screenshot`: render a frame with
`spark screenshot` and open the file.

**How to see it**

```sh
spark check . --json                             # "objects":0 for a game that only draws
spark test . --json                              # the find-based scenario reports the timeout above
spark screenshot . --frames 90 --out shot.png    # the picture itself (needs a GPU or software Vulkan)
```

## The template already did the work

**What goes wrong** `spark new` ships a working game and a scenario test for it, so a fresh project is green before the
agent writes a line, and benchmark tasks can be satisfied by code that already exists: `--template 2d` writes a coin
collector that draws `Coins: N` and asserts that HUD in `tests/template_smoke.luau`.

```sh
spark new probe --template 2d     # a working game plus a passing scenario, before any edit
```

**Why it looks right** The output says PASS, the game runs, and the HUD is on screen; nothing in the transcript
distinguishes "the template works" from "the work works".

**The right way** Know the starting point, then replace its evidence:

```sh
spark new mygame --template empty   # a skeleton: no scenario test and no src/ modules to inherit
```

```lua
-- after replacing main.luau: rewrite or delete tests/template_smoke.luau (it asserts the old HUD),
-- then one scenario per mechanic you added
test.step("level 2 opens the gate")
test.wait_text("Level 2")
```

**How to see it**

```sh
spark new probe --template 2d
spark test probe --json     # PASS with no edit: the template's own test
spark test probe2 --json    # after --template empty: no tests to inherit
```

Run `spark new --list-templates` to see the names supported by the installed engine. Read the generated test before
writing yours: if your new mechanic breaks, that test may still pass.

## A passing scenario does not prove that a save survived a restart

**What goes wrong** `spark test`, `spark check` and `spark inspect` use a memory store. A direct headless run also
does this by default. `restart()` reuses that slot, but a second process starts empty and the player's file on disk is neither read nor written.

```lua
save.set("volume", 0.8)
test.eq(save.get("volume"), 0.8)   -- green, and gone when the process ends
```

**Why it looks right** The API behaves normally inside one run, and the docs describe a real file
(`%APPDATA%/SparkGames/<title>/save.json` on Windows), so a passing round trip reads as persistence.

**The right way** Run the player twice with the same disposable `--save-file` outside the game. A minimal example
in a scratch game's `main.luau`:

```lua
function start()
    local visits = save.get("visits", 0) + 1
    print("Visits", visits)
    save.set("visits", visits)  -- flushed at frame end and on exit
end
```

**How to see it**

```sh
spark . --headless --frames 2 --save-file ../scratch-slot.json  # Visits 1 with a fresh slot
spark . --headless --frames 2 --save-file ../scratch-slot.json  # Visits 2
```

Choose an unused path. `save.path()` is `nil` for the memory store, not for the explicit slot. The same option
works on the packed player. Each slot has a separate `.storage` directory.

Per-platform paths are in [Saving](api/save-misc.md); scenario runs also never touch a player's saves.

## test.wait_text matches substrings

**What goes wrong** `test.wait_text` and `test.expect_text` pass when the string appears anywhere in any drawn text, so a
short assertion is satisfied early and by the wrong label:

```lua
test.wait_text("Play")     -- green on the menu's "Play" button, and on a HUD that says "Playing"
```

It is a plain substring search (`string.find(text, s, true)`), not a Lua pattern: `test.wait_text("Play%d+")` never
matches.

**Why it looks right** Substring matching is forgiving about numbers and reads as "the screen shows it", so it looks
like the convenient check for a HUD.

**The right way** Assert the whole label, or compare the drawn lines exactly:

```lua
test.wait_until(function() return test.sees_exact("Playing") end, 2, "expected the Playing screen")
test.expect(not test.sees_exact("Play"), "the menu should be closed")
```

**How to see it**

```sh
spark test . --json    # green with the short assertion while the game is still on the menu
```

The specific form is the useful failure: `test failed: text "Playing" is not on screen (drawn: Menu | Play | Quit)`
lists every string the game drew, which is also how you find the real label.

## test.click_widget does not wait a frame

**What goes wrong** The button's reaction is drawn one frame after the click, so an assertion on the next line reads the
frame before it took effect:

```lua
test.click_widget("start")
test.expect_text("Playing")    -- test failed: text "Playing" is not on screen (drawn: Menu | Start)
```

**Why it looks right** `test.click_widget` already advances frames (mouse move, press, release), so it looks like it
waited for the click — it waited for the input, not for the render that reacts to it.

**The right way** Wait for the state, or for the exact frame when the frame matters:

```lua
test.click_widget("start")
test.wait_text("Playing")      -- the shortest reliable check

test.click_widget("start")
test.frames(2)                 -- the frame the click changed
test.expect_text("Playing")
```

**How to see it**

```sh
spark test . --json    # FAIL ... text "Playing" is not on screen, then PASS after wait_text
spark logs .           # after a windowed run: error.log, if the click path also errored
```

A UI click is a press and a release in different frames, and the release is reported while `render()` runs — see
[the tooling page](api/tooling.md).

## pad: is a bind string, not a key

**What goes wrong** The keyboard functions take keyboard keys, so a gamepad button written the way the binding docs spell
it is rejected where it is read (code `SPK-1000`):

```lua
if input.down("pad:a") then jump() end      -- unknown key 'pad:a' (keys: a-z, 0-9, ...)
if input.pressed("pad_a") then jump() end   -- unknown key 'pad_a' (keys: a-z, 0-9, ...)
```

`pad:` is a *binding* string: it belongs inside `input.bind` and the action functions, and `input.captured()` returns
it as `"pad:x"`.

**Why it looks right** `"pad:a"` is the string the controls documentation shows, so it reads as the name of a key rather
than the name of a binding.

**The right way** Poll the pad with the pad functions, or bind it once and read the action:

```lua
if input.pad_down("a") then jump() end
if input.pad_pressed("a") then jump() end
local x, y = input.pad_stick("left")

input.bind({ jump = { "space", "pad:a" }, right = { "d", "pad:left_x+" } })
if input.action_pressed("jump") then jump() end
```

Button names are the Xbox layout (`a b x y lb rb lt rt back start lstick rstick up down left right`); a bare axis is an
error (`pad:left_x` needs a direction, `pad:left_x+` is valid).

**How to see it**

```sh
spark api search pad_down    # input.pad_down / pad_pressed / pad_released / pad_axis / pad_stick
spark api search bind        # the binding strings that do accept pad:
spark check . --json         # "unknown key 'pad:a'" in errors when the line runs
```

Gamepad details are in [Input and audio](api/input-audio.md).
In a scenario use `test.tap_pad("a")` for a button or `test.pad_axis("left_x", 1)` for a stick.
Advance the game with `test.frames(1)` after setting an axis, then return it to zero when done.

## The loop that avoids all of this

```sh
spark new mygame --template empty     # or the genre template the task names, knowing what it already does
# edit main.luau and src/*.luau
spark check . --json                  # compiles every file, runs 60 frames, no player input
spark check . --frames 0 --json       # optional: startup only, to separate start() errors from gameplay ones
spark test . --json                   # your scenarios: drive the input, assert an outcome or a drawn label
spark screenshot . --frames 120 --out shot.png
# open shot.png and look at it
spark build .
```

Read [the game guide](AI_GUIDE.md) for the workflow, [the tooling page](api/tooling.md) for scenario tests and
`spark diagnose`, and [the MCP server](MCP.md) when you drive the engine through `spark mcp` instead of the CLI.

## One-screen checklist

| Symptom | The check that shows it |
|---|---|
| A wrong property name | `spark check . --json` with `--frames 0` first, then `spark schema` |
| `test.find` fails on a 2D or UI game | `spark check . --json` shows `"objects":0`; assert with `test.sees`/`test.texts` |
| A passing test proves nothing | `spark new` template already ships one: `spark test <probe> --json` |
| Saved settings vanish between runs | Launch twice with the same temporary `--save-file` |
| A HUD/wait check passes too early | `test.wait_text` is a substring: use `test.sees_exact` for the whole label |
| A UI click assertion fails | add `test.wait_text(...)` or `test.frames(2)` |
| A gamepad key is unknown | `input.pad_down("a")`, and `pad:a` only inside `input.bind` |

# Spark game recipes

For the basic edit and test loop, see [Build a game with Spark](AI_GUIDE.md).

## Runnable examples

Each block marked `-- recipe:` is a complete `main.luau` exercised by the engine tests.

### Character with jump (third person)

```lua
-- recipe: character
local hero, vy, grounded = nil, 0, false

function start()
    input.bind({ left = { "a", "pad:left_x-" }, right = { "d", "pad:left_x+" }, forward = { "w", "pad:left_y+" },
        back = { "s", "pad:left_y-" }, jump = { "space", "pad:a" } })
    sun(vec3(-0.5, -1, -0.3))
    ambient("#4a5068")
    background("#9cc8f0")
    spawn(Mesh.box(40, 1, 40), "#5a8f4e", { position = vec3(0, -0.5, 0), body = "static" })
    spawn(Mesh.box(3, 1, 3), "#c8873a", { position = vec3(4, 0.5, -4), body = "static" })
    hero = spawn(Mesh.cylinder(0.4, 1.8), "#e04848", { name = "hero", position = vec3(0, 0.95, 0),
        body = { type = "kinematic", shape = "capsule", radius = 0.4, height = 1.8 } })
end

function update(dt)
    local wish = vec3(input.axis("left", "right"), 0, input.axis("forward", "back"))
    if length(wish) > 1 then wish = normalize(wish) end
    vy = if grounded then (if input.action_pressed("jump") then 6 else -1) else vy - 15 * dt
    local _, on_ground = hero:move((wish * 5 + vec3(0, vy, 0)) * dt)
    grounded = on_ground
    if hero.y < -20 then hero.position, vy = vec3(0, 2, 0), 0 end
end

function late_update(dt)
    camera.position = hero.position + vec3(0, 5, 9)
    camera:look_at(hero)
end
```

### Enemies that walk to the player

```lua
-- recipe: enemies
local player, enemies = nil, {}

function start()
    spawn(Mesh.box(30, 1, 30), "gray", { position = vec3(0, -0.5, 0), body = { type = "static", layer = "level" } })
    spawn(Mesh.box(8, 2, 1), "brown", { position = vec3(0, 1, 0), body = { type = "static", layer = "level" } })
    player = spawn(Mesh.cylinder(0.4, 1.8), "blue", { name = "player", position = vec3(0, 0.95, 6) })
    camera.position = vec3(0, 18, 14)
    camera:look_at(vec3(0, 0, 0))
    sun(vec3(-0.5, -1, -0.3))
    wait_frames(2)
    nav.bake({ min = vec3(-15, -1, -15), max = vec3(15, 4, 15), radius = 0.45, layers = "level" })
    for i = 1, 3 do
        enemies[i] = spawn(Mesh.cylinder(0.4, 1.8), "red", { name = "enemy", position = vec3(i * 3 - 6, 0.95, -8),
            body = { type = "kinematic", shape = "capsule", radius = 0.4, height = 1.8, layer = "enemy" } })
    end
    every(0.3, function()
        for _, e in enemies do nav.go(e, player, { speed = 2.5 }) end
    end)
end
```

### Menu, pause and saved settings

```lua
-- recipe: menu
local open, volume = true, 0.8

function start()
    volume = save.get("volume", 0.8)
    ui.navigation(true)
end

function update()
    if input.pressed("escape") then open = not open end
    time.scale = if open then 0 else 1
end

function render()
    if not open then return end
    local w, h = 300, 180
    local x, y = (screen.width - w) / 2, (screen.height - h) / 2
    ui.panel(x, y, w, h)
    local rows = ui.split(x + 20, y + 20, w - 40, h - 40, "column", { 40, 40, "*" }, 10)
    if ui.button("play", rows[1].x, rows[1].y, rows[1].w, rows[1].h, "Play") then open = false end
    local v = ui.slider("volume", rows[2].x, rows[2].y + 10, rows[2].w, 20, volume)
    if v ~= volume then
        volume = v
        sound.volume = v
        save.set("volume", v)
    end
    ui.label(rows[3].x, rows[3].y, "Volume " .. math.floor(volume * 100))
end
```

### Pick-ups, effects and score

```lua
-- recipe: pickups
local score = 0

local function coin(at)
    local c = spawn(Mesh.cylinder(0.3, 0.1), "yellow", { name = "coin", position = at, body = { type = "static", sensor = true } })
    c:on("collision", function(other)
        if other.name ~= "ball" then return end
        score += 1
        local fx = group({ position = at })
        fx:particles({ rate = 0, life = 0.5, speed = { 1, 3 }, spread = math.pi, size = { 0.15, 0 }, blend = "additive" }):burst(20)
        after(1, function() fx:destroy() end)
        c:destroy()
    end)
end

function start()
    sun(vec3(-0.5, -1, -0.3))
    camera.position = vec3(0, 3, 8)
    spawn(Mesh.plane(20), "gray", { body = "static" })
    coin(vec3(0, 1, 0))
    spawn(Mesh.sphere(0.3), "white", { name = "ball", position = vec3(0, 4, 0), body = "dynamic" })
end

function render()
    draw.text("Score: " .. score, 20, 20, { size = 32, shadow = true })
end
```

### A 2D platformer (physics2d)

2D games use their own solver and draw everything themselves: `body2d` sits on invisible `group`s, movement runs in
`fixed_update`, and `render` draws with `draw.*` in virtual pixels (Y points **down**). The player is a **kinematic**
body because `move2d` needs one - a body the solver should throw around (a crate, a falling ball) is `dynamic` and is
moved with `velocity2d` or an impulse. The floor and the goal are static; a static `sensor` never pushes, it only
reports `collision2d`, which is how the level ends.

```lua
-- recipe: platformer2d
local SPEED, JUMP, GRAVITY = 300, 700, 1800
local player, goal, ledge
local vy = 0
grounded, finished = false, false      -- global: the scenario test reads them

function start()
    input.bind({ left = { "a", "left" }, right = { "d", "right" }, jump = { "space", "w", "up" } })
    physics2d.gravity = vec3(0, GRAVITY, 0)             -- Y down: positive falls
    vy, grounded, finished = 0, false, false
    group({ name = "Floor", position = vec3(640, 650, 0), body2d = {
        type = "static", size = vec3(1280, 40, 0), layer = "level",
    } })
    ledge = group({ name = "Ledge", position = vec3(700, 530, 0), body2d = {
        type = "static", size = vec3(220, 20, 0), layer = "level",
    } })
    player = group({ name = "Player", position = vec3(120, 600, 0), body2d = {
        type = "kinematic", size = vec3(36, 36, 0), layer = "player",
    } })
    goal = group({ name = "Goal", position = vec3(1120, 610, 0), body2d = {
        type = "static", size = vec3(40, 80, 0), layer = "level", sensor = true,
    } })
    goal:on("collision2d", function(other, info)
        if other == player and info.sensor then finished = true end
    end)
end

function fixed_update(dt)
    if finished then return end
    if grounded and input.action_pressed("jump") then vy = -JUMP end
    vy = math.min(vy + GRAVITY * dt, 2200)
    local _, landed = player:move2d(vec3(input.axis("left", "right") * SPEED * dt, vy * dt, 0), { snap = 4 })
    grounded = landed
    if landed then vy = 0 end
    if player.y > 900 then player.position, vy = vec3(120, 600, 0), 0 end
end

function render()
    draw.rect(0, 0, screen.width, screen.height, "#101d37")
    draw.rect(0, 630, screen.width, 40, "#5a8f4e")                       -- the floor's top edge
    draw.rect(ledge.x - 110, ledge.y - 10, 220, 20, "#c8873a")
    draw.rect(player.x - 18, player.y - 18, 36, 36, "#e04848")
    local goal_color = if finished then "#57d68a" else "#ffd34d"
    draw.rect(goal.x - 20, goal.y - 40, 40, 80, goal_color)
    local title = if finished then "Level complete!" else "Run right into the goal"
    draw.text(title, 24, 24, { size = 32, shadow = true })
end
```

`tests/platformer2d.luau` plays it end to end:

```lua
-- tests/platformer2d.luau
local player = test.find("Player")
test.step("the player falls onto the floor")
test.wait_until(function() return grounded end, 2, "land on the floor")
local floor_y = player.y

test.step("space jumps and gravity brings the player back")
test.tap("space")
test.wait(0.25)
test.expect(player.y < floor_y - 80, "the player jumps up, y = " .. player.y)
test.wait(1)
test.expect(math.abs(player.y - floor_y) < 10, "the player lands again, y = " .. player.y)

test.step("running right reaches the goal sensor")
test.hold("d", 4)
test.expect(finished, "the goal sensor ends the level")
test.wait_text("Level complete!")
```

### A scenario test

`tests/jump.luau` for the first recipe:

```lua
local hero = test.find("hero")
test.wait(0.5)
test.step("jump")
local y = hero.y
test.tap("space")
test.wait(0.2)
test.expect(hero.y > y + 0.5, "the hero jumps, y = " .. hero.y)
test.step("walk")
local x = hero.x
test.hold("d", 1)
test.expect(hero.x > x + 3, "the hero walks right")
```

## Common mistakes

- Use `vec3` and `length(v)`. Vector fields are values. Assign `obj.y` or replace `obj.position` to move it.
- Use `obj:children()` and `camera:look_at(p)`. The colon supplies the object to the method.
- Use `obj:move` for a kinematic character. Give dynamic bodies velocity or impulses so physics handles their motion.
- Use `obj:on("collision", fn)` or `on("collision", fn)` from the entry script. See the [event guide](SPARK_API.md#events).
- Schedule waits in an engine `task` or use `after` / `every`. Use `wait_frames` when you need to wait through a game pause.
- Give important objects names so scenarios can find them. Put shared state in a module, and rebuild bindings and runtime resources in `start()` after restart.
- For scene persistence, use asset-backed meshes and textures or supported procedural mesh recipes. Recreate script-owned resources such as particles and joints when loading.

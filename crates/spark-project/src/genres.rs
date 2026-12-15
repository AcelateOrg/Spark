//! Genre starters of `spark new --template`: a platformer, a top-down game, a puzzle, a first-person shooter, a
//! multiplayer game and a desktop application. Each is a small, complete game with a scenario test that passes
//! (`spark check` and `spark test` run on every one of them in the tests of `spark new`).
//!
//! State a test needs to read is global on purpose (`player`, `score`, ...): tests run in the game's VM.

/// `(path, text)` of the game files of a genre; `{TITLE}` is replaced by the caller.
pub(crate) type Files = Vec<(&'static str, &'static str)>;

pub(crate) fn platformer() -> Files {
    vec![("main.luau", PLATFORMER), ("tests/template_smoke.luau", PLATFORMER_TEST), ("README.md", PLATFORMER_GUIDE)]
}

/// Self-contained Tiled source and pixel atlases; the files stay editable in a generated project.
pub(crate) fn platformer_assets(dir: &std::path::Path) -> Result<(), String> {
    use serde_json::json;
    use spark_core::ImageData;

    const COLUMNS: usize = 40;
    const ROWS: usize = 23;
    const TILE: usize = 32;
    let dir = dir.join("assets/terrain");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let map = dir.join("valley.tmj");
    if !map.exists() {
        let mut tiles = vec![0; ROWS * COLUMNS];
        let a = |x, y| y * COLUMNS + x;
        for x in 0..COLUMNS {
            for y in 20..ROWS {
                tiles[a(x, y)] = if y == 20 { 1 } else { 2 };
            }
        }
        for y in 0..20 {
            tiles[a(0, y)] = 2;
            tiles[a(COLUMNS - 1, y)] = 2;
        }
        tiles[a(11, 18)] = 1;
        tiles[a(11, 19)] = 2;
        for x in 20..25 {
            tiles[a(x, 15)] = 1;
        }
        // The second sheet starts at GID 4. These are ordinary paintable cells, not Tiled objects.
        let mut markers = vec![0; ROWS * COLUMNS];
        markers[a(2, 15)] = 4;
        for (x, y) in [(6, 19), (15, 14), (27, 19)] {
            markers[a(x, y)] = 5;
        }
        let props = json!([{"name": "solid", "type": "bool", "value": true}]);
        let json = json!({
            "type": "map", "orientation": "orthogonal", "renderorder": "right-down", "infinite": false,
            "width": COLUMNS, "height": ROWS, "tilewidth": TILE, "tileheight": TILE,
            "layers": [
                {"id": 1, "name": "terrain", "type": "tilelayer", "width": COLUMNS, "height": ROWS, "data": tiles},
                {"id": 2, "name": "markers", "type": "tilelayer", "width": COLUMNS, "height": ROWS, "data": markers,
                    "properties": [{"name": "spark.markers", "type": "bool", "value": true}]}
            ],
            "tilesets": [
                {"firstgid": 1, "name": "Cliffside", "image": "valley.png", "imagewidth": TILE * 3, "imageheight": TILE,
                    "tilewidth": TILE, "tileheight": TILE, "tilecount": 3, "columns": 3,
                    "tiles": [{"id": 0, "properties": props}, {"id": 1, "properties": props}]},
                {"firstgid": 4, "name": "Markers", "image": "markers.png", "imagewidth": TILE * 2, "imageheight": TILE,
                    "tilewidth": TILE, "tileheight": TILE, "tilecount": 2, "columns": 2}
            ]
        });
        let text = serde_json::to_string_pretty(&json).map_err(|e| format!("{}: {e}", map.display()))?;
        std::fs::write(&map, text).map_err(|e| format!("{}: {e}", map.display()))?;
    }
    let atlas = dir.join("valley.png");
    if !atlas.exists() {
        let mut pixels = Vec::with_capacity(TILE * TILE * 12);
        for y in 0..TILE {
            for col in 0..TILE * 3 {
                let (tile, x) = (col / TILE, col % TILE);
                let noise = (x * x + x * 5 + y * 7) % 17;
                let rgba = match tile {
                    0 if y < 4 => [112, 193, 119, 255],
                    0 if y < 7 + (x / 4 + 1) % 4 => [57, 139, 111, 255],
                    0 | 1 if y % 12 == 11 || (x + (y / 12) * 6) % 16 == 0 => [32, 49, 69, 255],
                    0 | 1 if noise < 3 => [67, 93, 114, 255],
                    0 | 1 => [50, 72, 94, 255],
                    // The third brush is decorative; it has no solid property.
                    _ if (26..32).contains(&y) && (x + y) % 9 < y - 24 => [72, 179, 132, 255],
                    _ => [0, 0, 0, 0],
                };
                pixels.extend(rgba);
            }
        }
        ImageData::new((TILE * 3) as u32, TILE as u32, pixels).save_png(&atlas).map_err(|e| format!("{}: {e}", atlas.display()))?;
    }
    // The animation strip contains idle, two strides and a tucked airborne pose.
    // Only the idle frame and a coin go in the marker palette, one icon per actor.
    let runner = dir.join("runner.png");
    let markers = dir.join("markers.png");
    if !runner.exists() || !markers.exists() {
        let mut pixels = Vec::with_capacity(TILE * TILE * 16);
        let mut icons = Vec::with_capacity(TILE * TILE * 8);
        for y in 0..TILE as i32 {
            for col in 0..TILE as i32 * 4 {
                let (frame, x) = (col / TILE as i32, col % TILE as i32);
                let stride = [0, 4, -4, 2][frame as usize];
                let bob = i32::from(frame == 2);
                let foot = |center: i32, raised: bool| (x - center).abs() <= 3 && (y - if raised { 24 } else { 28 }).abs() <= 2;
                let rgba = if (6..26).contains(&x) && (4 + bob..25 + bob).contains(&y) {
                    if (10..26).contains(&x) && (10 + bob..17 + bob).contains(&y) {
                        if x == 21 && (11 + bob..14 + bob).contains(&y) { [222, 255, 255, 255] } else { [21, 59, 82, 255] }
                    } else if (20 + bob..23 + bob).contains(&y) {
                        [245, 162, 71, 255]
                    } else {
                        [103, 229, 224, 255]
                    }
                } else if foot(11 - stride, frame == 2 || frame == 3) {
                    [45, 124, 170, 255]
                } else if foot(21 + stride, frame == 1 || frame == 3) {
                    [85, 186, 222, 255]
                } else {
                    [0, 0, 0, 0]
                };
                pixels.extend(rgba);
                if frame == 0 {
                    icons.extend(rgba);
                }
            }
            for x in 0..TILE as i32 {
                let circle = |cx: i32, cy: i32, r: i32| (x - cx).pow(2) + (y - cy).pow(2) <= r * r;
                icons.extend(if circle(15, 14, 8) {
                    [255, 223, 132, 255]
                } else if circle(16, 16, 12) {
                    [223, 159, 70, 255]
                } else {
                    [0, 0, 0, 0]
                });
            }
        }
        if !runner.exists() {
            ImageData::new((TILE * 4) as u32, TILE as u32, pixels).save_png(&runner).map_err(|e| format!("{}: {e}", runner.display()))?;
        }
        if !markers.exists() {
            ImageData::new((TILE * 2) as u32, TILE as u32, icons).save_png(&markers).map_err(|e| format!("{}: {e}", markers.display()))?;
        }
    }
    Ok(())
}

pub(crate) fn topdown() -> Files {
    vec![("main.luau", TOPDOWN), ("tests/template_smoke.luau", TOPDOWN_TEST)]
}

pub(crate) fn puzzle() -> Files {
    vec![("main.luau", PUZZLE), ("tests/template_smoke.luau", PUZZLE_TEST)]
}

pub(crate) fn fps() -> Files {
    vec![("main.luau", FPS), ("tests/template_smoke.luau", FPS_TEST)]
}

pub(crate) fn multiplayer() -> Files {
    vec![("main.luau", MULTIPLAYER), ("tests/duel.luau", MULTIPLAYER_TEST)]
}

pub(crate) fn app() -> Files {
    vec![("main.luau", APP), ("tests/template_smoke.luau", APP_TEST)]
}

pub(crate) fn racing() -> Files {
    vec![("main.luau", RACING), ("tests/template_smoke.luau", RACING_TEST)]
}

pub(crate) fn thirdperson() -> Files {
    vec![("main.luau", THIRDPERSON), ("tests/template_smoke.luau", THIRDPERSON_TEST)]
}

const PLATFORMER_GUIDE: &str = r#"# {TITLE}

Run `spark .` here. Move with A/D or the left stick, jump with Space or pad A,
pause with Esc or Start. Collect the gold coins. Press R or pad X to restart.

## Move the start or add a coin

1. Open `assets/terrain/valley.tmj` in Spark Editor. Select the **markers** layer.
2. Middle-click the blue runner to pick its brush, right-click to erase the old
   start, then left-click above a platform. Leave one empty cell above the runner.
3. Pick the gold coin on **markers.png** and click another open cell. Or sample
   an existing coin with the middle button. No coins means free play.
4. Save (Ctrl+S) and Play (F5). The icons become a moving runner and pickups.
   To change a platform, switch back to **terrain**. On **valley.png**, grass
   and rock block movement; the small tufts do not.

## How it works

Both layers are regular Tiled tile layers. Keep the 32-pixel grid, layer names
and tile order. The `spark.markers` boolean on **markers** tells Spark not to draw
the icons with the scenery. In `main.luau`, `read_markers` reads each icon once
at startup. Only **terrain** makes walls. The separate `runner.png` holds the
four animation frames, not four different spawns.

`spark test .` plays the original route in `tests/template_smoke.luau`.
When you change the route, adjust its moves and expected score too.
"#;

const PLATFORMER: &str = r##########"-- {TITLE}: a platformer with Tiled terrain and Spark's XY solver.
-- Controls: A/D, arrows or left stick - run; Space or pad A - jump. Esc/Start opens settings.
-- In assets/terrain/valley.tmj paint platforms on terrain, the start and coins on markers.
-- See README.md for the brushes. Save, then Play (F5).
-- Run:   spark .          (saving any file reloads the game instantly)

local JUMP, SPEED = 660, 320
local RUNNER, COIN = 4, 5 -- valley.png has tiles 1 to 3; markers.png has the next two
local BODY = vec3(28, 40, 0)
local map, atlas, coins
local vy, face_left, distance = 0, false, 0
local paused, high_contrast, best = false, false, 0
local motion = { snap = 2 }

-- Spark counts columns and rows from 1. Point at the editor's zero-based cell in errors.
local function cell(col, row)
    return " at valley.tmj cell (" .. (col - 1) .. ", " .. (row - 1) .. ")"
end

local function read_markers(level)
    for _, layer in { "terrain", "markers" } do
        local count = 0
        for _, name in level.layers do
            if name == layer then count += 1 end
        end
        assert(count == 1, "valley.tmj needs exactly one tile layer named " .. layer)
    end

    local start_pos, spots = nil, {}
    local w, h = level.width / level.columns, level.height / level.rows
    for col = 1, level.columns do
        for row = 1, level.rows do
            local ground = level:get(col, row, "terrain")
            if ground == RUNNER or ground == COIN then
                error("Move the icon from terrain to markers" .. cell(col, row))
            end
            local id = level:get(col, row, "markers")
            if id == 0 then continue end
            local at = cell(col, row)
            assert(id == RUNNER or id == COIN, "Use the markers.png brushes on markers" .. at)
            assert(not level:solid(col, row), "Move the icon out of the wall" .. at)
            local x = (col - 0.5) * w
            if id == RUNNER then
                assert(not start_pos, "Erase the extra runner on markers" .. at)
                assert(row > 1 and not level:solid(col, row - 1), "Leave room above the runner" .. at)
                -- Align the feet to the cell bottom, so a start just above a floor is safe.
                start_pos = vec3(x, row * h - BODY.y / 2, 0)
            else
                table.insert(spots, vec3(x, (row - 0.5) * h, 0))
            end
        end
    end
    assert(start_pos, "Paint one blue runner on the markers layer of valley.tmj")
    return start_pos, spots
end

function start()
    input.bind({
        left = { "a", "left", "pad:left_x-", "pad:left" },
        right = { "d", "right", "pad:left_x+", "pad:right" },
        jump = { "space", "w", "up", "pad:a" },
        pause = { "escape", "pad:start" },
        contrast = { "c", "pad:y" },
        retry = { "r", "pad:x" },
    })
    high_contrast = save.get("high_contrast", false)
    best = save.get("best_coins", 0)
    physics2d.gravity = vec3(0, 1400, 0) -- world units are virtual pixels in this game
    map = Tilemap.load("assets/terrain/valley.tmj")
    local start_pos, spots = read_markers(map)
    atlas = Texture.load("assets/terrain/runner.png")
    local ground = group({ name = "Cliffside terrain" })
    map:collide2d(ground, { layer = "terrain", collision_layer = "terrain" })

    -- Named and global so the scenario can observe the real scene object.
    player = group({ name = "Runner", position = start_pos, body2d = {
        type = "kinematic", size = BODY, layer = "player",
    } })
    collected, grounded = 0, false
    coins = {}
    for i, p in spots do
        local coin = group({ name = "Coin " .. i, position = p, body2d = {
            type = "static", shape = "circle", radius = 12, layer = "pickup", sensor = true,
        } })
        coins[i] = coin
        coin:on("collision2d", function(other, info)
            if other == player and info.sensor and coin:exists() then
                collected += 1
                if collected > best then
                    best = collected
                    save.set("best_coins", best)
                end
                coin:destroy()
            end
        end)
    end
end

local function toggle_contrast()
    high_contrast = not high_contrast
    save.set("high_contrast", high_contrast)
end

function update()
    if input.action_pressed("pause") then paused = not paused end
    if paused and input.action_pressed("contrast") then toggle_contrast() end
    if paused and input.pressed("enter") then paused = false end
    if input.action_pressed("retry") then restart() end
end

function fixed_update(dt)
    if paused then return end
    local dir = input.axis("left", "right")
    if dir ~= 0 then face_left = dir < 0 end
    if input.action_pressed("jump") and grounded then vy = -JUMP end
    vy += physics2d.gravity.y * dt
    local dy = vy * dt
    local moved, landed = player:move2d(vec3(dir * SPEED * dt, dy, 0), motion)
    if landed and math.abs(moved.x) > 0.01 then distance += math.abs(moved.x) else distance = 0 end
    grounded = landed
    if grounded or (dy < 0 and moved.y > dy + 0.2) then vy = 0 end
end

-- Follow the runner on large maps, centre smaller maps inside the view.
local function camera_center(position, level_size, view_size)
    if view_size >= level_size then return level_size / 2 end
    return math.clamp(position, view_size / 2, level_size - view_size / 2)
end

function render()
    draw.layer("scene")
    -- Paint the sky across the whole window, independent of the map size.
    local w, h = screen.width, screen.height
    draw.rect(0, 0, w, h, high_contrast and "#040816" or "#101d37")
    draw.circle(w * 0.83, h * 0.26, 75, "#325782")
    draw.circle(w * 0.83, h * 0.26, 58, "#6ba1bc")
    draw.polygon({ 0, h, w * 0.20, h * 0.57, w * 0.38, h }, "#1e3554")
    draw.polygon({ w * 0.14, h, w * 0.45, h * 0.46, w * 0.70, h }, "#223e5b")
    draw.polygon({ w * 0.49, h, w * 0.77, h * 0.54, w, h * 0.88, w, h }, "#1e3554")

    -- Narrow views follow the player. On wide docks keep the whole level
    -- centred. The markers layer is data, not a second copy of the sprites.
    draw.push()
    draw.pixel_camera(camera_center(player.x, map.width, w), camera_center(player.y, map.height, h))
    draw.tilemap(map, 0, 0)
    for _, coin in coins do
        if coin:exists() then
            draw.circle(coin.x, coin.y, 12, "#df9f46")
            draw.circle(coin.x - 1, coin.y - 2, 8, high_contrast and "#ffffff" or "#ffdf84")
        end
    end
    local pose = if not grounded then 3 elseif distance > 0 then 1 + math.floor(distance / 30) % 2 else 0
    draw.sprite(atlas, player.x, player.y, { region = {pose * 32, 0, 32, 32}, w = 44, h = 48, flip_x = face_left })
    draw.pop()
    draw.layer("ui")
    local margin = math.max(0, (w - map.width) / 2) + 40
    local goal = if #coins == 0 then "Free run" else "Coins: " .. collected .. "/" .. #coins
    draw.rect(margin, 32, 208, 58, "#1e3554")
    draw.text(goal, margin + 20, 43, { size = 30 })
    draw.text("Best: " .. best, margin + 230, 48, { size = 24, color = "#ffdf84" })
    draw.text("A/D  Run    SPACE  Jump    ESC  Settings", margin, 106, { size = 20, color = high_contrast and "#ffffff" or "#9fbfdd" })
    if #coins > 0 and collected == #coins then
        draw.text("Cliffside cleared!", screen.width / 2, 160, { size = 48, align = "center", shadow = true })
        draw.text("R / X  Play again", screen.width / 2, 224, { size = 24, align = "center" })
    end
    if paused then
        local x, y = screen.width / 2, screen.height / 2
        draw.rect(0, 0, screen.width, screen.height, "#040816bb")
        ui.panel(x - 190, y - 122, 380, 244)
        draw.text("Paused", x, y - 100, { size = 34, align = "center" })
        local label = high_contrast and "Contrast: high" or "Contrast: normal"
        if ui.button("contrast", x - 154, y - 36, 308, 44, "C / Y    " .. label) then toggle_contrast() end
        if ui.button("resume", x - 154, y + 26, 308, 44, "Esc / Start    Resume") then paused = false end
    end
end
"##########;

const PLATFORMER_TEST: &str = r##########"-- Run: spark test .
-- This route matches the starting valley.tmj. Update it if you repaint the level.
test.step("the markers layer creates the runner and pickups")
test.near(player.x, 80, 0.01)
test.expect(test.find("Coin 3") ~= nil, "the starter has three coin markers")

test.step("the controller lands on the Tiled floor")
test.wait_until(function() return grounded end, 2, "land on the floor")
test.expect(player.y > 618 and player.y < 621, "the player should stand above y=640")

test.step("a sensor counts the first coin; the wall blocks the player and the ray")
test.hold("d", 1.1)
test.eq(collected, 1)
test.expect(player.x > 335 and player.x < 339, "stop at the wall's left face")
local hit = physics2d.raycast(player, vec3(1, 0, 0), 60, {layers = "terrain"})
test.eq(hit.object.name, "Cliffside terrain")
test.expect(math.abs(hit.point.x - 352) < 0.1, "hit the imported cell")

test.step("jump over the wall, collect the high coin and land")
test.tap("space")
test.hold("d", 0.65)
test.expect(player.x > 500 and player.y < 580, "pass the wall in the air")
test.eq(collected, 2)
test.wait_until(function() return grounded end, 2, "land beyond the wall")
test.step("reach the last coin")
test.hold("d", 1.25)
test.eq(collected, 3)
test.eq(save.get("best_coins"), 3)
test.wait_text("Cliffside cleared!")

test.step("pause with a gamepad, change a setting, resume and move")
test.tap_pad("start")
test.wait_text("Paused")
local paused_x = player.x
test.pad_axis("left_x", -1)
test.frames(8)
test.near(player.x, paused_x, 0.01)
test.tap_pad("y")
test.eq(save.get("high_contrast"), true)
test.tap("esc")
test.frames(12)
test.expect(player.x < paused_x - 20, "left stick should move again after resuming")
test.pad_axis("left_x", 0)
test.expect(not test.sees_exact("Paused"))
"##########;

const TOPDOWN: &str = r##########"-- {TITLE}: a top-down shooter drawn with draw.* only.
-- Controls: WASD - move, mouse - aim, left click - shoot. Enemies chase you; touching one costs health.
-- Run:   spark .          (saving any file reloads the game instantly)

local SPEED, BULLET_SPEED, ENEMY_SPEED = 260, 700, 90

-- Global so that tests/*.luau can read them.
player = { x = 640, y = 360, r = 18, hp = 5 }
bullets = {}
enemies = {}
score = 0

local spawn_timer = 0
local spawn_points = { { 40, 40 }, { 1240, 40 }, { 1240, 680 }, { 40, 680 } }
local spawn_index = 0

local function dist2(ax, ay, bx, by)
    return (ax - bx) ^ 2 + (ay - by) ^ 2
end

function update(dt)
    local dx = (input.down("d") and 1 or 0) - (input.down("a") and 1 or 0)
    local dy = (input.down("s") and 1 or 0) - (input.down("w") and 1 or 0)
    local len = math.sqrt(dx * dx + dy * dy)
    if len > 0 then
        player.x = math.clamp(player.x + dx / len * SPEED * dt, 0, screen.width)
        player.y = math.clamp(player.y + dy / len * SPEED * dt, 0, screen.height)
    end

    if input.mouse_pressed("left") then
        local mx, my = input.mouse()
        local ax, ay = mx - player.x, my - player.y
        local al = math.max(math.sqrt(ax * ax + ay * ay), 0.001)
        table.insert(bullets, { x = player.x, y = player.y, vx = ax / al * BULLET_SPEED, vy = ay / al * BULLET_SPEED, life = 1.5 })
    end

    spawn_timer -= dt
    if spawn_timer <= 0 and #enemies < 12 then
        spawn_timer = 1.5
        local p = spawn_points[spawn_index % #spawn_points + 1]
        spawn_index += 1
        table.insert(enemies, { x = p[1], y = p[2], r = 16 })
    end

    for i = #bullets, 1, -1 do
        local b = bullets[i]
        b.x += b.vx * dt
        b.y += b.vy * dt
        b.life -= dt
        local dead = b.life <= 0
        for j = #enemies, 1, -1 do
            local e = enemies[j]
            if dist2(b.x, b.y, e.x, e.y) < (e.r + 4) ^ 2 then
                table.remove(enemies, j)
                score += 1
                dead = true
                break
            end
        end
        if dead then table.remove(bullets, i) end
    end

    for i = #enemies, 1, -1 do
        local e = enemies[i]
        local ex, ey = player.x - e.x, player.y - e.y
        local el = math.max(math.sqrt(ex * ex + ey * ey), 0.001)
        e.x += ex / el * ENEMY_SPEED * dt
        e.y += ey / el * ENEMY_SPEED * dt
        if dist2(e.x, e.y, player.x, player.y) < (e.r + player.r) ^ 2 then
            table.remove(enemies, i)
            player.hp -= 1
        end
    end
    if player.hp <= 0 then restart() end
end

function render()
    for _, e in enemies do draw.circle(e.x, e.y, e.r, "#e05a5a") end
    for _, b in bullets do draw.circle(b.x, b.y, 4, "#ffe08a") end
    draw.circle(player.x, player.y, player.r, "#5ad1ff")
    draw.text("Score: " .. score .. "   HP: " .. player.hp, 20, 20, { size = 30, shadow = true })
end
"##########;

const TOPDOWN_TEST: &str = r##########"-- Scenario test: move, shoot and see the HUD. Run: spark test .
test.step("the HUD shows the score and health")
test.wait_text("Score: 0")

test.step("the player moves")
local x = player.x
test.hold("d", 0.4)
test.expect(player.x > x + 50, "the player should move right")

test.step("a click fires a bullet")
test.mouse(1000, 360)
test.click()
test.frames(2)
test.expect(#bullets > 0, "a bullet should be in the air")
"##########;

const PUZZLE: &str = r##########"-- {TITLE}: a Sokoban puzzle on a grid. Push every box ($) onto a goal (.).
-- Controls: arrows or WASD - move, Z - undo, R - restart the level.
-- Run:   spark .          (saving any file reloads the game instantly)

-- '#' wall, ' ' floor, '.' goal, '$' box, '@' player
local LEVEL = {
    "#########",
    "#   .   #",
    "#   $   #",
    "#   @   #",
    "#########",
}
local CELL = 64

local walls, goals, boxes, px, py, history

local function load_level()
    walls, goals, boxes, history = {}, {}, {}, {}
    for y, row in LEVEL do
        for x = 1, #row do
            local c = string.sub(row, x, x)
            if c == "#" then walls[x .. "," .. y] = true end
            if c == "." then goals[x .. "," .. y] = true end
            if c == "$" then boxes[x .. "," .. y] = true end
            if c == "@" then px, py = x, y end
        end
    end
end

-- Global so that tests/*.luau can read it.
moves = 0
solved = false

local function is_solved()
    for key in goals do
        if not boxes[key] then return false end
    end
    return true
end

local function snapshot()
    local copy = {}
    for k in boxes do copy[k] = true end
    table.insert(history, { px = px, py = py, boxes = copy, moves = moves })
end

local function try_move(dx, dy)
    local nx, ny = px + dx, py + dy
    if walls[nx .. "," .. ny] then return end
    local box = nx .. "," .. ny
    if boxes[box] then
        local bx, by = nx + dx, ny + dy
        local beyond = bx .. "," .. by
        if walls[beyond] or boxes[beyond] then return end
        snapshot()
        boxes[box] = nil
        boxes[beyond] = true
    else
        snapshot()
    end
    px, py = nx, ny
    moves += 1
    solved = is_solved()
end

function start()
    load_level()
    moves, solved = 0, false
end

function update(dt)
    if input.pressed("r") then
        load_level()
        moves, solved = 0, false
        return
    end
    if input.pressed("z") and #history > 0 then
        local h = table.remove(history)
        px, py, boxes, moves = h.px, h.py, h.boxes, h.moves
        solved = is_solved()
        return
    end
    if solved then return end
    if input.pressed("left") or input.pressed("a") then try_move(-1, 0) end
    if input.pressed("right") or input.pressed("d") then try_move(1, 0) end
    if input.pressed("up") or input.pressed("w") then try_move(0, -1) end
    if input.pressed("down") or input.pressed("s") then try_move(0, 1) end
end

function render()
    local ox, oy = 40, 100
    for y, row in LEVEL do
        for x = 1, #row do
            local key = x .. "," .. y
            local rx, ry = ox + (x - 1) * CELL, oy + (y - 1) * CELL
            if walls[key] then
                draw.rect(rx, ry, CELL, CELL, "#555b6e")
            else
                draw.rect(rx, ry, CELL, CELL, "#262a38")
                if goals[key] then draw.circle(rx + CELL / 2, ry + CELL / 2, 10, "#ffd34d") end
            end
            if boxes[key] then draw.rect(rx + 6, ry + 6, CELL - 12, CELL - 12, goals[key] and "#7bd88f" or "#c8873a") end
        end
    end
    draw.rect(ox + (px - 1) * CELL + 12, oy + (py - 1) * CELL + 12, CELL - 24, CELL - 24, "#5ad1ff")
    draw.text("Moves: " .. moves, 40, 30, { size = 30, shadow = true })
    if solved then draw.text("Solved!", 40, 60, { size = 36, color = "#7bd88f", shadow = true }) end
end
"##########;

const PUZZLE_TEST: &str = r##########"-- Scenario test: push the box onto the goal, undo, solve. Run: spark test .
test.step("the level starts unsolved")
test.wait_text("Moves: 0")
test.expect(not solved)

test.step("pushing the box up solves the level")
test.tap("up")
test.frames(2)
test.expect_text("Solved!")
test.eq(moves, 1)

test.step("undo takes the move back")
test.tap("z")
test.frames(2)
test.expect_text("Moves: 0")
test.expect(not solved)
"##########;

const FPS: &str = r##########"-- {TITLE}: a first-person shooter starter with a character controller and raycast targets.
-- Controls: WASD - move, mouse - look, left click - shoot, Escape - free the mouse.
-- Run:   spark .          (saving any file reloads the game instantly)

local SPEED, SENSITIVITY, EYE_OFFSET = 6, 0.0025, 0.8
local MOVE = { step_height = 0, snap = 0.2 }
local player
local fall_speed = 0

-- Global so that tests/*.luau can read them.
yaw, pitch = 0, 0
score = 0
shots = 0
grounded = false

local function aim()
    return vec3(-math.sin(yaw) * math.cos(pitch), math.sin(pitch), -math.cos(yaw) * math.cos(pitch))
end

function start()
    background("#9cc8f0")
    sun(vec3(-0.5, -1, -0.3))
    ambient("#4a5068")
    spawn(Mesh.plane(60), "#5a8f4e", { body = "static" })
    player = group({ name = "Player", position = vec3(0, 1.1, 5), body = {
        type = "kinematic", shape = "capsule", height = 1.8, radius = 0.35,
    } })

    -- One body for the arch, with the same dimensions for the parts you see and the parts you hit.
    local arch = group({ name = "Arch", position = vec3(0, 0, 1) })
    local parts = {
        { size = vec3(0.6, 2.5, 0.6), position = vec3(-2, 1.25, 0) },
        { size = vec3(0.6, 2.5, 0.6), position = vec3(2, 1.25, 0) },
        { size = vec3(4.6, 0.5, 0.6), position = vec3(0, 2.75, 0) },
    }
    for _, part in parts do
        spawn(Mesh.box(part.size.x, part.size.y, part.size.z), "#465874", { parent = arch, position = part.position })
    end
    arch:add_body({ type = "static", colliders = parts })

    for i = -2, 2 do
        spawn(Mesh.cube(), "#e04848", { name = "target", position = vec3(i * 4, 1.5, -12 - math.abs(i) * 2) }):add_body("static")
    end
    camera.position = player.position + vec3(0, EYE_OFFSET, 0)
    input.lock_mouse(true)
end

function fixed_update(dt)
    local forward = vec3(-math.sin(yaw), 0, -math.cos(yaw))
    local right = vec3(math.cos(yaw), 0, -math.sin(yaw))
    local move = vec3(0, 0, 0)
    if input.down("w") then move += forward end
    if input.down("s") then move -= forward end
    if input.down("d") then move += right end
    if input.down("a") then move -= right end
    if length(move) > 0 then move = normalize(move) * SPEED end
    fall_speed = math.max(fall_speed - 20 * dt, -40)
    local _, on_floor = player:move((move + vec3(0, fall_speed, 0)) * dt, MOVE)
    grounded = on_floor
    if grounded then fall_speed = 0 end
end

function update()
    local mx, my = input.mouse_delta()
    yaw -= mx * SENSITIVITY
    pitch = math.clamp(pitch - my * SENSITIVITY, -1.4, 1.4)
    camera.position = player.position + vec3(0, EYE_OFFSET, 0)
    camera:look_at(camera.position + aim())

    if input.pressed("escape") then input.lock_mouse(false) end
    if input.mouse_pressed("left") then
        shots += 1
        local hit = raycast(camera.position, aim(), 100, { ignore = player })
        if hit and hit.object.name == "target" then
            score += 1
            hit.object:destroy()
        end
    end
end

function render()
    local cx, cy = screen.center()
    draw.line(cx - 8, cy, cx + 8, cy, "#ffffff", 2)
    draw.line(cx, cy - 8, cx, cy + 8, "#ffffff", 2)
    draw.text("Targets hit: " .. score .. "   Shots: " .. shots, 20, 20, { size = 28, shadow = true })
end
"##########;

const FPS_TEST: &str = r##########"-- Scenario test: stop at a collider, walk through the opening, and hit a target. Run: spark test .
test.step("the HUD is drawn")
test.wait_text("Targets hit: 0")
test.wait_until(function() return grounded end, 1, "the controller should land on the floor")

local function walk_until(key, reached, goal)
    test.press(key)
    test.wait_until(reached, 1, goal)
    test.release(key)
    test.frames(1)
end

test.step("the arch post stops the player and blocks shots")
walk_until("d", function() return camera.position.x >= 1.95 end, "the player to reach the post's centre line")
test.near(camera.position.x, 2, 0.15, "the player should be lined up with the post")
test.hold("w", 0.95)
test.near(camera.position.z, 1.65, 0.1, "the controller should stop at the post")
local blocked = raycast(camera.position, vec3(0, 0, -1), 30, { ignore = find("Player") })
test.expect(blocked and blocked.object.name == "Arch", "the shot should hit the same solid post")
test.click()
test.frames(2)
test.eq(shots, 1)
test.eq(score, 0)

test.step("the opening stays clear for movement and queries")
walk_until("a", function() return camera.position.x <= 0.1 end, "the player to line up with the opening")
walk_until("w", function() return camera.position.z < -1 end, "the player to pass through the opening")
test.expect(grounded, "the player should stay on the floor")
test.click()
test.frames(2)
test.eq(shots, 2)
test.expect(score == 1, "the centre target should be hit")
"##########;

const MULTIPLAYER: &str = r##########"-- {TITLE}: the host owns the world; each player moves their own replicated cube.
-- One PC: run two copies. H hosts locally, J with an empty address joins this PC.
-- Two PCs: same game.toml title and Spark version. Click Host LAN, then enter the host's IPv4:7777 on the other PC.
-- No window: spark serve . --port 7777 (localhost). Add --public only on a trusted network.
-- spark test . runs a simulated link only. UDP here is for a trusted network, without encryption or a relay.

local PORT = 7777
local SPEED = 5
local LANES = { 0, 2, -2 }
local LIMIT_X, LIMIT_Z = 5.5, 3.5 -- keep the players on the visible part of the floor
local players, occupied = {}, {}
local address, notice = "", ""
local action, session

local function add_player(peer)
    -- A voluntary rejoin gets a new peer number, not another metre of floor. Reuse an empty starting pad.
    local pad = 1
    while occupied[pad] do pad += 1 end
    local i = pad - 1
    local cube = spawn(Mesh.cube(), peer == 1 and "#5ad1ff" or "#ffb347", {
        name = "player" .. peer,
        position = vec3(LANES[i % #LANES + 1], 0.5, LANES[math.floor(i / #LANES) + 1]),
    })
    occupied[pad] = true
    if net.dedicated then print("Player " .. peer .. " joined") end
    players[peer] = { cube = cube, pad = pad }
    net.replicate(cube, { owner = peer, validate = function(who, position, rotation)
        return math.abs(position.x) <= LIMIT_X and math.abs(position.z) <= LIMIT_Z
    end })
end

local function remove_player(peer)
    local player = players[peer]
    if not player then return end
    occupied[player.pad] = nil
    if net.dedicated then print("Player " .. peer .. " left") end
    players[peer] = nil
    if player.cube:exists() then player.cube:destroy() end
end

-- A dedicated runner can override the address and port; it does not call net.host for the game.
function host_game(lan)
    local port = net.host({ port = PORT, public = lan == true, max_players = #LANES * #LANES - 1 })
    if not net.dedicated then add_player(1) end
    net.on("join", add_player)
    net.on("leave", remove_player)
    session = (net.dedicated and "Dedicated" or lan and "LAN" or "Local") .. "   UDP " .. port
    print("Hosting on UDP port " .. port)
end

local function menu_address(target)
    local endpoint = string.match(target or "", "^%s*(.-)%s*$")
    if endpoint == "" then endpoint = "127.0.0.1" end
    if not string.find(endpoint, ":", 1, true) then endpoint ..= ":" .. PORT end
    local ip, port = string.match(endpoint, "^(%d+%.%d+%.%d+%.%d+):(%d+)$")
    if not ip or tonumber(port) < 1 or tonumber(port) > 65535 then
        error("Use the host's IPv4 address and port, e.g. 192.168.1.5:7777", 0)
    end
    for octet in string.gmatch(ip, "%d+") do
        if tonumber(octet) > 255 or tostring(tonumber(octet)) ~= octet then error("Invalid IPv4 address", 0) end
    end
    return endpoint
end

function join_game(target)
    net.on("leave", function(_, reason) notice = "Disconnected: " .. reason end)
    session = target or ("127.0.0.1:" .. PORT)
    net.join(session)
end

function leave_game()
    net.on("join", nil)
    net.on("leave", nil)
    for peer in players do remove_player(peer) end
    net.close()
    notice = "Left the session"
end

function start()
    background("#9cc8f0")
    sun(vec3(-0.5, -1, -0.3))
    ambient("#4a5068")
    spawn(Mesh.plane(40), "#5a8f4e")
    camera.position = vec3(0, 8, 10)
    camera:look_at(vec3(0, 0, 0))
    if net.dedicated then host_game() end
end

function update(dt)
    if net.dedicated then return end
    if net.connected or net.joining then
        if input.pressed("l") then leave_game() end
    else
        if not ui.focused() then
            if input.pressed("h") then action = "local" end
            if input.pressed("j") then action = "join" end
        end
        if not action then return end
        ui.focus(nil)
        notice = ""
        local ok, reason
        if action == "join" then
            ok, reason = pcall(function() join_game(menu_address(address)) end)
        else
            ok, reason = pcall(host_game, action == "lan")
        end
        action = nil
        if not ok then
            leave_game()
            notice = string.match(tostring(reason), "[^\n]+") or "Could not start session"
        end
    end
    local me = net.id and find("player" .. net.id)
    if me and net.owner(me) == net.id then
        local move = vec3(0, 0, 0)
        if input.down("w") then move += vec3(0, 0, -1) end
        if input.down("s") then move += vec3(0, 0, 1) end
        if input.down("a") then move += vec3(-1, 0, 0) end
        if input.down("d") then move += vec3(1, 0, 0) end
        if length(move) > 0 then
            local p = me.position + normalize(move) * SPEED * dt
            me.position = vec3(math.clamp(p.x, -LIMIT_X, LIMIT_X), p.y, math.clamp(p.z, -LIMIT_Z, LIMIT_Z))
        end
    end
end

local function player_status(peer, y)
    local body = find("player" .. peer)
    if not body then return end
    local line = string.format("player%d   owner %s   x %.1f   z %.1f", peer, tostring(net.owner(body)), body.position.x, body.position.z)
    draw.text(line, 20, y, { size = 18, shadow = true })
end

function render()
    if net.connected or net.joining then
        local state = if net.reconnecting then "Reconnecting"
            elseif net.joining then "Joining"
            elseif net.is_host then "Hosting"
            else "Connected"
        draw.text(state .. "   " .. session, 20, 20, { size = 24, shadow = true })
        local peers = net.peers()
        draw.text("WASD - move    L - leave    peers: " .. #peers, 20, 54, { size = 18, shadow = true })
        if net.id then player_status(net.id, 80) end
        if peers[1] then player_status(peers[1], 104) end
        return
    end
    local w = math.clamp(screen.width - 48, 260, 520)
    local half = (w - 8) / 2
    ui.panel(12, 12, w + 24, 246, "#101c30ee")
    ui.label(24, 22, "Start a game", 22)
    if ui.button("host-local", 24, 54, half, 40, "H   Host locally") then action = "local" end
    if ui.button("host-lan", 32 + half, 54, half, 40, "Host LAN") then action = "lan" end
    ui.label(24, 100, "LAN: all IPv4 interfaces, UDP " .. PORT .. ". Trusted networks only.", 15)
    ui.label(24, 131, "Join a game", 22)
    local text, enter = ui.text_field("address", 24, 162, w - 98, 40, address, { hint = "Host IPv4:port (blank for this PC)", max = 64 })
    address = text
    if ui.button("join", w - 66, 162, 90, 40, "J   Join") or enter then action = "join" end
    ui.label(24, 215, notice, 16, "#ffcd96")
end
"##########;

const MULTIPLAYER_TEST: &str = r##########"-- A host and client share an in-process network. This tests the UI and ownership, not real LAN reachability.
-- players: 2
test.eq(net.dedicated, false, "simulated peers are players, not dedicated servers")
test.wait_text("Start a game")
if test.player == 1 then
    test.click_widget("host-local")
    test.wait_until(function() return net.is_host end, 5, "hosting")
end
test.sync("hosting")
if test.player == 2 then
    test.click_widget("address")
    -- The lab routes by port only. A non-default address checks that the field reached the join request.
    test.type("127.0.0.2:7777")
    test.click_widget("join")
    test.wait_text("Connected   127.0.0.2:7777")
end
test.wait_until(function() return net.connected end, 5, "connected")
test.sync("connected")

test.step("every player has a cube on both sides")
test.wait_until(function() return find("player1") ~= nil and find("player2") ~= nil end, 5, "both cubes")
test.eq(net.owner(find("player1")), 1)
test.eq(net.owner(find("player2")), 2)
local spawnX = find("player2").position.x

test.step("the client moves its own cube and the host follows")
test.sync("moving")
if test.player == 2 then
    local x = find("player2").position.x
    test.hold("d", 0.5)
    test.expect(find("player2").position.x > x + 1, "the owner moves at once")
end
if test.player == 1 then
    test.wait_until(function() return find("player2").position.x > 3 end, 5, "the host sees the client's move")
end
test.sync("moved")

test.step("leaving removes the client's cube; a new join gets a new owner")
if test.player == 2 then
    test.tap("l")
    test.expect(not net.connected and net.id == nil and find("player1") == nil, "client copies removed")
end
test.wait_until(function() return find("player2") == nil and #net.peers() == 0 end, 5, "old player removed")
test.sync("left")
if test.player == 2 then
    join_game()
    test.expect(net.joining and net.id == nil, "no player number before welcome")
end
test.wait_until(function() return find("player3") ~= nil end, 5, "new player")
test.eq(net.owner(find("player3")), 3)
test.eq(find("player3").position.x, spawnX, "the free starting pad is reused, not the peer number")
test.expect(find("player2") == nil, "old player did not come back")
test.sync("rejoined")

test.step("the new owner can still play and the host receives the move")
if test.player == 2 then test.hold("w", 0.5) end
test.wait_until(function() return find("player3").position.z < -1 end, 5, "movement after rejoining")
test.eq(net.owner(find("player3")), 3)
test.sync("played again")

test.step("the host can start the next round immediately after a kick")
if test.player == 1 then
    net.kick(3)
    local marker = spawn(Mesh.cube(), "white", { name = "nextRound" })
    net.replicate(marker)
    marker:destroy()
end
test.wait_until(function() return find("player3") == nil end, 5, "kicked player removed")
if test.player == 2 then test.wait_text("Disconnected: kicked") end
test.sync("kicked")
if test.player == 1 then leave_game() end
test.expect(not net.connected and find("player1") == nil, "session closed")
test.sync("done")
"##########;

const APP: &str = r##########"-- {TITLE}: a desktop application starter: a task list with a text field, buttons, a scrolling list and saved data.
-- Everything is laid out from the window size, so resizing works. Data lives in save.* (a file per game).
-- Run:   spark .          (saving any file reloads the game instantly)

-- Global so that tests/*.luau can read them.
tasks = save.get("tasks", {})
draft = ""

local function add_task()
    local text = string.gsub(draft, "^%s+", "")
    if text ~= "" then
        table.insert(tasks, { text = text, done = false })
        draft = ""
        save.set("tasks", tasks)
    end
end

function start()
    ui.navigation(true)
end

function render()
    local w, h = screen.width, screen.height
    ui.panel(0, 0, w, h, "#1e2230")
    ui.label(24, 16, "Tasks", 32)

    local row = ui.split(24, 64, w - 48, 44, "row", { "*", 110 }, 12)
    local text, entered = ui.text_field("draft", row[1].x, row[1].y, row[1].w, row[1].h, draft, { hint = "What needs doing?" })
    draft = text
    if ui.button("add", row[2].x, row[2].y, row[2].w, row[2].h, "Add") or entered then add_task() end

    local open = 0
    for _, t in tasks do
        if not t.done then open += 1 end
    end
    ui.label(24, 120, open .. " open of " .. #tasks, 18, "#ffffffaa")

    ui.scroll("list", 24, 150, w - 48, h - 174, #tasks * 44, function(top)
        for i, t in tasks do
            local y = top + (i - 1) * 44
            local done = ui.checkbox("task" .. i, 24, y + 4, 28, t.done)
            if done ~= t.done then
                t.done = done
                save.set("tasks", tasks)
            end
            ui.label(64, y + 8, t.text, 22, t.done and "#7f869a" or "#ffffff")
        end
    end)
end
"##########;

const APP_TEST: &str = r##########"-- Scenario test: type a task, add it with Enter, tick it off. Run: spark test .
test.step("the empty list")
test.wait_text("0 open of 0")

test.step("a task is typed and added")
-- Widgets are found by the id the game gave them (see render in main.luau), not by coordinates.
test.click_widget("draft")
test.type("Buy milk")
test.click_widget("add")
test.frames(2)
test.expect_text("Buy milk")
test.expect_text("1 open of 1")
test.eq(#tasks, 1)

test.step("the task is ticked off")
test.click_widget("task1")
test.frames(2)
test.expect(tasks[1].done, "the checkbox should mark the task done")
test.expect_text("0 open of 1")
"##########;

const RACING: &str = r##########"-- {TITLE}: a lap race with a raycast-wheel car, a follow camera and a saved best lap.
-- Controls: W/up - throttle, S/down - brake, A/D or left/right - steer, Space - handbrake, R - reset the car.
-- Run:   spark .          (saving any file reloads the game instantly)

local START = vec3(30, 0.8, 8)
local FOLLOW_DISTANCE, FOLLOW_HEIGHT = 7.5, 3
local BEST_LAP_KEY = "best_lap"

-- Globals so that tests/*.luau can read them.
car, car_vehicle = nil, nil
lap_time, best_lap = 0, 0
checkpoints_passed, next_checkpoint = 0, 1

local rig

-- The four gates, in lap order: east straight, north straight, west straight, south straight.
local CHECKPOINTS = {
    { position = vec3(30, 1.5, -4), size = vec3(8, 3, 1.2) },
    { position = vec3(15, 1.5, -20), size = vec3(1.2, 3, 8) },
    { position = vec3(-30, 1.5, 0), size = vec3(8, 3, 1.2) },
    { position = vec3(0, 1.5, 20), size = vec3(1.2, 3, 8) },
}

local function barrier(name, size, position)
    spawn(Mesh.box(size.x, size.y, size.z), "#59606e", { name = name, position = position, body = "static" })
end

-- A static sensor across the road with two posts and a beam you can see and drive through.
local function gate(name, position, size)
    local doorway = group({ name = name, position = position, body = {
        type = "static", shape = "box", size = size, sensor = true, layer = "checkpoint",
    } })
    local across_x = size.x >= size.z
    local offset = if across_x then vec3(size.x * 0.5, 0, 0) else vec3(0, 0, size.z * 0.5)
    local post = vec3(0.25, size.y, 0.25)
    spawn(Mesh.box(post.x, post.y, post.z), "#f2c14e", { parent = doorway, position = vec3(-offset.x, 0, -offset.z) })
    spawn(Mesh.box(post.x, post.y, post.z), "#f2c14e", { parent = doorway, position = offset })
    local beam = if across_x then vec3(size.x, 0.25, 0.25) else vec3(0.25, 0.25, size.z)
    spawn(Mesh.box(beam.x, beam.y, beam.z), "#f2c14e", { parent = doorway, position = vec3(0, size.y * 0.5 - 0.125, 0) })
    return doorway
end

function start()
    input.bind({
        throttle = { "w", "up", "pad:left_y+" },
        brake = { "s", "down", "pad:left_y-" },
        left = { "a", "left", "pad:left_x-" },
        right = { "d", "right", "pad:left_x+" },
        handbrake = { "space", "pad:b" },
    })

    sun(vec3(-0.5, -1, -0.3))
    sky({ atmosphere = true, turbidity = 2.4, lighting = 1 })
    ambient("#39465c")
    graphics.taa = true
    graphics.ssr = 0.65
    graphics.ssr_distance = 40
    graphics.contact_shadows = 0.7
    graphics.contact_shadow_length = 0.35
    graphics.shadow_cascades = 3
    graphics.shadow_distance = 90
    graphics.tonemap = "aces"
    graphics.bloom = { strength = 0.35 }
    graphics.vignette = true
    camera.fov = 65
    camera.far = 400

    -- A grass field under the asphalt ring (the road boxes sit 1 cm above it).
    spawn(Mesh.box(200, 1, 200), "#3c5a3a", { name = "Grass", position = vec3(0, -0.51, 0), body = "static" })

    -- Wet-looking asphalt: low roughness + clearcoat gives the sky and barriers a reflected sheen with SSR.
    local asphalt = Material.pbr("#24272e", 0.05, 0.16):with_clearcoat(0.55, 0.08)
    spawn(Mesh.box(68, 0.2, 8), asphalt, { name = "Road north", position = vec3(0, -0.1, -20), body = "static" })
    spawn(Mesh.box(68, 0.2, 8), asphalt, { name = "Road south", position = vec3(0, -0.1, 20), body = "static" })
    spawn(Mesh.box(8, 0.2, 32), asphalt, { name = "Road west", position = vec3(-30, -0.1, 0), body = "static" })
    spawn(Mesh.box(8, 0.2, 32), asphalt, { name = "Road east", position = vec3(30, -0.1, 0), body = "static" })

    barrier("Barrier north", vec3(70, 1.2, 1), vec3(0, 0.6, -24.5))
    barrier("Barrier south", vec3(70, 1.2, 1), vec3(0, 0.6, 24.5))
    barrier("Barrier west", vec3(1, 1.2, 48), vec3(-34.5, 0.6, 0))
    barrier("Barrier east", vec3(1, 1.2, 48), vec3(34.5, 0.6, 0))
    barrier("Inner barrier north", vec3(54, 1.2, 1), vec3(0, 0.6, -15.5))
    barrier("Inner barrier south", vec3(54, 1.2, 1), vec3(0, 0.6, 15.5))
    barrier("Inner barrier west", vec3(1, 1.2, 30), vec3(-25.5, 0.6, 0))
    barrier("Inner barrier east", vec3(1, 1.2, 30), vec3(25.5, 0.6, 0))

    -- Painted start/finish line: a decal is lit and reflected like the road it lies on.
    decals.add({ position = vec3(30, 0.02, 8), normal = vec3(0, 1, 0), size = vec3(7.6, 0.8, 0.05), color = "#e8e8e8" })

    for index, spec in CHECKPOINTS do
        local doorway = gate("Checkpoint " .. index, spec.position, spec.size)
        doorway:on("collision", function(other, info)
            if other == car and info.sensor and index == next_checkpoint then
                next_checkpoint += 1
                checkpoints_passed += 1
            end
        end)
    end

    local finish = gate("Finish line", vec3(30, 1.5, 8), vec3(8, 3, 1.2))
    finish:on("collision", function(other, info)
        if other ~= car or not info.sensor or next_checkpoint <= #CHECKPOINTS then return end
        if best_lap == 0 or lap_time < best_lap then
            best_lap = lap_time
            save.set(BEST_LAP_KEY, best_lap)
        end
        lap_time, checkpoints_passed, next_checkpoint = 0, 0, 1
    end)

    local paint = Material.pbr("#d84a3a", 0.55, 0.32):with_clearcoat(1, 0.06)
    car = spawn(Mesh.box(1.8, 0.5, 4), paint, { name = "Car", position = START, body = {
        type = "dynamic", mass = 1200, ccd = true,
    } })
    car_vehicle = vehicle.attach(car, {
        wheels = {
            { position = vec3(-0.8, 0, -1.4), steer = true, drive = true },
            { position = vec3(0.8, 0, -1.4), steer = true, drive = true },
            { position = vec3(-0.8, 0, 1.4), brake = true },
            { position = vec3(0.8, 0, 1.4), brake = true },
        },
        engine_force = 11000,
        brake_force = 14000,
        max_steer = math.rad(32),
        grip = 1.1,
    })
    for _, mount in { vec3(-0.9, -0.05, -1.4), vec3(0.9, -0.05, -1.4), vec3(-0.9, -0.05, 1.4), vec3(0.9, -0.05, 1.4) } do
        spawn(Mesh.cylinder(0.35, 0.25), "#1b1d22", {
            parent = car, position = mount, rotation = vec3(0, 0, math.pi * 0.5),
        })
    end

    best_lap = save.get(BEST_LAP_KEY, 0)
    lap_time, checkpoints_passed, next_checkpoint = 0, 0, 1
    rig = camera.rig({
        mode = "follow", target = car, offset = vec3(0, FOLLOW_HEIGHT, FOLLOW_DISTANCE),
        damping = 0.18, look_damping = 0.06, look_ahead = 0.12, collision = true, collision_radius = 0.3,
    })
end

function fixed_update(dt)
    if not car or not car:exists() then return end
    car_vehicle.throttle = input.strength("throttle") - input.strength("brake")
    car_vehicle.steer = input.axis("left", "right")
    car_vehicle.handbrake = input.action("handbrake")
    lap_time += dt

    if input.pressed("r") then
        car.position, car.rotation = START, vec3(0, 0, 0)
        car.velocity, car.angular_velocity = vec3(0, 0, 0), vec3(0, 0, 0)
        lap_time, checkpoints_passed, next_checkpoint = 0, 0, 1
    end
end

function late_update(dt)
    if not car or not car:exists() then return end
    -- Keep the follow camera behind the car: the rig smooths the offset, so turns feel damped, not snapped.
    local forward = car:forward()
    local back = vec3(-forward.x, 0, -forward.z)
    if length(back) > 0.01 then back = normalize(back) end
    rig:set({ offset = back * FOLLOW_DISTANCE + vec3(0, FOLLOW_HEIGHT, 0) })
end

function render()
    local speed = if car_vehicle then math.abs(car_vehicle.speed) * 3.6 else 0
    draw.text(string.format("Lap  %5.2f s", lap_time), 20, 18, { size = 30, shadow = true })
    local best = if best_lap > 0 then string.format("Best %5.2f s", best_lap) else "Best   --"
    draw.text(best, 20, 54, { size = 22, color = "#ffd34d", shadow = true })
    draw.text(string.format("Checkpoints %d/%d", math.min(checkpoints_passed, #CHECKPOINTS), #CHECKPOINTS), 20, 84, {
        size = 18, color = "#ffffffcc",
    })
    draw.text(string.format("%3.0f km/h", speed), 20, 110, { size = 20, color = "#ffffffaa" })
    draw.text("W/up throttle   S/down brake   A/D steer   Space handbrake   R reset", 20, 138, {
        size = 16, color = "#ffffff88",
    })
end
"##########;

const RACING_TEST: &str = r##########"-- Scenario test: the lap HUD, then throttle the car through checkpoint 1. Run: spark test .
test.step("the HUD shows the lap timer")
test.wait_text("Lap")
test.wait_text("Checkpoints 0/4")

test.step("throttle drives the car through checkpoint 1")
test.wait(0.3)
test.press("w")
test.wait_until(function() return checkpoints_passed >= 1 end, 8, "cross checkpoint 1")
test.release("w")
test.expect(car.position.z < -1, "the car passed the first gate, z = " .. car.position.z)
test.expect(car_vehicle.speed > 0.5, "the car is moving forward, speed = " .. car_vehicle.speed)
"##########;

const THIRDPERSON: &str = r##########"-- {TITLE}: a third-person character with an orbit camera, jumping and a small level.
-- Controls: WASD / left stick - move (relative to the camera), Space / A / pad A - jump,
--           hold right mouse or the right stick - orbit the camera.
-- Run:   spark .          (saving any file reloads the game instantly)

local START = vec3(0, 0.9, 4)
local SPEED, JUMP, GRAVITY = 5.5, 7.5, 20
local LOOK_SENSITIVITY, PAD_LOOK_SPEED = 0.22, 110
local ORBIT_DISTANCE = 6

-- Globals so that tests/*.luau can read them.
hero, grounded = nil, false
vy = 0
yaw, pitch = 0, 22

local rig

local function prop(name, size, position, color, rotation)
    spawn(Mesh.box(size.x, size.y, size.z), color, {
        name = name, position = position, rotation = rotation or vec3(0, 0, 0), body = "static",
    })
end

function start()
    input.bind({
        left = { "a", "left", "pad:left_x-" },
        right = { "d", "right", "pad:left_x+" },
        forward = { "w", "up", "pad:left_y+" },
        back = { "s", "down", "pad:left_y-" },
        jump = { "space", "pad:a" },
    })

    sun(vec3(-0.5, -1, -0.3))
    sky({ atmosphere = true, turbidity = 2.2, lighting = 1 })
    ambient("#4a5068")
    graphics.taa = true
    graphics.ssao = true
    graphics.contact_shadows = 0.7
    graphics.shadow_cascades = 3
    graphics.shadow_distance = 80
    graphics.tonemap = "aces"
    graphics.bloom = { strength = 0.25 }
    graphics.vignette = true
    camera.fov = 60
    camera.far = 300

    prop("Ground", vec3(40, 1, 40), vec3(0, -0.5, 0), "#5a8f4e")
    prop("Crate", vec3(2.4, 1, 2.4), vec3(0, 0.5, -3), "#c8873a")
    prop("Crate tall", vec3(1.6, 2, 1.6), vec3(4, 1, -8), "#a86b2e")
    prop("Crate wide", vec3(3, 0.7, 2), vec3(-5, 0.35, -7), "#b87838")
    prop("Platform", vec3(7, 1.4, 6), vec3(-9, 0.7, -13), "#6f7b8c")
    prop("Ramp", vec3(3, 0.35, 6), vec3(8, 0.75, -13), "#6f7b8c", vec3(math.rad(-18), 0, 0))
    prop("Pillar", vec3(0.8, 5, 0.8), vec3(11, 2.5, 3), "#8b93a3")
    prop("Pillar", vec3(0.8, 5, 0.8), vec3(-11, 2.5, 3), "#8b93a3")

    hero = group({ name = "Hero", position = START, body = {
        type = "kinematic", shape = "capsule", radius = 0.35, height = 1.8,
    } })
    spawn(Mesh.cylinder(0.35, 1.8), "#e04848", { parent = hero })
    spawn(Mesh.sphere(0.3), "#f0c9a0", { parent = hero, position = vec3(0, 0.8, 0) })

    grounded, vy = false, 0
    rig = camera.rig({
        mode = "orbit", target = hero, distance = ORBIT_DISTANCE, yaw = yaw, pitch = pitch,
        min_pitch = -10, max_pitch = 65, collision = true, collision_radius = 0.3,
    })
end

function fixed_update(dt)
    if not hero or not hero:exists() then return end
    local wish = input.vector("left", "right", "back", "forward")
    local angle = math.rad(yaw)
    local forward = vec3(-math.sin(angle), 0, -math.cos(angle))
    local right = vec3(math.cos(angle), 0, -math.sin(angle))
    local move = right * wish.x + forward * wish.y
    if length(move) > 1 then move = normalize(move) end

    vy = if grounded then (if input.action_pressed("jump") then JUMP else -1) else vy - GRAVITY * dt
    local _, landed = hero:move((move * SPEED + vec3(0, vy, 0)) * dt)
    grounded = landed
    if grounded and vy < 0 then vy = 0 end
    if length(move) > 0.05 then hero:look_at(hero.position + move) end
    if hero.y < -10 then
        hero.position, vy = START, 0
    end
end

function update(dt)
    local mx, my = input.mouse_delta()
    local rx, ry = input.pad_axis("right_x"), input.pad_axis("right_y")
    if input.mouse_down("right") or math.abs(rx) + math.abs(ry) > 0.05 then
        yaw -= mx * LOOK_SENSITIVITY + rx * PAD_LOOK_SPEED * dt
        pitch = math.clamp(pitch + my * LOOK_SENSITIVITY + ry * PAD_LOOK_SPEED * dt, -10, 65)
        rig:set({ yaw = yaw, pitch = pitch })
    end
end

function render()
    draw.text("Third person", 20, 18, { size = 28, shadow = true })
    draw.text("WASD / left stick - move   Space - jump   right mouse / right stick - orbit", 20, 54, {
        size = 16, color = "#ffffffaa",
    })
end
"##########;

const THIRDPERSON_TEST: &str = r##########"-- Scenario test: walk to the crate and jump onto it. Run: spark test .
test.step("the character lands on the ground")
test.wait_until(function() return grounded end, 2, "land on the ground")

test.step("moving forward reaches the crate")
test.press("w")
test.wait_until(function() return hero.z < 0.2 end, 3, "approach the crate")

test.step("jump onto the crate")
test.tap("space")
test.wait_until(function() return grounded and hero.y > 1.6 end, 3, "land on the crate")
test.release("w")
test.expect(hero.y > 1.7, "the character stands on the crate, y = " .. hero.y)
"##########;

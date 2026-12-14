-- 2D lighting demo: a 100x60 tile dungeon lit by eight shadow-casting torches, with fire particles and a skeleton
-- walk cycle. The GPU lights every pixel; solid tile cells (merged into long walls) and the pillars cast the shadows.
-- Globals: the scenario test reads `hero` and `torch`.

local COLUMNS, ROWS = 100, 60
local TILE, SCALE, ORIGIN_X, ORIGIN_Y = 16, 0.8, 0, 0

local function wall(column, row)
    if column == 0 or row == 0 or column == COLUMNS - 1 or row == ROWS - 1 then
        return true
    end
    -- Rooms of 20x12 tiles with door gaps between them.
    local vertical = column % 20 == 0 and row % 12 ~= 6
    local horizontal = row % 12 == 0 and column % 20 ~= 10
    return vertical or horizontal
end

-- A torch at a tile: the world position of the cell center in canvas pixels.
local function at(column, row)
    return ORIGIN_X + (column + 0.5) * TILE * SCALE, ORIGIN_Y + (row + 0.5) * TILE * SCALE
end

local TORCHES = {
    { 10, 6, "#ffb45a" },
    { 30, 6, "#ffb45a" },
    { 50, 6, "#7fd4ff" },
    { 70, 6, "#ffb45a" },
    { 90, 6, "#ff8a5a" },
    { 20, 30, "#7fd4ff" },
    { 50, 30, "#ffd98a" },
    { 80, 30, "#b48aff" },
}

hero, torch, map = nil, nil, nil

function start()
    local tiles = Texture.checker("#6d5b42", "#5d4c36", 4, 64)
    local data = {}
    for row = 0, ROWS - 1 do
        for column = 0, COLUMNS - 1 do
            local id = 1
            if wall(column, row) then
                id = 2
            elseif (column * 7 + row * 13) % 11 == 0 then
                id = 3
            end
            data[#data + 1] = id
        end
    end
    map = Tilemap.new({ texture = tiles, tile = TILE, columns = COLUMNS, solid = { 2 }, data = data })

    -- Invisible static bodies behind the drawn pillars: a shadow light blocks on 2D colliders as well as on tiles.
    for _, column in { 38, 62 } do
        local x, y = at(column, 30)
        group({ name = "Pillar" .. column, position = vec3(x, y, 0), body2d = { type = "static", size = vec3(18, 64, 0) } })
    end

    hero = group({ name = "Hero", position = vec3(ORIGIN_X + 50 * TILE * SCALE, ORIGIN_Y + 30 * TILE * SCALE, 0) })
    hero:attach_skeleton2d(Skeleton2d.load("assets/hero.skeleton.json"))
    hero:play_skeleton2d("walk")

    -- Deterministic from the seed: the same flames in every run.
    local x, y = at(50, 30)
    torch = particles2d.emit({
        x = x, y = y, layer = "scene", seed = 7,
        rate = 100, life = { 0.35, 0.9 }, speed = { 25, 70 }, direction = -math.pi / 2, spread = 0.45,
        radius = 5, gravity = vec3(0, 35, 0), size = { 7, 1 },
        color = { "#fff0b0", "#ff4a14" }, max = 160,
    })
    local mx, my = at(80, 30)
    particles2d.emit({
        x = mx, y = my, layer = "scene", seed = 11,
        rate = 14, life = { 1.2, 2.4 }, speed = { 8, 22 }, spread = math.pi, radius = 60,
        gravity = vec3(0, -12, 0), size = { 3, 0 },
        color = { "#6fa8ff", "#2a3a7a" }, max = 40,
    })
end

function update(dt)
    -- The torch flame breathes; time is deterministic per frame. A stopped emitter is gone after its flames finish.
    if torch and torch.emitting then
        local flicker = 1 + 0.12 * math.sin(time.elapsed * 7.3) + 0.05 * math.sin(time.elapsed * 19.1)
        torch.rate = 100 * flicker
    end
end

function render()
    local w, h = screen.width, screen.height
    draw.layer("scene")

    screen.ambient = "#1a2038"                 -- everything starts cold and dim
    draw.rect(0, 0, w, h, "#05070f")           -- the void outside the dungeon

    for _, t in TORCHES do
        local x, y = at(t[1], t[2])
        draw.light2d({ x = x, y = y, color = t[3], energy = 1.7, radius = 170, falloff = 1.1, shadows = true, soft = 10 })
    end

    -- The tilemap is drawn after the lights, so every lit pixel on the floor gets its gradient and the solid cells
    -- cast shadows. Tile cells merge into long rectangles before they become occluders.
    draw.tilemap(map, ORIGIN_X, ORIGIN_Y, { scale = SCALE })

    -- Pillars in the middle room, drawn over the bodies that cast their shadows.
    for _, column in { 38, 62 } do
        local x, y = at(column, 30)
        draw.rect(x, y, 18, 64, "#8d7c5c", { align = "center" })
        draw.rect(x, y - 44, 28, 10, "#a89670", { align = "center" })
    end

    draw.bones(hero, { color = "#ffe9a0", width = 3 })

    draw.layer("ui")
    draw.text("2D lights: per-pixel GPU lighting over a 100x60 tilemap", 20, 14, { size = 20, shadow = true })
    draw.text("8 shadow torches, tiles merged into walls - particles: " .. torch.count, 20, 44, { size = 16, shadow = true })
end

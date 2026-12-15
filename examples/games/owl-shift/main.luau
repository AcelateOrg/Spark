--!strict
-- Owl Shift. The solver offers hints; only player input moves the owl.
local routes = require("./src/routes")
local art = require("./src/art")
local hint = require("./src/hint")

local directions = {
    { key = "left", step = vec3(-1, 0, 0) }, { key = "right", step = vec3(1, 0, 0) },
    { key = "up", step = vec3(0, -1, 0) }, { key = "down", step = vec3(0, 1, 0) },
}
local SIZE, SPEED = art.cell, 780
local slot = "owl_shift_"
local level, unlocked, best = 1, 1, 0
local bodies: {Object} = {}
local stars: {vector} = {}
local history: {{position: vector, mask: number}} = {}
local owl: Object
local dome = vec3(0, 0, 0)
local mask = 0
local destination: vector? = nil
local queued: vector? = nil
local heading = vec3(1, 0, 0)
local guide: vector? = nil
local note, noteUntil = "", 0
local cleared = false
local silent = false

local function message(text: string)
    guide = nil
    note = text
    noteUntil = time.elapsed + 2.5
end

local function chime(pitch: number)
    if not silent then sound.play("assets/glint.wav", { pitch = pitch, volume = 0.3 }) end
end

local function savedNumber(key: string, default: number): number
    local value = save.get(slot .. key, default)
    return if type(value) == "number" and value >= 0 and value % 1 == 0 then value else default
end

local function sparkle(pos: vector, n: number, seed: number)
    local x, y, scale = art.view()
    local effect = particles2d.emit({
        x = x + pos.x * scale, y = y + pos.y * scale, layer = "ui",
        rate = 0, life = {0.24, 0.7}, speed = {65 * scale, 210 * scale},
        direction = -math.pi / 2, spread = 2.5, gravity = 220 * scale,
        size = {6 * scale, 1}, color = {"#fff7b2", "#ffae3400"}, seed = seed, max = n,
    })
    effect:burst(n)
    effect:stop()
end

local function obstacle(pos: vector, w: number, h: number)
    table.insert(bodies, group({name = "Roof", position = pos, body2d = {
        type = "static", size = vec3(w, h, 0), layer = "roofs",
    }}))
end

local function placeStar(pos: vector)
    table.insert(stars, pos)
    local index = #stars
    local bit = bit32.lshift(1, index - 1)
    local star = group({name = "Star " .. index, position = pos, body2d = {
        type = "static", shape = "circle", radius = 13, layer = "stars", sensor = true,
    }})
    table.insert(bodies, star)
    star:on("collision2d", function(other: Object)
        if other == owl and bit32.band(mask, bit) == 0 then
            mask = bit32.bor(mask, bit)
            sparkle(pos, 24, index + 10 * level)
            chime(0.9 + art.total(mask) * 0.15)
        end
    end)
end

local function enter(number: number)
    for _, body in bodies do body:destroy() end
    table.clear(bodies)
    table.clear(stars)
    table.clear(history)
    particles2d.clear()
    level, mask = number, 0
    best = savedNumber("best_" .. level, 0)
    destination, queued, cleared = nil, nil, false
    noteUntil, note = 0, ""
    local rows = routes[level].rows
    local startPos: vector? = nil
    for row, line in rows do
        for col = 1, #line do
            local token = line:sub(col, col)
            local pos = art.center(col, row)
            if token == "#" then obstacle(pos, SIZE, SIZE)
            elseif token == "*" then placeStar(pos)
            elseif token == "M" then dome = pos
            elseif token == "S" then startPos = pos end
        end
    end
    -- Four off-board strips stop a slide exactly like the houses inside the grid.
    local w, h = #rows[1], #rows
    for _, x in {0, w + 1} do obstacle(art.center(x, (h + 1) / 2), SIZE, h * SIZE) end
    for _, y in {0, h + 1} do obstacle(art.center((w + 1) / 2, y), w * SIZE, SIZE) end
    owl = group({name = "Owl", position = assert(startPos), body2d = {
        type = "kinematic", shape = "circle", radius = 22, layer = "owl",
    }})
    table.insert(bodies, owl)
    heading = vec3(1, 0, 0)
end

local function glideLength(direction: vector): number
    -- Raycasts see the same collider geometry as move2d. Stars are sensors, not barriers.
    local wall = assert(physics2d.raycast(owl, direction, 12 * SIZE, { layers = "roofs" }))
    return math.floor(wall.distance / SIZE) * SIZE
end

local function slide(direction: vector)
    local distance = glideLength(direction)
    if distance == 0 then
        message("Roof in the way")
        return
    end
    table.insert(history, {position = owl.position, mask = mask})
    destination = owl.position + direction * distance
    heading = direction
    noteUntil = 0
end

local function undo()
    local previous = table.remove(history)
    if not previous then
        message("No move to undo")
        return
    end
    destination, queued = nil, nil
    owl.position, mask = previous.position, previous.mask
    particles2d.clear()
    message("Last glide undone")
end

local function arrive()
    local all = art.total(mask) == #stars
    if length(owl.position - dome) > 1 then
        if all then message("Dome open! Land there.") end
        return
    end
    if not all then
        message("Find every star first")
        return
    end
    cleared, queued = true, nil
    if best == 0 or #history < best then
        best = #history
        save.set(slot .. "best_" .. level, best)
    end
    unlocked = math.max(unlocked, math.min(level + 1, #routes))
    save.set(slot .. "unlocked", unlocked)
    save.set(slot .. "next", level % #routes + 1)
    sparkle(dome - vec3(0, 37, 0), 72, 31 + level)
    chime(1.9)
end

function start()
    input.bind("left", {"left", "a", "pad:left", "pad:left_x-"})
    input.bind("right", {"right", "d", "pad:right", "pad:left_x+"})
    input.bind("up", {"up", "w", "pad:up", "pad:left_y+"})
    input.bind("down", {"down", "s", "pad:down", "pad:left_y-"})
    input.bind("undo", {"z", "pad:b", "mouse:right"})
    input.bind("reset", {"r", "pad:x"})
    input.bind("hint", {"h", "pad:y"})
    input.bind("advance", {"space", "enter", "pad:a"})
    input.bind("select", {"tab", "pad:rb"})
    input.bind("mute", {"m", "pad:lb"})
    silent = save.get(slot .. "mute", false) == true
    unlocked = math.clamp(savedNumber("unlocked", 1), 1, #routes)
    enter(math.clamp(savedNumber("next", 1), 1, unlocked))
end

function fixed_update(dt: number)
    local target = destination
    if not target then return end
    local gap = target - owl.position
    local step = math.min(SPEED * dt, length(gap))
    local actual = owl:move2d(heading * step, {slide = false})
    if length(actual) + 0.1 < step then
        undo()
        message("Path blocked")
    elseif length(target - owl.position) < 0.1 then
        owl.position = target
        destination = nil
        arrive()
    end
end

function update(_dt: number)
    local click = if input.mouse_pressed("left") then art.click(owl.position, cleared) else ""
    if input.action_pressed("mute") or click == "mute" then
        silent = not silent
        save.set(slot .. "mute", silent)
    end
    if input.action_pressed("reset") or click == "reset" then
        enter(level)
    elseif input.action_pressed("select") and unlocked > 1 then
        local nextLevel = level % unlocked + 1
        save.set(slot .. "next", nextLevel)
        enter(nextLevel)
    elseif cleared then
        if input.action_pressed("advance") or click == "advance" then enter(level % #routes + 1) end
    elseif input.action_pressed("undo") or click == "undo" then
        undo()
    elseif (input.action_pressed("hint") or click == "hint") and not destination then
        local col, row = art.cellAt(owl.position)
        local key = hint(routes[level].rows, col, row, mask)
        message("Hint: " .. key)
        -- Show exactly one landing, using the same walls as an actual glide.
        for _, d in directions do
            if string.upper(d.key) == key then
                guide = owl.position + d.step * glideLength(d.step)
                break
            end
        end
    else
        for _, d in directions do
            if input.action_pressed(d.key) or click == d.key then
                queued = d.step
                break
            end
        end
        if queued and not destination then
            local direction = queued
            queued = nil
            slide(direction)
        end
    end
end

function render()
    local route = routes[level]
    art.draw(route.rows, stars, dome, mask, owl.position, heading, destination ~= nil, {
        name = route.name, level = level, levels = #routes, moves = #history, par = route.par,
        best = best, cleared = cleared, note = if time.elapsed < noteUntil then note else "",
        unlocked = unlocked, silent = silent, guide = if time.elapsed < noteUntil then guide else nil,
    })
end

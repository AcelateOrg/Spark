--!strict
-- Each step turns the next unlocked orbit in the opposite direction.
-- Integer hours own the puzzle. The display eases towards them without delaying input.
local Instrument = require("./src/instrument")
local Panel = require("./src/panel")
local charts = {{-2, 4, 7}, {3, 5, -2}, {5, -3, 8}}
local chart = 1
local hours = table.clone(charts[chart])
local display = table.clone(hours)
local orbit = 1
local miss = 0
local eclipse = 0
local bloom, showPanel = true, true

local function optics()
    graphics.bloom = if bloom then {threshold = 0.72, strength = 0.46, radius = 16} else nil
    graphics.vignette = {strength = 0.34, inner = 0.33, outer = 1.0}
end

local function reset()
    hours, display = table.clone(charts[chart]), table.clone(charts[chart])
    orbit, miss, eclipse = 1, 0, 0
end

local function chime(pitch: number, volume: number)
    sound.play("assets/chime.wav", {pitch = pitch, volume = volume})
end

local function turn(direction: number)
    hours[orbit] += direction
    if orbit < 3 then hours[orbit + 1] -= direction end
    miss = 0
    chime(0.82 + orbit * 0.09, 0.24)
end

local function lock()
    if hours[orbit] % 12 ~= 0 then
        miss = 1.4
        chime(0.5, 0.35)
        return
    end
    display[orbit] = hours[orbit]
    orbit += 1
    miss = 0
    chime(1.0 + (orbit - 2) * 0.25, 0.65)
    if orbit > 3 then
        chime(1, 0.52)
        chime(1.25, 0.46)
    end
end

function start()
    Instrument.build()
    optics()
    Instrument.pose(display, orbit, eclipse, 0, Panel.wide())
end

function update(dt: number)
    miss = math.max(0, miss - dt)
    if input.pressed("b") or input.pad_pressed("y") then
        bloom = not bloom
        optics()
    end
    if input.pressed("h") then showPanel = not showPanel end
    local click = if showPanel then Panel.click(orbit > 3) else 0
    local confirm = input.pressed("space") or input.pad_pressed("a") or click == 3
    if input.pressed("r") or input.pad_pressed("x") then
        reset()
    elseif orbit > 3 and confirm then
        chart = chart % #charts + 1
        reset()
    elseif orbit <= 3 then
        if input.pressed("left") or input.pressed("a") or input.pad_pressed("left") or click == 1 then
            turn(-1)
        elseif input.pressed("right") or input.pressed("d") or input.pad_pressed("right") or click == 2 then
            turn(1)
        end
        if confirm then lock() end
    end
    for i = 1, 3 do
        display[i] += (hours[i] - display[i]) * (1 - math.exp(-17 * dt))
    end
    if orbit > 3 then eclipse = math.min(1, eclipse + dt / 1.45) end
    local eased = eclipse * eclipse * (3 - 2 * eclipse)
    Instrument.pose(display, orbit, eased, time.elapsed, Panel.wide())
end

function render()
    if showPanel then Panel.draw(chart, orbit, (hours[orbit] or 0) % 12, miss > 0, bloom) end
end

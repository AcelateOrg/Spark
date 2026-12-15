--!strict
-- The sky is a 960 × 540 sheet of paper. Positions and speed are in pixels.
local SPEED = 300
local home = vec3(480, 335, 0)
local course = { vec3(220, 335, 0), vec3(480, 155, 0), vec3(740, 335, 0) }
local kite = home
local rings = table.clone(course)

function start()
    input.bind("west", {"left", "a"})
    input.bind("east", {"right", "d"})
    input.bind("north", {"up", "w"})
    input.bind("south", {"down", "s"})
end

function update(dt: number)
    if input.pressed("r") then
        kite, rings = home, table.clone(course)
    elseif #rings > 0 then
        -- Screen Y grows downward; input.vector keeps diagonal travel at the same speed.
        local step = input.vector("west", "east", "north", "south") * SPEED * dt
        kite = vec3(math.clamp(kite.x + step.x, 40, 920), math.clamp(kite.y + step.y, 100, 410), 0)
        for i, ring in rings do
            if length(kite - ring) <= 32 then
                table.remove(rings, i)
                break
            end
        end
    end
end

function render()
    local t, ink = time.elapsed, "#173d55"
    local scale = math.min(screen.width / 960, screen.height / 540)
    draw.rect(0, 0, screen.width, screen.height, "#bde7ec")
    draw.push()
    draw.translate((screen.width - 960 * scale) / 2, (screen.height - 540 * scale) / 2)
    draw.scale(scale)
    draw.circle(789, 131, 66, "#fff3ba55")
    draw.circle(789, 131, 56, "#fff3ba")
    for _, cloud in {vec3(155, 163, 0), vec3(646, 222, 0)} do
        local x, y = cloud.x + 14 * math.sin(t + cloud.y), cloud.y
        draw.circle(x - 29, y + 7, 17, "#fffdf2")
        draw.circle(x, y - 2, 26, "#fffdf2")
        draw.circle(x + 30, y + 4, 20, "#fffdf2")
        draw.rect(x - 31, y + 5, 64, 19, "#fffdf2")
    end
    draw.circle(245, 1000, 580, "#77bfa5")
    draw.circle(778, 915, 510, "#388d89")
    draw.circle(480, 1200, 746, ink)

    for _, ring in rings do
        draw.circle(ring.x, ring.y, 32, "#c26226", {line = 9})
        draw.circle(ring.x, ring.y - 2, 32, "#ffbd44", {line = 6})
        draw.circle(ring.x - 20, ring.y - 26, 5, "#fffdf2")
    end

    -- Four vertices make the kite. The paper folds and tail are decorative.
    local x, y = kite.x, kite.y
    local bow = x + 10 * math.sin(t * 5)
    draw.line(x, y + 23, bow, y + 47, ink, 2)
    draw.line(bow, y + 47, x - 5, y + 58, ink, 2)
    draw.polygon({bow - 9, y + 42, bow + 9, y + 42, bow, y + 51}, "#c44345")
    draw.polygon({x, y - 28, x + 24, y - 5, x, y + 30, x - 24, y - 5}, "#f05e50")
    draw.polygon({x, y - 28, x - 24, y - 5, x, y - 5}, "#fffdf2")
    draw.polygon({x, y - 5, x + 24, y - 5, x, y + 30}, "#992e49")

    draw.text("TINY KITE", 42, 42, {align = "left", color = ink, size = 25})
    local score = if #rings == 0 then "Clear skies!" else "Rings: " .. (#course - #rings) .. "/" .. #course
    draw.text(score, 918, 42, {align = "right", color = ink, size = 25})
    draw.text("WASD / Arrows   Fly       R   Restart", 480, 502, {align = "center", size = 21})
    draw.pop()
end

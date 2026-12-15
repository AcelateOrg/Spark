--!strict
-- The controls and the hit targets share the same coordinates in virtual pixels.
local Panel = {}
local names = {"Pelagos", "Cinder", "Vesper", "Eclipse"}
local white, dim, mint, gold = "#fff1dc", "#a9bace", "#7bf4db", "#f7ca89"

function Panel.wide(): boolean
    return screen.width >= 1024
end

local function bar(): (number, number, number)
    local scale = math.min(screen.width / 366, 1)
    local x = if Panel.wide() then 64 else (screen.width - 318 * scale) / 2
    return x, if Panel.wide() then 525 else 628, scale
end

local function hovered(x: number, y: number, scale: number, finished: boolean): number
    local mx, my = screen.mouse()
    mx, my = (mx - x) / scale, (my - y) / scale
    if my < 0 or my > 50 then return 0 end
    if finished and mx >= 0 and mx <= 318 then return 3 end
    if mx >= 0 and mx <= 59 then return 1 end
    if mx >= 69 and mx <= 128 then return 2 end
    if mx >= 140 and mx <= 318 then return 3 end
    return 0
end

function Panel.click(finished: boolean): number
    if not input.mouse_pressed("left") then return 0 end
    local x, y, scale = bar()
    return hovered(x, y, scale, finished)
end

local function button(x: number, w: number, label: string, filled: boolean, hover: boolean)
    local ink = if filled or hover then "#081625" else white
    draw.rect(x, 0, w, 50, if hover then white elseif filled then gold else "#193243")
    draw.text(label, x + w / 2, 25, {size = 19, align = "center", color = ink})
end

function Panel.draw(chart: number, index: number, hour: number, miss: boolean, bloom: boolean)
    local wide = Panel.wide()
    local x, y, scale = bar()
    local finished = index > 3
    local message = if finished then "All three orbits locked" elseif miss then "Not aligned. Turn to 12."
        elseif hour == 0 then "Aligned. Lock the orbit." else "Turn to 12 o'clock"
    for i, label in {"12", "3", "6", "9"} do
        local a = (i - 1) * math.pi / 2
        local px, py = camera:world_to_screen(vec3(4.44 * math.sin(a), 4.44 * math.cos(a), 0))
        if px and py then
            draw.text(label, px / screen.scale, py / screen.scale, {size = 16, align = "center", color = gold})
        end
    end
    if wide then
        draw.line(x, 84, x + 37, 84, gold, 2)
        draw.polygon({x + 42, 84, x + 49, 77, x + 56, 84, x + 49, 91}, gold)
        draw.line(x + 61, 84, x + 98, 84, gold, 2)
        draw.text(string.format("CHART   %02d", chart), x + 120, 84, {size = 15, color = gold, align = "left"})
        draw.text("Solar Orrery", x - 3, 104, {size = 50, color = white})
        draw.text("Line up three planets to eclipse\nthe miniature sun.", x, 190, {size = 20, color = dim})
        for i = 1, 3 do
            local left = x + (i - 1) * 109
            draw.rect(left, 309, 99, 3, if i < index then gold elseif i == index then mint else "#354454")
        end
        draw.text(names[index], x, 338, {size = 33, color = if finished then gold else mint})
        draw.text(if finished then "3 / 3" else string.format("%02d:00", if hour == 0 then 12 else hour),
            x + 318, 364, {size = 24, color = white, align = "right"})
        draw.text(message, x, 399, {size = 21, color = if miss then "#ff987b" else white})
        draw.text(if finished then "Space    Next chart" else "A / D    Turn     ·     Space    Lock",
            x, y - 38, {size = 17, color = dim})
        draw.text("R   Reset       B   Bloom " .. (if bloom then "on" else "off") .. "       H   Hide",
            x, 639, {size = 16, color = dim})
    else
        local c = screen.width / 2
        draw.text(names[index], c, 42, {size = 28, color = if finished then gold else mint, align = "center"})
        draw.text(message, c, 78, {size = 18, color = if miss then "#ff987b" else white, align = "center"})
    end
    local over = hovered(x, y, scale, finished)
    draw.push()
    draw.translate(x, y)
    draw.scale(scale)
    if not finished then
        for i = 1, 2 do
            local center = if i == 1 then 29 else 98
            local dir = if i == 1 then -1 else 1
            button(center - 29, 59, "", false, over == i)
            local ink = if over == i then "#081625" else white
            draw.line(center - 5 * dir, 16, center + 5 * dir, 25, ink, 2.5)
            draw.line(center - 5 * dir, 34, center + 5 * dir, 25, ink, 2.5)
        end
        button(140, 178, "Lock orbit", true, over == 3)
    else
        button(0, 318, "Next chart", true, over == 3)
    end
    draw.pop()
end

return Panel

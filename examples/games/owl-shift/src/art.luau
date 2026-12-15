--!strict
-- All art is painted in one 1280 x 720 design space. The gameplay and pointer
-- both use the same coordinates, including when a window is narrow or ultrawide.
local Art = {}
Art.cell = 80
local X, Y, W, H = 78, 80, 640, 560
local ink, cream, gold, mint = "#111c3b", "#fff1ce", "#ffcb60", "#74e9cf"
local sky = "#152342"
local rect, circle, line, poly = draw.rect, draw.circle, draw.line, draw.polygon

export type HUD = {
    name: string, level: number, levels: number, moves: number, par: number, best: number,
    cleared: boolean, note: string, unlocked: number, silent: boolean, guide: vector?,
}

function Art.view(): (number, number, number)
    local scale = math.min(screen.width / 1280, screen.height / 720)
    return (screen.width - scale * 1280) / 2, (screen.height - scale * 720) / 2, scale
end

function Art.center(col: number, row: number): vector
    return vec3(X + (col - 0.5) * Art.cell, Y + (row - 0.5) * Art.cell, 0)
end

function Art.cellAt(point: vector): (number, number)
    return 1 + math.floor((point.x - X) / Art.cell), 1 + math.floor((point.y - Y) / Art.cell)
end

function Art.total(mask: number): number
    local n = 0
    while mask > 0 do
        mask = bit32.band(mask, mask - 1)
        n += 1
    end
    return n
end

local function pointer(): (number, number)
    local x, y = screen.mouse()
    local a, b, scale = Art.view()
    return (x - a) / scale, (y - b) / scale
end

local buttons = {
    { key = "undo", x = 807, label = "Z  Undo" },
    { key = "reset", x = 950, label = "R  Retry" },
    { key = "hint", x = 1093, label = "H  Hint" },
}

function Art.click(pos: vector, cleared: boolean): string
    local x, y = pointer()
    if x >= 1060 and x <= 1227 and y >= 611 and y < 662 then return "mute" end
    if y >= 532 and y <= 586 then
        if cleared and x >= 807 and x <= 1226 then return "advance" end
        for _, b in buttons do
            if x >= b.x and x <= b.x + 133 then return b.key end
        end
    end
    if x < X or x > X + W or y < Y or y > Y + H then return "" end
    local dx, dy = x - pos.x, y - pos.y
    if math.max(math.abs(dx), math.abs(dy)) < 22 then return "" end
    if math.abs(dx) >= math.abs(dy) then return if dx < 0 then "left" else "right" end
    return if dy < 0 then "up" else "down"
end

local function text(s: string, x: number, y: number, size: number, color: string, align: Align?)
    draw.text(s, x, y, {size = size, color = color, align = align or "left"})
end

local function pill(x: number, y: number, w: number, h: number, r: number, color: string)
    rect(x + r, y, w - 2*r, h, color)
    rect(x, y + r, w, h - 2*r, color)
    for _, cx in {x + r, x + w - r} do
        circle(cx, y + r, r, color)
        circle(cx, y + h - r, r, color)
    end
end

local function glint(x: number, y: number, r: number, color: string)
    -- Four convex kites keep the glints crisp at every window scale.
    for sign = -1, 1, 2 do
        poly({x-r, y, x+r, y, x, y+sign*r*0.32}, color)
        poly({x, y-r, x, y+r, x+sign*r*0.32, y}, color)
    end
end

local function backdrop(t: number)
    rect(0, 0, screen.width, screen.height, sky)
    local w, h = screen.width, screen.height
    for i = 0, 27 do
        local k = i / 27
        rect(0, h * (0.25 + 0.75 * k), w, h / 34, Color.rgb(0.082 + 0.29*k, 0.137 + 0.15*k, 0.26 + 0.18*k))
    end
    for i = 1, 74 do
        local x, y = (i * 577 % 1009) * w / 1009, (i * i * 31 % 743) * h / 930
        local radius = 1.4 + math.sin(t * 1.6 + i) * 0.6
        if i % 7 == 0 then glint(x, y, radius * 2.5, "#f7e4bf") else circle(x, y, radius, "#aac5e2") end
    end
    -- A parallax-like skyline, but no texture files, random seeds or frame-rate dependence.
    for band = 1, 2 do
        local color = if band == 1 then "#383461" else "#202441"
        local pitch = 49 + 21 * band
        for i = 0, math.ceil(w / pitch) do
            local x = i * pitch - 7 * band
            local y = h - 19 - (i * 53 + band * 31) % 70 - (2 - band) * 65
            rect(x, y, pitch + 1, h - y, color)
            poly({x - 3, y, x + pitch / 2, y - 25, x + pitch + 3, y}, color)
            rect(x + 13, y - 24, 8, 24, color)
            for k = 1, 3 do
                if (k + i * band) % 3 ~= 0 then rect(x + 18*k, y + 12, 6, 12, "#ffd19090") end
            end
        end
    end
end

local function board()
    -- Raised brass rim, enamel inlay and inset street grid.
    pill(41, 54, 714, 632, 42, "#0b1329")
    pill(41, 42, 714, 632, 42, "#b96e50")
    pill(41, 38, 714, 632, 42, "#f2c07d")
    pill(47, 44, 702, 620, 36, "#724253")
    pill(50, 47, 696, 614, 33, "#233957")
    pill(66, 64, 664, 590, 21, "#0e1b34")
    for _, x in {61, 735} do
        for _, y in {58, 650} do
            circle(x, y, 5, "#c2996c")
            line(x-2, y+2, x+2, y-2, ink, 1.5)
        end
    end
    for row = 1, 7 do
        for col = 1, 8 do
            local p = Art.center(col, row)
            rect(p.x-39, p.y-39, 78, 78, if (col + row) % 2 == 0 then "#213b59" else "#1e3755")
            circle(p.x, p.y, 2.3, "#52758a")
        end
    end
    for row = 1, 6 do
        for col = 1, 7 do circle(X + 80*col, Y + 80*row, 2, "#5b7788") end
    end
end

local function house(x: number, y: number, tile: number)
    local face = if tile % 3 == 0 then "#917185" else "#80627c"
    local roof = if tile % 3 == 1 then "#c65f68" else "#df765f"
    pill(x-34, y-22, 68, 61, 8, "#111b33")
    pill(x-31, y-19, 62, 53, 5, face)
    rect(x-29, y+27, 58, 6, "#614862")
    rect(x-21, y-31, 11, 24, "#a45b62")
    rect(x-23, y-34, 15, 5, "#ffaf7e")
    poly({x-38,y-4, x,y-36, x+38,y-4, x+32,y+2, x-32,y+2}, "#4a354f")
    poly({x-36,y-6, x,y-38, x+36,y-6}, roof)
    line(x-36, y-6, x, y-37, "#ffb87c", 4)
    line(x, y-37, x+36, y-6, "#f89470", 4)
    for _, dx in {-15, 15} do
        local wx = x + dx
        rect(wx-8, y+6, 16, 18, "#4e3855")
        rect(wx-6, y+8, 12, 14, if (tile+dx) % 4 == 0 then "#50698a" else "#ffcf83")
        line(wx, y+8, wx, y+23, "#825a65", 2)
        line(wx-6, y+14, wx+6, y+14, "#825a65", 2)
    end
    circle(x, y-16, 5, "#6e485e")
    circle(x, y-16, 3, "#ffc87d")
end

local function star(x: number, y: number, t: number, r: number)
    circle(x, y, r * 1.45, "#ffcd6326")
    circle(x, y, r * 1.07, "#ffce6438")
    -- A five-point star is concave. Build it from ten triangles, not a convex fan approximation.
    for i = 0, 9 do
        local a = i * math.pi / 5 - math.pi / 2 + math.sin(t) * 0.12
        local b = a + math.pi / 5
        local ra = if i % 2 == 0 then r else r*0.51
        local rb = if i % 2 == 0 then r*0.51 else r
        poly({x,y, x+ra*math.cos(a),y+ra*math.sin(a), x+rb*math.cos(b),y+rb*math.sin(b)},
             if i == 0 or i > 5 then "#fff2a1" else gold)
    end
    glint(x + r * 0.93, y - r * 0.82, 4 + math.sin(t), cream)
end

local function observatory(pos: vector, open: boolean, t: number)
    local x, y = pos.x, pos.y
    local glow = if open then mint else "#92a9c5"
    if open then circle(x, y, 30 + 5*math.sin(t*5), mint, {line = 2}) end
    circle(x, y, 27, "#101c39")
    circle(x, y, 24, glow)
    rect(x-25, y, 50, 26, "#526889")
    rect(x-29, y+22, 58, 6, "#20304c")
    rect(x-26, y-2, 52, 5, cream)
    line(x, y-17, x+20, y-32, "#31476d", 12)
    line(x+15, y-37, x+24, y-26, glow, 6)
    if open then
        rect(x-10, y+6, 20, 17, mint)
        circle(x, y+8, 10, mint)
        glint(x, y+11, 7, ink)
    else
        circle(x, y+10, 5, ink, {line = 3})
        rect(x-8, y+10, 16, 10, gold)
    end
end

local function owl(p: vector, facing: vector, flying: boolean, t: number)
    local x = p.x
    local y = p.y + (if flying then 0 else math.sin(t * 3) * 1.5)
    circle(x, p.y+6, 29, "#0d1b32")
    for _, sign in {-1,1} do
        local flap = if flying then 14*math.sin(t*35) else 3*math.sin(t*3)
        poly({x+sign*16,y-8, x+sign*36,y+flap, x+sign*25,y+15, x+sign*14,y+16}, "#e49662")
        poly({x+sign*8,y-15, x+sign*24,y-30, x+sign*23,y-2}, "#ffce91")
        circle(x+sign*10, y+23, 5, gold)
    end
    circle(x, y, 25, "#edac76")
    circle(x, y+5, 17, cream)
    for _, sign in {-1,1} do
        local ex = x + sign*10
        circle(ex, y-4, 13, cream)
        if not flying and t % 3.2 > 3.05 then
            line(ex-5, y-4, ex+5, y-4, ink, 3)
        else
            circle(ex+facing.x*2, y-4+facing.y*2, 7.5, ink)
            circle(ex+facing.x*2+2, y-6+facing.y*2, 2.4, cream)
        end
    end
    poly({x-5,y+4, x+5,y+4, x,y+10}, "#cc654f")
    line(x-16,y+15, x+16,y+15, mint, 6)
    poly({x-14,y+12, x-29,y+24, x-12,y+23}, mint)
end

local function hud(data: HUD, total: number, got: number, t: number)
    local center = 1016
    circle(1176, 102, 47, gold)
    circle(1158, 88, 43, sky)
    glint(1185, 68, 8, cream)
    glint(1214, 42, 5, cream)
    text("OWL SHIFT", 805, 108, 57, "#834657")
    text("OWL SHIFT", 804, 104, 57, cream)
    text("A rooftop constellation puzzle", 807, 166, 22, "#b9d1e6")

    pill(800, 209, 434, 209, 21, "#0c1932")
    pill(800, 203, 434, 209, 21, cream)
    text(string.format("%02d / %02d", data.level, data.levels), 826, 239, 19, "#a04444")
    text(data.name, 1207, 239, 26, ink, "right")
    for i = 0, 31 do rect(825 + 12*i, 270, 7, 2, "#dcb492") end
    text("Stars " .. got .. "/" .. total, 826, 309, 26, ink)
    for i = 1, total do
        local x = 1220 - 43*(total - i + 1)
        if i <= got then
            circle(x, 309, 19, "#523854")
            star(x, 309, t + i, 14)
        else
            circle(x, 309, 12, "#bc8864", {line = 2})
            circle(x, 309, 3, "#bc8864")
        end
    end
    local record = if data.best == 0 then "--" else tostring(data.best)
    text("Glides " .. data.moves, 826, 372, 23, ink)
    text("Par " .. data.par, 1024, 372, 22, "#794857", "center")
    text("Best " .. record, 1205, 372, 22, "#794857", "right")

    if data.cleared then
        text(if data.level == data.levels then "Sky restored!" else "District clear!", center, 459, 35, mint, "center")
        text(if data.moves == data.par then "Perfect route" else "Try again to reach par", center, 502, 21, cream, "center")
        pill(807, 532, 419, 54, 14, mint)
        local nextLabel = if data.level == data.levels then "Play again" else "Next district"
        text("Space / A    " .. nextLabel, center, 558, 23, ink, "center")
    else
        local line1 = if data.note ~= "" then data.note elseif got == total then "Land at the open dome" else "Glide until you hit a roof"
        text(line1, center, 457, 26, if data.note == "" then cream else mint, "center")
        text("Collect every star, then stop at the dome.", center, 496, 19, cream, "center")
        local mx, my = pointer()
        for _, button in buttons do
            local hover = mx >= button.x and mx <= button.x + 133 and my >= 532 and my <= 586
            pill(button.x, 532, 133, 54, 12, if hover then mint else "#203453")
            text(button.label, button.x + 66, 558, 20, if hover then ink else cream, "center")
        end
    end
    pill(800, 598, 434, 71, 13, "#172847")
    text("Arrows / WASD / D-pad", 820, 620, 17, cream)
    text(if data.unlocked > 1 then "Tab: change district" else "Or click a direction", 820, 646, 17, "#b9d1e6")
    local mx, my = pointer()
    local hover = mx >= 1060 and mx <= 1227 and my >= 611 and my < 662
    pill(1060, 610, 164, 47, 10, if hover then mint else "#273e60")
    text(if data.silent then "M  Sound off" else "M  Sound on", 1142, 633, 18, if hover then ink else cream, "center")
end

function Art.draw(rows: {string}, stars: {vector}, dome: vector, mask: number, player: vector,
                  facing: vector, flying: boolean, data: HUD)
    local t = time.elapsed
    backdrop(t)
    local x, y, scale = Art.view()
    draw.push()
    draw.translate(x, y)
    draw.scale(scale)
    board()
    for row, tiles in rows do
        for col = 1, #tiles do
            if tiles:sub(col, col) == "#" then
                local p = Art.center(col, row)
                house(p.x, p.y, col + row * 8)
            end
        end
    end
    local landing = data.guide
    if landing then
        local units = length(landing - player)
        for i = 40, units - 25, 16 do
            local dot = player + (landing - player) * (i / units)
            circle(dot.x, dot.y, 3, mint)
        end
        circle(landing.x, landing.y, 29 + 3*math.sin(5*t), mint, {line = 3})
    end
    local got = Art.total(mask)
    observatory(dome, got == #stars, t)
    for i, p in stars do
        if bit32.band(mask, bit32.lshift(1, i-1)) == 0 then
            star(p.x, p.y + math.sin(t * 2.9 + i) * 3, t + i, 22)
        end
    end
    if flying then
        for n = 1, 4 do
            local tail = player - facing * (17 + n * 8)
            circle(tail.x, tail.y, 7 - n, "#86e6cfb0")
        end
    elseif data.cleared then
        circle(player.x, player.y, 33 + 2 * math.sin(t * 4), mint, {line = 3})
    end
    owl(player, facing, flying, t)
    hud(data, #stars, got, t)
    draw.pop()
end

return Art

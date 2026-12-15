--!strict
-- Breadth-first search over stops, not individual tiles. This runs only on a hint
-- request. It returns one direction; the player still flies using real physics.
type Stop = { x: number, y: number, stars: number, first: string }
local directions = {
    { key = "RIGHT", x = 1, y = 0 }, { key = "UP", x = 0, y = -1 },
    { key = "LEFT", x = -1, y = 0 }, { key = "DOWN", x = 0, y = 1 },
}

return function(rows: {string}, col: number, row: number, stars: number): string
    local bits: {[number]: number} = {}
    local width = #rows[1]
    local full = 0
    for y, line in rows do
        for x = 1, width do
            if line:sub(x, x) == "*" then
                bits[(y - 1) * width + x] = full + 1
                full = full * 2 + 1
            end
        end
    end

    local queue: {Stop} = {{x = col, y = row, stars = stars, first = ""}}
    local seen: {[number]: boolean} = {}
    local head = 1
    while head <= #queue do
        local here = queue[head]
        head += 1
        for _, d in directions do
            local x, y, mask = here.x, here.y, here.stars
            while true do
                local nx, ny = x + d.x, y + d.y
                if nx < 1 or nx > width or ny < 1 or ny > #rows or rows[ny]:sub(nx, nx) == "#" then break end
                x, y = nx, ny
                mask = bit32.bor(mask, bits[(y - 1) * width + x] or 0)
            end
            if x == here.x and y == here.y then continue end
            local first = if here.first == "" then d.key else here.first
            if mask == full and rows[y]:sub(x, x) == "M" then return first end
            local key = ((y - 1) * width + x) * (full + 1) + mask
            if not seen[key] then
                seen[key] = true
                table.insert(queue, {x = x, y = y, stars = mask, first = first})
            end
        end
    end
    return "UNDO"
end

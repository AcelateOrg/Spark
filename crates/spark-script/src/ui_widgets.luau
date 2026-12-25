-- Higher-level widgets of `ui`, written in Luau on top of ui.button / ui.scroll / ui.split / ui.panel / ui.label.
-- They follow the immediate-mode rules: call them every frame, keep the value they return. Only what must outlive a frame
-- and is not a value of the game (is a dropdown open, which tree node is expanded) is kept here, by widget id.
-- Loaded by ui_api.rs with the `ui` table as its argument.
local ui, modal_scope, native = ...

local open_dropdowns = {}
local expanded = {}

-- Fixed and weighted rows and columns use the same sizing rules as ui.split.
function ui.grid(x, y, w, h, columns, rows, column_gap, row_gap)
    if #columns == 0 or #rows == 0 then return {} end
    local widths = ui.split(x, y, w, h, "row", columns, column_gap or 0)
    local heights = ui.split(x, y, w, h, "column", rows, row_gap or 0)
    local result = table.create(#heights)
    for r, vertical in heights do
        local cells = table.create(#widths)
        for c, horizontal in widths do
            cells[c] = { x = horizontal.x, y = vertical.y, w = horizontal.w, h = vertical.h }
        end
        result[r] = cells
    end
    return result
end

-- A row of tab buttons; returns the number of the selected tab.
function ui.tabs(id, x, y, w, h, names, selected, accent)
    local count = #names
    if count == 0 then return selected end
    local cells = ui.split(x, y, w, h, "row", table.create(count, "*"), 4)
    for i, name in names do
        local c = cells[i]
        if ui.button(tostring(id) .. ":" .. i, c.x, c.y, c.w, c.h, tostring(name)) then selected = i end
        if i == selected then ui.panel(c.x, c.y + c.h - 3, c.w, 3, accent or "#ffd35a") end
    end
    return selected
end

-- A button that opens a list of options below it; draw after widgets it may cover.
function ui.dropdown(id, x, y, w, h, options, selected, placeholder)
    local key = tostring(id)
    local current = options[selected]
    local text = (if current ~= nil then tostring(current) else (placeholder or "Select...")) .. (if open_dropdowns[key] then "   ^" else "   v")
    local function draw_options()
        for i, option in options do
            local label = (if i == selected then "> " else "") .. tostring(option)
            if ui.button(key .. ":" .. i, x, y + h * i, w, h, label) then
                selected = i
                open_dropdowns[key] = nil
            end
        end
        local mx, my = screen.mouse()
        local outside = mx < x or mx > x + w or my < y or my > y + h * (#options + 1)
        if (input.mouse_pressed("left") and outside) or input.pressed("escape") then open_dropdowns[key] = nil end
        return not open_dropdowns[key]
    end
    if open_dropdowns[key] then
        modal_scope(function()
            if ui.button(key, x, y, w, h, text) then
                open_dropdowns[key] = nil
                return true
            end
            return draw_options()
        end)
    elseif ui.button(key, x, y, w, h, text) then
        open_dropdowns[key] = true
        modal_scope(draw_options)
    end
    return selected
end

-- A dialog in the middle of the screen over a dimmed backdrop. `body(x, y, w, h)` draws the content; returns true on
-- the frame it is closed (Close button or Escape).
function ui.modal(id, w, h, title, body, close_text)
    return modal_scope(function()
        local sw, sh = screen.width, screen.height
        ui.panel(0, 0, sw, sh, "#000000aa")
        local x, y = (sw - w) / 2, (sh - h) / 2
        ui.panel(x, y, w, h, "#20242fff", "#5a6075")
        ui.label(x + 16, y + 12, title, 22)
        body(x + 16, y + 52, w - 32, h - 52 - 56)
        local closed = ui.button(tostring(id) .. ":close", x + w - 116, y + h - 48, 100, 36, close_text or "Close")
        return closed or input.pressed("escape")
    end)
end

-- A scrolling list of `count` rows of the same height; only the visible rows are drawn: `row(index, y, width)` is called
-- for rows 1..count that touch the area, so a list of a million rows costs a screenful. Returns how many rows it drew.
function ui.list(id, x, y, w, h, count, row_height, row)
    assert(row_height > 0 and row_height < math.huge, "ui.list: row_height must be positive and finite")
    if w <= 0 or h <= 0 then return 0 end
    local drawn = 0
    ui.scroll(id, x, y, w, h, count * row_height, function(top)
        local first = math.max(0, math.floor((y - top) / row_height))
        local last = math.min(count - 1, math.ceil((y + h - top) / row_height) - 1)
        for i = first, last do
            row(i + 1, top + i * row_height, w)
            drawn += 1
        end
    end)
    return drawn
end

-- A table with a header row and a virtual list of rows. columns = { { title = "Name", width = "*" }, ... } (width: pixels
-- or "*" / "2*"); `cell(row, column, x, y, w, h)` draws one cell. Returns how many rows it drew.
function ui.table(id, x, y, w, h, columns, count, row_height, cell)
    local sizes = {}
    for i, column in columns do sizes[i] = column.width or "*" end
    local header = ui.split(x, y, w, row_height, "row", sizes, 0)
    for i, column in columns do ui.label(header[i].x + 6, y + 4, column.title, 16, column.color or "#ffd35a") end
    return ui.list(id, x, y + row_height, w, h - row_height, count, row_height, function(index, ry, rw)
        local cells = ui.split(x, ry, rw, row_height, "row", sizes, 0)
        for ci = 1, #columns do
            local c = cells[ci]
            cell(index, ci, c.x, c.y, c.w, c.h)
        end
    end)
end

-- A tree of { label = "Name", id = "optional stable id", children = { ... } } nodes drawn from (x, y), one row per node;
-- "+" / "-" open and close a node. Returns the path ("/Root/Child") of the node clicked this frame (or nil) and the
-- height the tree used.
function ui.tree(id, x, y, w, row_height, nodes)
    local key = tostring(id)
    local clicked = nil
    local row = 0
    local function walk(list, depth, prefix)
        for _, node in list do
            local path = prefix .. "/" .. tostring(node.id or node.label)
            local ry = y + row * row_height
            row += 1
            local indent = depth * 20
            local has_children = node.children ~= nil and #node.children > 0
            local open = expanded[key .. path]
            if has_children then
                if ui.button(key .. ":t:" .. path, x + indent, ry, row_height, row_height, if open then "-" else "+") then
                    expanded[key .. path] = not open or nil
                end
            end
            local label_x = x + indent + row_height + 4
            if ui.button(key .. ":n:" .. path, label_x, ry, w - (label_x - x), row_height, tostring(node.label)) then clicked = path end
            if has_children and open then walk(node.children, depth + 1, path) end
        end
    end
    walk(nodes, 0, "")
    return clicked, row * row_height
end

-- A yes/no dialog built on ui.modal: returns "ok" or "cancel" (Close, Escape) on the frame it is answered, nil while it is open.
function ui.confirm(id, title, message, ok_text, cancel_text)
    local answer = nil
    local closed = ui.modal(id, 420, 190, title, function(x, y, w, h)
        ui.label(x, y, message, 18)
        if ui.button(tostring(id) .. ":ok", x, y + h - 36, 140, 36, ok_text or "OK") then answer = "ok" end
    end, cancel_text)
    if answer then return answer end
    if closed then return "cancel" end
    return nil
end

-- What is in the air: the payload of the source that was picked up.
local carried = nil

-- Something that can be picked up and carried: an item of an inventory. The game draws it where it lies; `preview(x, y,
-- payload)` draws the copy that follows the mouse, over everything else. Returns "click", "start", "drag" or "drop".
function ui.drag(id, x, y, w, h, payload, preview)
    local phase = native.drag(id, x, y, w, h)
    if phase == "start" then carried = { id = id, payload = payload } end
    if carried and carried.id == id and (phase == "start" or phase == "drag") then
        local px, py = native.dragged()
        if preview and px then
            draw.on_top(function() preview(px, py, carried.payload) end)
        end
    end
    return phase
end

-- A place to drop things on. `accepts(payload)` may refuse one. Returns what was dropped here this frame, and what hangs
-- over it now.
function ui.drop(id, x, y, w, h, accepts)
    if not carried then return nil, nil end
    if accepts and not accepts(carried.payload) then return nil, nil end
    local over, dropped = native.drop(id, x, y, w, h)
    if dropped then return carried.payload, nil end
    return nil, if over then carried.payload else nil
end

-- What is being carried, or nil.
function ui.dragging()
    if native.dragged() == nil then return nil end
    return carried and carried.payload
end

-- A hint next to the mouse while it rests on a rectangle.
local hint = { key = "", since = 0 }
function ui.tooltip(x, y, w, h, text, delay)
    local mx, my = screen.mouse()
    local key = `{x},{y},{w},{h}`
    if mx < x or my < y or mx > x + w or my > y + h then
        if hint.key == key then hint.key = "" end
        return false
    end
    if hint.key ~= key then
        hint.key = key
        hint.since = time.unscaled_elapsed
    end
    if time.unscaled_elapsed - hint.since < (delay or 0.4) then return false end
    draw.on_top(function()
        local tw, th = ui.measure(text, 16)
        local bx = math.clamp(mx + 14, 0, math.max(0, screen.width - tw - 16))
        local by = if my + 22 + th + 10 > screen.height then my - th - 14 else my + 22
        ui.panel(bx, by, tw + 16, th + 10, "#14161cf0", "#5a6075")
        ui.label(bx + 8, by + 5, text, 16)
    end)
    return true
end

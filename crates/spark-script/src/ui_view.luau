-- Retained declarative widget trees that draw through the immediate widgets.
local ui = ...
local views = {}
local kinds = {
    row = true, column = true, grid = true, overlay = true, scroll = true,
    panel = true, label = true, rich_text = true, button = true, checkbox = true, slider = true, text_field = true, text_area = true,
}
local control = { button = true, checkbox = true, slider = true, text_field = true, text_area = true, scroll = true }
local defaults = { label = "", checkbox = false, slider = 0, text_field = "", text_area = "" }

local function key(id)
    assert(type(id) == "string" or type(id) == "number", "ui view id must be a string or integer")
    return type(id) .. ":" .. tostring(id)
end

local function caption(node, fallback)
    if node.text_key then return tr(node.text_key) end
    return node.text or fallback or ""
end

-- The part of a node's inline style table a pushed style scope understands. `text` is the documented name of the
-- colour and `color` the old one. pad and gap ride along as the node's own layout values (they are never inherited);
-- align, justify and wrap are only read by the view layer, which picks the flex solver.
local function scope_spec(fields)
    local text = fields.text
    if text == nil then text = fields.color end
    local spec = {
        background = fields.background, border = fields.border, text = text,
        text_size = fields.text_size, pad = fields.pad, gap = fields.gap,
    }
    for _, value in spec do
        if value ~= nil then return spec end
    end
    return nil
end

-- Transactional mount: validation and copying happen before the old tree is replaced.
function ui.mount(id, root)
    local nodes, count = {}, 0
    local function copy(spec, depth)
        assert(type(spec) == "table" and kinds[spec.kind], "ui.mount: unknown node kind")
        count += 1
        assert(depth <= 32 and count <= 4096, "ui.mount: tree exceeds 32 levels or 4096 nodes")
        local node = table.clone(spec)
        local style = spec.style
        if style ~= nil then
            assert(type(style) == "string" or type(style) == "table", "ui.mount: style is a named style (a string) or a table of fields")
            local named_style = type(style) == "table"
            if named_style then node.style = table.clone(style) else node.style = style end
            local name = style
            if named_style then name = style.name end
            assert(name == nil or type(name) == "string", "ui.mount: a style name must be a string")
            if name ~= nil then
                -- Resolving the name here turns an unknown one into the coded ui.style.unknown_style error at mount
                -- time, naming the styles that do exist, before the old tree is replaced.
                ui.style(name)
                node.style_name = name
            end
            if named_style then
                node.inline = node.style
                node.style_spec = scope_spec(node.style)
            end
            -- Only a name or an inline field opens a style scope; an align/justify/wrap table stays view-only.
            node.scope = node.style_name ~= nil or node.style_spec ~= nil
        end
        if spec.anchor then node.anchor = table.clone(spec.anchor) end
        if spec.columns then node.columns = table.clone(spec.columns) end
        if spec.rows then node.rows = table.clone(spec.rows) end
        if spec.spans then
            node.spans = {}
            for i, span in spec.spans do node.spans[i] = table.clone(span) end
        end
        if control[node.kind] then
            assert(type(node.id) == "string" and node.id ~= "", "ui.mount: controls require a string id")
        end
        if node.id then
            assert(type(node.id) == "string" and node.id ~= "" and not nodes[node.id], "ui.mount: empty or duplicate node id")
            nodes[node.id] = node
        end
        if node.value == nil then node.value = defaults[node.kind] end
        if node.kind == "label" then node.value = spec.value end
        if node.value ~= nil and defaults[node.kind] ~= nil then
            assert(type(node.value) == type(defaults[node.kind]), "ui.mount: wrong value type for " .. node.kind)
        end
        node.children = {}
        for i, child in spec.children or {} do
            if node.kind == "scroll" then
                assert(child.size == nil or (type(child.size) == "number" and child.size >= 0), "ui.mount: scroll child size must be a nonnegative number")
            end
            node.children[i] = copy(child, depth + 1)
        end
        return node
    end
    local tree = copy(root, 1)
    views[key(id)] = { root = tree, nodes = nodes }
end

function ui.unmount(id)
    views[key(id)] = nil
end

function ui.view_value(id, node_id, value)
    local tree = views[key(id)]
    local node = tree and tree.nodes[node_id]
    assert(node and defaults[node.kind] ~= nil, "ui.view_value: unknown value node")
    if value ~= nil then
        assert(type(value) == type(defaults[node.kind]), "ui.view_value: wrong value type")
        node.value = value
    end
    return node.value
end

-- A child size is pixels (a number) or a share of the line ("*", "2*"): (basis pixels, grow weight).
local function share(size)
    if size == nil then return 0, 0 end
    if type(size) == "number" then return size, 0 end
    assert(type(size) == "string" and string.sub(size, -1) == "*", "ui.view: a child size is a number or \"*\" / \"2*\"")
    local weight = tonumber(string.sub(size, 1, #size - 1))
    assert(weight and weight > 0, "ui.view: a child size is a number or \"*\" / \"2*\"")
    return 0, weight
end

-- Flex layout is opt-in: only a container or a child that names a flex key leaves the ui.split path.
local function flexes(fields, children)
    if fields.align ~= nil or fields.justify ~= nil or fields.wrap ~= nil then return true end
    for _, child in children do
        if child.grow ~= nil or child.shrink ~= nil or child.basis ~= nil
            or child.min_size ~= nil or child.max_size ~= nil or child.cross ~= nil then
            return true
        end
    end
    return false
end

-- The flex item of a child; a child with no basis keeps its `size` (a number is pixels, a star is a share).
local function item(child)
    local size = if child.basis ~= nil then child.basis else child.size
    local basis, weight = share(size)
    -- An unsized child keeps the old "*" default as one grow share: a style key alone puts an existing row in
    -- flex mode, and a zero-size child would be dropped by the renderer instead of sharing the line.
    local grow = child.grow or (if size == nil then 1 else weight)
    local spec = { basis = basis, grow = grow, shrink = child.shrink or 1, min_size = child.min_size or 0 }
    if child.max_size ~= nil then spec.max_size = child.max_size end
    if child.cross ~= nil then spec.cross = child.cross end
    return spec
end

-- A rect pinned to fractional positions in its parent. Offsets are virtual pixels.
function ui.anchor(x, y, w, h, left, top, right, bottom, offsets)
    offsets = offsets or {}
    local a, b = x + w * left + (offsets.left or 0), y + h * top + (offsets.top or 0)
    local c, d = x + w * right - (offsets.right or 0), y + h * bottom - (offsets.bottom or 0)
    return { x = a, y = b, w = math.max(0, c - a), h = math.max(0, d - b) }
end

function ui.rich_text(x, y, spans, size)
    -- The spans advance by measured width, so the size handed to ui.measure is also the size handed to ui.label.
    size = size or 16
    local width = 0
    for _, span in spans do
        local text = caption(span)
        ui.label(x + width, y, text, size, span.color)
        local advance = ui.measure(text, size)
        width += advance
    end
    return width
end

function ui.view(id, x, y, width, height)
    local prefix = key(id)
    local tree = views[prefix]
    assert(tree, "ui.view: mount the view first")
    local events = {}
    -- A style sheet cannot change while one tree is drawn, so a name resolves once per frame. Only the fields the
    -- chain sets come from ui.style_fields: a node hands down what its style really says, not the theme default.
    local named_cache = {}
    local function named_of(name)
        local style = named_cache[name]
        if style == nil then
            local resolved, fields = ui.style(name), ui.style_fields(name)
            style = {
                pad = resolved.pad, gap = resolved.gap, text_size = fields.text_size,
                background = fields.background, border = fields.border,
            }
            named_cache[name] = style
        end
        return style
    end
    local draw, render

    draw = function(node, rect, inherited_size)
        local kind = node.kind
        local fields = node.inline or {}
        local style_name = node.style_name
        local named = if style_name then named_of(style_name) else nil
        -- pad and gap are this node's own layout values: its inline table, else its named style, else zero. They are
        -- never inherited from a parent node.
        local pad = fields.pad or (named and named.pad) or 0
        local gap = fields.gap or (named and named.gap) or 0
        local x, y, w, h = rect.x + pad, rect.y + pad, rect.w - pad * 2, rect.h - pad * 2
        -- The text size this node resolves to, which is what its children inherit; read back here for the width of
        -- rich_text spans, since a label leaves its size to the widget and the active style.
        local text_size = fields.text_size or (named and named.text_size) or inherited_size
        local name = if node.id then prefix .. ":" .. node.id else ""
        local background = fields.background
        if background == nil and named then background = named.background end
        local border = fields.border
        if border == nil and named then border = named.border end
        -- A panel always paints; anything else paints only when it or its named style has a background.
        if background ~= nil or kind == "panel" then
            ui.panel(rect.x, rect.y, rect.w, rect.h, background, border)
        end
        if kind == "label" then
            -- nil size and colour: the widget resolves the active style, so both inherit from the parent node.
            ui.label(x, y, node.value or caption(node))
        elseif kind == "rich_text" then
            ui.rich_text(x, y, node.spans or {}, text_size)
        elseif kind == "button" then
            if ui.button(name, x, y, w, h, caption(node)) then
                table.insert(events, { id = node.id, kind = "click", value = true })
            end
        elseif kind == "checkbox" or kind == "slider" or kind == "text_field" or kind == "text_area" then
            local next_value, submitted
            if kind == "checkbox" then
                next_value = ui.checkbox(name, x, y, math.min(w, h), node.value)
            elseif kind == "slider" then
                next_value = ui.slider(name, x, y, w, h, node.value, node.min, node.max)
            else
                local edit = if kind == "text_area" then ui.text_area else ui.text_field
                next_value, submitted = edit(name, x, y, w, h, node.value, { hint = caption(node), max = node.max })
            end
            if next_value ~= node.value then
                node.value = next_value
                table.insert(events, { id = node.id, kind = "change", value = next_value })
            end
            if submitted then table.insert(events, { id = node.id, kind = "submit", value = node.value }) end
        elseif kind == "scroll" then
            local height = 0
            for _, child in node.children do height += child.size or 36 end
            height += math.max(0, #node.children - 1) * gap
            ui.scroll(name, x, y, w, h, height, function(top)
                for _, child in node.children do
                    local size = child.size or 36
                    render(child, { x = x, y = top, w = w, h = size }, text_size)
                    top += size + gap
                end
            end)
        elseif kind == "grid" then
            local columns, rows = node.columns or { "*" }, node.rows or { "*" }
            if #columns == 0 or #rows == 0 then return end
            local grid = ui.grid(x, y, w, h, columns, rows, gap, gap)
            for i, child in node.children do
                local row = grid[math.floor((i - 1) / #columns) + 1]
                if row then render(child, row[(i - 1) % #columns + 1], text_size) end
            end
        elseif kind == "row" or kind == "column" then
            local cells
            if #node.children > 0 and flexes(fields, node.children) then
                local items = {}
                for i, child in node.children do items[i] = item(child) end
                -- Flex solves the whole rect; it applies pad and gap itself, so the tree keeps one meaning for both.
                cells = ui.flex(rect.x, rect.y, rect.w, rect.h, {
                    direction = kind,
                    gap = gap,
                    padding = pad,
                    align = fields.align or "stretch",
                    justify = fields.justify or "start",
                    wrap = fields.wrap or false,
                    items = items,
                })
            else
                local sizes = {}
                for i, child in node.children do sizes[i] = child.size or "*" end
                cells = ui.split(x, y, w, h, kind, sizes, gap)
            end
            for i, child in node.children do render(child, cells[i], text_size) end
        else
            for _, child in node.children do
                local a = child.anchor or {}
                local area = ui.anchor(x, y, w, h, a.x0 or 0, a.y0 or 0, a.x1 or 1, a.y1 or 1, a)
                render(child, area, text_size)
            end
        end
        if node.label and name ~= "" then ui.describe(name, node.label) end
    end

    -- The node's style scope brackets the node and its whole subtree: text colour and text size inherit through it,
    -- pad and gap do not. pop runs even when the draw raises, so an error can never unbalance the scope stack.
    render = function(node, rect, inherited_size)
        if rect.w <= 0 or rect.h <= 0 then return end
        if not node.scope then return draw(node, rect, inherited_size) end
        ui.push_style(node.style_name, node.style_spec)
        local ok, err = pcall(draw, node, rect, inherited_size)
        ui.pop_style()
        if not ok then error(err, 0) end
    end

    render(tree.root, { x = x, y = y, w = width, h = height }, nil)
    return events
end

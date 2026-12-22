-- Retained declarative widget trees that draw through the immediate widgets.
local ui, files = ...
local views = {}
local kinds = {
    row = true, column = true, grid = true, overlay = true, scroll = true,
    panel = true, label = true, rich_text = true, button = true, checkbox = true, slider = true, text_field = true, text_area = true,
    image = true, progress = true, dropdown = true,
}
local control = { button = true, checkbox = true, slider = true, text_field = true, text_area = true, scroll = true, dropdown = true }
local defaults = { label = "", checkbox = false, slider = 0, text_field = "", text_area = "", progress = 0, dropdown = 1 }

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
        hover = fields.hover, pressed = fields.pressed, radius = fields.radius, border_width = fields.border_width,
        gradient = fields.gradient, shadow = fields.shadow, blur = fields.blur, image = fields.image,
        image_border = fields.image_border, image_scale = fields.image_scale, image_tile = fields.image_tile,
        outline = fields.outline, outline_color = fields.outline_color, glow = fields.glow, glow_color = fields.glow_color,
        transition = fields.transition,
    }
    for _, value in spec do
        if value ~= nil then return spec end
    end
    return nil
end

local place = { left = 0, center = 0.5, right = 1, top = 0, middle = 0.5, bottom = 1 }

-- Defines several named styles; one may extend another of them.
function ui.define_styles(styles)
    -- A style may extend one that comes later in the file: the ones that can be made are made first.
    local left = styles
    while next(left) do
        local rest, count = {}, 0
        for name, fields in left do
            if fields.extends and left[fields.extends] and fields.extends ~= name then
                rest[name] = fields
            else
                ui.define_style(name, fields)
                count += 1
            end
        end
        assert(count > 0, "ui.define_styles: styles extend each other in a circle")
        left = rest
    end
end

-- Reads an interface from a `*.ui.toml` file: defines its styles and returns its tree, ready for ui.mount.
function ui.load(path)
    local root, styles = files.read(path)
    ui.define_styles(styles)
    return root
end

-- Transactional mount: validation and copying happen before the old tree is replaced.
function ui.mount(id, root)
    local path = nil
    if type(root) == "string" then
        path = root
        root = ui.load(path)
    end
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
        if spec.options then node.options = table.clone(spec.options) end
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
    views[key(id)] = { root = tree, nodes = nodes, path = path, seen = path and files.modified(path), checked = time.unscaled_elapsed }
end

-- While a game is made, a file that was saved again is mounted again; what the player set stays.
local function refresh(id, tree)
    if not tree.path or time.unscaled_elapsed - tree.checked < 0.5 then return tree end
    tree.checked = time.unscaled_elapsed
    local now = files.modified(tree.path)
    if now == nil or now == tree.seen then return tree end
    tree.seen = now
    local ok, err = pcall(ui.mount, id, tree.path)
    if not ok then
        warn(tostring(err))
        return tree
    end
    local fresh = views[key(id)]
    for name, node in fresh.nodes do
        local old = tree.nodes[name]
        if old and old.kind == node.kind then
            if defaults[node.kind] ~= nil then node.value = old.value end
            for field, value in old.changed or {} do node[field] = value end
            node.changed = old.changed
        end
    end
    return fresh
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

local settable = { text = "string", text_key = "string", visible = "boolean", texture = "any", tint = "any", spans = "table", options = "table", tooltip = "string" }

-- Changes a mounted node: its text, picture, options, whether it is there.
function ui.view_set(id, node_id, fields)
    local tree = views[key(id)]
    local node = tree and tree.nodes[node_id]
    assert(node, `ui.view_set: unknown node '{node_id}'`)
    for field, value in fields do
        if field == "value" then
            ui.view_value(id, node_id, value)
            continue
        end
        local wanted = settable[field]
        assert(wanted, `ui.view_set: unknown field '{field}' (allowed: options, spans, text, text_key, texture, tint, tooltip, value, visible)`)
        assert(wanted == "any" or type(value) == wanted, `ui.view_set: {field} is a {wanted}`)
        node[field] = value
        if field == "text" then node.text_key = nil end
        node.changed = node.changed or {}
        node.changed[field] = value
    end
end

-- Where a node was drawn last, or nil when it was not.
function ui.view_rect(id, node_id)
    local tree = views[key(id)]
    local node = tree and tree.nodes[node_id]
    assert(node, `ui.view_rect: unknown node '{node_id}'`)
    local r = node.rect
    return r and { x = r.x, y = r.y, w = r.w, h = r.h }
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
    tree = refresh(id, tree)
    for _, node in tree.nodes do node.rect = nil end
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
                background = fields.background, border = fields.border, paints = fields.gradient or fields.image or fields.blur or fields.shadow,
                transition = fields.transition,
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
        local paints = background ~= nil or fields.gradient or fields.image or fields.blur or fields.shadow or (named and named.paints)
        local transition = fields.transition or (named and named.transition)
        if transition and background ~= nil and name ~= "" then
            background = ui.animate(name .. ":background", background, transition)
        end
        -- Controls paint their own box.
        if kind == "panel" or (paints and not (control[kind] and kind ~= "scroll")) then
            ui.panel(rect.x, rect.y, rect.w, rect.h, background, border)
        end
        if kind == "label" then
            -- nil size and colour: the widget resolves the active style, so both inherit from the parent node.
            local text = if node.value ~= nil then node.value else caption(node)
            local across, down = place[node.text_align or "left"], place[node.text_valign or "top"]
            if across ~= 0 or down ~= 0 then
                local tw, th = ui.measure(text, text_size)
                x += (w - tw) * across
                y += (h - th) * down
            end
            ui.label(x, y, text)
        elseif kind == "rich_text" then
            local across, down = place[node.text_align or "left"], place[node.text_valign or "top"]
            if across ~= 0 or down ~= 0 then
                local width, height = 0, 0
                for _, span in node.spans or {} do
                    local tw, th = ui.measure(caption(span), text_size or 16)
                    width += tw
                    height = math.max(height, th)
                end
                x += (w - width) * across
                y += (h - height) * down
            end
            ui.rich_text(x, y, node.spans or {}, text_size)
        elseif kind == "image" then
            -- A picture that is not chosen yet shows where it will be.
            if node.texture and node.texture ~= "" then
                ui.image(x, y, w, h, node.texture, node.tint)
            else
                ui.panel(x, y, w, h, node.tint or "#ffffff40")
            end
        elseif kind == "progress" then
            ui.progress(x, y, w, h, node.value, node.tint)
        elseif kind == "dropdown" then
            local options = node.options or {}
            local chosen = ui.dropdown(name, x, y, w, h, options, if options[node.value] then node.value else nil, caption(node))
            if chosen and chosen ~= node.value then
                node.value = chosen
                table.insert(events, { id = node.id, kind = "change", value = chosen })
            end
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
        if node.tooltip then ui.tooltip(rect.x, rect.y, rect.w, rect.h, node.tooltip) end
    end

    -- The node's style scope brackets the node and its whole subtree: text colour and text size inherit through it,
    -- pad and gap do not. pop runs even when the draw raises, so an error can never unbalance the scope stack.
    render = function(node, rect, inherited_size)
        if node.visible == false or rect.w <= 0 or rect.h <= 0 then return end
        node.rect = rect
        if not node.scope then return draw(node, rect, inherited_size) end
        ui.push_style(node.style_name, node.style_spec)
        local ok, err = pcall(draw, node, rect, inherited_size)
        ui.pop_style()
        if not ok then error(err, 0) end
    end

    render(tree.root, { x = x, y = y, w = width, h = height }, nil)
    return events
end

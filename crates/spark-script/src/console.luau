-- The `console` global: commands and settings a game registers, typed by a developer or a player while it runs.
-- Loaded by console.rs with the table that becomes the global and the functions of the engine.
local console, native = ...

local commands = {}
local MUTED, ACCENT, BAD = "#8a93a0", "#ffb454", "#ff7b72"
local INPUT, ROW, SIZE = "(console) input", 19, 15
local typed, history, place, scroll, hints = "", {}, 0, 0, {}

local function known(name)
    return commands[string.lower(name)]
end

local function check_name(name, what)
    if type(name) ~= "string" or not string.match(name, "^[%a_][%w_%.%-]*$") then
        error(what .. ": a name has letters, digits, '_', '.' and '-', and starts with a letter", 3)
    end
    if known(name) and known(name).built_in then error(what .. ": '" .. name .. "' belongs to the console", 3) end
end

local function check_options(opts, allowed, what)
    if opts ~= nil and type(opts) ~= "table" then error(what .. ": options must be a table", 3) end
    for k in opts or {} do
        if not table.find(allowed, k) then
            error(what .. ": unknown option '" .. tostring(k) .. "' (allowed: " .. table.concat(allowed, ", ") .. ")", 3)
        end
    end
    return opts or {}
end

function console.command(name, action, opts)
    check_name(name, "console.command")
    if type(action) ~= "function" then error("console.command: the second argument must be a function", 2) end
    opts = check_options(opts, { "help", "usage", "cheat", "complete" }, "console.command")
    commands[string.lower(name)] = { name = name, action = action, help = opts.help, usage = opts.usage, cheat = opts.cheat, complete = opts.complete }
end

-- A value from what was typed, of the kind the setting has.
local function read(setting, text)
    if type(setting.value) == "boolean" then
        local word = string.lower(text)
        if word == "1" or word == "true" or word == "on" then return true end
        if word == "0" or word == "false" or word == "off" then return false end
        error("expected on or off", 0)
    elseif type(setting.value) == "number" then
        local n = tonumber(text)
        if not n or n ~= n then error("expected a number", 0) end
        if setting.min and n < setting.min or setting.max and n > setting.max then
            error("must be between " .. (setting.min or "-inf") .. " and " .. (setting.max or "inf"), 0)
        end
        return n
    end
    if setting.options and not table.find(setting.options, text) then
        error("expected one of " .. table.concat(setting.options, ", "), 0)
    end
    return text
end

local function assign(setting, value)
    if typeof(value) ~= typeof(setting.value) then
        error("console: '" .. setting.name .. "' is a " .. typeof(setting.value) .. ", not a " .. typeof(value), 3)
    end
    if value ~= setting.value then
        setting.value = value
        if setting.changed then setting.changed(value) end
    end
end

function console.setting(name, value, opts)
    check_name(name, "console.setting")
    local kind = type(value)
    if kind ~= "boolean" and kind ~= "number" and kind ~= "string" then
        error("console.setting: the value must be true/false, a number or a string", 2)
    end
    opts = check_options(opts, { "help", "min", "max", "options", "cheat", "changed" }, "console.setting")
    commands[string.lower(name)] = {
        name = name, value = value, usual = value, setting = true, help = opts.help, min = opts.min, max = opts.max,
        options = opts.options, cheat = opts.cheat, changed = opts.changed,
    }
end

local function setting(name, what)
    local found = type(name) == "string" and known(name)
    if not found or not found.setting then error(what .. ": there is no setting '" .. tostring(name) .. "'", 3) end
    return found
end

function console.get(name)
    return setting(name, "console.get").value
end

function console.set(name, value)
    assign(setting(name, "console.set"), value)
end

function console.names()
    local out = {}
    for _, c in commands do table.insert(out, c.name) end
    table.sort(out)
    return out
end

-- Splits a line into commands and words: `give "long sword" 2; god on`.
local function split(line)
    local all, words, word, quote = {}, {}, nil, false
    for _, code in utf8.codes(line) do
        local c = utf8.char(code)
        if quote then
            if c == '"' then quote = false else word ..= c end
        elseif c == '"' then
            quote, word = true, word or ""
        elseif c == ";" or c == " " or c == "\t" then
            if word then table.insert(words, word) end
            word = nil
            if c == ";" and #words > 0 then
                table.insert(all, words)
                words = {}
            end
        else
            word = (word or "") .. c
        end
    end
    if word then table.insert(words, word) end
    if #words > 0 then table.insert(all, words) end
    return all
end

local function show(value)
    if type(value) == "boolean" then return if value then "on" else "off" end
    return tostring(value)
end

local function run_one(words)
    local command = known(words[1])
    if not command then
        native.print("Unknown command '" .. words[1] .. "'. Type help for the list.", BAD)
        return false
    end
    if command.cheat and not console.cheats then
        native.print(command.name .. " is a cheat, and cheats are off.", BAD)
        return false
    end
    local ok, result
    if command.setting then
        if #words == 1 then
            native.print(command.name .. " = " .. show(command.value) .. (if command.help then "   " .. command.help else ""))
            return true
        end
        ok, result = pcall(function()
            assign(command, read(command, table.concat(words, " ", 2)))
            return command.name .. " = " .. show(command.value)
        end)
    else
        ok, result = pcall(command.action, table.unpack(words, 2))
    end
    if not ok then
        native.print(command.name .. ": " .. native.message(result), BAD)
    elseif result ~= nil then
        native.print(show(result))
    end
    return ok
end

function console.run(line)
    if type(line) ~= "string" then error("console.run: expected a line of text, got " .. type(line), 2) end
    if string.sub(line, 1, 1) == "=" then
        local ok, result = pcall(native.evaluate, string.sub(line, 2))
        if ok then native.print(result) else native.print(native.message(result), BAD) end
        return ok
    end
    local done = true
    for _, words in split(line) do done = run_one(words) and done end
    return done
end

function console.print(...)
    local parts = {}
    for i = 1, select("#", ...) do parts[i] = tostring((select(i, ...))) end
    native.print(table.concat(parts, "\t"))
end

function console.clear()
    native.clear()
end

-- ---- what every console has -----------------------------------------------------------------

local function built_in(name, usage, help, action, complete)
    commands[name] = { name = name, usage = usage, help = help, action = action, complete = complete, built_in = true }
end

built_in("help", "[name]", "Lists the commands, or explains one", function(name)
    if name then
        local c = known(name)
        if not c then error("there is no command '" .. name .. "'", 0) end
        native.print(c.name .. (if c.usage then " " .. c.usage else "") .. (if c.setting then " = " .. show(c.value) .. "   (at first " .. show(c.usual) .. ")" else ""), ACCENT)
        if c.help then native.print("    " .. c.help) end
        return
    end
    for _, each in console.names() do
        local c = known(each)
        local left = c.name .. (if c.setting then " = " .. show(c.value) elseif c.usage then " " .. c.usage else "")
        native.print(string.format("%-30s %s", left, c.help or ""), if c.cheat then MUTED else nil)
    end
end, function() return console.names() end)
built_in("clear", nil, "Empties the console", function() native.clear() end)
built_in("echo", "text", "Prints a text", function(...) return table.concat({ ... }, " ") end)
built_in("reset", "name", "Gives a setting its first value back", function(name)
    local c = setting(name or "", "reset")
    assign(c, c.usual)
    return c.name .. " = " .. show(c.value)
end, function()
    local out = {}
    for _, c in commands do if c.setting then table.insert(out, c.name) end end
    return out
end)
built_in("quit", nil, "Ends the game", function() quit() end)

-- ---- the picture ----------------------------------------------------------------------------

-- What the last word of the line may become.
local function suggest(line)
    local start = string.match(line, "^.*;%s*()") or 1
    local part = string.sub(line, start)
    if string.sub(line, 1, 1) == "=" or part == "" then return {}, #line end
    local first, rest = string.match(part, "^%s*(%S+)%s+(.*)$")
    local list, word
    if first then
        word = string.match(rest, "(%S*)$")
        local c = known(first)
        if not c then return {}, #line end
        if c.setting then
            list = c.options or (if type(c.value) == "boolean" then { "on", "off" } else {})
        elseif c.complete then
            local ok, given = pcall(c.complete, word)
            list = if ok and type(given) == "table" then given else {}
        else
            list = {}
        end
    else
        word, list = string.match(part, "^%s*(.*)$"), console.names()
    end
    local out, lower = {}, string.lower(word)
    for _, name in list do
        name = tostring(name)
        if string.sub(string.lower(name), 1, #lower) == lower and string.lower(name) ~= lower then table.insert(out, name) end
        if #out == 8 then break end
    end
    return out, #line - #word
end

local function enter(line)
    if line == "" then return end
    native.print("> " .. line, ACCENT)
    if history[#history] ~= line then table.insert(history, line) end
    if #history > 100 then table.remove(history, 1) end
    typed, place, scroll = "", 0, 0
    console.run(line)
end

local function picture()
    local w, h = screen.width, math.floor(screen.height * 0.5)
    local x, bottom = 12, h - 34
    draw.rect(0, 0, w, h, "#0d1117f0", { shadow = { y = 2, blur = 12, color = "#000000a0" } })
    -- Lines, the newest at the bottom.
    local count = native.count()
    local rows = math.floor((bottom - 8) / ROW)
    local x0, y0 = screen.mouse()
    if x0 >= 0 and y0 < h then scroll += native.wheel() * 3 end
    if native.pressed("pageup") then scroll += rows - 1 end
    if native.pressed("pagedown") then scroll -= rows - 1 end
    scroll = math.clamp(math.floor(scroll), 0, math.max(0, count - rows))
    for i, line in native.lines(math.max(0, count - scroll - rows), math.min(rows, count)) do
        draw.text(line.text, x, bottom - 4 - (math.min(rows, count) - i + 1) * ROW, { size = SIZE, color = line.color or "#d5dbe3" })
    end
    if scroll > 0 then draw.text("v " .. scroll, w - 12, bottom - 4, { size = SIZE, color = ACCENT, align = "bottom_right" }) end
    draw.rect(0, bottom, w, 1, "#30363d")
    -- The line that is typed.
    if native.pressed("up") and #history > 0 then
        place = math.min(#history, place + 1)
        typed = history[#history - place + 1]
    elseif native.pressed("down") and place > 0 then
        place -= 1
        typed = if place == 0 then "" else history[#history - place + 1]
    end
    local found, from = suggest(typed)
    if native.pressed("tab") and found[1] then
        typed = string.sub(typed, 1, from) .. found[1] .. " "
        found = {}
    end
    if ui.focused() ~= INPUT then ui.focus(INPUT) end
    local text, done = ui.text_field(INPUT, x - 4, bottom + 4, w - 16, 26, typed, { hint = "help", max = 1000 })
    typed = text
    hints = found
    if #hints > 0 then
        local _, tall = 0, #hints * ROW + 8
        draw.rect(x, h + 2, 420, tall, "#161b22f8", { radius = 4, border = 1, border_color = "#30363d" })
        for i, name in hints do
            local c = known(name)
            draw.text(name, x + 10, h + 6 + (i - 1) * ROW, { size = SIZE, color = if i == 1 then ACCENT else "#d5dbe3" })
            if c and c.help then draw.text(c.help, x + 180, h + 6 + (i - 1) * ROW, { size = SIZE - 2, color = MUTED }) end
        end
    end
    if done then enter(typed) end
end

return function()
    draw.on_top(function()
        draw.push()
        local ok, err = pcall(picture)
        draw.pop()
        if not ok then error(err, 0) end
    end)
end

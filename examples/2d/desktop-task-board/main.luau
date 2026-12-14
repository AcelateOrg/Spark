local SAMPLE_COUNT = 5000
local ROW_HEIGHT = 38
local palette = {
    background = "#101820",
    panel = "#17232D",
    row = "#1D2D38",
    selected = "#224459",
    edge = "#30424F",
    accent = "#68D9B6",
    ink = "#ECF5F7",
    muted = "#A5BAC4",
}

-- Only edits and user-created rows go into the save file. Sample tasks are deterministic.
local store
local visible = {}
local visible_count = 0
local completed_count = 0
local list_revision = 0
local filter = 1
local query = ""
local selected
local draft = ""
local draft_note = ""
local new_draft = ""
local creating = false
local focus_new = false
local saved_until = 0
local cached_sample = ""

local function fold(text)
    -- Luau's string.lower handles ASCII. Fold Russian letters for the localized sample rows too.
    return string.lower((string.gsub(text, "[\208\209][\128-\191]", function(letter)
        local cp = utf8.codepoint(letter)
        if cp >= 0x410 and cp <= 0x42F then return utf8.char(cp + 32) end
        if cp == 0x401 then return "ё" end
        return letter
    end)))
end

local function total()
    return SAMPLE_COUNT + #store.added
end

local function task_name(id)
    if id > SAMPLE_COUNT then return store.added[id - SAMPLE_COUNT].name end
    return store.renamed[tostring(id)] or string.format("%s %04d", cached_sample, id)
end

local function done(id)
    if id > SAMPLE_COUNT then return store.added[id - SAMPLE_COUNT].done end
    return store.done[tostring(id)] == true
end

local function refresh(reset_scroll)
    visible_count = 0
    completed_count = 0
    local needle = fold(query)
    local sample_matches = needle == "" or string.find(fold(cached_sample), needle, 1, true) ~= nil
    for id = 1, total() do
        local completed = done(id)
        if completed then completed_count += 1 end
        local status_matches = filter == 1 or (filter == 2 and not completed) or (filter == 3 and completed)
        if status_matches then
            local default_name = id <= SAMPLE_COUNT and store.renamed[tostring(id)] == nil
            if (default_name and sample_matches) or needle == "" or string.find(fold(task_name(id)), needle, 1, true) then
                visible_count += 1
                visible[visible_count] = id
            end
        end
    end
    if reset_scroll then list_revision += 1 end
end

local function persist()
    save.set("task-board", store)
    saved_until = time.unscaled_elapsed + 2.5
end

local function pick(id)
    selected = id
    draft = task_name(id)
    draft_note = store.notes[tostring(id)] or ""
end

local function save_name()
    local name = string.match(draft, "^%s*(.-)%s*$")
    if name == "" or not selected then return end
    if selected > SAMPLE_COUNT then
        store.added[selected - SAMPLE_COUNT].name = name
    else
        store.renamed[tostring(selected)] = name
    end
    draft = name
    store.notes[tostring(selected)] = if draft_note == "" then nil else draft_note
    persist()
    refresh(false)
end

local function toggle_selected()
    if selected > SAMPLE_COUNT then
        local task = store.added[selected - SAMPLE_COUNT]
        task.done = not task.done
    else
        local key = tostring(selected)
        store.done[key] = if store.done[key] then nil else true
    end
    persist()
    refresh(false)
end

local function add_task()
    local name = string.match(new_draft, "^%s*(.-)%s*$")
    if name == "" then return false end
    table.insert(store.added, { name = name, done = false })
    creating = false
    query = name
    filter = 1
    pick(total())
    persist()
    refresh(true)
    return true
end

function start()
    store = save.get("task-board", { language = "en", done = {}, renamed = {}, added = {} })
    store.notes = store.notes or {}
    locale.load("locales/en.json")
    locale.load("locales/ru.json")
    locale.language = store.language
    cached_sample = tr("sample")
    window.title = tr("title")
    window:min_size(360, 480)
    ui.theme({
        panel = palette.panel,
        widget = palette.row,
        widget_hover = palette.selected,
        widget_pressed = "#10242F",
        track = palette.background,
        border = palette.edge,
        text = palette.ink,
        focus = palette.accent,
        fill = palette.accent,
        button_text_size = 17,
    })
    ui.navigation(true)
    ui.mount("board-summary", { kind = "label", id = "summary", style = { color = palette.muted, text_size = 15 } })
    refresh(true)
end

local function toolbar(x, y, w)
    local parts = ui.grid(x, y, w, 94, { "*", 128 }, { 42, 42 }, 12, 10)
    local heading = parts[1][1]
    ui.label(heading.x, heading.y + 2, tr("title"), 30, palette.ink)
    local language = parts[1][2]
    if ui.button("language", language.x, language.y, language.w, language.h, tr("language")) then
        local showing_saved_name = selected ~= nil and draft == task_name(selected)
        locale.language = if locale.language == "en" then "ru" else "en"
        store.language = locale.language
        cached_sample = tr("sample")
        window.title = tr("title")
        if showing_saved_name then draft = task_name(selected) end
        persist()
        refresh(false)
    end
    local field = parts[2][1]
    local updated = ui.text_field("search", field.x, field.y, field.w, field.h, query, { hint = tr("search"), max = 120 })
    if updated ~= query then
        query = updated
        refresh(true)
    end
    local add = parts[2][2]
    if ui.button("new", add.x, add.y, add.w, add.h, tr("new")) then
        creating = true
        new_draft = ""
        focus_new = true
    end
end

local function draw_list(rect)
    local x, y, w, h = rect.x, rect.y, rect.w, rect.h
    ui.panel(x, y, w, h, palette.panel, palette.edge)
    local next_filter = ui.tabs("filter", x + 12, y + 12, w - 24, 34, { tr("all"), tr("open"), tr("done") }, filter, palette.accent)
    if next_filter ~= filter then
        filter = next_filter
        refresh(true)
    end
    if visible_count == 0 then
        ui.label(x + 16, y + 62, tr("empty"), 17, palette.muted)
        return
    end
    ui.list("tasks:" .. list_revision, x + 12, y + 56, w - 24, h - 68, visible_count, ROW_HEIGHT, function(row, ry, rw)
        local id = visible[row]
        local status = if done(id) then "[x]  " else "[ ]  "
        if id == selected then ui.panel(x + 12, ry, 3, ROW_HEIGHT - 3, palette.accent) end
        if ui.button("task:" .. id, x + 18, ry, rw - 12, ROW_HEIGHT - 3, status .. task_name(id)) then pick(id) end
    end)
end

local function draw_detail(rect)
    local x, y, w, h = rect.x, rect.y, rect.w, rect.h
    ui.panel(x, y, w, h, palette.panel, palette.edge)
    -- A column of labels and buttons: flex places it from the panel rect, so it fits any window size.
    local items = { { basis = 22 } }
    if selected then
        items[#items + 1] = { basis = 38 }
        items[#items + 1] = { basis = 34 }
        if h >= 200 then items[#items + 1] = { basis = 0, grow = 1 } end
    else
        items[#items + 1] = { basis = 15 }
    end
    local cells = ui.flex(x, y, w, h, { direction = "column", gap = 10, padding = 14, items = items })
    ui.label(cells[1].x, cells[1].y, tr("selected"), 22, palette.ink)
    if not selected then
        ui.label(cells[2].x, cells[2].y, tr("pick"), 15, palette.muted)
        return
    end
    local name, entered = ui.text_field("name", cells[2].x, cells[2].y, cells[2].w, cells[2].h, draft, { hint = tr("name"), max = 120 })
    draft = name
    local actions = ui.flex(cells[3].x, cells[3].y, cells[3].w, cells[3].h, {
        direction = "row",
        gap = 8,
        items = { { basis = "*", min_size = 120 }, { basis = "*", min_size = 120 } },
    })
    local save_button, status_button = actions[1], actions[2]
    if ui.button("save", save_button.x, save_button.y, save_button.w, save_button.h, tr("apply")) or entered then save_name() end
    if ui.button("toggle", status_button.x, status_button.y, status_button.w, status_button.h, tr(if done(selected) then "reopen" else "complete")) then
        toggle_selected()
    end
    if cells[4] then
        local notes, submit = ui.text_area("notes", cells[4].x, cells[4].y, cells[4].w, cells[4].h, draft_note, { hint = tr("notes"), max = 2048 })
        draft_note = notes
        if submit then save_name() end
    end
end

function render()
    local w, h = screen.width, screen.height
    ui.panel(0, 0, w, h, palette.background)
    if creating then
        -- The underlying board has no interactive widgets while the dialog is open.
        local width = math.min(w - 24, 470)
        local closed = ui.modal("create", width, 204, tr("new"), function(x, y, body_width)
            if focus_new then
                ui.focus("new-name")
                focus_new = false
            end
            local updated, entered = ui.text_field("new-name", x, y, body_width, 42, new_draft, { hint = tr("name"), max = 120 })
            new_draft = updated
            if ui.button("create", x, y + 104, 128, 36, tr("create")) or entered then add_task() end
        end, tr("cancel"))
        if closed then creating = false end
        return
    end

    local margin = if w >= 760 then 26 else 12
    local content = w - 2 * margin
    toolbar(margin, 18, content)
    local body_height = h - 176
    if w >= 760 then
        local sections = ui.grid(margin, 126, content, body_height, { "*", 300 }, { "*" }, 14, 0)[1]
        draw_list(sections[1])
        draw_detail(sections[2])
    else
        local sections = ui.grid(margin, 126, content, body_height, { "*" }, { "*", 240 }, 0, 12)
        draw_list(sections[1][1])
        draw_detail(sections[2][1])
    end
    local summary = tr("summary", { done = completed_count, total = total() })
    ui.view_value("board-summary", "summary", summary)
    ui.view("board-summary", margin, h - 35, content, 25)
    if time.unscaled_elapsed < saved_until then
        ui.label(w - margin - 170, h - 35, tr("saved"), 15, palette.accent)
    end
end

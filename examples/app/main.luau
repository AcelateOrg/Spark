-- Spark UI: standard controls with the built-in theme.
local tab, clicks, enabled, checked, amount, choice, dialog
local name, notes
local choices = { "Первый вариант", "Второй вариант", "Третий вариант" }

local function reset()
    tab, clicks, enabled, checked, amount, choice, dialog = 1, 0, true, false, 0.65, 1, false
    name, notes = "", ""
end

function start()
    reset()
    ui.navigation(true)
end

local function buttons(x, y, w)
    ui.label(x, y, "Кнопки", 22)
    if ui.button("press", x, y + 42, w, 42, "Нажать") then clicks += 1 end
    ui.label(x, y + 96, "Нажатий: " .. clicks, 16)
    if ui.button("toggle", x, y + 140, w, 42, enabled and "Переключатель: вкл." or "Переключатель: выкл.") then
        enabled = not enabled
    end
    checked = ui.checkbox("check", x, y + 207, 24, checked)
    ui.describe("check", "Флажок")
    ui.label(x + 36, y + 207, checked and "Флажок установлен" or "Флажок", 17)
    if ui.button("open", x, y + 272, w, 42, "Открыть диалог") then dialog = true end
end

local function inputs(x, y, w)
    ui.label(x, y, "Текст", 22)
    name = ui.text_field("name", x, y + 42, w, 42, name, { hint = "Введите имя", max = 18 })
    ui.label(x, y + 96, name == "" and "Привет, Spark!" or "Привет, " .. name .. "!", 16)
    ui.label(x, y + 148, "Многострочное поле", 17)
    notes = ui.text_area("notes", x, y + 184, w, 130, notes, { hint = "Введите текст...", max = 500 })
end

local function values(x, y, w)
    ui.label(x, y, "Значения", 22)
    amount = ui.slider("slider", x, y + 47, w, 32, amount, 0, 1)
    ui.describe("slider", "Значение")
    ui.label(x, y + 96, "Значение: " .. math.round(amount * 100) .. "%", 16)
    ui.label(x, y + 148, "Прогресс", 17)
    ui.progress(x, y + 188, w, 16, amount)
    ui.label(x, y + 235, "Выпадающий список", 17)
    choice = ui.dropdown("select", x, y + 272, w, 42, choices, choice) or choice
end

local function table_view(x, y, w, h)
    local rows = {
        { "Кнопка", tostring(clicks) }, { "Переключатель", enabled and "Вкл." or "Выкл." },
        { "Флажок", checked and "Да" or "Нет" }, { "Имя", name }, { "Список", choices[choice] },
        { "Прогресс", math.round(amount * 100) .. "%" },
    }
    ui.table("data", x, y, w, h, { { title = "Элемент", width = "*" }, { title = "Значение", width = "*" } },
        #rows, 42, function(row, column, cx, cy)
            ui.label(cx + 8, cy + 8, rows[row][column], 17)
        end)
end

function render()
    local w = math.min(screen.width - 40, 1080)
    local h = math.min(screen.height - 40, 548)
    local x, y = (screen.width - w) / 2, (screen.height - h) / 2
    ui.label(x, y, "Spark UI", 32)
    if ui.button("reset", x + w - 124, y, 124, 38, "Сбросить") then reset() end
    tab = ui.tabs("tabs", x, y + 62, w, 40, { "Элементы управления", "Таблица значений" }, tab)
    local top, height = y + 118, h - 118
    ui.panel(x, top, w, height)
    if tab == 2 then
        table_view(x + 16, top + 16, w - 32, height - 32)
    else
        local columns = w >= 860 and 3 or 1
        local cell = (w - 48 - (columns - 1) * 32) / columns
        ui.scroll("widgets", x, top, w, height, 48 + 360 * (3 / columns), function(origin)
            for i, render_group in { buttons, inputs, values } do
                render_group(x + 24 + ((i - 1) % columns) * (cell + 32),
                    origin + 24 + math.floor((i - 1) / columns) * 360, cell)
            end
        end)
    end
    if dialog and ui.modal("dialog", math.min(380, w), 190, "Диалоговое окно", function(dx, dy)
        ui.label(dx, dy, "Стандартное окно Spark UI", 18)
        ui.label(dx, dy + 36, "Нажатий: " .. clicks, 16)
    end, "Закрыть") then dialog = false end
end

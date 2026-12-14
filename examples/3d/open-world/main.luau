-- A streamed open world: `world/cell_X_Z.scene` files load around the camera on a background thread and unload
-- behind it. The cells here were authored one by one; `spark world split big.scene --cell 20` writes the same files.
-- WASD flies, Q/E turns, Space/Shift rises and falls. The minimap shows which of the 7x7 cells are loaded.
local yaw = 0
local speed = 22
local climb = 14
local world_cells = 7
local last = "waiting for the first cells"

function start()
    world.on("cell_loaded", function(cell) last = "loaded (" .. cell.x .. ", " .. cell.z .. ")" end)
    world.on("cell_unloaded", function(cell) last = "unloaded (" .. cell.x .. ", " .. cell.z .. ")" end)
    world.stream({ folder = "world", radius = 2, budget = 1 })
    camera.position = vec3(70, 9, 100)
    camera:look_at(vec3(70, 2, 70))
    input.bind({
        left = { "a" },
        right = { "d" },
        forward = { "w" },
        back = { "s" },
    })
end

function update(dt)
    local turn = (input.down("e") and 1 or 0) - (input.down("q") and 1 or 0)
    yaw = yaw - turn * 2 * dt
    local forward = vec3(-math.sin(yaw), 0, -math.cos(yaw))
    local right = vec3(math.cos(yaw), 0, -math.sin(yaw))
    local move = input.vector("left", "right", "back", "forward")
    local lift = (input.down("space") and 1 or 0) - (input.down("shift") and 1 or 0)
    local p = camera.position + (forward * move.y + right * move.x) * speed * dt + vec3(0, lift * climb * dt, 0)
    -- Stay above the ground: this is a fly camera, no gravity and no collisions.
    camera.position = vec3(p.x, math.max(2, p.y), p.z)
    camera:look_at(camera.position + forward + vec3(0, -0.25, 0))
end

function render()
    local s = world.stats()
    draw.text(
        string.format("open world: %d loaded, %d loading", s.cells_loaded, s.cells_loading),
        16,
        16,
        { size = 24, shadow = true }
    )
    draw.text(
        string.format("radius %d cells of %.0f m   loads %d   unloads %d   errors %d", s.radius, s.cell_size, s.loads, s.unloads, s.errors),
        16,
        46,
        { size = 18, shadow = true }
    )
    draw.text(last, 16, 70, { size = 18, color = "#c8d8b0", shadow = true })
    draw.text("WASD fly   Q/E turn   Space/Shift up, down", 16, screen.height - 30, { size = 18, color = "#d8e4c8", shadow = true })

    -- Minimap: every loaded cell is a square, so the moving window of cells is visible at a glance.
    local step = 12
    local ox = screen.width - 16 - world_cells * step
    local oy = 76
    draw.rect(ox - 4, oy - 4, world_cells * step + 8, world_cells * step + 8, "#10182080")
    for _, cell in ipairs(world.cells()) do
        if cell.x >= 0 and cell.x < world_cells and cell.z >= 0 and cell.z < world_cells then
            draw.rect(ox + cell.x * step, oy + cell.z * step, step - 1, step - 1, "#8fd08a")
        end
    end
end

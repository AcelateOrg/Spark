-- A stealth level: a guard patrols behind a wall, sees the player, chases, loses him and searches the last known
-- position. WASD moves the player; walk around the wall to be seen.

local guard
local player
local eyes
local brain
local PATROL = { vec3(-4, 0, -5), vec3(-4, 0, 5) }

local function make_guard_ai()
    eyes = ai.perceive(guard, { sight = { range = 16, fov_deg = 120, targets = { player }, memory = 3 } })
    return ai.tree({ "selector",
        -- Seen: chase the player.
        { "sequence",
            { "condition", function() return eyes:sees(player) end },
            { "action", function(agent)
                if not ai.move_to(agent, player, 4.5) then return "failure" end
                return "running"
            end },
        },
        -- Lost: go where the player was last seen.
        { "sequence",
            { "condition", function() return eyes:last_known(player) ~= nil end },
            { "action", function(agent)
                local at = eyes:last_known(player)
                if at == nil or not ai.move_to(agent, at, 3) then return "failure" end
                return "running"
            end },
        },
        -- Nothing to do: patrol.
        { "action", function(agent)
            ai.patrol(agent, PATROL, 2)
            return "running"
        end },
    })
end

function start()
    sun(vec3(-0.5, -1, -0.3), "white", 1.1)
    sky(true)
    spawn(Mesh.box(30, 1, 30), "#536f55", { position = vec3(0, -0.5, 0), body = "static" })
    -- A long wall splits the level; two stubs make cover on the player's side.
    spawn(Mesh.box(1, 3, 10), "#986e53", { position = vec3(0, 1.5, 0), body = "static" })
    spawn(Mesh.box(6, 3, 1), "#986e53", { position = vec3(4, 1.5, -3), body = "static" })
    spawn(Mesh.box(6, 3, 1), "#986e53", { position = vec3(4, 1.5, 3), body = "static" })

    -- Bake before the characters exist, so the guard can walk its own surface.
    local places = nav.bake({ min = vec3(-12, -1, -12), max = vec3(12, 4, 12), cell = 0.5, radius = 0.3, height = 1.8 })
    assert(places > 0, "the navigation surface is empty")

    guard = spawn(Mesh.cube(0.6), "#c84a4a", {
        name = "Guard",
        position = vec3(-4, 0.9, -5),
        body = { type = "kinematic", shape = "capsule", radius = 0.3, height = 1.8 },
    })
    player = spawn(Mesh.cube(0.6), "#4a7ac8", {
        name = "Player",
        position = vec3(4, 0.9, 0),
        body = { type = "kinematic", shape = "capsule", radius = 0.3, height = 1.8 },
    })

    brain = make_guard_ai()
    input.bind({ left = { "a" }, right = { "d" }, down = { "s" }, up = { "w" } })
end

function fixed_update(dt)
    local move = input.vector("left", "right", "down", "up")
    local step = vec3(move.x, 0, -move.y)
    if length(step) > 0 then
        player:move(normalize(step) * 4 * dt)
    end
end

function update(dt)
    brain:tick(guard, dt)
end

function late_update()
    camera.position = player.position + vec3(7, 8, 10)
    camera:look_at(player.position + vec3(0, 1, 0))
end

function render()
    local state = "Patrolling"
    if eyes:sees(player) then
        state = "CHASE"
    elseif eyes:last_known(player) ~= nil then
        state = "Searching the last known position"
    end
    draw.text(state, 16, 16, { size = 22, shadow = true })
    draw.text("WASD to move; break the guard's line of sight behind a wall", 16, 46, { size = 16, shadow = true })
end

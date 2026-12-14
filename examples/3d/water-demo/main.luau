-- Buoyancy on a wavy sea: a compound boat, a crate that floats and a heavy ball that sinks out of sight.
-- The water surface is drawn as plane tiles moved by `water:height(x, z)`. Esc quits.
local water
local boat
local crate
local tiles = {}
local events = {}

function start()
    sun(vec3(-0.5, -1, -0.3), "white", 1.2)
    sky(true)
    -- The sea floor only catches the sinking ball; the opaque water hides it. Without it, the sky shows through the
    -- hairline gaps between wave tiles, where a tan floor would read as a hole in the sea.
    spawn(Mesh.plane(120), "#c9b07a", { position = vec3(0, -5, 0), body = "static", visible = false })

    water = physics.water({
        min = vec3(-30, -6, -30),
        max = vec3(30, 6, 30),
        level = 0,
        density = 1000,
        drag = 1.2,
        angular_drag = 0.8,
        flow = vec3(0.35, 0, 0.1),
        waves = { amplitude = 0.45, length = 7, speed = 1.8, direction = vec3(1, 0, 0.35) },
    })

    -- Plane tiles sample the same wave sum the physics uses. A coarse grid is enough for a demo and is cheap to move.
    local span, tile = 48, 4
    for ix = 0, span / tile - 1 do
        for iz = 0, span / tile - 1 do
            local x = -span / 2 + tile / 2 + ix * tile
            local z = -span / 2 + tile / 2 + iz * tile
            local object = spawn(Mesh.plane(tile, tile), "#2f7f9e", { position = vec3(x, 0, z) })
            tiles[#tiles + 1] = { object = object, x = x, z = z }
        end
    end

    -- A boat: a wide hull over a narrow keel. When the sea rolls it, the submerged keel pushes it back upright.
    local hull = { shape = "box", size = vec3(1.8, 0.5, 4) }
    local keel = { shape = "box", size = vec3(0.3, 0.8, 3.6), position = vec3(0, -0.6, 0) }
    local volume = 1.8 * 0.5 * 4 + 0.3 * 0.8 * 3.6
    boat = spawn(Mesh.box(1.8, 0.5, 4), "#b4562f", {
        position = vec3(0, 2.5, 0),
        rotation = vec3(0, math.rad(20), math.rad(30)),
    })
    boat:add_body({ type = "dynamic", mass = 0.62 * 1000 * volume, colliders = { hull, keel } })
    boat:on("water_enter", function() events[#events + 1] = "boat entered the water" end)
    boat:on("water_exit", function() events[#events + 1] = "boat left the water" end)

    -- A light crate rides almost on top; the heavy ball sinks and rests on the sand.
    crate = spawn(Mesh.box(1.2, 1.2, 1.2), "#d9a441", { position = vec3(4, 2.5, -2) })
    crate:add_body({ type = "dynamic", mass = 450 })
    spawn(Mesh.sphere(0.6), "#3f4f5f", { position = vec3(-5, 2.5, 2), body = { type = "dynamic", mass = 2500 } })

    camera.position = vec3(11, 6, 15)
    camera:look_at(vec3(0, 0.8, 0))
end

function late_update(dt)
    for _, tile in ipairs(tiles) do
        local y = water:height(tile.x, tile.z)
        tile.object.position = vec3(tile.x, y + 0.02, tile.z)
    end
    while #events > 3 do
        table.remove(events, 1)
    end
end

function render()
    local text = string.format(
        "in_water  boat %.2f   crate %.2f   (waves: amplitude 0.45 m)   Esc quits",
        boat.in_water,
        crate.in_water
    )
    draw.text(text, 16, 16, { size = 20, shadow = true })
    for i, message in ipairs(events) do
        draw.text(message, 16, 44 + (i - 1) * 22, { size = 18, shadow = true })
    end
end

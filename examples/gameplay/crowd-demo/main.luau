-- Thirty walkers cross a walled floor in both directions. Local avoidance keeps the crowd apart, a carving crate
-- removes the ground under it, mud costs extra, and a runtime link opens a shortcut through the wall.
agents = {}
goals = {}
traversals = 0
arrived = 0

local COLORS = { "#ffce73", "#7fc7ff", "#ff8a8a", "#9be28f", "#d2a6ff", "#f5b971" }

function start()
    camera.position = vec3(0, 24, 20)
    camera:look_at(vec3(0, 0, 0))
    spawn(Mesh.box(26, 1, 18), "#536f55", { position = vec3(0, -0.5, 0), body = "static" })
    -- The wall leaves two narrow ways around its ends; the link is the short way through the middle.
    spawn(Mesh.box(1, 3, 12), "#986e53", { position = vec3(0, 1.5, 0), body = "static" })

    local count = nav.bake_mesh({
        min = vec3(-12, -1, -8), max = vec3(12, 4, 8),
        cell = 0.5, radius = 0.3, height = 1.8,
    })
    assert(count > 0, "navigation surface is empty")

    -- A crate that cuts the ground where it stands: agents route around it without a rebake.
    local crate = spawn(Mesh.box(2, 2, 2), "#b08a52", { position = vec3(6.5, 1, 4.5), body = "static" })
    assert(nav.obstacle(crate, { carve = true, radius = 0.25 }), "the crate is not a carving obstacle")

    -- Mud: a high distance cost makes the crowd prefer the dry route.
    nav.mark("mud", vec3(-8, -1, -5), vec3(-4, 1, -2))
    nav.area("mud", 8)

    local link = nav.link(vec3(-1.5, 0, 0), vec3(1.5, 0, 0), {
        bidirectional = true,
        cost = 0.25,
        on_traverse = function()
            traversals = traversals + 1
        end,
    })
    assert(type(link) == "number", "the shortcut link could not be made")

    for i = 1, 30 do
        local side = i % 2 == 0 and 1 or -1
        local lane = ((i - 1) // 2) % 5
        local z = (lane - 2) * 1.7
        local from = vec3(side * -10, 0.3, z)
        local to = vec3(side * 9, 0, z + side * 0.8)
        local unit = spawn(Mesh.cube(0.55), COLORS[(i - 1) % #COLORS + 1], { position = from })
        agents[i] = unit
        goals[i] = to
        local priority = i % 3 == 0 and 0.8 or 0.35
        assert(nav.go(unit, to, { speed = 2.4, radius = 0.3, stop = 0.3, avoidance_priority = priority }),
            "no route for agent " .. i)
    end
end

function update()
    arrived = 0
    for _, unit in agents do
        if nav.arrived(unit) then
            arrived = arrived + 1
        end
    end
end

function render()
    draw.text("Crowd: " .. arrived .. " / " .. #agents .. " arrived, " .. traversals .. " link crossings", 20, 20, { size = 22 })
    draw.text("Avoidance, a carving crate, priced mud and a runtime link", 20, 50, { size = 15 })
end

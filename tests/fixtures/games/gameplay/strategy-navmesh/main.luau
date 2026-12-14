-- A small group follows separate routes around a wall.
units = {}
goals = {}

function start()
    camera.position = vec3(0, 17, 18)
    camera:look_at(vec3(0, 0, 0))
    spawn(Mesh.box(20, 1, 20), "#536f55", { position = vec3(0, -0.5, 0), body = "static" })
    spawn(Mesh.box(1, 2, 8), "#986e53", { name = "wall", position = vec3(0, 1, 0), body = "static" })

    local count = nav.bake_mesh({
        min = vec3(-9, -1, -9), max = vec3(9, 3, 9),
        cell = 0.5, radius = 0.35, height = 1.8,
    })
    assert(count > 0, "navigation surface is empty")

    for i = 1, 3 do
        local z = (i - 2) * 1.5
        local unit = spawn(Mesh.cube(0.7), "#ffce73", { position = vec3(-6, 0.35, z) })
        local goal = vec3(6, 0, z)
        units[i] = unit
        goals[i] = goal
        assert(nav.go(unit, goal, { speed = 3, radius = 0.35, stop = 0.2 }), "no route to goal")
    end
end

function render()
    draw.text("Navigation: three units find routes around the wall", 20, 20, { size = 22 })
end

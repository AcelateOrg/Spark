-- Showcase: projected decals: road arrows on asphalt, scorch marks across a wall and the floor, lit and shadowed like
-- the surfaces they lie on.
function start()
    sun(vec3(-0.5, -0.7, 0.4), "#fff3e0", 2.4)
    sky({ atmosphere = true, turbidity = 2.5, lighting = 1.0 })
    graphics.tonemap = "aces"
    spawn(Mesh.plane(40), Material.pbr("#3b3d40", 0.0, 0.85))
    spawn(Mesh.cube(1), Material.pbr("#b9b2a6", 0.0, 0.9), { position = vec3(0, 2, 4), scale = vec3(10, 4, 0.4) })
    spawn(Mesh.cube(1), Material.pbr("#8a6f55", 0.0, 0.7), { position = vec3(2.5, 0.5, 1.5) })

    for i = 0, 2 do
        decals.add({ texture = "assets/arrow.png", position = vec3(-3 + i * 3, 0, -2), size = vec3(1.2, 2, 0.3), rotation = 0 })
    end
    -- one scorch straddles the corner: the wall part faces -Z, the floor part faces up
    decals.add({ texture = "assets/scorch.png", position = vec3(-1.5, 0.6, 3.8), normal = vec3(0, 0, -1), size = 2.4 })
    decals.add({ texture = "assets/scorch.png", position = vec3(-1.5, 0, 3.3), size = 2.2, rotation = 40 })
    -- a solid-color square on the crate's top and a faded one on the wall
    decals.add({ position = vec3(2.5, 1, 1.5), size = vec3(0.6, 0.6, 0.2), color = "#d8432f" })
    decals.add({ texture = "assets/scorch.png", position = vec3(3, 2.5, 3.8), normal = vec3(0, 0, -1), size = 1.4, color = { 1, 1, 1, 0.5 } })

    camera.position = vec3(0, 4.5, -8)
    camera:look_at(vec3(0, 0.6, 2))
    camera.fov = 55
end

-- Showcase: screen-space global illumination in a box with a red and a green wall: the white blocks pick up their
-- colours, and the corners darken where the sky cannot reach.
function start()
    sun(vec3(0.3, -0.8, 0.5), "#fff4e6", 3.0)
    sky({ atmosphere = true, turbidity = 2, lighting = 0.6 })
    graphics.tonemap = "aces"
    graphics.taa = true
    graphics.ssgi = 1
    graphics.ssgi_distance = 4
    local white = Material.pbr("#e8e4dc", 0.0, 0.9)
    spawn(Mesh.cube(1), white, { position = vec3(0, -0.25, 0), scale = vec3(8, 0.5, 8) })
    spawn(Mesh.cube(1), white, { position = vec3(0, 3, 4), scale = vec3(8, 6, 0.5) })
    spawn(Mesh.cube(1), Material.pbr("#c8281e", 0.0, 0.9), { position = vec3(-4, 3, 0), scale = vec3(0.5, 6, 8) })
    spawn(Mesh.cube(1), Material.pbr("#2a9d3a", 0.0, 0.9), { position = vec3(4, 3, 0), scale = vec3(0.5, 6, 8) })
    spawn(Mesh.cube(1), white, { position = vec3(-2.2, 1.2, 1.2), scale = vec3(1.4, 2.4, 1.4) })
    spawn(Mesh.sphere(0.9), white, { position = vec3(2, 0.9, 0) })
    camera.position = vec3(0, 3, -7.5)
    camera:look_at(vec3(0, 1.6, 1))
    camera.fov = 60
end

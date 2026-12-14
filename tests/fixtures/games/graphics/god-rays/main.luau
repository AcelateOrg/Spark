-- Showcase: a physically based sky, fog and volumetric sun shafts between columns under a roof.
function start()
    sun(vec3(-0.6, -0.35, -0.5), "#ffe2b8", 2.4)
    sky({ atmosphere = true, turbidity = 3, lighting = 1.0 })
    fog("#9fb2c8", 2, 60)
    graphics.volumetric_light = 0.6
    graphics.tonemap = "aces"
    graphics.bloom = { threshold = 1.0, strength = 0.25 }
    graphics.taa = true
    graphics.shadow_distance = 60
    spawn(Mesh.plane(120), Material.pbr("#55585c", 0.0, 0.8))
    for i = 0, 11 do
        local x = (i % 4 - 1.5) * 4
        local z = (math.floor(i / 4) - 1) * 4
        spawn(Mesh.cube(1), Material.pbr("#6b5a48", 0.0, 0.7), { position = vec3(x, 3, z), scale = vec3(0.6, 6, 0.6) })
    end
    spawn(Mesh.cube(1), Material.pbr("#6b5a48", 0.0, 0.7), { position = vec3(0, 6.3, 0), scale = vec3(16, 0.6, 12) })
    camera.position = vec3(-10, 2, -9)
    camera:look_at(vec3(6, 3, 5))
    camera.fov = 70
end

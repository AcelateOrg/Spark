-- Showcase: height fog. Mist fills the low ground between the pillars while their tops and the hill stand clear,
-- lit by a low morning sun whose shafts the fog catches.
function start()
    sun(vec3(-0.7, -0.25, 0.6), "#ffe0b8", 2.6)
    sky({ atmosphere = true, turbidity = 3, lighting = 0.9 })
    fog("#c9d3dc", 2, 70)
    graphics.fog_height = 0.5
    graphics.fog_falloff = 0.45
    graphics.volumetric_light = 0.5
    graphics.tonemap = "aces"
    graphics.taa = true
    spawn(Mesh.plane(200), Material.pbr("#5d6b4f", 0.0, 0.95))
    -- a hill in the back
    spawn(Mesh.sphere(14), Material.pbr("#56654a", 0.0, 0.95), { position = vec3(6, -6, 45) })
    for i = 0, 13 do
        local x = (i % 7 - 3) * 5
        local z = 8 + math.floor(i / 7) * 14
        local h = 4 + (i * 7 % 5)
        spawn(Mesh.cube(1), Material.pbr("#8c8579", 0.0, 0.8), { position = vec3(x, h / 2, z), scale = vec3(1.2, h, 1.2) })
    end
    camera.position = vec3(0, 3, -8)
    camera:look_at(vec3(0, 2.5, 20))
    camera.fov = 65
end

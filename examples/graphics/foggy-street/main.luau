-- Showcase: lamps in the fog. Street lamps glow with halos in the mist, against the ground and the night sky alike, and
-- a searchlight draws its cone in the air: graphics.volumetric_light scatters point and spot lights as well as the sun.
function start()
    sky({ top = "#04060c", bottom = "#0c1018", lighting = 0.1 })
    sun(vec3(-0.3, -1, -0.2), "#334466", 0.1)
    fog("#10141c", 4, 45)
    graphics.volumetric_light = 1
    graphics.taa = true
    graphics.tonemap = "aces"
    graphics.bloom = { threshold = 1.0, strength = 0.3 }
    spawn(Mesh.plane(80), Material.pbr("#24262a", 0.0, 0.6))
    for i = 0, 5 do
        local z = -i * 6
        for _, x in { -4, 4 } do
            spawn(Mesh.cylinder(0.08, 4), Material.pbr("#3a3c40", 0.8, 0.4), { position = vec3(x, 2, z) })
            spawn(Mesh.sphere(0.18), Material.unlit("#ffe0a8"), { position = vec3(x, 4.1, z) })
            light({ color = "#ffcf8a", intensity = 5, range = 9, position = vec3(x, 4.1, z) })
        end
    end
    local searchlight = light({ type = "spot", color = "#cfe4ff", intensity = 40, range = 30, angle = 12,
                                position = vec3(8, 9, -10) })
    searchlight:look_at(vec3(-2, 0, -14))
    camera.position = vec3(0, 2.2, 6)
    camera:look_at(vec3(0, 2.5, -20))
    camera.fov = 65
end

-- Showcase: contact shadows. Small pebbles and thin legs under a far-reaching (so coarse) sun shadow map: only the
-- screen-space contact shadows give them their crisp shadows where they meet the ground.
function start()
    sun(vec3(-0.3, -0.5, 0.6), "#fff1de", 2.8)
    sky({ atmosphere = true, turbidity = 2, lighting = 0.8 })
    graphics.tonemap = "aces"
    graphics.shadow_distance = 200
    graphics.contact_shadows = 1
    spawn(Mesh.plane(60), Material.pbr("#9a958c", 0.0, 0.9))
    for i = 0, 7 do
        spawn(Mesh.sphere(0.12), Material.pbr("#6d5e4c", 0.0, 0.8), { position = vec3((i - 3.5) * 0.4, 0.12, 0) })
        spawn(Mesh.cube(1), Material.pbr("#4d6b8a", 0.0, 0.6), { position = vec3((i - 3.5) * 0.4, 0.15, 0.8), scale = vec3(0.04, 0.3, 0.04) })
    end
    camera.position = vec3(0, 1.2, -2.4)
    camera:look_at(vec3(0, 0.1, 0.4))
    camera.fov = 50
end

-- Showcase: temporal upscaling at two thirds. The 3D scene renders at 0.67 of the window and TAA
-- reconstructs it at full size; thin pillars and a railing show what the Catmull-Rom kernel keeps.
function start()
    sun(vec3(-0.5, -1, -0.4), "#fff1d6", 2.5)
    sky({ atmosphere = true, turbidity = 3.0, lighting = 1.0 })
    graphics.tonemap = "aces"
    graphics.taa = true
    graphics.render_scale = 0.67
    graphics.msaa = 1
    spawn(Mesh.plane(60), Material.pbr("#8d8f93", 0.0, 0.7))
    local deck = spawn(Mesh.plane(7), Material.pbr("#2d4a68", 0.4, 0.25), { position = vec3(0, 0.02, 0) })
    deck.cast_shadow = false
    -- High-frequency edges: thin pillars, small spheres and a railing across the view.
    for i = 1, 12 do
        local x = (i - 6.5) * 1.6
        spawn(Mesh.cube(0.18), Material.pbr("#e8e2d4", 0.0, 0.35), { position = vec3(x, 1.5, 4), scale = vec3(1, 6, 1) })
        spawn(Mesh.sphere(0.28), Material.pbr("#b23a2f", 0.0, 0.3), { position = vec3(x, 3.4, 4) })
    end
    spawn(Mesh.cube(0.12), Material.pbr("#cfc8b8", 0.0, 0.3), { position = vec3(0, 2.0, 4), scale = vec3(14, 1, 1) })
    camera.position = vec3(0, 2.0, -8)
    camera:look_at(vec3(0, 1.8, 4))
    camera.fov = 55
end

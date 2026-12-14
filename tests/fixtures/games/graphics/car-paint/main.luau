-- Showcase: the same paints with and without a clear coat (front row coated), lit by a sky and a warm key light.
function start()
    sun(vec3(-0.4, -0.6, 0.5), "#fff1de", 2.5)
    sky({ atmosphere = true, turbidity = 2, lighting = 1.0 })
    graphics.tonemap = "aces"
    graphics.ssr = 1
    spawn(Mesh.plane(60), Material.pbr("#3a3d42", 0.0, 0.5))
    local paints = { { "#a3121c", 0.0, 0.55 }, { "#123f8a", 0.6, 0.45 }, { "#1c1c1f", 0.0, 0.6 }, { "#c9a227", 1.0, 0.4 } }
    for i, p in ipairs(paints) do
        local x = (i - 2.5) * 2.4
        spawn(Mesh.sphere(0.9), Material.pbr(p[1], p[2], p[3]), { position = vec3(x, 0.9, 2.2) })
        spawn(Mesh.sphere(0.9), Material.pbr(p[1], p[2], p[3]):with_clearcoat(1, 0.04), { position = vec3(x, 0.9, -0.6) })
    end
    camera.position = vec3(0, 3.2, -7.5)
    camera:look_at(vec3(0, 0.8, 1))
    camera.fov = 55
end

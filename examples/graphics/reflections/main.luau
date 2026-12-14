-- Showcase: screen-space reflections of colored pillars on a polished floor at sunset.
function start()
    sun(vec3(-0.5, -0.3, -0.6), "#ffd6a8", 2.2)
    sky({ atmosphere = true, turbidity = 2.5, lighting = 1.0 })
    graphics.ssr = 1
    graphics.ssr_distance = 40
    graphics.tonemap = "aces"
    graphics.taa = true
    spawn(Mesh.plane(80), Material.pbr("#202226", 0.0, 0.08))
    local colors = { "#d8432f", "#e0a530", "#3fa35a", "#2f7fd8", "#9b4fd0" }
    for i, c in ipairs(colors) do
        local x = (i - 3) * 3
        spawn(Mesh.cube(1), Material.pbr(c, 0.0, 0.4), { position = vec3(x, 1.5, 4), scale = vec3(1, 3, 1) })
        spawn(Mesh.sphere(0.7), Material.pbr("#e8e8e8", 1.0, 0.15), { position = vec3(x, 0.7, 0) })
    end
    camera.position = vec3(0, 2.2, -9)
    camera:look_at(vec3(0, 0.8, 3))
    camera.fov = 60
end

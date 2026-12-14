-- Showcase: fabric sheen. Front row: velvet, satin and felt with Material:with_sheen; back row: the same colours
-- without it. Sheen glows where light grazes the fibres, the soft rim of cloth.
function start()
    sun(vec3(0.6, -0.35, 0.7), "#fff1de", 2.6)
    sky({ atmosphere = true, turbidity = 2, lighting = 0.9 })
    graphics.tonemap = "aces"
    spawn(Mesh.plane(40), Material.pbr("#3d3a36", 0.0, 0.8))
    local fabrics = { { "#6a0f2a", 1.0, 0.9 }, { "#1d3b7a", 0.8, 0.35 }, { "#2f5a2a", 1.0, 0.6 }, { "#8a6a20", 0.7, 0.5 } }
    for i, f in ipairs(fabrics) do
        local x = (i - 2.5) * 2.3
        spawn(Mesh.sphere(0.9), Material.pbr(f[1], 0.0, 0.9):with_sheen(f[2], f[3]), { position = vec3(x, 0.9, -0.5) })
        spawn(Mesh.sphere(0.9), Material.pbr(f[1], 0.0, 0.9), { position = vec3(x, 0.9, 2.3) })
    end
    camera.position = vec3(0, 3, -7.5)
    camera:look_at(vec3(0, 0.8, 1))
    camera.fov = 55
end

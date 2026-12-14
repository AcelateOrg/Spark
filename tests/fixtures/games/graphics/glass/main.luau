-- Showcase: transmissive materials over colored blocks. Left to right: clear glass, thick green glass, water and
-- frosted ice. The panes refract only the opaque scene of this frame, so their neighbors never leak through.
function start()
    sun(vec3(-0.4, -0.6, 0.5), "#fff4e0", 2.5)
    sky({ atmosphere = true, turbidity = 2, lighting = 1.0 })
    graphics.tonemap = "aces"
    graphics.ssr = 1
    spawn(Mesh.plane(60), Material.pbr("#2c2f33", 0.0, 0.6))
    local colors = { "#e0483e", "#2f9e58", "#356cc4", "#e0b23a" }
    for i, color in ipairs(colors) do
        -- At z = 4 the camera sees a block through the pane of its x only when the block sits 1.5x farther out.
        spawn(Mesh.cube(1.8), Material.pbr(color, 0, 0.4), { position = vec3((i - 2.5) * 3.3, 1.5, 4.0) })
    end
    local panes = {
        Material.pbr("#ffffff", 0, 0.05):with_transmission(1, 1.5, 0.05, "#ffffff"),
        Material.pbr("#5fd08a", 0, 0.05):with_transmission(1, 1.5, 0.18, "#5fd08a"),
        Material.pbr("#a8d8ff", 0, 0.1):with_transmission(1, 1.33, 0.4, "#a8d8ff"),
        Material.pbr("#dff2ff", 0, 0.45):with_transmission(1, 1.31, 0.3, "#dff2ff"),
    }
    for i, material in ipairs(panes) do
        spawn(Mesh.cube(1.9), material, { position = vec3((i - 2.5) * 2.2, 1.5, 0) })
    end
    camera.position = vec3(0, 1.5, -8)
    camera:look_at(vec3(0, 1.5, 0))
    camera.fov = 50
end

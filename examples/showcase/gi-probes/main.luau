--!strict
-- Showcase: diffuse irradiance probes. Both coloured walls stand behind the camera, so neither is ever on screen;
-- screen-space GI could not see them. The probes voxelize the whole scene and gather their light anyway, and the white
-- floor, cube and sphere in front pick up the red and green tint. The walls are unlit, i.e. emissive to a probe.
-- M switches to two local boxes: in the probes view the strip between them receives no GI.
-- P toggles the gathered light; C shows coverage (red: none, green: full), even when a room is dark.
-- Press M again to restore the single grid.
function start()
    -- The sun travels towards -Z, so it lights the floor in front of the camera; the walls are their own light source.
    sun(vec3(0.15, -0.75, -0.65), "#fff3e2", 3.0)
    sky({ atmosphere = true, turbidity = 2, lighting = 0.55 })
    graphics.tonemap = "aces"
    graphics.taa = true
    -- A compact volume: 11 x 5 x 11 probes (605) at 1.5 m, all gathered within 10 frames of the 64-probe budget.
    graphics.gi_probes = { min = vec3(-8, -1, -8), max = vec3(8, 6, 8), spacing = 1.5 }
    local white = Material.pbr("#ddd9d0", 0.0, 0.95)
    spawn(Mesh.plane(40), white)
    spawn(Mesh.cube(1), Material.unlit("#d22b1e"), { position = vec3(-2.4, 2.0, -0.6), scale = vec3(4, 4, 0.3) })
    spawn(Mesh.cube(1), Material.unlit("#2a9e44"), { position = vec3(2.4, 2.0, -1.2), scale = vec3(4, 4, 0.3) })
    spawn(Mesh.cube(1), white, { position = vec3(-1.2, 0.8, 1.8), scale = vec3(1.6, 1.6, 1.6) })
    spawn(Mesh.sphere(0.9), white, { position = vec3(2.4, 0.9, 2.6) })
    camera.position = vec3(0, 2.0, 0)
    camera:look_at(vec3(0, 0.8, 3))
    camera.fov = 55
end

function update(_dt: number)
    if input.pressed("m") then
        if graphics.gi_volumes then
            graphics.gi_volumes = nil
            camera.position = vec3(0, 2.0, 0)
            camera:look_at(vec3(0, 0.8, 3))
            camera.fov = 55
            sun(vec3(0.15, -0.75, -0.65), "#fff3e2", 3.0)
        else
            -- Frame both receivers and dim the sun so the off-screen walls dominate the bounce.
            camera.position = vec3(0, 2.45, -0.2)
            camera:look_at(vec3(0, 0.65, 2.35))
            camera.fov = 82
            sun(vec3(0.15, -0.75, -0.65), "#fff3e2", 0.1)
            -- Keep the probes in front of the cube out of its solid surface. Both boxes share the budget.
            graphics.gi_volumes = {
                { min = vec3(-5, -0.5, -1.5), max = vec3(-0.45, 3.75, 5.5), spacing = 1.0 },
                { min = vec3(0.9, -0.5, -1.5), max = vec3(5, 3.75, 5.5), spacing = 1.25 },
            }
        end
    end
    if input.pressed("p") then
        graphics.debug_view = if graphics.debug_view == "probes" then "off" else "probes"
    elseif input.pressed("c") then
        graphics.debug_view = if graphics.debug_view == "probe_coverage" then "off" else "probe_coverage"
    end
end

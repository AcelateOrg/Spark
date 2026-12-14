-- Showcase: subsurface scattering. A leaf and a wax candle lit from behind: light wraps past the terminator and
-- shines through the thin parts, tinted by the scatter colour. Turn the amount down (or the sun around) and both go
-- flat and dark.
function start()
    sky({ top = "#0e141a", bottom = "#05080b", lighting = 0.12 })
    sun(vec3(0.25, -0.5, -0.85), "#ffe0b0", 3.2)
    graphics.tonemap = "aces"
    graphics.bloom = { threshold = 1.0, strength = 0.35 }
    spawn(Mesh.plane(20), Material.pbr("#191b1d", 0.0, 0.85))
    -- A leaf outline (a pointed oval) instead of a rectangle, so the back-light reads as a leaf and its shadow does too.
    local points = { vec3(0, 0, 0) }
    for i = 0, 11 do
        local a = i / 12 * math.pi * 2
        local s = math.sin(a)
        points[#points + 1] = vec3(0.42 * s * math.abs(s) ^ 0.4, math.cos(a), 0)
    end
    local indices = {}
    for i = 0, 10 do
        indices[#indices + 1] = 1
        indices[#indices + 1] = i + 2
        indices[#indices + 1] = i + 3
    end
    indices[#indices + 1] = 1
    indices[#indices + 1] = 13
    indices[#indices + 1] = 2
    -- A back-lit leaf: a fraction of a millimetre thick, so the warm sun comes through green.
    spawn(Mesh.custom(points, indices), Material.pbr("#2f5f14", 0.0, 0.6)
        :with_subsurface(1.0, "#8fd23a", 0.05)
        :with_subsurface_thickness(0.003)
        :with_double_sided(true), { position = vec3(-0.95, 1.75, 0.1), rotation = vec3(0, 0, 0.25) })
    -- A wax candle: 18 cm of wax, warm light bleeding through the wall.
    spawn(Mesh.cylinder(0.22, 1.1), Material.pbr("#e6d5ac", 0.0, 0.7)
        :with_subsurface(0.9, "#ff9d4d", 0.09)
        :with_subsurface_thickness(0.18), { position = vec3(1.25, 0.55, 0.3) })
    -- The flame lights the wax from inside; the tiny core is emissive for bloom.
    spawn(Mesh.sphere(0.07), Material.pbr("#000000", 0.0, 1.0):with_emissive("#ffbe66"), { position = vec3(1.25, 1.16, 0.3) })
    light({ color = "#ff9a3c", intensity = 3.0, range = 3.5, position = vec3(1.25, 1.22, 0.3) })
    camera.position = vec3(0.1, 1.55, -5.0)
    camera:look_at(vec3(0.15, 1.05, 0.2))
    camera.fov = 45
end

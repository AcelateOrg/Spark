-- Showcase: automatic exposure (eye adaptation). The scene is lit like late dusk; the meter lifts the
-- dark frame toward middle grey instead of leaving it black, while the one warm lamp must not blow out.
-- In a running game the exposure climbs over the first second (`speed_up`); a still (`spark screenshot`,
-- the golden) settles it first, so the saved picture is what a player sees once adaptation finished.
function start()
    sun(vec3(-0.35, -0.25, -0.5), "#ffb27a", 0.35)
    sky({ top = "#101528", bottom = "#3a2f3f", lighting = 0.25 })
    graphics.tonemap = "aces"
    graphics.taa = true
    graphics.bloom = { threshold = 1.0, strength = 0.12 }
    graphics.contact_shadows = 0.6
    -- Fast adaptation keeps the showcase readable after the first frames; a game usually uses the defaults.
    graphics.auto_exposure = { min_ev = -3, max_ev = 3, speed_up = 3, speed_down = 1.5, compensation = -0.3 }
    spawn(Mesh.plane(60), Material.pbr("#4a4740", 0.0, 0.8))
    for i = 1, 9 do
        local x = (i - 5) * 2.4
        local h = 1 + (i % 3) * 0.8
        local color = i % 2 == 0 and "#7a6a52" or "#5c6470"
        spawn(Mesh.cube(1), Material.pbr(color, 0.1, 0.6), { position = vec3(x, h * 0.5, 3), scale = vec3(1, h, 1) })
    end
    -- One lamp: the adapted exposure must keep its tint without clipping the highlights.
    light({ color = "#ffcf8a", intensity = 8, range = 9, position = vec3(0, 3, 1) })
    camera.position = vec3(0, 2.2, -10)
    camera:look_at(vec3(0, 1.2, 3))
    camera.fov = 55
end

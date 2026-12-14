-- Deterministic Verlet cloth: a flag on a pole and a curtain draped over a sphere.
-- Space resets both cloths, Esc quits.
local flag
local curtain
local elapsed = 0

function start()
    sun(vec3(-0.5, -1, -0.3), "white", 1.1)
    sky(true)
    spawn(Mesh.plane(120), "#3f5a4a", { body = "static" })

    -- A flag pinned by its left column follows the pole as the pole moves.
    spawn(Mesh.cylinder(0.06, 3), "#8a8a8a", { position = vec3(0, 1.5, 0) })
    local flag_object = spawn(Mesh.plane(1, 1), "#c8443a", { position = vec3(1.1, 2.6, 0) })
    flag = cloth.attach(flag_object, {
        width = 2.2,
        height = 1.2,
        columns = 24,
        rows = 14,
        pin = "left",
        wind = vec3(4, 0, 0),
        gust = 0.5,
    })

    -- A curtain hangs from a bar and folds over a sphere collider.
    spawn(Mesh.cylinder(0.05, 2.4), "#8a8a8a", { position = vec3(2.4, 1.2, 0) })
    spawn(Mesh.cylinder(0.05, 2.4), "#8a8a8a", { position = vec3(4.6, 1.2, 0) })
    spawn(Mesh.box(2.3, 0.08, 0.08), "#8a8a8a", { position = vec3(3.5, 2.4, 0) })
    local sphere = spawn(Mesh.sphere(0.45), "#d8c58a", { position = vec3(3.5, 0.9, 0) })
    local curtain_object = spawn(Mesh.plane(1, 1), "#4f74b8", { position = vec3(3.5, 1.65, 0) })
    curtain = cloth.attach(curtain_object, {
        width = 2.2,
        height = 1.5,
        columns = 20,
        rows = 12,
        pin = "top",
        gust = 0.2,
        colliders = { sphere },
    })

    camera.position = vec3(1.5, 3.2, 8)
    camera:look_at(vec3(1.9, 1.8, 0))
end

function update(dt)
    elapsed += dt
    -- Wind writes are live: the flag answers at once, and the gust noise is seeded, not random.
    flag.wind = vec3(4 + 2 * math.sin(elapsed * 0.7), 0, 1.2 * math.sin(elapsed * 0.9))
    flag.gust = 0.5 + 0.35 * math.sin(elapsed * 1.3)
    if input.pressed("space") then
        flag:reset()
        curtain:reset()
    end
end

function render()
    draw.text("Cloth: flag on a pole, curtain over a sphere. Space resets, Esc quits.", 16, 16, {
        size = 20,
        shadow = true,
    })
end

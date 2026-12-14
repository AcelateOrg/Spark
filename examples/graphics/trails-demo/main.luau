-- Trails, lines and splines: a camera-facing spark trail, a ground skid trail,
-- a polyline ring, a road extruded along a spline and a ball that follows one.
-- Space toggles the trails, Esc quits.
local sword
local sword_trail
local runner
local runner_trail
local trail_on = true
local elapsed = 0

function start()
    sun(vec3(-0.6, -1, -0.4), "white", 1.1)
    sky(true)
    spawn(Mesh.plane(80), "#38504a", { body = "static" })

    -- The road is a two-point profile swept along an open spline.
    local road = Spline.new({
        vec3(-9, 0, -3), vec3(-3, 0, 2), vec3(3, 0, 2), vec3(9, 0, -3),
    })
    spawn(Mesh.extrude(road, { vec3(-1.6, 0, 0), vec3(1.6, 0, 0) }), "#56606a", {
        position = vec3(0, 0.01, 0),
    })

    -- A closed spline for the follower and the matching debug ring.
    local loop = Spline.new({
        vec3(-5, 0.8, -4), vec3(5, 0.8, -4), vec3(5, 0.8, 4), vec3(-5, 0.8, 4),
    }, { closed = true, kind = "catmull" })
    line.create(loop.points, { width = 0.08, color = "#4ac8ff", loop = true })

    runner = spawn(Mesh.cube(0.7), "#f0a040", { position = loop:point(0) })
    runner_trail = runner:trail({
        length_seconds = 1.2,
        width = 0.45,
        width_end = 0.15,
        color = "#ffd27f",
        color_end = Color.rgba(1, 0.4, 0.1, 0),
        align = "up",
    })
    path.follow(runner, loop, { speed = 4, loop = true })

    -- A swinging sword leaves a camera-facing trail.
    sword = spawn(Mesh.box(0.1, 0.1, 1.4), "#c8d4e0", { position = vec3(0, 1.6, 0) })
    sword_trail = sword:trail({
        length_seconds = 0.4,
        width = 0.3,
        color = "#8ee8ff",
        color_end = Color.rgba(0.2, 0.5, 1, 0),
    })

    camera.position = vec3(0, 8, 12)
    camera:look_at(vec3(0, 1, 0))
end

function update(dt)
    elapsed += dt
    -- Deterministic swing: the same run always draws the same trail.
    sword.position = vec3(3.2 * math.cos(elapsed * 2.4), 1.6, 3.2 * math.sin(elapsed * 2.4))
    sword.rotation = vec3(elapsed * 1.8, elapsed * 2.4, 0)

    if input.pressed("space") then
        trail_on = not trail_on
        sword_trail.emitting = trail_on
        runner_trail.emitting = trail_on
    end
end

function render()
    draw.text("Trails, lines and splines. Space toggles the trails, Esc quits.", 16, 16, {
        size = 18,
        shadow = true,
    })
end

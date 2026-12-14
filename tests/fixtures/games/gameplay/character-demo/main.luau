-- A character course: stairs, a moving platform, a crate to push and a low tunnel.
-- WASD walks, Space jumps, Ctrl (or C) crouches, R returns to the start.
local hero
local control
local lift
local start_at = vec3(0, 0.95, -2)
local time = 0

local function build_level()
    sun(vec3(-0.5, -1, -0.3), "white", 1.2)
    sky(true)
    spawn(Mesh.plane(80), "#556b55", { body = "static" })

    -- Four 0.25 m steps climb to a 1 m landing.
    for i = 0, 3 do
        local top = 0.25 * (i + 1)
        spawn(Mesh.box(1, top, 4), "#8a7a62", { position = vec3(5 + i, top * 0.5, 0), body = "static" })
    end
    spawn(Mesh.box(4, 1, 4), "#8a7a62", { position = vec3(10, 0.5, 0), body = "static" })

    -- A kinematic platform slides sideways off the landing; jump onto it and ride across.
    lift = spawn(Mesh.box(3, 0.4, 3), "#3f6fa8", { position = vec3(13.5, 1.0, 0), body = { type = "kinematic" } })

    -- A light crate to shove out of the way.
    spawn(Mesh.box(1, 1, 1), "#c8873a", { name = "Crate", position = vec3(3, 0.5, 2), body = { type = "dynamic", mass = 8 } })

    -- A low tunnel: 1.5 m of headroom, so only a crouched 1 m capsule fits.
    spawn(Mesh.box(6, 0.4, 6), "#777777", { position = vec3(20, 1.7, 0), body = "static" })

    hero = spawn(Mesh.cylinder(0.35, 1.8), "#4a90e0", {
        name = "Hero",
        position = start_at,
        body = { type = "kinematic", shape = "capsule", radius = 0.35, height = 1.8 },
    })
    control = physics.character(hero, {
        speed = 6,
        jump_speed = 6.5,
        max_step = 0.45,
        coyote_time = 0.15,
        jump_buffer = 0.15,
    })

    input.bind({ left = { "a" }, right = { "d" }, down = { "s" }, up = { "w" } })
end

function start()
    build_level()
end

function fixed_update(dt)
    time += dt
    -- The lift goes back and forth across the gap in front of the landing.
    lift.position = vec3(13.5 + math.sin(time * 0.8) * 2.5, 1.0, 0)

    local move = input.vector("left", "right", "down", "up")
    local direction = vec3(move.x, 0, -move.y)
    if input.pressed("space") then
        control:jump()
    end
    local want_crouch = input.down("ctrl") or input.down("c")
    if want_crouch ~= control.crouching then
        control:crouch(want_crouch)
    end
    if input.pressed("r") then
        hero.position = start_at
        control:set_velocity(vec3(0, 0, 0))
    end
    control:move(direction, dt)
end

function late_update()
    camera.position = hero.position + vec3(0, 6, 11)
    camera:look_at(hero.position + vec3(0, 1, 0))
end

function render()
    local state = if control.crouching then "crouched" elseif control.grounded then "grounded" else "airborne"
    local riding = control.on_platform and "on a moving platform" or "on solid ground"
    draw.text(string.format("%s   %s   velocity y %.1f", state, riding, control.velocity.y), 16, 16, {
        size = 22,
        shadow = true,
    })
    draw.text("WASD walk   Space jump   Ctrl/C crouch   R reset", 16, 46, { size = 18, shadow = true })
end

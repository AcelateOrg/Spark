-- A raycast-wheel car: WASD drives, Space brakes, the chase camera follows the body.
local car
local v

function start()
    sun(vec3(-0.5, -1, -0.3), "white", 1.2)
    sky(true)
    spawn(Mesh.plane(120), "#4f6b4f", { body = "static" })
    -- Two ramps to drive over: one rising away from the start, one turned and rising towards it.
    spawn(Mesh.box(6, 0.5, 12), "#7a6a5a", { position = vec3(6, 0.6, -18), rotation = vec3(math.rad(9), 0, 0), body = "static" })
    spawn(Mesh.box(6, 0.5, 12), "#7a6a5a", { position = vec3(-7, 0.6, -32), rotation = vec3(math.rad(9), math.rad(24), 0), body = "static" })

    car = spawn(Mesh.box(1.8, 0.5, 4), "#c8543a", {
        name = "drivetrain car",
        position = vec3(0, 1.0, 0),
        body = { type = "dynamic", mass = 1200 },
    })
    -- Wheel visuals are children of the car; the physics wheels are described below.
    for _, w in ipairs({
        { x = -0.8, z = -1.4 },
        { x = 0.8, z = -1.4 },
        { x = -0.8, z = 1.4 },
        { x = 0.8, z = 1.4 },
    }) do
        spawn(Mesh.cylinder(0.35, 0.25), "#222222", {
            position = vec3(w.x, -0.18, w.z),
            rotation = vec3(0, 0, math.rad(90)),
            parent = car,
        })
    end

    v = vehicle.attach(car, {
        wheels = {
            -- Local forward is -Z, so the front pair sits at negative Z.
            { position = vec3(-0.8, 0, -1.4), steer = true, drive = true, brake = true },
            { position = vec3(0.8, 0, -1.4), steer = true, drive = true, brake = true },
            { position = vec3(-0.8, 0, 1.4), brake = true },
            { position = vec3(0.8, 0, 1.4), brake = true },
        },
        -- A full drivetrain: torque curve, automatic gearbox, Pacejka tyres, ABS and traction control.
        drivetrain = {
            gears = { 3.8, 2.4, 1.7, 1.3, 1.05 },
            final_drive = 3.4,
            rear_tire = { d = 0.85 },
            anti_roll_front = 6000,
            anti_roll_rear = 4000,
            downforce = 2,
            abs = true,
            traction_control = true,
        },
    })
    input.bind({ left = { "a" }, right = { "d" }, down = { "s" }, up = { "w" } })
end

function fixed_update(dt)
    local move = input.vector("left", "right", "down", "up")
    v.steer = move.x
    v.throttle = move.y
    v.brake = input.down("space") and 1 or 0
end

function late_update(dt)
    camera.position = car.position + vec3(7, 4, 8)
    camera:look_at(car.position + vec3(0, 1, 0))
end

function render()
    local state = v.wheels
    local touching = 0
    for _, wheel in ipairs(state) do
        if wheel.contact then
            touching += 1
        end
    end
    local gear = if v.gear < 0 then "R" elseif v.gear == 0 then "N" else tostring(v.gear)
    draw.text(string.format("speed %.1f m/s   gear %s   rpm %.0f   wheels: %d   (WASD drive, Space brake)",
        v.speed, gear, v.rpm, touching), 16, 16, { size = 22, shadow = true })
    -- A rear wheel sliding sideways: the angle between its heading and its velocity.
    draw.text(string.format("rear slip %.2f rad   slip ratio %.2f", state[3].slip_angle, state[3].slip_ratio), 16, 46, {
        size = 18,
        shadow = true,
    })
end

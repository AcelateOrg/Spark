-- A height-grid landscape with layered materials and a car driving on it: WASD drive, Space brake.
-- The height function makes rolling hills, a broad hill for rock and pale high ground, and a lake bed;
-- `terrain.create` builds the chunks, blends the four layers per pixel and adds the heightfield collider.

local function hill_height(x, z)
    local h = 6 + math.sin(x * 0.11) * 2.5 + math.cos(z * 0.13) * 2.0 + math.sin((x + z) * 0.07) * 1.5
    -- A steep hill to the right, high enough for the rock and pale high-ground layers.
    local hx, hz = x - 55, z + 20
    local hill = 20 * math.exp(-(hx * hx + hz * hz) / (2 * 8 * 8))
    -- A smooth bowl to the left: the lake bed (the lowest layer).
    local dx, dz = x + 18, z + 25
    local d = math.sqrt(dx * dx + dz * dz)
    local bed = math.max(0, 1 - d / 34)
    bed = bed * bed * (3 - 2 * bed)
    return h + hill - bed * 12
end

ground = nil
car = nil
v = nil

function start()
    sun(vec3(-0.5, -1, -0.3), "white", 1.2)
    sky(true)

    ground = terrain.create({
        size = vec3(240, 0, 240),
        resolution = 161,
        height = hill_height,
        max_height = 22,
        layers = {
            -- grass, rock on steep faces, pale high ground, dark lake bed
            { texture = Texture.checker("#5b8c3e", "#47702f", 4), tiling = 12 },
            { texture = Texture.checker("#8a7a63", "#6f6150", 4), tiling = 6 },
            { texture = Texture.checker("#b8b09a", "#a89f88", 5), tiling = 14 },
            { texture = Texture.solid("#3f5f57"), tiling = 12 },
        },
    })

    local y = ground:height(0, 0)
    car = spawn(Mesh.box(1.8, 0.5, 4), "#c8543a", {
        position = vec3(0, y + 1.0, 0),
        body = { type = "dynamic", mass = 1200 },
    })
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
            { position = vec3(-0.8, 0, -1.4), steer = true, drive = true },
            { position = vec3(0.8, 0, -1.4), steer = true, drive = true },
            { position = vec3(-0.8, 0, 1.4), brake = true },
            { position = vec3(0.8, 0, 1.4), brake = true },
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
    camera.position = car.position + vec3(8, 30, 66)
    camera:look_at(car.position + vec3(8, 0, -16))
end

function render()
    local x, z = car.position.x, car.position.z
    draw.text(
        string.format("terrain %.0f m   ground %.1f m   speed %.1f m/s   (WASD drive, Space brake)", ground.size.x, ground:height(x, z), v.speed),
        16,
        16,
        { size = 22, shadow = true }
    )
end

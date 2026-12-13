test.click()
local ball = test.find("Ball")
local z = ball.z
test.frames(8)
test.expect(ball.z < z - 2, "the impulse carries the ball towards the stack")
test.expect(ball.y > 0, "the ball stays above the plane")

-- A loading bay counts entries, not edits to cargo already on the scale.
local cube = Mesh.cube()
local bay = spawn(cube, { position = vec3(12000, 2, 0), scale = vec3(2, 1, 1), body = { type = "static", sensor = true } })
local cargo = spawn(cube, { position = vec3(12001, 2, 0), body = { mass = 20, gravity_scale = 0 } })
local entries, exits = 0, 0
bay:on("collision", function(other, info)
    if other == cargo and info.sensor then entries += 1 end
end)
bay:on("collision_end", function(other, info)
    if other == cargo and info.sensor then exits += 1 end
end)
test.frames(2)
test.expect(entries == 1 and exits == 0, "cargo entered the bay")
cargo.mass = 40
test.frames(2)
cargo.body = { mass = 40, friction = 0.1, gravity_scale = 0 }
test.frames(2)
test.expect(entries == 1 and exits == 0, "weighing and changing friction keep one continuous overlap")
bay.scale = vec3(0.2, 1, 1)
test.frames(2)
test.expect(entries == 1 and exits == 1, "shrinking the bay past the cargo reports a single exit")

-- Moving checkpoint: the parcel receives its impulse in the same step the gate
-- starts moving. A solid gate also tests pre-solver speed and sideways motion.
for _, sensor in { true, false } do
    local y = if sensor then 50 else 54
    local gate = group({ position = vec3(0.99, y, 0), body = { type = "kinematic", shape = "box", sensor = sensor } })
    local parcel = group({ position = vec3(0, y, 0), body = { mass = 2, shape = "box", gravity_scale = 0 } })
    local speed, stopped = -1, -1
    gate:on("collision", function(other, info)
        if other == parcel and info.sensor == sensor then speed = info.speed end
    end)
    gate:on("collision_end", function(other, info)
        if other == parcel then stopped = info.speed end
    end)
    test.expect(#physics.overlap(2, parcel.position, { sensors = true }) == 2, "both bodies are in the loading lane")
    parcel:impulse(vec3(6, if sensor then 0 else 8, 0))
    gate.position = vec3(0.89, y, 0)
    test.frames(2)
    test.near(speed, if sensor then 9 else math.sqrt(97), 0.001, "contact speed includes this step's relative motion")
    parcel.position = vec3(8, y, 0)
    test.frames(2)
    test.eq(stopped, 0, "ending a contact does not report a new impact")
end

-- A turnstile rotates an off-centre trigger while its base slides and the parcel moves.
local gate = group({ body2d = {
    type = "kinematic", sensor = true,
    colliders = { { position = vec3(2, 0, 0), shape = "circle", radius = 0.5 } },
} })
local parcel = group({ position = vec3(2, 0, 0), body2d = { shape = "circle", radius = 0.2, mass = 2, gravity_scale = 0 } })
local speed, stopped = -1, -1
gate:on("collision2d", function(other, info)
    if other == parcel and info.sensor then speed = info.speed end
end)
gate:on("collision2d_end", function(other, info)
    if other == parcel and info.sensor then stopped = info.speed end
end)
test.eq(#physics2d.overlap(1, parcel.position, { sensors = true }), 2, "the parcel is in the turnstile")
local angle = 0.1
gate.position = vec3(0.05, 0, 0)
gate.rotation = vec3(0, 0, angle)
parcel:impulse2d(vec3(2, 0, 0))
test.frames(2)
local vx = (0.05 + 2 * (math.cos(angle) - 1)) * 60 - 1
local vy = 2 * math.sin(angle) * 60
test.near(speed, math.sqrt(vx * vx + vy * vy), 0.001, "contact speed tracks the moving centre, not the hinge")
parcel.position = vec3(8, 0, 0)
test.frames(2)
test.eq(stopped, 0, "leaving the turnstile does not report a new impact")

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

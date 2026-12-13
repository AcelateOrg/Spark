local door = test.find("door")
local latch = test.find("latch")
local bolt = assert(latch:find("bolt.R"))
local sounds = 0
for _ = 1, 30 do
    test.frames(1)
    for _, path in test.played_sounds() do
        if path == "assets/latch.wav" then
            sounds += 1
            test.expect(latch:is_playing("unlock"), "the sound belongs to the moving latch")
        end
    end
end
test.eq(sounds, 1)
test.eq(door.y, 2)
test.expect(camera.position.z < 10, "camera leads the animation")
test.expect(latch:is_playing("unlock") and bolt.x < 1.25 and bolt.x > 0.64, "the bolt retracts before the door can lift")
test.tap("space")
local heldClip, heldCamera = latch:animation_time(), camera.position
test.frames(45)
test.eq(latch:animation_time(), heldClip)
test.eq(camera.position.z, heldCamera.z)
test.eq(door.y, 2)
test.expect(test.sees_exact("Unlocking..."), "pausing also holds the event track")
test.tap("space")
test.frames(90)
test.expect(door.y > 2 and door.y < 6, "the door is moving")
test.expect(math.abs(bolt.x - 0.64) < 0.001, "the latch remains clear")
test.expect(test.sees_exact("The door is opening..."), "the gate event delivers its payload")
test.wait_until(function() return test.sees_exact("The door is open") end, 2, "timeline completes")
test.expect(math.abs(door.y - 6) < 0.05, "the opening is clear")
test.expect(math.abs(camera.fov - 51) < 0.01, "camera completes the second shot")

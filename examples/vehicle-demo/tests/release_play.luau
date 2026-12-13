test.wait_text("wheels: 4")
local start = camera.position
test.hold("w", 1.5)
test.expect(math.abs(camera.position.z - start.z) > 1, "the chase camera follows the accelerating car")

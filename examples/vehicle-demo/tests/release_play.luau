test.wait_text("wheels: 4")
local start = camera.position
test.hold("w", 1.5)
test.expect(math.abs(camera.position.z - start.z) > 1, "the chase camera follows the accelerating car")
local car = vehicle.of(test.find("drivetrain car"))
local moving = math.abs(car.speed)
test.expect(moving > 1 and car.gear > 0 and car.rpm > 0, "the transmission is engaged under load")
test.hold("space", 0.8)
test.expect(math.abs(car.speed) < moving, "braking slows the chassis, not just the wheel animation")
for _, wheel in ipairs(car.wheels) do
    test.expect(wheel.compression >= 0 and wheel.compression <= 1, "suspension stays in travel")
    test.expect(math.abs(wheel.slip_angle) <= math.pi, "tyre slip remains finite")
end

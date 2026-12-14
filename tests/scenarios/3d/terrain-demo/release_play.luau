test.frames(120)
local z = car.z
test.hold("w", 1.5)
test.expect(math.abs(car.z - z) > 1, "the vehicle advances on the heightfield")
test.expect(car.y > ground:height(car.x, car.z) - 0.3, "the chassis stays above the terrain")

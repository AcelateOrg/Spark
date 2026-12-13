local cube = test.find("Cube")
local initial = cube.rotation.y
test.frames(45)
test.expect(math.abs(cube.rotation.y - initial - 0.75) < 0.03, "spin follows simulated seconds")
test.eq(cube.y, 0.5)

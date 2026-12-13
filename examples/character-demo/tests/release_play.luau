local hero = test.find("Hero")
test.wait_text("grounded")
local floor = hero.y
test.tap("space")
test.frames(12)
test.expect(hero.y > floor + 0.25, "the capsule leaves the ground")
test.wait_text("grounded")
test.expect(math.abs(hero.y - floor) < 0.1, "the capsule lands at its starting height")

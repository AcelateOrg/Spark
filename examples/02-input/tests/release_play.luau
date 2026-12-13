local player = test.find("Player")
local start = player.x
test.hold("a", 0.5)
test.expect(player.x < start - 2.8, "move left")
test.hold("d", 0.5)
test.expect(math.abs(player.x - start) < 0.12, "equal opposite inputs cancel")

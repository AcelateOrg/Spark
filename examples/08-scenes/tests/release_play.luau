local a = test.find("Door A"):find("Leaf")
local b = test.find("Door B"):find("Leaf")
local y = a.y
b.y += 0.75
test.tap("space")
test.eq(a.y, y)
test.expect(test.find("Door 2"):find("Leaf").y ~= b.y, "instance edits stay local")

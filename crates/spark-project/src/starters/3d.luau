-- Scenario test: plays the game headless and checks the result. Run: spark test .

test.step("the level is loaded from scenes/main.scene")
test.wait(0.1)
local crate = test.find("Crate")
test.expect(crate ~= nil, "the scene has a Crate")
test.step("the script on the crate turns it")
local before = crate.rotation.y
test.wait(0.5)
test.expect(crate.rotation.y ~= before, "src/spinner.luau should rotate the crate")

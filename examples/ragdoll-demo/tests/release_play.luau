local original = test.find("doll")
test.frames(45)
test.tap("r")
test.frames(45)
test.wait_text("recovered to the animation")
test.tap("space")
test.expect(test.find("doll") ~= original, "reset creates a new skeleton")
test.wait_text("state: falling")

local actor = spawn("assets/rig.glb")
local hits = 0
actor:animation_events("idle", {{time = 0.1, name = "step", payload = {foot = "left"}}})
actor:on("animation_event", function(name, clip, time, payload)
    if name == "step" and clip == "idle" and payload.foot == "left" then
        hits += 1
    end
end)
actor:play("idle")
test.frames(12)
test.expect(hits == 1, "an animation marker delivers its payload once")

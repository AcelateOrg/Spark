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

local hand = assert(actor:find("hand.R"))
local foot = assert(actor:find("foot.L"))
local planted = foot:world_position()
local goal = vec3(0, 1.8, 0.4)
actor:full_body_ik({root = "root", targets = {
    {bone = "hand.R", target = goal},
    {bone = "foot.L", target = planted},
}})
test.frames(2)
test.expect(length(hand:world_position() - goal) < 0.02, "shared-chain IK reaches the grip")
test.expect(length(foot:world_position() - planted) < 0.01, "the supporting foot stays planted")
actor:full_body_ik(nil)
actor:play_layer("arm", "reach", {mask = {"hand.R"}})
test.frames(3)
test.expect(hand:world_position().z < 0, "the hand returns to the layered clip")

local cape = cloth.attach(spawn(Mesh.plane(1, 1)), {columns = 4, rows = 4})
test.expect(cape:pin_to(0, 0, hand), "attach the cloth corner to the hand")
test.frames(3)
test.expect(distance(cape.particles[1], hand:world_position()) < 0.001, "cloth follows the current animated pose")
actor:stop_layer("arm")
local rig = Model.load("assets/rig.glb")
rig:retarget_humanoid(rig, "reach", "reach_copy")
actor:play("reach_copy", {fade = 0})
actor:root_motion("hand.R")
local mark = actor:world_position() + vec3(0.5, 0, 0)
actor:motion_warp(mark, 0.2)
test.frames(12)
test.expect(distance(actor:world_position(), mark) < 0.002, "the warped root arrives at the mark once")
actor:root_motion(nil)

-- Fly with ordinary input only. After one deliberate miss, follow the three
-- real anchors; wait for streaming events, not a particular worker schedule.
local key = "moonwake_v1"
local crane = test.find("Crane")
local function reach(name)
    test.wait_until(function() return find(name)~=nil end, 5, "stream " .. name)
    return test.find(name)
end
local departure = reach("Bank3")
local first = reach("Bell1")

test.step("Miss the first halo; hovering cannot award a bell")
test.press("space")
test.wait_until(function() return crane.z<=first.z+0.01 end,5,"hover at the mill")
test.expect(not save.has(key),"a miss must not set a checkpoint")

local function steer(i,axis,target,negative,positive)
    local sign = if crane.position[axis] < target then 1 else -1
    local button = if sign>0 then positive else negative
    test.press(button)
    test.wait_until(function()
        return save.get(key,{}).step==i or sign*(target-crane.position[axis])<0.12
    end,4,"align "..axis)
    test.release(button)
end

for i=1,3 do
    test.step("Reach bell "..i)
    if i==3 then test.release("space") end -- slow flight for the last steep climb
    local goal = reach("Bell"..i):world_position()
    steer(i,"y",goal.y,"s","w")
    steer(i,"x",goal.x,"a","d")
    test.wait_until(function() return save.get(key,{}).step==i end,5,"light the halo")
    test.expect(length(crane.position-goal)<2.06, "no remote collection")
    local saved = save.get(key)
    if i==1 then test.eq(saved.clean,0,"a hover is not a clean pass") end
    test.eq(saved.x,goal.x)
    test.eq(saved.z,goal.z)
end
test.wait_until(function() return not departure:exists() end,4,"retire departure")
local s = world.stats()
test.expect(s.loads>=4 and s.unloads>=1 and s.errors==0 and s.max_cells_per_frame==1,"one-cell streaming budget")
local last = test.find("Bell3")
test.tap("r")
test.wait_until(function() return not last:exists() and find("Bank3")~=nil end,5,"stream departure again")
test.expect(crane:exists() and not save.has(key),"persistent crane, reset checkpoint")

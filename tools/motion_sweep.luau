-- Appended to a disposable copy of a showcase by gpu_budget.py.
-- One moving foreground object crosses the frame, plus a camera cut every 90 ticks.
local scene_start, scene_update = start, rawget(_G, "update")
local origin, target, mover
local indoors = false

function start()
    scene_start()
    origin = camera.position
    indoors = origin.z > 0
    target = if indoors then vec3(0, 0.8, 0) else vec3(0, 1.5, 2)
    graphics.taa = true
    mover = spawn(Mesh.cube(0.65), Material.pbr("#ef7535", 0.05, 0.5))
end

function update(dt: number)
    if scene_update then scene_update(dt) end
    local f = time.frame - 1
    local side = if f % 180 < 90 then 1 else -1
    local t = f % 90 / 89
    camera.position = origin + vec3(side * (0.25 + 2.75 * t), 0.35 * math.sin(t * math.pi), 0)
    camera:look_at(target)
    mover.position = vec3(1.7 * math.sin(f * math.pi / 45), 0.75, if indoors then 4.5 else -2.5)
end

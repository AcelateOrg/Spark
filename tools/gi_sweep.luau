-- Appended only to a disposable copy of showcase/gi-probes. Keep the static showcase
-- unchanged: its small fixed volume finishes gathering before the timed interval.
local scene_start, scene_update = start, update
local emitter

function start()
    scene_start()
    graphics.taa = true
    graphics.gi_probes = { auto = true, spacing = 2 }
    emitter = spawn(Mesh.cube(0.65), Material.unlit("#ff8035"))
end

function update(dt: number)
    scene_update(dt)
    local f = time.frame - 1
    local side = if f % 180 < 90 then 1 else -1
    local t = f % 90 / 89
    camera.position = vec3(side * (0.25 + 3.5 * t), 2 + 0.35 * math.sin(t * math.pi), 0)
    camera:look_at(vec3(0, 0.8, 2.3))
    -- Continuous motion invalidates the occupied cells even between grid snaps.
    emitter.position = vec3(2 * math.sin(f * 0.11), 1.15 + 0.3 * math.cos(f * 0.11), 1.45)
end

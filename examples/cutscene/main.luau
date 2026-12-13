-- Press Space to pause the camera, the latch clip and its sound on the same timeline.
local sequence
local status = "Unlocking..."

function start()
    camera.position = vec3(0, 3, 10)
    camera:look_at(vec3(0, 2, 0))
    spawn(Mesh.box(12, 0.2, 12), "#364c54", { position = vec3(0, -0.1, 0) })
    spawn(Mesh.box(5, 1, 1), "#9ba7a0", { position = vec3(0, 4.5, 0) })
    local door = spawn(Mesh.box(3, 4, 0.35), "#bc854d", { name = "door", position = vec3(0, 2, 0) })
    for _, side in {-1, 1} do
        spawn(Mesh.box(1, 4, 1), "#9ba7a0", { position = vec3(2 * side, 2, 0) })
        spawn(Mesh.box(0.35, 0.42, 0.3), "#253944", { position = vec3(1.81 * side, 2, 0.6) })
        spawn(Mesh.box(0.22, 0.38, 0.58), "#3d474c", { parent = door, position = vec3(1.14 * side, 0, 0.46) })
    end
    local latch = spawn("assets/latch.glb", { name = "latch", parent = door, position = vec3(0, 0, 0.60) })
    spawn(Mesh.box(0.88, 0.63, 0.66), "#253944", { parent = door, position = vec3(0, 0, 0.46) })
    local light = spawn(Mesh.box(0.42, 0.1, 0.05), "#ff7d46", { parent = door, position = vec3(0, 0, 0.81) })

    on("gate", function(message)
        light:paint("#71f4c8")
        status = message
        return nil
    end)
    sequence = timeline({
        Cutscene.camera(0, { position = vec3(0, 2.5, 6), fov = 43, look_at = door }, 1),
        Cutscene.animation(0.1, latch, "unlock"),
        Cutscene.audio(0.22, "assets/latch.wav", { at = latch, volume = 0.65 }, 0.8),
        Cutscene.event(1, "gate", "The door is opening..."),
        { at = 1, target = door, to = { position = vec3(0, 6, 0) }, duration = 2 },
        Cutscene.camera(1, { position = vec3(0, 2, 7.3), fov = 51, look_at = vec3(0, 2, 0) }, 2),
        Cutscene.event(3, "gate", "The door is open"),
    })
end

function update()
    if sequence.active and input.pressed("space") then
        if sequence.paused then sequence:resume() else sequence:pause() end
    end
end

function render()
    draw.text(status, 24, 24, { size = 24 })
    if sequence.active then
        draw.text(if sequence.paused then "Space: resume" else "Space: pause", 24, 58, { size = 16 })
    end
end

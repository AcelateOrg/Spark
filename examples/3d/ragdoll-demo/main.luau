-- A skinned model turned into a ragdoll: per-bone cone limits, the animation's velocity, powered drive and recovery.
local root, rag, recovered

local function new_doll()
    if root then root:destroy() end
    root = spawn("assets/rig.glb", { name = "doll", position = vec3(0, 3.2, 0) })
    root:play("idle")
    rag = physics.ragdoll(root, {
        radius = 0.09,
        friction = 0.7,
        limits = {
            spine = { swing = 0.4, twist = 0.2 },
            head = { swing = 0.6, twist = 0.5 },
        },
    })
    recovered = false
end

function start()
    sun(vec3(-0.5, -1, -0.3), "white", 1.2)
    sky(true)
    spawn(Mesh.box(16, 0.4, 16), "#4b5d63", { position = vec3(0, -0.2, 0), body = "static" })
    camera.position = vec3(4.5, 3.4, 6.5)
    camera:look_at(vec3(0, 1.4, 0))
    new_doll()
end

function update()
    if input.pressed("e") then rag:drive(1) end
    if input.pressed("q") then rag:drive(0) end
    if input.pressed("r") and not recovered then
        rag:recover(0.6)
        recovered = true
    end
    if input.pressed("space") then new_doll() end
end

function render()
    draw.text("E drive   Q limp   R recover   Space reset", 24, 24, { size = 20 })
    local state = if recovered then "recovered to the animation" elseif rag.settled then "settled" else "falling"
    draw.text("state: " .. state, 24, 52, { size = 18 })
end

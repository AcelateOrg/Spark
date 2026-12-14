-- A small vehicle and a falling ragdoll assembled from ordinary bodies and joints.
local motors = {}

local function part(name, size, position, color, mass)
    return spawn(Mesh.box(size.x, size.y, size.z), color, {
        name = name, position = position,
        body = { type = "dynamic", mass = mass, friction = 0.8 },
    })
end

function start()
    camera.position = vec3(9, 7, 13)
    camera:look_at(vec3(0, 1, 0))
    spawn(Mesh.box(28, 0.4, 24), "#596b63", { position = vec3(0, -0.2, 0), body = "static" })

    local chassis = part("chassis", vec3(2.2, 0.5, 3.2), vec3(-3, 1.2, 0), "#d85c44", 6)
    for _, x in ipairs({ -1.1, 1.1 }) do
        for _, z in ipairs({ -1.05, 1.05 }) do
            local pos = vec3(-3 + x, 0.7, z)
            local wheel = spawn(Mesh.sphere(0.55), "#27343b", {
                position = pos, body = { type = "dynamic", shape = "sphere", radius = 0.55, mass = 1, friction = 1 },
            })
            table.insert(motors, physics.joint(chassis, wheel, {
                type = "hinge", anchor = pos, axis = vec3(1, 0, 0), motor = { speed = 0, force = 25 },
            }))
        end
    end

    local torso = part("torso", vec3(0.9, 1.2, 0.45), vec3(3, 4, 0), "#e9b65a", 3)
    local head = part("head", vec3(0.55, 0.55, 0.55), vec3(3, 4.95, 0), "#f2d5a4", 1)
    physics.joint(torso, head, { type = "ball", anchor = vec3(3, 4.65, 0) })
    for _, side in ipairs({ -1, 1 }) do
        local arm = part("arm", vec3(0.32, 1, 0.32), vec3(3 + side * 0.7, 3.9, 0), "#e9b65a", 1)
        local leg = part("leg", vec3(0.38, 1.2, 0.38), vec3(3 + side * 0.25, 2.8, 0), "#526c99", 1.5)
        physics.joint(torso, arm, { type = "ball", anchor = vec3(3 + side * 0.5, 4.35, 0) })
        physics.joint(torso, leg, { type = "ball", anchor = vec3(3 + side * 0.25, 3.38, 0) })
    end
end

function update()
    local speed = if input.pressed("w") then 9 elseif input.pressed("s") then -9 else 0
    for _, motor in ipairs(motors) do motor:set_motor(speed, 25) end
end

function render()
    draw.text("W / S: drive   |   ragdoll falls under physics", 24, 24, { size = 22 })
end

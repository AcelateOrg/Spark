-- Physical ropes: a crane winching a crate and a slack rope bridge taking a load.
-- W/S winch the crane, Space cuts its cable, R starts over, Esc quits.
local crane
local bridge
local cut = false

function start()
    cut = false
    sun(vec3(-0.5, -1, -0.3), "white", 1.1)
    sky(true)
    spawn(Mesh.plane(120), "#3f5a4a", { body = "static" })

    -- The crane: a static tower and boom, and a winch rope from the boom tip to a heavy crate.
    spawn(Mesh.box(1.2, 7, 1.2), "#6b6f73", { position = vec3(-6, 3.5, 0), body = "static" })
    local boom = spawn(Mesh.box(6.5, 0.4, 0.4), "#6b6f73", { position = vec3(-2.75, 7, 0), body = "static" })
    local crate = spawn(Mesh.cube(), "#a06a3a", { name = "crane crate", position = vec3(-0.2, 2, 0), body = { mass = 40 } })
    -- Tie directly to the boom. A separate fixed pivot leaves the first capsule
    -- colliding with the beam at the very point the joint constrains.
    crane = physics.rope(boom, crate, { anchor_a = vec3(2.55, -0.2, 0), segments = 18, radius = 0.035, length = 4.3 })

    -- The rope bridge: two posts and a cable a little longer than the gap, so it sags.
    spawn(Mesh.box(1, 4, 1), "#6b6f73", { position = vec3(3.5, 2, 7), body = "static" })
    spawn(Mesh.box(1, 4, 1), "#6b6f73", { position = vec3(10.5, 2, 7), body = "static" })
    bridge = physics.rope(vec3(4, 2, 7), vec3(10, 2, 7), { segments = 26, radius = 0.05, length = 6.6 })
    spawn(Mesh.cube(), "#7d8a93", { name = "bridge load", position = vec3(7, 3.6, 7), body = { mass = 8 } })

    camera.position = vec3(2, 5.5, 16)
    camera:look_at(vec3(2.5, 2.6, 2))
end

function update(dt)
    if input.pressed("r") then
        restart()
        return
    end
    -- The cut cable still hangs from the boom but it cannot be winched.
    if cut then return end
    if input.pressed("space") then
        crane:cut()
        cut = true
        return
    end
    if input.down("w") then
        crane.length = math.max(2.2, crane.length - 1.6 * dt)
    end
    if input.down("s") then
        crane.length = math.min(4.3, crane.length + 1.6 * dt)
    end
end

function render()
    local cable = if cut then "cut" else string.format("%.0f N", crane.tension)
    local controls = if cut then "R restarts." else "W/S winch, Space cuts, R restarts."
    draw.text(
        string.format("Crane %.2f m, %s. Bridge %.0f N. %s", crane.length, cable, bridge.tension, controls),
        16,
        16,
        { size = 20, shadow = true }
    )
end

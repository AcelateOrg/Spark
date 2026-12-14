-- A wall of pre-fractured bricks: click to fire a cannonball, and every brick hit hard enough breaks into
-- physical debris. R rebuilds the wall.
local bricks = {}
local broken = 0

local function build()
    for row = 0, 4 do
        for col = 0, 7 do
            local brick = spawn(Mesh.box(0.94, 0.44, 0.5), "#b5603c", {
                position = vec3(-3.5 + col * 1.0, 0.3 + row * 0.48, 0),
                body = "static",
            })
            -- The fracture is made now, from the same seed every run: pieces, strength and lifetime are per brick.
            brick:destructible({ pieces = 8 + row * 2, strength = 60, seed = row * 10 + col + 1, debris_life = 8 })
            brick:on("broken", function() broken += 1 end)
            bricks[#bricks + 1] = brick
        end
    end
end

function start()
    sun(vec3(-0.5, -1, -0.3), "white", 1.2)
    sky(true)
    spawn(Mesh.plane(60), "#4f6b4f", { body = "static" })
    build()
    camera.position = vec3(0, 3.5, 11)
    camera:look_at(vec3(0, 1.4, 0))
end

function update(dt)
    if input.mouse_pressed("left") then
        local ball = spawn(Mesh.sphere(0.22), "#2b3038", {
            position = camera.position + vec3(0, -0.2, -1),
            body = { shape = "sphere", radius = 0.22, mass = 25, ccd = true, bounciness = 0.1 },
        })
        ball.velocity = camera:forward() * 55
    end
    if input.pressed("r") then
        for _, brick in ipairs(bricks) do
            if brick:exists() then
                brick:destroy()
            end
        end
        bricks = {}
        broken = 0
        build()
    end
end

function render()
    draw.text(string.format("Click: fire a cannonball   bricks broken: %d/%d   R: rebuild", broken, #bricks), 16, 16, {
        size = 22,
        shadow = true,
    })
end

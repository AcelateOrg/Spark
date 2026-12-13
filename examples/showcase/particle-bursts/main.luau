-- Twin fountains: launch the same seeded showers on the vertex shader or CPU.
-- Press Space to switch where the next showers run. One birth upload per GPU shower.
local jets = {}
local useGpu = true

local function fountain(name, x, direction, tint, fade, seed)
    local base = vec3(x, 0.35, 0)
    spawn(Mesh.cylinder(0.45, 0.4), Material.pbr("#303757", 0.8, 0.24), { position = base - vec3(0, 0.15, 0) })
    local nozzle = spawn(Mesh.sphere(0.16), Material.unlit(tint), { name = name, position = base })
    local p = nozzle:particles({
        rate = 0, life = 1.65, blend = "additive", speed = { 6, 9.5 },
        direction = direction, spread = 0.33, shape = 0.12, gravity = vec3(0, -9.81, 0),
        color = { tint, fade }, size = { 0.095, 0.018 }, max = 4096, seed = seed,
    })
    table.insert(jets, { particles = p, gpu = false })
end

function start()
    background("#030817")
    sun(vec3(-0.4, -1, 0.3), "#b0c1f9", 0.65)
    graphics.tonemap = "aces"
    graphics.bloom = { threshold = 0.9, strength = 0.35 }
    spawn(Mesh.plane(50), Material.pbr("#151934", 0.25, 0.4))
    fountain("Ember", -2.3, vec3(0.38, 1, 0), "#ffba56", "#ff164000", 73)
    fountain("Ice", 2.3, vec3(-0.38, 1, 0), "#6af9ff", "#3764ff00", 92)
    camera.fov = 46
end

function update()
    if input.pressed("space") then useGpu = not useGpu end
    for _, jet in jets do
        if jet.particles.count == 0 then
            if useGpu then
                jet.gpu = jet.particles:burst_gpu(4096)
            else
                jet.particles:burst(4096)
                jet.gpu = false
            end
        end
    end
    local yaw = 0.45 * math.sin(time.elapsed * 0.6)
    camera.position = vec3(math.sin(yaw) * 9, 3.1, math.cos(yaw) * 9)
    camera:look_at(vec3(0, 2, 0))
end

function render()
    local mode = if jets[1].gpu and jets[2].gpu then "GPU vertices" else "CPU"
    draw.text(string.format("%s   %d sparks   Space: switch next burst", mode, jets[1].particles.count + jets[2].particles.count),
        18, 18, { size = 17, color = "#d6e5ff", shadow = true })
end

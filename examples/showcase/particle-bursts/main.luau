-- Twin fountains: launch the same seeded showers on the vertex shader or CPU.
-- C overlaps the showers with continuous emission. Space compares CPU and GPU
-- on the same live stream, or selects where the next single shower runs.
local jets = {}
local useGpu = true
local flowing = false
local nextPulse = 0

local function fountain(name, x, direction, tint, fade, seed)
    local base = vec3(x, 0.35, 0)
    spawn(Mesh.cylinder(0.45, 0.4), Material.pbr("#303757", 0.8, 0.24), { position = base - vec3(0, 0.15, 0) })
    local nozzle = spawn(Mesh.sphere(0.16), Material.unlit(tint), { name = name, position = base })
    local p = nozzle:particles({
        rate = 0, life = 1.65, blend = "additive", speed = { 6, 9.5 },
        direction = direction, spread = 0.33, shape = 0.12, gravity = vec3(0, -9.81, 0),
        color = { tint, fade }, size = { 0.095, 0.018 }, max = 6144, seed = seed,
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
    local changeMode = input.pressed("c")
    local switchDevice = input.pressed("space")
    if switchDevice then useGpu = not useGpu end
    if changeMode then
        flowing = not flowing
        nextPulse = time.elapsed
    end
    local pulse = flowing and time.elapsed >= nextPulse
    if pulse then nextPulse = time.elapsed + 0.5 end
    for _, jet in jets do
        if changeMode or (flowing and switchDevice) then
            jet.particles.rate = if flowing then 2200 else 0
            jet.particles:set_compute(flowing and useGpu)
            jet.gpu = false
        end
        if flowing then
            if pulse then jet.particles:burst(560) end
        elseif jet.particles.count == 0 then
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
    if flowing then mode = if jets[1].particles.compute then "Compute" else "CPU stream" end
    draw.text(string.format("%s   %d sparks   Space: CPU/GPU   C: stream/burst", mode, jets[1].particles.count + jets[2].particles.count),
        18, 18, { size = 17, color = "#d6e5ff", shadow = true })
end

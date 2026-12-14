-- Showcase: a 100,000-instance city. One cube mesh and one material feed ten thousand towers of ten floors each,
-- so the whole city is a single instanced batch that the GPU culls and the benches in `spark bench` measure.
--
-- Run it with `spark run examples/showcase/city-100k`, or measure it:
--   spark bench examples/showcase/city-100k --frames 240 --json
-- The `gpu_culled` / `gpu_visible` counters show what the compute pass kept without a CPU round trip.

local LOTS = 100          -- 100 x 100 lots
local FLOORS = 10         -- ten blocks per lot: 100,000 instances
local SPACING = 14        -- metres between lot centres
local BLOCK = Mesh.box(8, 1, 8)
local BUILDING = Material.pbr("#ffffff", 0.05, 0.72)
local PALETTE = { "#8f9aa8", "#a7aeb8", "#7b8694", "#b7bcc3", "#6d7785", "#9aa3ad" }

-- A deterministic value in [0, 1) per integer: the same city every run, no random state to seed.
local function hash(n)
    local v = math.sin(n * 12.9898) * 43758.5453
    return v - math.floor(v)
end

function start()
    sky({ top = "#4b6f9e", bottom = "#e8dcc6", lighting = 1.0 })
    sun(vec3(-0.45, -0.8, -0.35), "#fff1dd", 2.0)
    fog("#c9c2b5", 450, 1800)
    graphics.fxaa = true
    graphics.taa = false
    graphics.shadows = false
    graphics.ssao = false

    spawn(Mesh.plane(2000), Material.pbr("#30343b", 0.05, 0.85))

    local half = (LOTS - 1) * 0.5
    for gx = 0, LOTS - 1 do
        for gz = 0, LOTS - 1 do
            local lot = gx * LOTS + gz
            local x = (gx - half) * SPACING + (hash(lot + 1) - 0.5) * 2.0
            local z = (gz - half) * SPACING + (hash(lot + 2) - 0.5) * 2.0
            local width = 0.65 + 0.55 * hash(lot + 3)
            local depth = 0.65 + 0.55 * hash(lot + 4)
            local floor_height = 1.4 + 1.8 * hash(lot + 5)
            for floor = 0, FLOORS - 1 do
                spawn(BLOCK, BUILDING, {
                    position = vec3(x, (floor + 0.5) * floor_height, z),
                    scale = vec3(width, floor_height, depth),
                    color = PALETTE[(lot + floor) % #PALETTE + 1],
                    cast_shadow = false,
                })
            end
        end
    end

    camera.position = vec3(620, 150, 620)
    camera:look_at(vec3(0, 20, 0))
    camera.fov = 55
    camera.far = 3000
end

function update(dt)
    -- A slow orbit keeps the whole city in motion for the culling counters without animating 100,000 transforms.
    local angle = time.elapsed * 0.05
    camera.position = vec3(math.cos(angle) * 620, 150, math.sin(angle) * 620)
    camera:look_at(vec3(0, 20, 0))
end

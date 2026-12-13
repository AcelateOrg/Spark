-- Indexed transforms of distinct nodes; no physics bodies, textures, LODs or scripts per node.
local actors = {}
local edits, intervals = {}, {}
local tick, previous = 0, 0
local valid = true
local width, height = 0, 0
local warm, samples = 30, 180

function start()
    width, height = screen.pixel_width, screen.pixel_height
    background("#000000")
    sky(false)
    graphics.shadows = false
    graphics.msaa = 1
    graphics.tonemap = "off"
    camera.position = vec3(0, 0, 18)
    camera:look_at(vec3(0, 0, 0))
    camera.fov = 60
    camera.near = 0.1
    camera.far = 500
    local cube, material = Mesh.cube(0.625), Material.unlit("#ffffff")
    for i = 1, 576 do
        actors[i] = spawn(cube, material)
    end
end

function update(_dt: number)
    local now = os.clock()
    tick += 1
    if tick > warm + 1 then
        valid = valid and screen.pixel_width == width and screen.pixel_height == height
        intervals[tick - warm - 1] = math.round((now - previous) * 1000000)
    end
    previous = now
    if tick == warm + samples + 1 then
        assert(valid, "unexpected physical viewport")
        local state = 0
        for _, actor in actors do
            local p = actor.position
            state = (state * 31 + math.round(2 * p.x) + 32 * math.round(2 * p.y) + 1024 * math.round(128 * p.z)) % 1000003
        end
        print("ACTORS " .. state .. " " .. screen.pixel_width .. "x" .. screen.pixel_height .. " "
            .. table.concat(edits, ",") .. " " .. table.concat(intervals, ","))
        return
    end
    local begin = os.clock()
    for i = 0, 575 do
        actors[i + 1].position = vec3(i % 32 - 15.5, math.floor(i / 32) - 8.5, ((17 * i + tick) % 64) / 128)
    end
    local elapsed = os.clock() - begin
    if tick > warm then
        edits[tick - warm] = math.round(elapsed * 1000000)
    end
end

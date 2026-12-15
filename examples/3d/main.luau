--!strict
-- The station positions in main.scene are the route. No hard-coded finish line.
local west: Object
local east: Object
local car: Object
local parcel: Object
local stop = 1
local labels = { "Pick up the parcel", "Ride to East Station", "Parcel delivered!" }

local function box(parent: Object, size: vector, offset: vector, color: string)
    spawn(Mesh.box(size.x, size.y, size.z), color, { parent = parent, position = offset })
end

local function station(base: Object, paint: string)
    box(base, vec3(3.2, 0.15, 3.9), vec3(0, 0.38, 0), "#edf7fc")
    box(base, vec3(2.8, 5, 3.4), vec3(0, -2.7, 0), "#445374")
    box(base, vec3(2.1, 1.9, 1.2), vec3(0, 1.4, -1.1), paint)
    box(base, vec3(2.5, 0.22, 1.55), vec3(0, 2.45, -1.1), "#fff5db")
    for x = -1, 1 do
        box(base, vec3(0.42, 0.57, 0.1), vec3(x * 0.64, 1.74, -0.47), "#ffdf89")
    end
end

function start()
    scene.load("scenes/main.scene", { replace = true })
    west, east = assert(find("West Station")), assert(find("East Station"))
    car, parcel = assert(find("Cable Car")), assert(find("Parcel"))
    assert(west.x < 0 and east.x > 0, "Put West Station left of X=0 and East Station to the right")
    local controls: { [string]: string | {string} } = {}
    controls.left = { "a", "left", "pad:left_x-" }
    controls.right = { "d", "right", "pad:left_x+" }
    input.bind(controls)
    camera.position = vec3(0, 4, 16)
    camera:look_at(vec3(0, 0.3, 0))
    sky(false)

    station(west, "#db584b")
    station(east, "#218788")
    box(car, vec3(1.7, 0.14, 0.95), vec3(0, 0.34, 0), "#fff4d6")
    box(car, vec3(0.08, 0.9, 0.08), vec3(0, 0.84, 0), "#263349")
    for x = -1, 1 do
        box(car, vec3(0.4, 0.27, 0.06), vec3(x * 0.5, 0.06, 0.45), "#193954")
    end
    box(parcel, vec3(0.1, 0.58, 0.58), vec3(), "#bb3724")
    box(parcel, vec3(0.58, 0.58, 0.1), vec3(), "#bb3724")

    -- A row of folded-paper peaks and their snow caps, all from one triangle.
    local peak = Mesh.triangles({ vec3(-1, 0, 0), vec3(1, 0, 0), vec3(0, 1, 0) })
    for i, height in { 6, 7.4, 5.2, 6.4, 5, 7, 6 } do
        local foot = vec3((i - 4) * 3.5 - 1.2, -6, -5 - (i % 2))
        local size = vec3(4, height, 1)
        spawn(peak, Material.unlit(if i % 2 == 0 then "#8298b8" else "#556f94"), { position = foot, scale = size })
        spawn(peak, Material.unlit("#ffefdf"), { position = foot + vec3(0, height * 0.75, 0.01), scale = size * 0.25 })
    end
    spawn(Mesh.sphere(0.75), Material.unlit("#fff7d1"), { position = vec3(2.6, 1, -8) })
end

function update(dt: number)
    camera.ortho = math.max(8, 14 * screen.height / screen.width)
    if input.pressed("r") then
        stop, car.x = 1, 0
    elseif stop < 3 then
        car.x = math.clamp(car.x + input.axis("left", "right") * 5 * dt, west.x, east.x)
        if stop == 1 and car.x == west.x then stop = 2 end
        if stop == 2 and car.x == east.x then stop = 3 end
    end
    if stop == 2 then
        parcel.position = car.position + vec3(0.38, 0.69, 0)
    else
        local stationBase = if stop == 1 then west else east
        parcel.position = stationBase.position + vec3(0, 0.74, 1.1)
    end
end

function render()
    local ink = "#1a3248"
    local mid = screen.width / 2
    draw.text("ALPINE POST", mid, 32, { size = 20, align = "center", color = ink })
    draw.text(labels[stop], mid, 75, { size = 33, align = "center", color = ink })
    if stop < 3 then
        local target = if stop == 1 then west else east
        local px, py = camera:world_to_screen(target.position + vec3(0, 3.25, 0))
        if px and py then
            local x, y = px / screen.scale, py / screen.scale + math.sin(time.elapsed * 4) * 5
            draw.polygon({ x - 13, y, x + 13, y, x, y + 15 }, ink)
        end
    end
    draw.rect(mid, screen.height - 55, 370, 50, ink, { align = "center" })
    draw.text("A / D   Ride      •      R   Restart", mid, screen.height - 55, { size = 22, align = "center" })
end

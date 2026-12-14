--!strict
-- The dial faces +Z. Positive hour angles run clockwise from the top of the dial.
local Instrument = {}
local tau = math.pi * 2
local function polar(r: number, a: number, z: number): vector
    return vec3(r * math.sin(a), r * math.cos(a), z)
end

-- Sweep a six-point bevel around a unit circle. The same three meshes serve the
-- bezel, all moving tracks, the planet rings and the sockets for the meridian.
local function rim(w: number): Mesh
    local points: {vector} = {}
    local faces: {number} = {}
    local profile = {{-1, -0.5}, {-1, 0.1}, {-0.68, 0.55}, {0.68, 0.55}, {1, 0.1}, {1, -0.5}}
    local sides = 144
    for i = 0, sides - 1 do
        for j, p in profile do
            table.insert(points, polar(1 + w * p[1], tau * i / sides, w * p[2]))
            local a, b = i * 6, (i + 1) % sides * 6
            local k = j % 6 + 1
            table.insert(faces, a + j)
            table.insert(faces, b + j)
            table.insert(faces, b + k)
            table.insert(faces, a + j)
            table.insert(faces, b + k)
            table.insert(faces, a + k)
        end
    end
    return Mesh.custom(points, faces)
end

-- All radial notches in one mesh instead of a separate scene object per engraving.
local function marks(r: number, length: number, width: number, count: number, major: number): Mesh
    local points: {vector} = {}
    for i = 0, count - 1 do
        local a = i * tau / count
        local h = length * (if i % major == 0 then 1 else 0.38)
        local left, right = polar(r, a - width, 0), polar(r, a + width, 0)
        local tip, endTip = polar(r + h, a - width * 0.28, 0), polar(r + h, a + width * 0.28, 0)
        table.insert(points, left)
        table.insert(points, right)
        table.insert(points, endTip)
        table.insert(points, left)
        table.insert(points, endTip)
        table.insert(points, tip)
    end
    return Mesh.triangles(points)
end

local radii = {1.5, 2.39, 3.34}
local sizes = {0.3, 0.37, 0.445}
local pivots: {Object} = {}
local sockets: {Object} = {}
local rings: {Object} = {}
local pointers: {Object} = {}
local backdrop: Object
local moon: Object
local corona: Object
local keyLight: Object
local lastOrbit, lastEclipse = 0, -1
local active: Material
local locked: Material
local brass: Material

function Instrument.build()
    camera.position = vec3(0, 0, 14)
    ambient("#a8b8d5")
    sun(vec3(0.52, -0.9, -0.7), "#ffe5bb", 2.2)
    graphics.tonemap = "aces"
    graphics.taa = true
    graphics.shadows = true
    graphics.shadow_size = 1024
    graphics.shadow_distance = 23
    local shader = Shader.load("assets/celestial.wgsl")
    local celestial = Material.unlit("white"):with_shader(shader):with_cast_shadow(false)
    local metal = Material.pbr("#513d32", 0.62, 0.35)
    brass = Material.pbr("#e6b56f", 0.5, 0.35):with_clearcoat(0.4)
    active = Material.unlit("#64f6df"):with_emissive("#37c4a4")
    locked = Material.unlit("#ffcf85"):with_emissive("#ff9d38")
    local filament = Material.unlit("#a68a62")
    local fine, band, bevel = rim(0.0048), rim(0.013), rim(0.045)
    local sphere = Mesh.sphere(1, 48)

    backdrop = spawn(Mesh.quad(90, 60), celestial:with_data(4), {name = "Star chart", position = vec3(0, 0, -6)})
    spawn(bevel, metal, {name = "Case", scale = 3.9, position = vec3(0, 0, -0.38)})
    for _, r in {3.68, 3.76, 4.07, 4.14} do
        spawn(fine, brass, {scale = r, position = vec3(0, 0, -0.22)})
    end
    spawn(marks(3.79, 0.22, 0.0045, 144, 12), filament, {name = "Hour scale", position = vec3(0, 0, -0.2)})
    for i = 0, 11 do
        local a = i * tau / 12
        spawn(Mesh.box(0.14, 0.14, 0.09), if i == 0 then locked else brass, {
            position = polar(4.1, a, -0.12), rotation = vec3(0, 0, math.pi / 4 - a),
        })
    end
    spawn(marks(3.59, 0.31, 0.038, 4, 1), brass, {position = vec3(0, 0, -0.13)})
    spawn(Mesh.triangles({vec3(-0.15, 3.91, 0), vec3(0, 3.55, 0), vec3(0.15, 3.91, 0)}), locked, {name = "North"})

    for i, radius in radii do
        rings[i] = spawn(fine, filament, {scale = radius, position = vec3(0, 0, -0.12)})
        spawn(fine, metal, {scale = radius + 0.063, position = vec3(0, 0, -0.16)})
        spawn(marks(radius + 0.1, 0.102, 0.008, 60, 5), filament)
        sockets[i] = spawn(bevel, brass, {name = "Socket " .. i, position = vec3(0, radius, 0.04), scale = 0.15})
        local pivot = group({name = "Orbit " .. i})
        pivots[i] = pivot
        local centre = vec3(0, radius, 0.23)
        spawn(sphere, celestial:with_data(i), {parent = pivot, name = "Planet " .. i, position = centre, scale = sizes[i]})
        pointers[i] = spawn(marks(sizes[i] + 0.085, 0.125, 0.082, 4, 1), active, {parent = pivot, position = centre})
        spawn(sphere, brass, {parent = pivot, position = vec3(0, -radius, 0), scale = 0.078})
        if i == 3 then
            local tilt = vec3(1.25, 0, -0.46)
            for _, r in {0.59, 0.67, 0.73} do
                spawn(if r == 0.59 then bevel else band, brass, {parent = pivot, position = centre, scale = r, rotation = tilt})
            end
        end
    end

    spawn(band, brass, {scale = 0.94})
    spawn(fine, filament, {scale = 1.04})
    corona = spawn(marks(0.8, 0.44, 0.019, 64, 4), locked, {name = "Corona", position = vec3(0, 0, 0.16)})
    spawn(sphere, celestial:with_data(0), {name = "Photosphere", scale = 0.82, position = vec3(0, 0, 0.24)})
    moon = spawn(sphere, Material.unlit("#050b1a"), {name = "Umbra", scale = 0.745, visible = false, cast_shadow = false})
    keyLight = light({name = "Sunlight", position = vec3(0, 0, 1.3), color = "#ffb36b", range = 6, intensity = 4})
    light({position = vec3(3.6, 2.2, 1.6), color = "#65c7ff", range = 5, intensity = 2.4})
end

function Instrument.pose(angles: {number}, index: number, eclipse: number, t: number, wide: boolean)
    local aspect = screen.width / screen.height
    local offset = if wide then 2.14 else 0
    camera.ortho = if wide then 9.55 else math.max(13.6, 9.5 / aspect)
    camera.position = vec3(-offset + 0.46 * math.sin(t * 0.24), 0.55 * math.sin(t * 0.29), 14)
    camera:look_at(vec3(-offset, 0, 0))
    for i, pivot in pivots do
        pivot.rotation = vec3(0, 0, -angles[i] * tau / 12)
        if lastOrbit ~= index then
            local finish = if i < index then locked elseif i == index then active else brass
            sockets[i].material, rings[i].material = finish, finish
            pointers[i].visible = i == index
        end
    end
    lastOrbit = index
    corona.rotation = vec3(0, 0, t * 0.14)
    if eclipse == lastEclipse then return end
    lastEclipse = eclipse
    backdrop.data = {x = 4, y = eclipse, z = 0, w = 0}
    moon.visible = eclipse > 0
    moon.position = vec3(-2.2 * (1 - eclipse), 0.46 * (1 - eclipse), 1.87)
    local lamp = keyLight.light
    if lamp then lamp.intensity = 4 - 3.7 * eclipse end
end

return Instrument

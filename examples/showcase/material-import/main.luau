-- F switches lacquer/glass to fabric. Space switches imported/native: both finishes should stay identical.
-- For the fabric comparison pass --input tests/sheen.txt and --input tests/sheen-native.txt instead.
-- Run from this directory to compare on the same renderer:
-- spark screenshot . --frames 8 --size 480x270 --out imported.png
-- spark screenshot . --frames 8 --size 480x270 --out native.png --input tests/native.txt
-- spark diff imported.png native.png --tolerance 0.001 --max-bad 0.001
local lacquer, glass, importedCoat, importedGlass
local velvet, satin, importedVelvet, importedSatin
local native, fabric = false, false

function start()
    sun(vec3(-0.45, -0.8, -0.5), "#fff0de", 2.75)
    sky({ atmosphere = true, turbidity = 2, lighting = 1 })
    graphics.tonemap = "aces"
    camera.position = vec3(0, 2.15, 6.8)
    camera:look_at(vec3(0, 1.25, 0))
    camera.fov = 29

    spawn(Mesh.plane(30), Material.pbr("#bfaca0", 0, 0.35))
    spawn(Mesh.cube(1), Material.pbr("#284451", 0, 0.76), { position = vec3(0, 3, -2.0), scale = vec3(12, 6, 0.2) })
    -- Alternating ribs make sharp versus rough refraction easy to see through the right bottle.
    for i = -10, 10 do
        spawn(Mesh.cube(1), Material.pbr("#8eb2ad", 0, 0.65), { position = vec3(0.42 * i, 3, -1.8), scale = vec3(0.12, 6, 0.2) })
    end
    for _, x in ipairs({ -1, 1 }) do
        spawn(Mesh.cylinder(0.32, 0.48, 48), Material.pbr("#282830", 0.5, 0.27), { position = vec3(x, 2.28, 0) })
        spawn(Mesh.cylinder(0.33, 0.09, 48), Material.pbr("#ebbf72", 0.88, 0.18), { position = vec3(x, 2.10, 0) })
    end

    local pair = spawn("assets/finishes.glb")
    lacquer = assert(pair:find("Lacquer"))
    glass = assert(pair:find("Glass"))
    importedCoat = assert(lacquer.material)
    importedGlass = assert(glass.material)

    local cloth = spawn("assets/velvet.glb")
    velvet = assert(cloth:find("Velvet"))
    satin = assert(cloth:find("Satin"))
    importedVelvet = assert(velvet.material)
    importedSatin = assert(satin.material)
    velvet.visible, satin.visible = false, false
end

function update()
    if input.pressed("f") then
        fabric = not fabric
        velvet.visible, satin.visible = fabric, fabric
        lacquer.visible, glass.visible = not fabric, not fabric
    end
    if not input.pressed("space") then return end
    native = not native
    if native then
        lacquer:paint(Material.pbr(lacquer.color, 0, 0.56):with_clearcoat(1, 0.10))
        glass:paint(Material.pbr(glass.color, 0, 0.60):with_transmission(0.92, 1.47, 0.12))
        -- Independent control: pre-fold the two 1x1 textures in linear space.
        -- Left = sRGB([.85,.1,.28] * linear(#f0a9df)), right = sRGB([.125,.6,1] * linear(#5ccbff)).
        -- Both use alpha 225 from the second image; the first image's alpha 108 must be ignored.
        velvet:paint(Material.pbr(velvet.color, 0, 0.68):with_sheen_color(Color.rgb(0.87595245, 0.21998156, 0.49189399), 0.86 * 225 / 255))
        satin:paint(Material.pbr(satin.color, 0, 0.68):with_sheen_color(Color.rgb(0.11981577, 0.63291156, 1), 0.42 * 225 / 255))
    else
        velvet:paint(importedVelvet)
        satin:paint(importedSatin)
        lacquer:paint(importedCoat)
        glass:paint(importedGlass)
    end
end

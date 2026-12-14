--!strict
-- The collection is one glTF with three fabrics. Keep each imported Material:
-- toggling a finish should never re-import a model or edit the original maps.
local patterns = { "Sunburst", "Tide", "Fern" }
local panels: { Object } = {}
local woven: { Material } = {}
local matte: { Material } = {}
local orders = {
    { design = 2, gloss = true, brief = "A coastal hotel wants waves in a silk finish." },
    { design = 1, gloss = false, brief = "A quiet cafe wants a sun without the shine." },
    { design = 3, gloss = true, brief = "A florist wants a leafy print with a silk finish." },
}
local selection, order, errors = 1, 1, 0
local silk = true
local note = ""

local function choose(index: number, shine: boolean)
    -- Only the selected swatch is auditioned in matte. Its neighbours stay woven.
    panels[selection]:paint(woven[selection])
    selection = (index - 1) % #patterns + 1
    silk = shine
    panels[selection]:paint(if silk then woven[selection] else matte[selection])
    note = ""
end

function start()
    background("#ede6d7")
    sun(vec3(-0.55, -0.5, -0.7), "#fff0d6", 2.9)
    ambient("#a6a7b7")
    camera.position = vec3(0, 2.15, 8.5)
    camera:look_at(vec3(0, 2.15, 0))
    camera.fov = 36

    local brass = Material.pbr("#efb762", 0.62, 0.32)
    local rack = spawn("assets/collection.glb")
    spawn(Mesh.box(6.6, 0.062, 0.08), brass, { position = vec3(0, 3.74, 0) })
    for _, x in { -3.32, 3.32 } do
        spawn(Mesh.sphere(0.085), brass, { position = vec3(x, 3.74, 0) })
    end
    for i, name in patterns do
        local panel = assert(rack:find(name))
        local material = assert(panel.material)
        panels[i] = panel
        woven[i] = material
        matte[i] = material:with_sheen(0, material.sheen_roughness)
        -- The clips move with the sample when it comes forward for inspection.
        for _, x in { -0.66, 0, 0.66 } do
            spawn(Mesh.box(0.075, 0.30, 0.085), brass, { parent = panel, position = vec3(x, 3.63, 0.075) })
        end
    end
end

local function submit()
    local request = orders[order]
    if selection == request.design and silk == request.gloss then
        order += 1
        note = ""
    else
        errors += 1
        note = if selection ~= request.design then "Try a different pattern." else "Right pattern. Change the finish."
    end
end

function update(dt: number)
    if input.pressed("r") then
        order, errors = 1, 0
        choose(1, true)
    elseif order <= #orders then
        if input.pressed("left") or input.pressed("a") then
            choose(selection - 1, silk)
        elseif input.pressed("right") or input.pressed("d") then
            choose(selection + 1, silk)
        elseif input.pressed("space") then
            choose(selection, not silk)
        elseif input.pressed("enter") then
            submit()
        end
    end
    for i, panel in panels do
        local z = if selection == i and order <= #orders then 0.29 else 0
        local current = panel.position
        panel.position = vec3(current.x, current.y, current.z + (z - current.z) * math.min(dt * 9, 1))
    end
end

local ink, paper, warm = "#232d38", "#fff8e9", "#f7b76c"
local function label(text: string, x: number, y: number, size: number, tint: string)
    draw.text(text, x, y, { size = size, color = tint, align = "center" })
end

function render()
    local mid, h = screen.width * 0.5, screen.height
    local done = order > #orders
    local title = if done then "COLLECTION READY" else string.format("FABRIC LAB    /    ORDER %02d OF %02d", order, #orders)
    local brief = if done then string.format("Three orders delivered.   Revisions: %d", errors) else orders[order].brief
    label(title, mid, 42, 19, "#7b4331")
    label(brief, mid, 86, 28, ink)
    for i, name in patterns do
        local x = mid + (i - 2) * math.min(258, screen.width * 0.31)
        local active = not done and selection == i
        if active then
            draw.rect(x, h - 156, 210, 43, ink, { align = "center" })
        end
        label(name, x, h - 156, 23, if active then paper else ink)
    end
    draw.rect(0, h - 110, screen.width, 110, ink)
    if done then
        label("The rack is yours. Press R to play again.", mid, h - 55, 24, warm)
    else
        local finish = if silk then "Silk" else "Matte"
        label(if note == "" then patterns[selection] .. "   /   " .. finish else note, mid, h - 77, 24, warm)
        label("A D   Choose       Space   Finish       Enter   Deliver       R   Reset", mid, h - 32, 20, paper)
    end
end

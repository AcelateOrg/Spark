-- An extension of the editor. It runs in the editor, not in the game, and is left out of the build.
-- Everything it can do: docs/editor.d.luau and the page "Editor extensions" of the guide.

local scene = editor.scene
local settings = editor.settings

-- Extensions > Drop a cube, also in the command palette.
editor.command("Drop a cube", function()
    local cube = scene.create("Cube", { mesh = "cube", position = vec3(0, 0.5, 0), material = { color = Color.ORANGE } })
    scene.select(cube)
end, { icon = "cube" })

-- A panel: a function that is called every frame. A widget takes the value and returns the new one.
editor.panel("Scatter", function(ui)
    settings.count = ui:slider("Count", settings.count or 20, 1, 200, { step = 1 })
    settings.radius = ui:slider("Radius", settings.radius or 10, 1, 100, { suffix = "m" })
    local open = scene.is_open()
    if ui:button("Scatter", { primary = true, icon = "plant", enabled = open }) then
        -- One undo step, whatever is made inside.
        scene.edit("Scatter cubes", function()
            local group = scene.create("Scattered")
            for i = 1, settings.count do
                local angle, distance = math.random() * 2 * math.pi, math.sqrt(math.random()) * settings.radius
                scene.create("Cube " .. i, {
                    parent = group,
                    mesh = "cube",
                    position = vec3(math.cos(angle) * distance, 0.5, math.sin(angle) * distance),
                    rotation = vec3(0, math.random() * math.pi, 0),
                })
            end
        end)
    end
end, { icon = "plant" })

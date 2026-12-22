-- 3d: the level lives in scenes/main.scene (open it in Spark Editor, or edit the text).
-- Behaviour is in scripts attached to objects (src/spinner.luau) and here.
-- Run:   spark .          (saving any file reloads the game instantly)
-- Ship:  spark build .    (one .exe with everything inside)

function start()
    scene.load("scenes/main.scene", { replace = true })
end

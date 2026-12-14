-- Showcase: reflection probes. A polished black floor in a red-walled gallery reflects the room itself: the red wall,
-- the crates and the ceiling come from the probe's capture of this scene, not from the sunset sky behind the camera.
function start()
    sun(vec3(-0.6, -0.35, -0.5), "#ffe2c0", 2.2)
    sky({ atmosphere = true, turbidity = 3.0, lighting = 1.0 })
    graphics.tonemap = "aces"
    spawn(Mesh.plane(40), Material.pbr("#141519", 1.0, 0.05))
    -- the room the floor lives in: a red wall on the left, a warm stone wall on the right, and a ceiling
    spawn(Mesh.cube(1), Material.pbr("#c8322a", 0.0, 0.7), { position = vec3(-6, 3, 2), scale = vec3(0.4, 6, 12) })
    spawn(Mesh.cube(1), Material.pbr("#c9b79a", 0.0, 0.8), { position = vec3(6, 3, 2), scale = vec3(0.4, 6, 12) })
    spawn(Mesh.cube(1), Material.pbr("#d8d4cc", 0.0, 0.9), { position = vec3(0, 5.8, 2), scale = vec3(12, 0.4, 12) })
    -- furniture and a gold sphere: anything inside the probe box ends up in the floor's reflection
    spawn(Mesh.cube(1.4), Material.pbr("#f2f0ea", 0.0, 0.5), { position = vec3(-2.6, 0.7, 1.5) })
    spawn(Mesh.cube(1.4), Material.pbr("#8a6f55", 0.0, 0.6), { position = vec3(-2.4, 2.1, 2.2), scale = vec3(0.8, 0.8, 0.8) })
    spawn(Mesh.sphere(0.9), Material.pbr("#e8b23a", 1.0, 0.08), { position = vec3(2.6, 0.9, 3.2) })
    for i = 0, 2 do
        spawn(Mesh.sphere(0.12), Material.unlit("#ffd9a0"), { position = vec3(-3 + i * 3, 4.6, 2) })
    end
    -- one room-sized capture anchored at the middle of the room, taken once: the room does not move
    reflection_probe({ position = vec3(0, 3, 2), size = vec3(12.4, 7, 12.4), update = "once" })
    camera.position = vec3(0, 2.6, 10)
    camera:look_at(vec3(0, 0.8, 0))
    camera.fov = 55
end

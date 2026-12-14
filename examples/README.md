# Spark examples

Run these commands from the repository root:

```sh
spark examples/beginner/01-hello
spark check examples/2d/2d-lights-demo --json
spark golden examples/beginner/01-hello --golden tests/golden/01-hello.png --frames 40 --size 480x270 --tolerance 0.001 --max-bad 0.001
```

Each Luau folder is a game. Keep its `game.toml`, `main.luau` and assets together if you copy it.
The two Rust samples are Cargo workspace packages. The [gameplay scenarios](../tests/scenarios/)
follow the same category and project names. [Reference images](../tests/golden/) are separate from
the playable projects. A headless script check does not compare the image or play a scenario.
See [how to run a scenario](../tests/README.md) for a disposable copy with its test inputs.

The paths in this index supersede older command comments inside the scripts. The scripts themselves
stay byte-for-byte identical so existing GPU workload hashes remain comparable. In particular:

```sh
spark examples/graphics/playground
spark bench examples/graphics/city-100k --frames 240 --json
spark screenshot examples/graphics/material-import --frames 8 --size 480x270 --out native.png --input tests/scenarios/graphics/material-import/native.txt
```

## Beginner

| Project | Try this |
|---|---|
| [01-hello](beginner/01-hello/) | Start with a spinning cube, a floor and a sun. |
| [02-input](beginner/02-input/) | Read keyboard, mouse and gamepad input. |
| [03-physics](beginner/03-physics/) | Click to throw a ball into a stack of crates. |
| [04-draw-2d](beginner/04-draw-2d/) | Draw a 2D game with `draw.*`. |
| [05-ui](beginner/05-ui/) | Connect sliders, checkboxes and buttons. |
| [06-save](beginner/06-save/) | Save progress across launches. |
| [07-timers-tweens](beginner/07-timers-tweens/) | Combine `every`, tasks and tweens. |
| [08-scenes](beginner/08-scenes/) | Load a level and work with prefab instances. |
| [rust-hello](beginner/rust-hello/) | Run the Rust starter with `cargo run -p hello`. |

## 2D

| Project | Try this |
|---|---|
| [2d-lights-demo](2d/2d-lights-demo/) | Watch lit tiles, torch particles and a walking skeleton. |
| [desktop-task-board](2d/desktop-task-board/) | Edit, save and scroll through 5,000 virtual rows in English or Russian. |
| [video-demo](2d/video-demo/) | Scrub a clip with sound, then loop it. |

For a complete platformer with terrain, pickups and a win condition, run
`spark new Cliffside --template platformer`, then `spark test Cliffside`.

## 3D

| Project | Try this |
|---|---|
| [beacon-relay](3d/beacon-relay/) | Carry a signal across two editable rooftops, save at the first gate and resume in the second room. |
| [cloth-demo](3d/cloth-demo/) | Compare a pinned flag with a curtain over a sphere. |
| [destruction-demo](3d/destruction-demo/) | Break a pre-fractured wall into moving debris. |
| [motion-matching](3d/motion-matching/) | Search a pose database with `cargo run -p motion-matching`. |
| [open-world](3d/open-world/) | Fly through a grid of cells streamed in the background. |
| [physics-rigs](3d/physics-rigs/) | Inspect motorized wheel hinges and a ragdoll made of ball joints. |
| [ragdoll-demo](3d/ragdoll-demo/) | Transition a skinned character between animation and physics. |
| [rope-demo](3d/rope-demo/) | Winch a crate and watch the loaded rope bridge sag. |
| [terrain-demo](3d/terrain-demo/) | Drive on a height grid with layered materials. |
| [water-demo](3d/water-demo/) | Compare a boat, a floating crate and a sinking ball. |

## Graphics

| Project | Try this |
|---|---|
| [auto-exposure](graphics/auto-exposure/) | Watch exposure adapt to dusk. |
| [bounce-light](graphics/bounce-light/) | See red and green light bounce onto white blocks. |
| [car-paint](graphics/car-paint/) | Compare clear-coated paint with the same uncoated colors. |
| [city-100k](graphics/city-100k/) | Measure an instanced city with `spark bench examples/graphics/city-100k`. |
| [contact-shadows](graphics/contact-shadows/) | Look at the shadows of small pebbles and thin legs. |
| [day-cycle](graphics/day-cycle/) | Follow the sky through a day and night. |
| [decals](graphics/decals/) | Project arrows and scorch marks onto surfaces. |
| [fabrics](graphics/fabrics/) | Compare velvet, satin and felt with and without sheen. |
| [foggy-street](graphics/foggy-street/) | Inspect the halos of street lamps in mist. |
| [gi-probes](graphics/gi-probes/) | See how light from off-screen surfaces reaches the room. |
| [glass](graphics/glass/) | Compare transparent materials over colored blocks. |
| [god-rays](graphics/god-rays/) | Watch sunlight stream between columns. |
| [material-import](graphics/material-import/) | Switch between equivalent glTF and native materials. |
| [night-lights](graphics/night-lights/) | Combine point lights, shadows, fog and bloom. |
| [particle-bursts](graphics/particle-bursts/) | Press C for a continuous stream and Space to switch between CPU and GPU. |
| [pbr-gallery](graphics/pbr-gallery/) | Compare metallic and roughness values on a sphere grid. |
| [playground](graphics/playground/) | Explore custom toon, outline and pixel shaders. |
| [reflection-probes](graphics/reflection-probes/) | Look for the colored gallery in its polished floor. |
| [reflections](graphics/reflections/) | Inspect screen-space reflections at sunset. |
| [subsurface](graphics/subsurface/) | Backlight a leaf and a wax candle. |
| [temporal-upscale](graphics/temporal-upscale/) | Reconstruct an image rendered at 67% scale. |
| [trails-demo](graphics/trails-demo/) | Compare lines, spline paths, skid marks and spark trails. |
| [valley-fog](graphics/valley-fog/) | Inspect how height affects fog in a valley. |

## Gameplay

| Project | Try this |
|---|---|
| [character-demo](gameplay/character-demo/) | Climb stairs, push objects and crouch under a tunnel. |
| [crowd-demo](gameplay/crowd-demo/) | Watch walkers avoid each other and adapt to changing obstacles. |
| [cutscene](gameplay/cutscene/) | Coordinate camera movement, a door and a timed event. |
| [stealth-demo](gameplay/stealth-demo/) | Observe a guard patrol, pursue the player and search after losing sight. |
| [strategy-navmesh](gameplay/strategy-navmesh/) | Send a group of units around a wall. |
| [vehicle-demo](gameplay/vehicle-demo/) | Drive a car over ramps with WASD. |

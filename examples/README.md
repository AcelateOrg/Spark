# Seven small games

**Start with [Alpine Post](beginner/alpine-post/).** From the repository root, run
`spark examples/beginner/alpine-post`. Hold **A** to collect a parcel, **D** to
deliver it. Then open the scene and move the blue station. No code change is needed.

## Luau

Each folder is a standalone project. Copy one before editing it. From the copy,
`spark .` plays the game, `spark editor .` opens the project, and
`spark build . --out ../my-build` creates a desktop export.

| Game | First move | What to change |
|---|---|---|
| [Alpine Post](beginner/alpine-post/) | Drive the cable car to the red station. | Move a stop in the scene editor. |
| [Owl Shift](2d/owl-shift/) | Glide across rooftops and gather the stars. Press **H** for a hint. | Design a district or trace how **Z** undoes a glide. |
| [Moonwake](3d/moonwake/) | Steer a paper crane through three wind bells. | Move a checkpoint in a streamed island cell. |
| [Solar Orrery](graphics/solar-orrery/) | Turn the linked brass dials to reveal a miniature eclipse. | Toggle bloom with **B**, then inspect the star chart shader. |
| [Fabric Lab](graphics/fabric-lab/) | Match a client's print and finish. Press **Space** to compare the weave. | Redesign a glTF pattern with the included Python generator. |

## Rust

These two games use the engine directly. Run the commands from the repository root
with the [source build prerequisites](../README.md) installed.

| Game | Run | First move |
|---|---|---|
| [Orbit Lanterns](beginner/rust-hello/) | `cargo run --locked -p hello` | Tap **Space** as the comet crosses each of five lanterns. |
| [Snowprint](3d/motion-matching/) | `cargo run --locked -p motion-matching` | Guide the hare with **WASD** or hold **Space** for the assisted route. |

Each game has its own instructions. For development checks and recorded routes,
see [Repository checks](../tests/README.md).

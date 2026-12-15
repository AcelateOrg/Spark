# Spark examples

**Try a starter** from the repository root. Both are small enough to edit in one sitting.

| Project | Run | First change |
|---|---|---|
| [Tiny Kite · 2D](2d/) | `spark examples/2d` | Add a fourth ring to the course in `main.luau`. |
| [Alpine Post · 3D](3d/) | `spark examples/3d` | Move East Station in the editor to shorten the cable-car ride. |

**Play a prototype** to see how a complete game loop fits together.

| Game | Run | First move |
|---|---|---|
| [Owl Shift](games/owl-shift/) | `spark examples/games/owl-shift` | Glide right to collect a star. **Z** undoes a move. |
| [Moonwake](games/moonwake/) | `spark examples/games/moonwake` | Steer a paper crane toward three wind bells. |
| [Orbit Lanterns](games/orbit-lanterns/) | `cargo run --locked -p hello` | Tap **Space** as the comet crosses each lantern. |

The first four projects use Luau. Copy one, then run `spark editor .` inside the copy.
Orbit Lanterns uses Rust and requires the [source build prerequisites](../README.md#build-from-source).

# Orbit Lanterns

A five-second orbit, five dark lanterns, one key. This is a complete Rust game drawn with Spark's 2D canvas. It needs no game assets or Luau scripts.

From the repository root:

```sh
cargo run --locked -p hello
```

Tap **Space** or click when the comet's bright center enters the large ring. A lit lantern fills in, and the ring moves clockwise to the next one. Missed a pass? Keep the lights you earned and try again next lap. Five taps is a perfect run. **R** resets everything; **Esc** exits.

## Change one rule

Read `src/main.rs` from top to bottom. `start` chooses the background, `update` handles input and advances the game, and `draw` turns that state into shapes and labels. The hit test uses the same radius as the visible ring, so it still works after a resize. Try changing `LAP_SECONDS` to `8.0` for a slower comet or increasing `CATCH_RADIUS` for a wider target.

## Replay a perfect run

With the original constants, an input every 60 frames at the headless default of 60 Hz lights the next lantern. Run from the repository root:

```sh
cargo run --locked -p hello -- --headless --size 960x540 --frames 310 --input examples/beginner/rust-hello/perfect.txt --screenshot orbit.png
```

The image should show five solid lanterns, **5 / 5**, **5 taps** and the completion message. Remove one of the key-down lines to see why skipping a target costs an extra lap.

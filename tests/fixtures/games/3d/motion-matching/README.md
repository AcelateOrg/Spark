# Snowprint

Guide a snow hare to the four gold seeds, then back to the center of the clearing. The animal is a little articulated model made from a single sphere mesh, not a downloaded rig.

From the repository root:

```sh
cargo run --locked -p motion-matching
```

**WASD** steers. Hold **Left Shift** for longer bounds. **Space** follows the highlighted seed while you hold it; direction keys take priority. **R** resets the clearing. **Esc** exits. The heading shows the clip the animation system actually picked.

## How it works

- `src/hare.rs` builds the hierarchy and samples the same three joints for three different gaits. A single root translates along local negative Z. The body and feet bob independently.
- `update` sets a heading and asks the pose database for a velocity. Both manual and assisted steering use the same matched animation.
- `late_update` consumes the matched root displacement only while moving. This is why releasing the keys immediately stops travel even as the stride fades. Checkpoints use the resulting position, not the requested velocity. Gold means active, a flat green seed means collected. A ring of 36 reusable prints records the actual trail.
- Edit `ROUTE` in `src/main.rs` to change the course. Keep points inside x = ±4 and z = ±3, and keep the last point at the origin.

## Replay the assisted route

```sh
cargo run --locked -p motion-matching -- --headless --size 960x540 --frames 750 --input tests/fixtures/games/3d/motion-matching/trail.txt --screenshot snowprint.png
```

The expected result is **5 / 5** and **Home safe!**. For a shorter look at the animation and the first tracks, change `--frames` to `100`.

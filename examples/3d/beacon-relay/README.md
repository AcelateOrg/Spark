# Beacon Relay

Carry a signal across two rooftops. Each room is an editable Spark scene. The
courier, route lights and skyline are built at runtime, with no asset downloads.

From the repository root:

```sh
spark examples/3d/beacon-relay
spark editor examples/3d/beacon-relay
spark check examples/3d/beacon-relay
spark build examples/3d/beacon-relay --out dist/beacon-relay
```

## Play

- **Tide Station:** hold W to run along the amber lane. Jump with Space a few
  steps before the raised platform. Land under the floating cube, then keep
  moving through the green gate.
- **Cloud Spire:** move right with D to line up with the turquoise lane, past
  the wall. Jump onto the second platform and reach the gate.
- WASD or the arrow keys move relative to the camera. Hold the right mouse
  button to orbit. A controller uses the left and right sticks, A to jump and
  Y to restart. Falling returns you to the start of the current room.
- Close and reopen after the first gate to resume on Cloud Spire. The second
  gate saves the win. R restarts the entire run, clearing only `relay_v1`.

## Edit and ship

Open `scenes/main.scene` in the editor. Move **SignalPost** on the X axis,
save, reopen the project and run it. The lamp follows the edited post.
`scenes/relay.scene` owns its own post; changes to the first room stay local.
Rebuild to include your change in the player.

Use the archive in `dist/beacon-relay` for the host OS. Extract it to a new
folder and start `BeaconRelay` (Linux) or `BeaconRelay.exe` (Windows). The
player needs neither the editor nor a copy of the source tree.

## Replay the exported game

The key files below exercise the actual player. Run from the repository root;
replace `./BeaconRelay` with the extracted executable's path and use a **new**
writable save path for all four invocations. Do not use a normal game save.

```sh
./BeaconRelay --headless --frames 135 --input tests/scenarios/3d/beacon-relay/tide.txt --save-file relay-demo.json
./BeaconRelay --headless --frames 165 --input tests/scenarios/3d/beacon-relay/spire.txt --save-file relay-demo.json
./BeaconRelay --headless --frames 5 --save-file relay-demo.json
./BeaconRelay --headless --frames 5 --input tests/scenarios/3d/beacon-relay/restart.txt --save-file relay-demo.json
```

The save key should read `2`, then `3`, remain `3` on relaunch, and disappear
after the restart. The adjacent `release_play.luau` scenario also checks that
replacing the first scene retires its courier and lamp post.

# Moonwake

Fly a folded paper crane through three wind bells at sunset.
The islands stream in as you approach. Each bell plays a higher note.

From the repository root, run `spark examples/3d/moonwake`.

- **A/D** and **W/S** steer and climb or dive. The arrow keys or a left stick work too.
- Start steering to launch. Hold **Space** (gamepad **A**) to rush.
- Aim for the star inside each gold halo. A diamond marks a target off screen.
  If you miss, the crane hovers so you can line up again. Pass all three
  without hovering for a perfect score.
- Each bell saves your progress. Relaunch to resume at the last bell.
  Press **R** (gamepad **Y**) to erase this flight and return to the start.

## Move a landing

Open `spark editor examples/3d/moonwake`, then open `world/cell_0_2.scene`.
Change **Bell1**'s X position from 10 to 11, save, then restart the flight.
The first halo and its windmill move together. The game reads the target
from the streamed scene, not a second list of positions.

`main.luau` handles flight, checkpoints and the one-cell-per-frame streaming
budget. `paper.luau` builds the crane and island decorations, `dusk.wgsl`
draws the distant ridges, and one synthesized chime plays at three pitches.

## Export a desktop build

```sh
spark check examples/3d/moonwake
spark build examples/3d/moonwake --out dist/moonwake
```

Extract the archive into an empty folder and run `Moonwake.exe` on Windows
or `Moonwake` on Linux. The world cells and chime are packed into the player;
the project directory isn't needed.

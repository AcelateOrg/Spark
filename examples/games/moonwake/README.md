# Moonwake

Fly a folded paper crane through three wind bells at sunset.
The islands stream in as you approach. Each bell plays a higher note.

From the repository root, run `spark examples/games/moonwake`.

- **A/D** and **W/S** steer and climb or dive. The arrow keys or a left stick work too.
- Start steering to launch. Hold **Space** (gamepad **A**) to rush.
- Aim for the star inside each gold halo. An arrow points to a bell out of view.
  If you miss, the crane hovers so you can line up again. Pass all three
  without hovering for a perfect score.
- Each bell saves your progress. Relaunch to resume at the last bell.
  Press **R** (gamepad **Y**) to erase this flight and return to the start.

## Move a landing

Open `spark editor examples/games/moonwake`, then open `world/cell_0_2.scene`.
Change **Bell1**'s X position from 10 to 11, save, then restart the flight.
The first halo and its windmill move together. The game reads the target
from the streamed scene, not a second list of positions.

`main.luau` handles flight, checkpoints and the one-cell-per-frame streaming
budget. `paper.luau` builds the crane and island decorations, `dusk.wgsl`
draws the distant ridges, and one synthesized chime plays at three pitches.

## Export a desktop build

```sh
spark check examples/games/moonwake
spark build examples/games/moonwake --out dist/moonwake
```

Extract the archive into an empty folder and run `Moonwake.exe` on Windows
or `Moonwake` on Linux. The world cells and chime are packed into the player;
the project directory isn't needed.

## Как играть

Из корня репозитория запустите `spark examples/games/moonwake`.
Возьмите чуть левее и выше: первая звезда висит у мельницы. Управляйте
журавлём клавишами **A/D** и **W/S** или стрелками. **Пробел** ускоряет полёт.
Если потеряли звезду из виду, следуйте указателю.

Пролетите через все три кольца без остановок. Промахнулись? Журавль будет
парить на месте, пока вы не направите его к звезде. После каждого звонка
прогресс сохраняется. **R** сбрасывает маршрут и начинает новый полёт.

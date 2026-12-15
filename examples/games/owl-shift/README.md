# Owl Shift

A little owl, a sky full of missing stars and three rooftop puzzles. Start by
gliding **right** through the first star. You can't brake in open air. The owl
stops on the last free square before a house or the edge of the board.

```sh
# From the repository root
spark examples/games/owl-shift
```

Collect every star, then **stop** at the observatory with the telescope.
Passing over it isn't enough. The doorway lights up when it's ready. The
first district takes as few as four glides. Can you reach par in all three?

| Action | Keyboard | Gamepad | Mouse |
|---|---|---|---|
| Glide | Arrows or WASD | D-pad or left stick | Click on the board in the direction you want to go |
| Undo a glide, even in flight | Z | B | Right-click or Undo |
| Retry this district | R | X | Retry |
| Hint from this square | H | Y | Hint |
| Continue after a win | Space or Enter | A | Next district or Play again |
| Cycle unlocked districts | Tab | Right bumper | |
| Toggle sound | M | Left bumper | Sound |

Tap a direction once per glide. During a glide you can queue one turn.
The hint traces the glide to a mint landing ring. Undo restores the stars too. The game saves your best glide counts, the
next district and the sound setting. Unfinished routes restart at the first square.

## Change a puzzle

Start with [the district layouts](src/routes.luau). Each row contains eight
cells and there are seven rows: one `S` for the owl, one `M` for the dome,
up to four `*` for stars, `#` for roofs and `.` for open sky. Try changing
one roof and following the hints. If a stop has no path to the exit, the
hint is **UNDO**. Adjust `par` only after you know the new shortest route.

- [main.luau](main.luau) builds static roofs and sensor stars. A raycast finds
  the next stop; `move2d` moves the owl in fixed steps. Collision events collect
  stars and trigger particles and chimes.
- [hint.luau](src/hint.luau) searches positions **and** collected-star masks.
  Two visits to one square can have different shortest routes.
- [art.luau](src/art.luau) draws the scene from shapes. The board and mouse
  share the same scale and offsets when the window changes size.

The only media file, `assets/glint.wav`, is an original bell made from
damped 880 Hz and 1776 Hz sine waves (22,050 Hz mono, 16-bit PCM). It uses
the repository's MPL-2.0 license. No external art or audio is needed.

## Как играть

Запустите `spark examples/games/owl-shift` из корня репозитория. Нажмите
**Вправо**: сова летит до первой крыши или края поля. Соберите все звёзды
и остановитесь у телескопа. Для первого района хватит четырёх ходов.

**Стрелки** или **WASD** задают направление. **H** показывает путь до
следующей остановки, **Z** отменяет ход даже в полёте, **R** начинает район
заново. **Пробел** после победы открывает следующий район.

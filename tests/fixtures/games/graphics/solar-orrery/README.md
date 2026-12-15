# Solar Orrery

Turn three brass orbits to bring on a miniature eclipse. The mint pointers mark the active planet.
One click turns its dial by an hour **and drives the next unlocked dial backwards**. Bring each planet
to the gold marker at 12 o'clock, then lock it. The locked dial no longer moves. There are three charts.

From the repository root:

```sh
spark tests/fixtures/games/graphics/solar-orrery
```

| Action | Keyboard | Gamepad | Mouse |
|---|---|---|---|
| Turn one hour | A / D or Left / Right | D-pad left / right | Arrow buttons |
| Lock the orbit or start the next chart | Space | A | Gold button |
| Reset this chart | R | X | |
| Toggle bloom | B | Y | |
| Hide or restore the instrument panel | H | | |

On the first chart Pelagos starts at 10. Move right twice and lock it. Notice how Cinder has moved
to 2 in the meantime. At the eclipse, toggle bloom to compare the light spilling past the moon's edge.
The diffraction rays stay visible: they are part of the star chart shader, not the bloom effect.

## How it works

- [main.luau](main.luau) keeps each dial on integer hours. Only the displayed angle eases, so quick taps
  cannot lose a step. Change a row of `charts` to design a different starting alignment.
- [instrument.luau](src/instrument.luau) sweeps a bevel into reusable meshes, batches the engraved ticks
  and rotates each planet about a parent pivot. The case uses clear-coated PBR brass.
- [celestial.wgsl](assets/celestial.wgsl) paints the planets, solar surface and sky procedurally. Each
  body's material selects its pattern via `object.data.x`; the eclipse drives the sky's second channel.
- [panel.luau](src/panel.luau) projects hour labels from world coordinates and shares button bounds
  between drawing and hit testing. Narrow windows put the controls below the dial.

All visuals are generated locally. The short chime is an original 16 kHz mono synthesis of four
decaying sine tones, played at different pitches. No external models, textures or audio packs are needed.

# Orbit Lanterns

Light the five lanterns in a single lap. From the repository root, with the
Rust toolchain installed:

```sh
cargo run --locked -p hello
```

Tap **Space** or click when the comet's bright center enters the mint ring.
Its rim thickens while a tap counts. Holding the key only fires once.
A lit lantern keeps its light, even if you miss the next one. **R** restarts;
**Esc** exits. Five taps is a perfect run.

[main.rs](src/main.rs) is the entire game. Try setting `LAP_SECONDS` to
`8.0` for a slower comet. The visual cue and the hit test both use
`in_ring()`, so changing `CATCH_RADIUS` adjusts them together.

## Как играть

Запустите команду выше из корня репозитория. Когда комета входит в мятное
кольцо, его контур становится толще. Нажмите **Пробел** или щёлкните мышью.
После промаха дождитесь следующего круга: зажжённые фонари не погаснут.
Цель — пять фонарей за пять нажатий. **R** начинает заново, **Esc** выходит.

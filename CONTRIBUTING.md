# Contributing

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked -p spark-core --lib  # replace with the affected packages
python tools/verify.py --public --quick  # exported HEAD, not your working changes
```

Use the Cargo commands above while editing. Run the public quick check after committing, on a machine with
a GPU. Both quick modes check the catalog and its mandatory gameplay routes. A full Git clone
provides the [offline check kit](docs/dev/RELEASING.md#offline-check-kit); a shallow clone may need its ZIP. The ordinary
`--quick` uses your working tree. Neither quick mode is release evidence. The full desktop gate requires a clean commit,
Python 3.11+, Rustup, a usable graphics adapter and a native desktop session. Windows also needs Git for Windows.
Install the pinned dependency checkers once with `python tools/verify.py --install-tools`. See
[Releasing Spark](docs/dev/RELEASING.md) for what the full gate builds, installs and verifies.

## Definition of done

A change is done when:

1. The behavior works end to end for the person or agent who will use it (Luau API, CLI, editor, file format).
2. The public surface is documented: `docs/api/_guide.md`, `docs/spark.d.luau`, `CHANGELOG.md` for user-visible changes.
3. A test proves the behavior, within the test budget below.
4. `verify` passes.

A feature is never "in progress because it has no test". Write the feature completely, then prove it.

## Test budget

- **Bug fix:** one regression test that fails before the fix (a game scenario in the offline kit
  or an inline Rust unit test). Extend an existing test when one covers the area.
- **Feature:** tests for the public behavior plus one scenario that uses it the way a game does. Do not test each
  internal step, private helper or trivial getter.
- **Refactor:** no new tests; the existing ones must still pass.
- Prefer extending a test to adding a new one. A test that only restates the implementation is not worth keeping.

## Code rules

- **No lint is silenced globally.** A justified `#[allow(clippy::...)] // reason` next to the code is acceptable.
- **No `unwrap` / `expect` on user data** (files, scripts, network). Return an error with the file, the cause and a hint.
- **Files from game code go through `spark_core::vfs`** (`game_relative` / `jail` / `read`), never `std::fs` directly.
- **Numbers from Luau go through `convert::Num` / `to_num`** so NaN and infinity are rejected.
- **Public Luau API and `game.toml` changes** need a CHANGELOG entry and, if they break, a deprecation first.
- Code, comments and docs are in English; keep `README.ru.md` in step with `README.md`.
- Architecture decisions go in `docs/dev/adr/NNNN-title.md`.

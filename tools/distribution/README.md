# Spark desktop

Before running an unsigned preview, compare the archive's SHA-256 with a value
from a trusted source. A checksum served beside the archive does not authenticate
the publisher.

Keep the two executables together. Extract the archive to a writable folder and
add it to PATH. Open a new terminal there and verify that both programs report
the same version and revision.

```sh
spark --version --json
spark-editor --version --json
spark editor --version --json
spark doctor --json
```

On Linux x64, both programs need ALSA, libudev, D-Bus (`libdbus-1.so.3`) and
libstdc++. For interactive use, run in an X11 or Wayland session with a Vulkan
driver. Check the release notes for the library versions required by your build.

On macOS, Spark needs Apple Silicon. A preview that is not notarized is held back at the first start: allow it under
System Settings, Privacy & Security.

## Make a playable game

```sh
spark new valley --template 3d
spark check valley
spark test valley
spark editor valley
spark build valley
```

The game and its assets live in valley. The player and distribution archive
are in valley/dist. Try the player from an empty directory before shipping.

For 3D, use `spark new island --template 3d`. List starters with
`spark new --list-templates`. Every new project contains AGENTS.md,
docs/AI_GUIDE.md, docs/SPARK_API.md and docs/spark.d.luau.
Use `spark api search camera` for offline help. Optional static checking
with `spark check valley --types` needs luau-lsp on PATH.

## Updates

Close the editor and running games before switching versions. Verify the new
archive against the published checksums, extract to a fresh folder and update
PATH. Keep the previous pair for rollback. Back up your game. Before refreshing
its definitions, use the new CLI to run `spark api compat valley/docs/spark.d.luau`.
Review any changes, then run `spark docs valley` and `spark check valley --types`
with luau-lsp on PATH. Play the game before switching permanently.
## Source and notices

Spark's source is licensed under MPL-2.0. Keep LICENSE and
THIRD_PARTY_LICENSES.md with the executables. The latter contains the terms
for third-party components, including the bundled font.

The portable installer keeps the same documents next to the executables as
`spark-license.txt`, `spark-third-party-licenses.txt` and `spark-release.md`
(this file). Run `spark licenses` to view the bundled notices.

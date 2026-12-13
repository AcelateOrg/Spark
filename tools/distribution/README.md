# Spark desktop

Keep the two executables together. Extract the archive to a writable folder and
add it to PATH. Open a new terminal there and verify that both programs report
the same version and revision.

```sh
spark --version --json
spark editor --version --json
spark doctor --json
```

## Make a playable game

```sh
spark new valley --template platformer
spark check valley
spark test valley
spark editor valley
spark build valley
```

The game and its assets live in valley. The player and distribution archive
are in valley/dist. Try the player from an empty directory before shipping.

For 3D, use `spark new island --template scene`. List starters with
`spark new --list-templates`. Every new project contains AGENTS.md,
docs/AI_GUIDE.md, docs/SPARK_API.md and docs/spark.d.luau.
Use `spark api search camera` for offline help. Optional static checking
with `spark check valley --types` needs luau-lsp on PATH.

## Updates

Close the editor and running games before switching versions. Verify the new
archive against the published checksums, extract to a fresh folder and update
PATH. Keep the previous pair for rollback. Back up your game and use
`spark docs valley` to refresh its API documentation after upgrading.
See LICENSE and THIRD_PARTY_LICENSES.md for distribution terms.

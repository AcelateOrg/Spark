# Repository checks

The [public catalog](../examples/README.md) contains two starters and three playable prototypes.
The release checks also need small, stable scenes. Keep them out of the public gallery,
but keep their scripts, assets and identities intact:

- [Fixture projects](fixtures/games/) cover 20 recorded routes, 29 reference images, and
  six additional support projects for private inputs, installed checks and benchmark keys.
  Some routes and images share projects. The [matrix](../tools/release-matrix.toml)
  identifies the 46 Luau fixtures by role. Snowprint is a separate Rust motion-matching check.
- Each Luau starter and game has a route of its own. These four routes cannot replace missing
  fixture routes. The Rust timing game uses [a separate input tape](scenarios/games/orbit-lanterns/perfect.txt).

| Directory | Owner and purpose |
|---|---|
| [scenarios/](scenarios/) | Games and fixtures mirror their project paths; the two starters use `starters/2d` and `starters/3d`. A release route is `release_play.luau`; keep its input tapes next to it. |
| [golden/](golden/) | Reviewed PNGs. The [desktop matrix](../tools/release-matrix.toml) maps full project IDs to unique stems and fixes frame, size and comparison thresholds. |
| [fixtures/](fixtures/) | A v1 snapshot of `beginner/01-hello` and the SPKMDL02 cache for the synthetic ragdoll calibration model. The cache uses bincode 2.0.1 and the original vertex layout. Never replace it with a modern cache. |

### Synthetic calibration rig

`fixtures/games/3d/ragdoll-demo/assets/rig.glb` contains five original geometric joint markers and three authored clips. It is generated with
`python tests/fixtures/generate_probe_rig.py NEW_FILE.glb`; no game asset is read or copied. The same bytes power the checked importer, animation,
scene round-trip, Luau drift and editor preview cases. Keep this fixture in the external QA kit only.

`fixtures/rig-v2.spmdl` was produced with the repository's `tools/qa/generate_probe_cache.rs` helper, the official **bincode 2.0.1**
configuration `standard()` with `std` and `serde`, and the 12-float V2 vertex layout. The helper links the current import library
to verify migration but does not use its modern cache writer to create this fixture. The generator and geometry are original project materials
and come under the project's existing license. Neither asset is embedded in the engine.

## Run a route

From the repository root, with the installed `spark` on PATH and Python 3.11 or newer:

```python
import subprocess, sys, tempfile
from pathlib import Path

sys.path.insert(0, "tools")
import verify

with tempfile.TemporaryDirectory() as work:
    game = Path(work) / "game"
    verify.copy_example(verify.ROOT / "examples/games/owl-shift", game)
    subprocess.run(["spark", "test", game, "tests/release_play.luau", "--ci", "--json"], check=True)
```

[Playcheck](../tools/playcheck.py) and the [desktop gate](../docs/dev/RELEASING.md#local-checks)
stage the same files in a temporary project. A duplicate destination or unowned scenario is an
error, not an override. The material-import fixture uses three replay tapes in addition to its route.
`spark test` on an ordinary game still reads that game's local `tests/` directory, not this tree.

Do not re-record a failing image or weaken a threshold to pass. The packed-player control in
`tools/e2e/golden/` belongs to the portable installation kit, not to an example. External fixture
ZIPs keep their reviewed names and hashes; only the staged copies use the new example paths.

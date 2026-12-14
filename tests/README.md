# Repository checks

Playable [examples](../examples/README.md) contain their runtime assets. Keep test inputs here:

| Directory | Owner and purpose |
|---|---|
| [scenarios/](scenarios/) | Each `<category>/<game>/` mirrors the example path. A release route is `release_play.luau`; keep its input tapes next to it. |
| [golden/](golden/) | Reviewed PNGs. The [desktop matrix](../tools/release-matrix.toml) maps full example IDs to unique stems and fixes frame, size and comparison thresholds. |
| [fixtures/](fixtures/) | Compatibility samples from the original codecs: a v1 snapshot of `beginner/01-hello` and a v2 model cache of `3d/ragdoll-demo/assets/rig.glb`. Never regenerate them with the current writer. |

## Run a route

From the repository root, with the installed `spark` on PATH and Python 3.11 or newer:

```python
import subprocess, sys, tempfile
from pathlib import Path

sys.path.insert(0, "tools")
import verify

with tempfile.TemporaryDirectory() as work:
    game = Path(work) / "game"
    verify.copy_example(verify.ROOT / "examples/graphics/material-import", game)
    subprocess.run(["spark", "test", game, "tests/release_play.luau", "--ci", "--json"], check=True)
```

[Playcheck](../tools/playcheck.py) and the [desktop gate](../docs/dev/RELEASING.md#local-checks)
stage the same files in a temporary project. A duplicate destination or unowned scenario is an
error, not an override. The material example uses three replay tapes in addition to its route.
`spark test` on an ordinary game still reads that game's local `tests/` directory, not this tree.

Do not re-record a failing image or weaken a threshold to pass. The packed-player control in
`tools/e2e/golden/` belongs to the portable installation kit, not to an example. External fixture
ZIPs keep their reviewed names and hashes; only the staged copies use the new example paths.

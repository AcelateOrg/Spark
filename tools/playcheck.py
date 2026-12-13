"""Short desktop gameplay check against a built CLI. Does not certify a release."""
import json
import sys
import tempfile
from pathlib import Path

import verify


def main(spark):
    examples = verify.ROOT / "examples"
    games = sorted(path.parent.parent for path in examples.glob("*/tests/release_play.luau"))
    if len(games) < verify.MATRIX["checks"]["scenarios_min"]:
        raise ValueError(f"missing gameplay scenarios, found only {len(games)}")
    verify.TARGET.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="playcheck-", dir=verify.TARGET))
    print(f"Artifacts in {work}", flush=True)
    env = verify.artifact_env(work)
    for game in games:
        result = json.loads(verify.run(spark, "test", game, "release_play", "--ci", "--json",
                                       capture=True, env=env, timeout=45))
        if result["passed"] != 1 or not result["ok"]:
            raise ValueError(f"{game.name}: {result}")
        print(game.name, flush=True)
    for backend in (("vulkan", "dx12") if verify.WINDOWS else ("metal",) if sys.platform == "darwin" else ("vulkan",)):
        images = work / backend
        images.mkdir()
        gpu = {**env, "WGPU_BACKEND": backend}
        print(backend, "lamp delta", verify.local_contact_probe(spark, images, gpu), flush=True)
        print(verify.compare_golden(spark, images, gpu, examples / "showcase/contact-shadows",
                                    examples / "_golden/contact-shadows.png"), flush=True)
    print(verify.pack_and_restart_save_demo(spark, work, env))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: python tools/playcheck.py PATH_TO_SPARK")
    main(Path(sys.argv[1]).resolve(strict=True))

"""Reproduce the external qualification workspace without adding any tests to the checkout.

    python tools/release.py --catalog               verify the source and kit, no build
    python tools/release.py --quick --jobs 2         qualify committed HEAD
    python tools/release.py --snapshot --jobs 2      run the full native desktop gate
    python tools/release.py --playcheck --package    build and exercise a development preview
    python tools/release.py --export-kit FILE.zip    prepare a verified kit for a shallow clone
    python tools/release.py --export-workspace DIR   inspect QA in a new directory outside the checkout

    python tools/release.py --propose-kit QA REVIEW review an updated source overlay; never auto-adopt

Requires Python 3.11+ and Git. Set SPARK_QA_KIT to the matching offline ZIP if necessary.
See docs/dev/RELEASING.md for the supported modes and the product/qualification boundary.
"""
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
PIN = {
    "tested_tree": "7861dd6d2e127be793dbc821bc4b29123667cafd",
    "split_tree": "bffd4372fc34336c3b8ace342c092e05d2a511a7",
    "controls_tree": "16ae708fc692989fe134b1e6eef97d9a99bd19dd",
    "replacements_tree": "18a19280cde3418c02df5887720b0fadc805553a",
    "entry_sha256": "657ef2265977e71926a67017cd7426fe1a394f198d8cd53bc725fd3c5eee1aeb",
    "sha256": "4f3b1953cb525a459c0a8a2482ee24949579b676eae6f2c672b3c276fa0fe41b",
    "bytes": 7446132
}


def launch(args):
    if args in (["--help"], ["-h"]):
        print(__doc__)
        return 0
    if os.environ.get("SPARK_ACCEPTANCE_KIT") and not os.environ.get("SPARK_QA_KIT"):
        raise ValueError("the old data-only kit is not a full qualification kit; use SPARK_QA_KIT")
    with tempfile.TemporaryDirectory(prefix="spark-release-") as directory:
        archive = Path(directory) / "kit.zip"
        supplied = os.environ.get("SPARK_QA_KIT")
        if not supplied and PIN.get("portable_only"):
            raise ValueError("this reviewed revision requires an explicit SPARK_QA_KIT ZIP")
        if supplied:
            with Path(supplied).open("rb") as stream:
                data = stream.read(PIN["bytes"] + 1)
            if len(data) != PIN["bytes"] or hashlib.sha256(data).hexdigest() != PIN["sha256"]:
                raise ValueError("SPARK_QA_KIT size or SHA-256 mismatch; refusing to run it")
            with zipfile.ZipFile(io.BytesIO(data)) as kit:
                entry = kit.read("entry.py")
            archive.write_bytes(data)
        else:
            # No network access or branch lookup. Load exactly the reviewed entry point, not a local override.
            source = PIN["split_tree"] + ":tools/qualification/assemble.py"
            result = subprocess.run(["git", "--no-replace-objects", "cat-file", "blob", source],
                                    capture_output=True, timeout=30, cwd=ROOT,
                                    env={**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": "",
                                         "GIT_TERMINAL_PROMPT": "0"})
            if result.returncode:
                raise ValueError("pinned history unavailable; use a full clone or supply SPARK_QA_KIT")
            entry = result.stdout
        if hashlib.sha256(entry).hexdigest() != PIN["entry_sha256"]:
            raise ValueError("qualification entry point hash mismatch")
        if any(arg in {"--bless-pack-golden", "--check-archive", "--export-acceptance"} for arg in args):
            raise ValueError("use the dedicated kit or --export-kit; see docs/dev/RELEASING.md")
        program = Path(directory) / "qualification.py"
        program.write_bytes(entry)
        return subprocess.run([sys.executable, "-I", "-B", program, ROOT, json.dumps(PIN), archive, *args]).returncode


if __name__ == "__main__":
    try:
        sys.exit(launch(sys.argv[1:]))
    except (OSError, KeyError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        sys.exit(f"Qualification blocked: {error}")

"""Installed-CLI acceptance for a committed local package, export and recovery."""

import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check(spark, git, work):
    git_env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
    git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ATTR_NOSYSTEM="1")

    def run(*argv, code=0, cwd=work, env=None):
        proc = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, encoding="utf-8", errors="replace", timeout=30)
        require(proc.returncode == code,
                f"{subprocess.list2cmdline(argv)}: wanted {code}, got {proc.returncode}\n{proc.stdout}\n{proc.stderr}")
        return proc

    def cli(*args, code=0):
        return json.loads(run(spark, *args, "--json", code=code).stdout)

    original = b"return 1\n"
    changed = b"return 2\n"
    vendor_path = Path("packages/kit/init.luau")
    guard = ".spark-packages.guard"
    game = work / "author" / "package game"
    source = game.parent / "kit-source"
    source.mkdir(parents=True)
    (source / "package.toml").write_bytes(b'name = "kit"\nversion = "1.0.0"\n')
    (source / "init.luau").write_bytes(original)
    run(spark, "new", game, "--template", "empty")
    (game / "main.luau").write_bytes(b'local value = require("@pkg/kit")\nfunction start()\n    assert(value == 1)\nend\n')
    (game / "tests").mkdir(exist_ok=True)
    (game / "tests/package.luau").write_bytes(b'test.eq(require("@pkg/kit"), 1)\n')
    require(cli("add", "kit", "--path", "../kit-source", "--game", game)["ok"], "could not install the local package")
    lock = game / "spark.lock"
    original_lock = lock.read_bytes()
    lock_identity = (lock.stat().st_ino, lock.stat().st_mtime_ns)
    require(cli("install", "--locked", "--game", game)["ok"], "the matching source was refused")
    (source / "init.luau").write_bytes(changed)
    refused = cli("install", "--locked", "--game", game, code=1)
    require("content differs from spark.lock" in refused["error"], refused)
    require(lock.read_bytes() == original_lock and (lock.stat().st_ino, lock.stat().st_mtime_ns) == lock_identity
            and (game / vendor_path).read_bytes() == original, "locked install rewrote installed state")

    # A real Git checkout keeps the exact bytes even on machines configured to use CRLF. It sits in its own
    # folder, so the source of the path dependency is not reachable from it.
    checkout = work / "offline" / "checkout"
    run(git, "-c", "init.templateDir=", "init", "-q", cwd=game, env=git_env)
    run(git, "-c", "core.autocrlf=true", "add", "--", ".", cwd=game, env=git_env)
    run(git, "-c", "user.name=Spark Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-q",
        "--no-gpg-sign", "-m", "vendor the package", cwd=game, env=git_env)
    run(git, "clone", "-q", "--local", "-c", "core.autocrlf=true", "--", game, checkout, env=git_env)
    require(not (checkout.parent / "kit-source").exists(), "offline checkout can see the source")
    require((checkout / vendor_path).read_bytes() == original and (checkout / "spark.lock").read_bytes() == original_lock,
            "Git checkout changed the exact bytes of the package or lock")
    require(cli("check", checkout, "--frames", "1")["ok"], "offline check failed")
    require(cli("test", checkout)["ok"], "the game did not use the locked package")
    output = work / "package export"
    built = cli("build", checkout, "--out", output, "--no-zip")
    exe = Path(next(a["path"] for a in built["artifacts"] if a["kind"] == "executable"))
    standalone = work / "separate player"
    standalone.mkdir()
    packed = standalone / exe.name
    shutil.copy2(exe, packed)
    run(packed, "--headless", "--frames", "1", cwd=standalone)
    require(not (checkout / guard).exists(), "readers wrote a guard into the offline checkout")

    with exe.open("rb") as stream:
        before = hashlib.file_digest(stream, "sha256").hexdigest()
    manifest = checkout / "game.toml"
    pristine_manifest = manifest.read_bytes()
    lines = pristine_manifest.splitlines(keepends=True)
    replaced = [i for i, line in enumerate(lines) if line.startswith(b"exclude =")]
    require(len(replaced) == 1, "the template has one exclude list to replace")
    lines[replaced[0]] = b'exclude = ["packages/kit/init.luau"]\n'
    manifest.write_bytes(b"".join(lines))
    excluded = cli("build", checkout, "--out", output, "--no-zip", code=1)
    require(not excluded["artifacts"] and "would not be shipped" in excluded["stderr"], excluded)
    manifest.write_bytes(pristine_manifest)
    (checkout / vendor_path).write_bytes(changed)
    bad = cli("build", checkout, "--out", output, "--no-zip", code=1)
    require(not bad["artifacts"] and "differ from spark.lock" in bad["stderr"], bad)
    with exe.open("rb") as stream:
        require(hashlib.file_digest(stream, "sha256").hexdigest() == before, "the failed build replaced the last good export")

    # Model the same post-lock, pre-commit interruption as the process-kill test in spark-project.
    backup = work / "original kit"
    shutil.copytree(game / vendor_path.parent, backup)
    require(cli("install", "--game", game)["ok"] and (game / vendor_path).read_bytes() == changed,
            "unlocked install did not refresh the path package")
    require(lock.read_bytes() != original_lock, "unlocked install did not update the lock")
    stage = game / ".spark-install-123456-0"
    (stage / "backup/packages").mkdir(parents=True)
    (stage / "incoming/packages").mkdir(parents=True)
    backup.rename(stage / "backup/packages/kit")
    (stage / "transaction.toml").write_bytes(
        b'format = 1\nlock_existed = true\n[[change]]\npath = "packages/kit"\noriginal = true\nreplace = true\n')
    (stage / "original-lock").write_bytes(original_lock)
    (game / ".spark-packages.lock").write_bytes(b"pid=123456\nprotocol=2\n")
    source.rename(work / "unavailable source")
    hint = "spark install --recover"
    blocked = cli("check", game, "--frames", "1", code=1)
    require(any(e["code"] == "SPK-1300" and hint in e["message"] for e in blocked["errors"]), blocked)
    blocked = cli("test", game, code=1)
    error = blocked["tests"][0]["error"]
    require(error["code"] == "SPK-1300" and hint in error["message"], blocked)
    require(hint in cli("packages", "--game", game, code=1)["error"], "packages accepted an unfinished operation")
    # Keep these probes offline even on older CLIs that ignore the pending transaction.
    for command in [("update",), ("update", "kit"), ("search", "kit"), ("add", "kit")]:
        refused = cli(*command, "--game", game, "--registry", work / "missing index", code=1)
        require(hint in refused["error"], refused)
    require(hint in cli("build", game, "--out", work / "pending export", "--no-zip", code=1)["stderr"],
            "build accepted an unfinished operation")
    require(hint in run(spark, game, "--headless", "--frames", "1", code=1).stderr, "game startup did not report the journal")
    require(cli("install", "--recover", "--game", game)["recovered"] is True, "no recovery was reported")
    require(not stage.exists() and lock.read_bytes() == original_lock and (game / vendor_path).read_bytes() == original,
            "recovery lost the original installed state")
    require(cli("install", "--recover", "--game", game)["recovered"] is False, "recovery is not idempotent")
    require(cli("update", "--game", game, "--registry", work / "missing index")["packages"] == [],
            "a path-only game should have nothing to update after recovery")
    require(cli("test", game)["ok"], "the game did not run on the recovered package")
    print("Git checkout and standalone game work offline; exclusion, lock drift and unfinished export refused; recovery kept exact bytes")


if __name__ == "__main__":
    spark, git, work = sys.argv[1:]
    check(Path(spark).resolve(strict=True), git, Path(work).resolve(strict=True))

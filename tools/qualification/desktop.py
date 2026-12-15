"""Run the desktop gate and record evidence for the current Git commit."""

import argparse
import atexit
import contextlib
import functools
import gzip
import hashlib
import io
import json
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import urllib.request
import zipfile
import zlib
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"
MATRIX = tomllib.loads((TOOLS / "release-matrix.toml").read_text(encoding="utf-8"))
PIN = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]["channel"]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
WINDOWS = platform.system() == "Windows"
SUFFIX = ".exe" if WINDOWS else ""
PRODUCT_TARGET = Path(os.environ.get("SPARK_PRODUCT_TARGET", TARGET)).resolve()
RELEASE = PRODUCT_TARGET / "release"
FILES = ["spark" + SUFFIX, "spark-editor" + SUFFIX, "LICENSE", "THIRD_PARTY_LICENSES.md", "README.md"]
# A snapshot of HEAD is the only release evidence: this checkout is shared, and a report must not
# describe a tree that is not the commit it names. --snapshot exports the commit here.
SNAPSHOT = ".gate-snapshot"
# The detached tests tree lacks the repository .gitattributes. Avoid host EOL conversion on Windows.
GIT_ARCHIVE = ("git", "--no-replace-objects", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-c", "core.attributesFile=", "archive")
# Snapshot builds have a per-revision Cargo cache, but leave evidence and pinned tools in the caller's target.
GATE_ROOT = Path(os.environ.get("SPARK_GATE_ROOT", TARGET)) if (ROOT / SNAPSHOT).is_file() else TARGET
DIST = GATE_ROOT / "release-gate"
PUBLIC_MODES = {"quick-public", "desktop-public"}
# The gate is a CI environment on purpose. "spark test" writes a missing snapshot unless CI is set,
# so the gate sets CI explicitly and also passes --ci: a green run must never bless its own output.
CI = "1"
GPU_INIT = "Spark GPU test initialized"
# Real timeouts: a hung cargo or network call must fail the gate instead of hanging the machine.
BUILD_TIMEOUT = 3600
LINT_TIMEOUT = 1800
NET_TIMEOUT = 120


def run(*args, cwd=ROOT, env=None, capture=False, timeout=None):
    cmd = [str(arg) for arg in args]
    out = subprocess.run(
        cmd, cwd=cwd, env=os.environ.copy() if env is None else env, timeout=timeout, check=False,
        stdout=subprocess.PIPE if capture else None,
    )
    if out.returncode:
        if out.stdout:
            print(out.stdout.decode("utf-8", errors="replace"), flush=True)
        raise ValueError(f"{subprocess.list2cmdline(cmd)} exited with code {out.returncode}")
    return out.stdout.decode("utf-8", errors="replace").strip() if capture else None


def total_memory():
    """Physical memory in bytes, or 0 when the platform cannot report it."""
    if WINDOWS:
        import ctypes

        class Status(ctypes.Structure):
            _fields_ = [
                ("length", ctypes.c_ulong), ("load", ctypes.c_ulong),
                ("total", ctypes.c_ulonglong), ("available", ctypes.c_ulonglong),
                ("commit_total", ctypes.c_ulonglong), ("commit_limit", ctypes.c_ulonglong),
                ("virtual_total", ctypes.c_ulonglong), ("virtual_available", ctypes.c_ulonglong),
                ("extended_available", ctypes.c_ulonglong),
            ]

        status = Status()
        status.length = ctypes.sizeof(Status)
        if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
            return status.total
        return 0
    try:
        return os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE")
    except (AttributeError, ValueError, OSError):
        return 0


def default_jobs():
    """Two jobs on a 16 GiB machine: rust-lld dies with os error 1455 (out of memory) at four.

    Use --jobs to override this default.
    """
    return 2 if 0 < total_memory() <= 18 * 1024**3 else 4


def names_and_bytes(entries):
    """Hash a sorted stream of (portable relative name, bytes), independent of ZIP metadata."""
    digest = hashlib.sha256()
    for name, data in entries:
        digest.update(name.encode("utf-8") + b"\0")
        digest.update(hashlib.sha256(data).digest())
    return digest.hexdigest()


def source_digest(root):
    """A stale marker alone is not evidence that the source remained unchanged."""
    paths = sorted(root.rglob("*"), key=lambda p: p.relative_to(root).as_posix())
    return names_and_bytes((path.relative_to(root).as_posix(), path.read_bytes())
                           for path in paths if path.is_file() and path != root / SNAPSHOT)


KIT_LIMIT = 8 * 1024 * 1024


def product_root():
    """Never infer a shipping source from a directory containing the qualification overlay."""
    if ROOT != TOOLS.parent or not (ROOT / SNAPSHOT).is_file():
        return ROOT  # Portable install kit or an isolated helper invocation.
    return Path(os.environ.get("SPARK_PRODUCT_ROOT", ROOT)).resolve()


def check_product():
    product = product_root()
    if product == ROOT or product.is_relative_to(ROOT) or ROOT.is_relative_to(product):
        raise ValueError("the product must have an independent source snapshot")
    if PRODUCT_TARGET == TARGET or PRODUCT_TARGET.is_relative_to(TARGET) or TARGET.is_relative_to(PRODUCT_TARGET):
        raise ValueError("shipping and qualification builds need distinct Cargo targets")
    digest = source_digest(product)
    if digest != os.environ.get("SPARK_PRODUCT_DIGEST"):
        raise ValueError("the product source changed during qualification")
    return digest


def acceptance_bytes(pin):
    """Use a supplied offline ZIP or reconstruct the same bytes from the pinned Git object."""
    if not 0 < pin["bytes"] <= KIT_LIMIT:
        raise ValueError("invalid pinned acceptance size")
    archive = os.environ.get("SPARK_ACCEPTANCE_KIT")
    if archive:
        try:
            with Path(archive).open("rb") as stream:
                data = stream.read(pin["bytes"] + 1)
        except OSError as error:
            raise ValueError(f"cannot open SPARK_ACCEPTANCE_KIT: {error}") from error
    else:
        def local_tree(tree):
            if not re.fullmatch(r"[a-f0-9]{40}", tree):
                raise ValueError("invalid pinned acceptance tree")
            # Never fetch missing objects, including in a partial clone.
            try:
                return subprocess.run([*GIT_ARCHIVE, "--format=tar", "--prefix=tests/", tree],
                                      cwd=ROOT, capture_output=True, check=True, timeout=60,
                                      env={**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": "",
                                           "GIT_TERMINAL_PROMPT": "0"}).stdout
            except (OSError, subprocess.SubprocessError) as error:
                raise ValueError(f"acceptance tree {tree} unavailable; use the matching offline kit") from error

        data = canonical_kit(local_tree(pin["tree"]), local_tree(pin["replacements_tree"]))
    if len(data) != pin["bytes"] or hashlib.sha256(data).hexdigest() != pin["sha256"]:
        raise ValueError("acceptance ZIP size or SHA-256 mismatch (see tools/release-matrix.toml)")
    return data


def canonical_kit(raw, replacements):
    """Stable bytes for the reviewed controls, with superseded models omitted."""
    def members(data):
        if len(data) > KIT_LIMIT * 2:
            raise ValueError("pinned acceptance tree exceeds the archive budget")
        result = {}
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as tree:
            for entry in tree:
                if entry.isdir():
                    continue
                if entry.name in result or entry.type not in {tarfile.REGTYPE, tarfile.AREGTYPE}:
                    raise ValueError(f"invalid or duplicate acceptance entry: {entry.name}")
                result[entry.name] = tree.extractfile(entry).read()
        return result

    contents, updates = members(raw), members(replacements)
    if updates.keys() - contents.keys() != {"tests/fixtures/generate_probe_rig.py"}:
        raise ValueError("unexpected changes to the control inventory")
    contents.update(updates)
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as archive:
        for name, body in sorted(contents.items()):
            if len(body) + out.tell() > KIT_LIMIT:
                raise ValueError(f"oversized acceptance entry: {name}")
            info = zipfile.ZipInfo(name)
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            archive.writestr(info, body)
    return out.getvalue()


def acceptance_files(data, pin):
    """Check every entry and the complete path/byte allowlist before writing any file."""
    files, seen = {}, set()
    remaining = KIT_LIMIT
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for entry in archive.infolist():
            name = entry.filename
            relative = name.removeprefix("tests/")
            remaining -= entry.file_size
            if (not name.startswith("tests/") or entry.orig_filename != name
                    or not re.fullmatch(r"README\.md|(?:fixtures|golden|scenarios)/[a-zA-Z0-9_./-]+", relative)
                    or any(not part or part.startswith(".") or part.endswith(".")
                           or re.fullmatch(r"(?i)(?:aux|con|prn|nul|com[0-9]|lpt[0-9])(?:\..*)?", part)
                           for part in relative.split("/"))
                    or relative.casefold() in seen or not stat.S_ISREG(entry.external_attr >> 16)
                    or entry.external_attr & 0x400 or entry.compress_type != zipfile.ZIP_STORED
                    or entry.file_size != entry.compress_size or remaining < 0):
                raise ValueError(f"invalid acceptance file: {name}")
            seen.add(relative.casefold())
            files[relative] = archive.read(entry)
    if not files or names_and_bytes(sorted(files.items())) != pin["manifest_sha256"]:
        raise ValueError("acceptance files do not match the pinned manifest")
    return files


def restore_acceptance(dest, pin):
    """Only for a fresh temporary directory. Never materialize fixtures in the checkout."""
    files = acceptance_files(acceptance_bytes(pin), pin)
    folder = dest / "tests"
    folder.mkdir()  # No overlays, including existing symlinks or junctions.
    for name, data in files.items():
        target = folder / name
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as stream:
            stream.write(data)
    if source_digest(folder) != pin["manifest_sha256"]:
        raise ValueError("restored acceptance files changed")


@functools.cache
def _working_kit():
    # Keep one private directory alive for the lifetime of a local check, outside the Git tree.
    kit = tempfile.TemporaryDirectory(prefix="spark-acceptance-")
    try:
        restore_acceptance(Path(kit.name), MATRIX["acceptance"])
    except Exception:
        kit.cleanup()
        raise
    atexit.register(kit.cleanup)
    return kit


def acceptance_dir(root=None):
    """Snapshot and private overlays already contain their inputs; local tools share a temporary copy."""
    root = ROOT if root is None else root
    if root != TOOLS.parent or (root / SNAPSHOT).is_file() or (root / ".spark-qualification.json").is_file():
        return root / "tests"
    return Path(_working_kit().name) / "tests"


@contextlib.contextmanager
def snapshot_root(sha):
    """Always export afresh. A previous interrupted run may have left a modified tree."""
    parent = TARGET / "gate-snapshot"
    parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=f"{sha[:12]}-", dir=parent) as tmp:
        dest = Path(tmp)
        archive = subprocess.run([*GIT_ARCHIVE, "--format=tar", sha], cwd=ROOT, check=True, capture_output=True)
        with tarfile.open(fileobj=io.BytesIO(archive.stdout)) as bundle:
            bundle.extractall(dest)
        # Read the pin from that commit, never from a modified working-tree matrix.
        matrix = tomllib.loads((dest / "tools/release-matrix.toml").read_text(encoding="utf-8"))
        if "acceptance" not in matrix:
            raise ValueError("exported source has no acceptance pin; run the verifier from that revision")
        restore_acceptance(dest, matrix["acceptance"])
        (dest / SNAPSHOT).write_text(sha + "\n", encoding="ascii")
        yield dest


class Gate:
    def __init__(self, mode):
        snapshot = (ROOT / SNAPSHOT).is_file()
        # A supplied development CLI need not be a build of HEAD, or even have a Git checkout.
        local_cli = mode == "playcheck"
        self.dist = DIST / "external-fixtures" if mode == "desktop-external" else DIST
        if mode in PUBLIC_MODES:
            self.dist = DIST / "public"
        self.report = {
            "sha": None if local_cli else head_sha(),
            "source": "snapshot of HEAD + pinned acceptance suite" if snapshot else "working tree",
            "acceptance_pin": MATRIX["acceptance"],
            "self_contained": snapshot and mode == "desktop",
            "source_digest": os.environ.get("SPARK_GATE_DIGEST") if snapshot else None,
            "dirty_at_start": None if local_cli else not snapshot and bool(
                run("git", "status", "--porcelain", "--untracked-files=all", capture=True)),
            "started_utc": datetime.now(timezone.utc).isoformat(),
            "platform": platform.platform(),
            "architecture": platform.machine(),
            "mode": mode,
            "gpu": None,
            "completed": False,
            "passed": False,
            "checks": [],
        }
        if snapshot and ROOT == TOOLS.parent and os.environ.get("SPARK_PRODUCT_ROOT"):
            self.report.update(source="committed product + isolated qualification overlay",
                               product_source_digest=os.environ["SPARK_PRODUCT_DIGEST"],
                               qualification_kit_sha256=os.environ["SPARK_QUALIFICATION_DIGEST"])
        if mode == "desktop":
            self.report["excluded"] = ["private gameplay scenarios", "agent evaluator", "external goldens"]
        if mode in PUBLIC_MODES:
            # A public preview must never look like the stricter publication gate.
            self.report.update(scope="public source checks only", release_evidence=False,
                               excluded=["private gameplay scenarios", "agent evaluator", "external goldens"])

    def check(self, name, action, *, needs=True, required=True):
        print(f"== {name}", flush=True)
        started = time.monotonic()
        reason = None
        if needs is not True:
            status, reason = "skipped", needs or "prerequisite failed"
        else:
            try:
                reason = action()
                status = "passed"
            except (OSError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile, tarfile.TarError) as error:
                status, reason = "failed", str(error)
        row = dict(name=name, status=status, required=required, seconds=round(time.monotonic() - started, 2))
        if reason is not None:
            row["detail"] = reason
        self.report["checks"].append(row)
        self.save()
        print(f"   {status}" + (f" ({reason})" if reason is not None else ""), flush=True)
        return status == "passed"

    def save(self):
        self.dist.mkdir(parents=True, exist_ok=True)
        name = "verify-quick.json" if self.report["mode"] in {"quick", "quick-public"} else "report.json"
        path = self.dist / name
        partial = path.with_suffix(".tmp")
        partial.write_text(json.dumps(self.report, indent=2) + "\n", encoding="utf-8")
        partial.replace(path)
        return path

    def finish(self):
        passed = all(row["status"] == "passed" for row in self.report["checks"] if row["required"])
        if not self.report["checks"]:
            # all() over an empty list is True; a gate that ran no check is not evidence.
            passed = False
            print("no check ran: an empty report cannot pass", flush=True)
        self.report.update(completed=True, passed=passed, finished_utc=datetime.now(timezone.utc).isoformat())
        path = self.save()
        print(f"verify ({self.report['mode']}): {'passed' if passed else 'FAILED'} [{self.report['sha']}]")
        print(f"Report: {path}")
        return 0 if passed else 1


def head_sha():
    marker = ROOT / SNAPSHOT
    if marker.is_file():
        return marker.read_text(encoding="ascii").strip()
    return run("git", "rev-parse", "HEAD", capture=True)


def clean(sha):
    """The report must be evidence about a commit, not about whatever the shared tree holds now."""
    marker = ROOT / SNAPSHOT
    if marker.is_file():
        if marker.read_text(encoding="ascii").strip() != sha:
            raise ValueError("the snapshot marker does not name HEAD")
        if ROOT == TOOLS.parent and os.environ.get("SPARK_PRODUCT_ROOT"):
            check_product()
        if source_digest(ROOT) != os.environ.get("SPARK_GATE_DIGEST"):
            raise ValueError("the exported source tree changed during verification")
        return f"immutable snapshot of {sha[:12]}"
    if run("git", "rev-parse", "HEAD", capture=True) != sha:
        raise ValueError("HEAD changed during verification")
    status = run("git", "status", "--porcelain", "--untracked-files=all", capture=True)
    if status:
        raise ValueError(f"use a clean checkout, or run the full gate with --snapshot\n{status}")


def local_platform():
    arch = platform.machine().lower()
    arch = "x86_64" if arch == "amd64" else arch
    for name, info in MATRIX["platform"].items():
        if (info["os"], info["arch"]) == (platform.system(), arch):
            return name, info
    raise ValueError(f"no desktop gate for {platform.system()}/{arch}")


def file(path):
    if not path.is_file():
        raise ValueError(f"required file missing: {path}")
    return path


def scenarios(project):
    """Tests inside a runnable project, including newly generated templates."""
    return _scenario_files(project / "tests")


def _scenario_files(root):
    """Match spark-cli's test_files: no links, snapshots, private helpers or type definitions."""
    if not root.is_dir() or root.is_symlink():
        return []
    files = []
    pending = [root]
    while pending:
        for path in pending.pop().iterdir():
            name = path.name
            if name.startswith((".", "_")) or path.is_symlink():
                continue
            if path.is_dir():
                if name != "snapshots":
                    pending.append(path)
            elif name.endswith(".luau") and not name.endswith(".d.luau") and path.is_file():
                files.append(path)
    return sorted(files)


def example_projects(example_root):
    return sorted(p.parent.relative_to(example_root).as_posix() for p in example_root.rglob("main.luau") if p.is_file())


def game_sources(example_root):
    """Logical example IDs span two roots, never a basename or a preferred duplicate."""
    sources = {}
    seen = set()
    for root in (example_root, acceptance_dir(example_root.parent) / "fixtures/games"):
        for name in example_projects(root):
            if name.casefold() in seen:
                raise ValueError(f"duplicate project ID: {name}")
            seen.add(name.casefold())
            sources[name] = root / name
    return dict(sorted(sources.items()))


def example_name(name):
    """Resolve a historical project ID without changing pinned input names or bytes."""
    name = Path(name).as_posix()
    return MATRIX["example_aliases"].get(name, name)


def golden_path(name):
    return acceptance_dir() / "golden" / (MATRIX["goldens"][example_name(name)] + ".png")


def project_slot(name):
    """A flat starter must never own a whole fixture category such as 2d/ or 3d/."""
    name = Path(name)
    return Path("starters") / name if name.as_posix() in MATRIX["catalog"].get("starters", {}) else name


def _fixture_dir(source, example_root=None, scenario_root=None):
    """Only listed project locations own repository fixtures; never guess from a basename."""
    examples = ROOT / "examples" if example_root is None else example_root
    # Local projects outside the catalog use their own tests/ and need no acceptance kit.
    if not source.is_relative_to(examples) and not any(
            path.parts[-3:] == ("tests", "fixtures", "games") for path in source.parents):
        return None
    inputs = acceptance_dir(examples.parent) if scenario_root is None else scenario_root.parent
    roots = (examples, inputs / "fixtures/games")
    root = next((base for base in roots if source.is_relative_to(base)), None)
    if root is None:
        return None
    relative = source.relative_to(root)
    if ".." in relative.parts or not relative.parts:
        raise ValueError(f"invalid project location: {source}")
    base = inputs / "scenarios" if scenario_root is None else scenario_root
    path = base
    for part in (".", *project_slot(relative).parts):
        path = path / part
        if not path.exists():
            return None
        if path.is_symlink() or getattr(path.lstat(), "st_file_attributes", 0) & 0x400 or not path.is_dir():
            raise ValueError(f"expected a regular scenario directory: {path}")
    return path


def example_scenarios(source, *, example_root=None, scenario_root=None):
    """Actual scenario paths, from the project and its separate repository fixture tree."""
    fixture = _fixture_dir(source, example_root, scenario_root)
    local = scenarios(source)
    if fixture is None:
        return local
    extra = _scenario_files(fixture)
    if any((source / "tests" / p.relative_to(fixture)).exists() for p in extra):
        raise ValueError(f"duplicate scenario for {source}")
    return sorted(local + extra)


def has_release_scenario(source, *, example_root=None, scenario_root=None):
    roots = (source / "tests", _fixture_dir(source, example_root, scenario_root))
    return any(root is not None and root / "release_play.luau" in _scenario_files(root) for root in roots)


def source_catalog(example_root=None):
    """Validate all tracked examples, scenario ownership and the complete golden manifest."""
    if example_root is None:
        example_root = ROOT / "examples"
    if ROOT == TOOLS.parent and source_digest(acceptance_dir()) != MATRIX["acceptance"]["manifest_sha256"]:
        raise ValueError("acceptance files differ from the pinned manifest")
    sources = game_sources(example_root)
    public = {name for name, path in sources.items() if path.is_relative_to(example_root)}
    if not public:
        raise ValueError("the examples directory contains no projects")
    fixtures = sources.keys() - public
    catalog = MATRIX["catalog"]
    listed = set(catalog["games"]) | set(catalog.get("starters", {}))
    if public != listed:
        raise ValueError(f"public game drift: unlisted {sorted(public - listed)}, missing {sorted(listed - public)}")
    for name in public:
        for asset in ("game.toml", "README.md"):
            file(sources[name] / asset)
    rust = catalog["rust"]
    manifests = {p.parent.relative_to(example_root).as_posix() for p in example_root.rglob("Cargo.toml")}
    if manifests != rust.keys():
        raise ValueError("public Rust examples do not match the catalog")
    members = tomllib.loads(file(ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["members"]
    for name, package in rust.items():
        project = example_root / name
        manifest = tomllib.loads((project / "Cargo.toml").read_text(encoding="utf-8"))
        if manifest["package"]["name"] != package or f"examples/{name}" not in members:
            raise ValueError(f"Rust workspace example missing: {package}")
        file(project / "src/main.rs")
        file(project / "README.md")
    for name, package in catalog.get("rust_fixtures", {}).items():
        project = acceptance_dir() / "fixtures/games" / name
        manifest = tomllib.loads(file(project / "Cargo.toml").read_text(encoding="utf-8"))
        if manifest["package"]["name"] != package or f"tests/fixtures/games/{name}" in members:
            raise ValueError(f"Rust control must be separate from the product workspace: {package}")
        file(project / "src/main.rs")
        file(project / "trail.txt")
    aliases = MATRIX["example_aliases"]
    if len(aliases) != len(set(aliases.values())):
        raise ValueError("two legacy example identities map to the same project")
    listed_goldens = MATRIX["goldens"]
    if missing := set(listed_goldens) - fixtures:
        raise ValueError(f"golden projects missing: {sorted(missing)}")
    goldens = {p.stem for p in (acceptance_dir() / "golden").glob("*.png")}
    expected_goldens = set(listed_goldens.values())
    if goldens != expected_goldens:
        raise ValueError(f"golden manifest drift: unlisted {sorted(goldens - expected_goldens)}, missing {sorted(expected_goldens - goldens)}")
    if len(listed_goldens) != len(expected_goldens):
        raise ValueError("each golden must belong to exactly one example")
    expected = set(catalog["fixture_routes"]) | set(listed_goldens) | set(catalog["support"])
    if fixtures != expected:
        raise ValueError(f"fixture drift: unowned {sorted(fixtures - expected)}, missing {sorted(expected - fixtures)}")
    all_scenarios = {path for source in sources.values() for path in example_scenarios(source, example_root=example_root)}
    roots = (example_root, acceptance_dir(example_root.parent) / "fixtures/games")
    discovered = {path for root in roots for tests in root.rglob("tests") for path in scenarios(tests.parent)}
    discovered.update(_scenario_files(acceptance_dir(example_root.parent) / "scenarios"))
    orphaned = discovered - all_scenarios
    if orphaned:
        raise ValueError(f"scenarios without an example: {sorted(path.as_posix() for path in orphaned)}")
    # Neither a private overlay nor an unrelated new test can cover a lost release route.
    required = listed | set(catalog["fixture_routes"])
    scenario_root = acceptance_dir(example_root.parent) / "scenarios"
    missing = {name for name in required if scenario_root / project_slot(name) / "release_play.luau" not in all_scenarios}
    if missing:
        raise ValueError(f"coverage regression: missing release scenarios for {sorted(missing)}")
    return {"examples": len(public), "rust": len(rust), "fixtures": len(fixtures),
            "scenarios": len(all_scenarios), "goldens": len(goldens)}


def check_gameplay(count):
    minimum = MATRIX["checks"]["scenarios_min"]
    if count < minimum:
        raise ValueError(f"coverage regression: discovered {count} scenarios, expected at least {minimum}; "
                         "restore the pinned gameplay scenarios "
                         "(see docs/dev/RELEASING.md)")
    return count


def check_catalog(example_root=None):
    counts = source_catalog(example_root)
    check_gameplay(counts["scenarios"])
    return ("public Luau: {examples}, public Rust: {rust}, {fixtures} test fixtures, "
            "{scenarios} scenarios, {goldens} goldens").format(**counts)


def artifact_workspace(prefix):
    # Unix runners can mount /tmp noexec. Cargo already needs an executable volume;
    # put the installed pair and packed players there too, outside the source snapshot.
    return tempfile.TemporaryDirectory(prefix=prefix, dir=None if WINDOWS else TARGET)


def artifact_env(work):
    env = os.environ.copy()
    for key in list(env):
        if key.upper().startswith(("CARGO", "RUST", "SPARK_")) or key.upper() in (
                "PYTHONHOME", "PYTHONPATH", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY"):
            del env[key]
    if WINDOWS:
        system = Path(env["SYSTEMROOT"])
        env["PATH"] = os.pathsep.join(map(str, [system / "System32", system]))
        # A redirected LOCALAPPDATA looks like a machine with no runtimes to the
        # Windows Python manager. A launcher must never install into the smoke's
        # temporary profile or change the real user's per-user registrations.
        env["PYTHON_MANAGER_AUTOMATIC_INSTALL"] = "false"
    else:
        env["PATH"] = "/usr/bin:/bin"
        # X11 normally finds its cookie via HOME. Keep the desktop connection when
        # isolating preferences; never copy cookies or override a session's own path.
        if sys.platform.startswith("linux") and env.get("DISPLAY") and "XAUTHORITY" not in env and env.get("HOME"):
            authority = Path(env["HOME"]) / ".Xauthority"
            if authority.is_file():
                env["XAUTHORITY"] = str(authority.absolute())
    env["TMPDIR" if not WINDOWS else "TEMP"] = str(work)
    # Redirect game settings, crash logs and saves as well as temporary files.
    for key in ("APPDATA", "LOCALAPPDATA", "HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "USERPROFILE"):
        directory = work / "profile" / key
        directory.mkdir(parents=True, exist_ok=True)
        env[key] = str(directory)
    # Explicit, not inherited: the installed CLI must behave like the gate's CI in the smoke too.
    env["CI"] = CI
    if WINDOWS:
        env["TMP"] = str(work)
    for tool in ("cargo", "rustc", "rustup"):
        if shutil.which(tool, path=env["PATH"]):
            raise ValueError(f"{tool} is visible in the artifact smoke environment")
    return env


def checksum(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


INSTALL_DOCS = {"LICENSE": "spark-license.txt", "THIRD_PARTY_LICENSES.md": "spark-third-party-licenses.txt",
                "README.md": "spark-release.md"}
SOURCE_REPO = tomllib.loads((TOOLS.parent / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["repository"]


def source_line(revision):
    if (not re.fullmatch(r"[a-f0-9]{40}", revision)
            or not re.fullmatch(r"https://github[.]com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", SOURCE_REPO)):
        raise ValueError("the archive requires a commit and an unambiguous source repository")
    return f"Source for this build: {SOURCE_REPO}/tree/{revision}\n".encode("ascii")


def distribution_readme(revision):
    template = file(TOOLS / "distribution" / "README.md").read_bytes()
    return template.rstrip() + b"\n\n" + source_line(revision)


def make_archive(path, revision):
    with tempfile.TemporaryDirectory(prefix="spark-package-") as tmp:
        readme = Path(tmp) / "README.md"
        readme.write_bytes(distribution_readme(revision))
        return write_archive(path, readme)


def write_archive(path, readme):
    inputs = [(file(RELEASE / name), 0o755) for name in FILES[:2]]
    for name in FILES[2:]:
        inputs.append((readme if name == "README.md" else file(ROOT / name), 0o644))
    # Do not let the build clock, user/group or checkout permissions leak into the package.
    # This is byte repeatability for identical inputs, not a claim that two compilers emit identical code.
    if WINDOWS:
        with zipfile.ZipFile(path, "w") as archive:
            for src, mode in [*inputs, (file(ROOT / "install.ps1"), 0o644)]:
                entry = zipfile.ZipInfo(src.name)
                entry.create_system = 3
                entry.external_attr = (0o100000 | mode) << 16
                entry.compress_type = zipfile.ZIP_DEFLATED
                entry.file_size = src.stat().st_size
                with src.open("rb") as stream, archive.open(entry, "w") as member:
                    shutil.copyfileobj(stream, member)
    else:
        with (path.open("wb") as stream, gzip.GzipFile(filename="", mode="wb", fileobj=stream, mtime=0) as compressed,
              tarfile.open(mode="w", fileobj=compressed) as archive):
            for src, mode in [*inputs, (file(ROOT / "install.sh"), 0o755)]:
                entry = tarfile.TarInfo(src.name)
                entry.mode = mode
                entry.size = src.stat().st_size
                with src.open("rb") as member:
                    archive.addfile(entry, member)
    digest = checksum(path)
    # Always LF: release checksums can be verified with `sha256sum` on Linux, and a
    # CRLF line makes the parsed filename carry a trailing '\r'.
    path.with_name(path.name + ".sha256").write_text(f"{digest}  {path.name}\n", encoding="ascii", newline="\n")
    return digest


def archive_documents(path, revision, *, portable=False):
    """Check the three documents even on a second desktop with no source checkout."""
    docs = {}
    if WINDOWS:
        with zipfile.ZipFile(path) as archive:
            for name in INSTALL_DOCS:
                found = [entry for entry in archive.infolist() if entry.filename == name]
                if (len(found) != 1 or not stat.S_ISREG(found[0].external_attr >> 16)
                        or not 0 < found[0].file_size <= 32 * 1024 * 1024):
                    raise ValueError(f"expected exactly one regular document: {name}")
                docs[name] = archive.read(found[0])
    else:
        with tarfile.open(path, "r:gz") as archive:
            for name in INSTALL_DOCS:
                found = [entry for entry in archive.getmembers() if entry.name == name]
                if (len(found) != 1 or found[0].type not in {tarfile.REGTYPE, tarfile.AREGTYPE}
                        or not 0 < found[0].size <= 32 * 1024 * 1024):
                    raise ValueError(f"expected exactly one regular document: {name}")
                with archive.extractfile(found[0]) as member:
                    docs[name] = member.read()
    if not docs["README.md"].endswith(source_line(revision)):
        raise ValueError("the packaged source link does not identify this commit")
    if not portable:
        for name, actual in docs.items():
            expected = distribution_readme(revision) if name == "README.md" else file(ROOT / name).read_bytes()
            if actual != expected:
                raise ValueError(f"{name} in the archive differs from the verified source")
    return docs


def extract_installer(archive, work):
    """Run the exact installer shipped to users, including for the invalid archive checks."""
    name = "install.ps1" if WINDOWS else "install.sh"
    if WINDOWS:
        with zipfile.ZipFile(archive) as bundle:
            content = bundle.read(name)
    else:
        with tarfile.open(archive, "r:gz") as bundle:
            # /bin/sh and the installer's chmod can hide a broken release tarball.
            for executable in [*FILES[:2], name]:
                entries = [item for item in bundle.getmembers() if item.name == executable]
                if len(entries) != 1 or not entries[0].isfile() or entries[0].mode & 0o111 != 0o111:
                    raise ValueError(f"{archive.name} must contain exactly one executable file named {executable}")
            with bundle.extractfile(name) as member:
                content = member.read()
    if content != file(ROOT / name).read_bytes():
        raise ValueError(f"{name} in the archive differs from the verified source")
    (work / name).write_bytes(content)


def installer(archive, install, work, env):
    env = {**env, "SPARK_BIN": str(install), "SPARK_NO_PATH": "1"}
    if WINDOWS:
        exe = Path(env["SYSTEMROOT"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        return [exe, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", work / "install.ps1"], {**env, "SPARK_ZIP": str(archive)}
    return ["/bin/sh", work / "install.sh"], {**env, "SPARK_ARCHIVE": str(archive)}


def install_archive(archive, install, work, env, *, candidate=None):
    sha = candidate["sha"] if candidate else head_sha()
    documents = archive_documents(archive, sha, portable=candidate is not None)
    extract_installer(archive, work)
    command, install_env = installer(archive, install, work, env)
    # Older installers used fixed .new and .failed names and swept every .old* file in SPARK_BIN.
    # These names can belong to the user. The gate only creates them in its own empty sandbox.
    install.mkdir(exist_ok=True, parents=True)
    neighbours = [install / name for stem in ("spark", "spark-editor")
                  for name in (stem + SUFFIX + ".old-user", stem + ".new" + SUFFIX, stem + SUFFIX + ".failed")]
    for path in neighbours:
        with path.open("xb") as stream:
            stream.write(b"not an installer backup\n")
    preserved = [(p.stat().st_ino, p.stat().st_mtime_ns, checksum(p)) for p in neighbours]

    def check_neighbours():
        if preserved != [(p.stat().st_ino, p.stat().st_mtime_ns, checksum(p)) for p in neighbours]:
            raise ValueError("the installer changed an unrelated file in SPARK_BIN")

    run(*command, cwd=work, env=install_env, timeout=180)
    pair = [install / name for name in FILES[:2]]
    expected = ([candidate["binaries"][path.name] for path in pair] if candidate else
                [checksum(RELEASE / path.name) for path in pair])
    if [checksum(file(path)) for path in pair] != expected:
        raise ValueError("installed pair differs from the release build")
    def check_documents():
        for name, local in INSTALL_DOCS.items():
            path = install / local
            if path.is_symlink() or file(path).read_bytes() != documents[name]:
                raise ValueError(f"installed {local} does not match the archive")

    check_documents()
    identity = check_build_identity(*pair, work, env, sha)
    run(*command, cwd=work, env=install_env, timeout=180)
    if [checksum(file(path)) for path in pair] != expected:
        raise ValueError("reinstalled pair differs from the release build")
    check_neighbours()
    check_documents()

    def state():
        files = pair + [install / local for local in INSTALL_DOCS.values()]
        return [(p.stat().st_ino, p.stat().st_mtime_ns, checksum(p)) for p in files]

    # Even a same-byte replacement is a failed preflight: neither old file may be swapped.
    before = state()
    broken = work / f"invalid-editor-{archive.name}"
    for case in ("broken", "missing", "mismatched"):
        if WINDOWS:
            with zipfile.ZipFile(broken, "w") as bad:
                for name, content in documents.items():
                    entry = zipfile.ZipInfo(name)
                    entry.create_system = 3
                    entry.external_attr = 0o100644 << 16
                    bad.writestr(entry, content)
                bad.write(pair[0], pair[0].name)
                if case == "broken":
                    bad.writestr(pair[1].name, b"not an executable")
                elif case == "mismatched":
                    # A real, runnable PE that exits zero for --version, but identifies itself as the CLI.
                    bad.write(pair[0], pair[1].name)
        else:
            with tarfile.open(broken, "w:gz", compresslevel=1) as bad:
                for name, content in documents.items():
                    entry = tarfile.TarInfo(name)
                    entry.size, entry.mode = len(content), 0o644
                    bad.addfile(entry, io.BytesIO(content))
                bad.add(pair[0], arcname=pair[0].name)
                if case != "missing":
                    other = ("1" if sha.startswith("0") else "0") + sha[1:]
                    output = "exit 1" if case == "broken" else f"echo 'spark-editor {identity.replace(sha, other)}'"
                    script = f"#!/bin/sh\n{output}\n".encode("ascii")
                    stub = tarfile.TarInfo(pair[1].name)
                    stub.size, stub.mode = len(script), 0o755
                    bad.addfile(stub, io.BytesIO(script))
        command, bad_env = installer(broken, install, work, env)
        bad_result = subprocess.run(command, cwd=work, env=bad_env, check=False, timeout=180, capture_output=True)
        if bad_result.returncode == 0 or state() != before:
            raise ValueError(f"{case} editor was accepted or changed the installed pair")
        check_neighbours()
    return "fresh install and reinstall matched executables, notices and source link; rejected broken, missing and mismatched editors without replacing the pair or notices"


def check_build_identity(spark, editor, work, env, sha):
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    cli = json.loads(run(spark, "--version", "--json", cwd=work, env=env, timeout=30, capture=True))
    if cli != {"version": version, "revision": sha}:
        raise ValueError(f"installed CLI does not identify this build: {cli}")
    actual_editor = run(editor, "--version", cwd=work, env=env, timeout=30, capture=True)
    if actual_editor != f"spark-editor {version} ({sha})":
        raise ValueError(f"installed editor does not identify this build: {actual_editor!r}")
    for args in [(editor, "--version", "--json"), (spark, "editor", "--version", "--json")]:
        result = json.loads(run(*args, cwd=work, env=env, timeout=30, capture=True))
        if result != cli:
            raise ValueError(f"editor identity differs from CLI for {args!r}: {result}")
    return f"{version} ({sha})"


def check_preview_update(spark, work, env, archive):
    def installed_pair():
        pair = [file(spark.parent / name) for name in FILES[:2]]
        return [(path.stat().st_ino, path.stat().st_mtime_ns, checksum(path)) for path in pair]

    before = installed_pair()
    corrupt = work / f"corrupt-{archive.name}"
    corrupt.write_bytes(b"not a Spark archive\n")
    # Exercise the old local-archive inputs without putting a downloader or shell on PATH.
    empty_path = work / "empty PATH"
    empty_path.mkdir(exist_ok=True)
    override = "SPARK_ZIP" if WINDOWS else "SPARK_ARCHIVE"
    for label, candidate, args in (("unsigned", archive, ["--self"]), ("corrupt", corrupt, ["v0.1.0", "--json"])):
        local = {**env, "PATH": str(empty_path), "SPARK_BIN": str(spark.parent), "SPARK_NO_PATH": "1", override: str(candidate)}
        proc = subprocess.run([spark, "update", *args], cwd=work, env=local, capture_output=True, encoding="utf-8", timeout=15)
        message = proc.stderr
        if "--json" in args:
            body = json.loads(proc.stdout)
            if (not isinstance(body, dict) or body.get("command") != "update" or body.get("ok") is not False
                    or body.get("exit_code") != 1 or not isinstance(body.get("stderr"), str)):
                raise ValueError(f"unexpected update JSON: {body}")
            message = body["stderr"]
        if proc.returncode != 1 or "self-update is disabled in this preview" not in message:
            raise ValueError(f"preview did not refuse the {label} update: {message.strip()}")
        if installed_pair() != before:
            raise ValueError(f"the {label} update changed the installed pair")
    return "unsigned and corrupt local inputs refused; installed binaries unchanged"


def unix_snapshot_backend(quick):
    # A plain --snapshot child can run without the parent's flag. The export marker also
    # covers public/private snapshots; --quick keeps the developer's chosen backend.
    if quick or not (ROOT / SNAPSHOT).is_file():
        return None
    return {"Linux": "vulkan", "Darwin": "metal"}.get(platform.system())


def probe_gpu(spark, work, env, gate, backend=None, *, require_native=False):
    proc = subprocess.run([spark, "doctor", "--json"], cwd=work, env=env, timeout=60, capture_output=True, check=False)
    report = json.loads(proc.stdout.decode("utf-8", errors="replace"))
    gpu = next((item for item in report["checks"] if item["name"] == "gpu"), {})
    detail = gpu.get("detail", "doctor did not report an adapter")
    if backend in (None, "vulkan", "metal"):
        gate.report["gpu"] = detail
    # Keep the original display string and the structured evidence, even on a failed default probe.
    gate.report.setdefault("graphics_adapters", {})[backend or "default"] = gpu
    if backend:
        actual = gpu.get("backend")
        if not isinstance(actual, str) or actual.lower() != backend:
            raise ValueError(f"{backend}: expected the requested GPU API, got {actual!r}: {detail}")
    # A software rasteriser (status "warn") is not release evidence: its goldens differ from a real GPU
    # and the frame budgets do not describe it. Only an adapter that reports "ok" may pass the gate.
    if gpu.get("status") != "ok":
        raise ValueError(detail)
    # Doctor can report a usable virtual adapter as "ok". That is not native hardware evidence.
    if require_native and gpu.get("device_type") not in ("IntegratedGpu", "DiscreteGpu"):
        scope = f"{backend}: native snapshot" if backend else "default adapter check"
        raise ValueError(f"{scope} requires an integrated or discrete GPU, "
                         f"got {gpu.get('device_type')!r}: {detail}")
    if proc.returncode:
        raise ValueError(f"doctor failed: {report['checks']}")
    return detail


def test_project(spark, project, work, env):
    if not scenarios(project):
        raise ValueError(f"no game scenarios in {project / 'tests'}")
    # --ci: a test that forgot its snapshot fails instead of writing it. Without this the first run
    # of every new snapshot passed, so a deleted snapshot was indistinguishable from a green test.
    run(spark, "test", project, "--ci", cwd=work, env=env, timeout=120)


def find_shell():
    if not WINDOWS:
        return Path("/bin/sh")
    git = shutil.which("git")
    roots = [Path(git).resolve().parent.parent] if git else []
    roots += [Path(os.environ["ProgramFiles"]) / "Git"]
    for root in roots:
        shell = root / "bin/sh.exe"
        if shell.is_file():
            return shell
    raise ValueError("Git for Windows with bin/sh.exe is required for end-to-end")


def installed_declarations(spark, game, work, env, expected_sha256):
    """Match this candidate, not an earlier release. A portable kit only carries the source digest."""
    path = file(game / "docs/spark.d.luau")
    actual = checksum(path)
    if expected_sha256 is None:
        expected_sha256 = checksum(file(ROOT / "docs/spark.d.luau"))
    if actual != expected_sha256:
        raise ValueError(f"installed docs/spark.d.luau differs from the candidate: {actual} != {expected_sha256}")
    # api compat permits additions (exit 0), but a new game must have the complete embedded API.
    result = json.loads(run(spark, "api", "compat", path, "--json", cwd=work, env=env, capture=True, timeout=30))
    if (not isinstance(result, dict) or result.get("command") != "api compat" or result.get("ok") is not True
            or result.get("exit_code") != 0 or any(result.get(key) != [] for key in ("added", "breaking", "review"))):
        raise ValueError("the installed CLI did not confirm an exact match to its embedded Luau declarations")
    return {"sha256": actual, "api_compat": "no declaration changes"}


def check_templates(spark, work, env, gate, installed, *, declarations_sha256=None):
    names = []

    def template_catalog():
        output = run(spark, "new", "--list-templates", cwd=work, env=env, timeout=30, capture=True)
        templates = output.splitlines()
        if (len(templates) < MATRIX["checks"]["templates_min"] or "scene" not in templates or len(templates) != len(set(templates))
                or any(not re.fullmatch(r"[a-z0-9][a-z0-9-]*", name) for name in templates)):
            raise ValueError(f"invalid CLI template catalog: {output!r}")
        names.extend(templates)
        return f"{len(names)} templates"

    gate.check("template catalog", template_catalog, needs=installed)
    for name in names:
        game = work / f"game-{name}"

        def create_and_check():
            run(spark, "new", game, "--template", name, cwd=work, env=env, timeout=30)
            run(spark, "check", game, "--frames", MATRIX["checks"]["check_frames"], cwd=work, env=env, timeout=120)

        created = gate.check(f"template/{name}", create_and_check, needs=installed)
        if name == "scene":
            gate.check("installed Luau declarations",
                       lambda: installed_declarations(spark, game, work, env, declarations_sha256), needs=created)
        if name != "empty" or scenarios(game):
            gate.check(f"template/{name}/scenario", lambda: test_project(spark, game, work, env), needs=created)
    return work / "game-scene"


def compare_golden(spark, work, env, source, golden, *, example_root=None):
    """Record both error measurements and require the CLI to use the exact matrix thresholds."""
    checks = MATRIX["checks"]
    tolerance, maximum = checks["golden_tolerance"], checks["golden_max_bad"]
    # No generated saves, screenshots or import residue from the other API.
    # The newly rendered file, not just the CLI exit code, is part of the proof.
    project = work / "graphics" / ("dx12" if env.get("WGPU_BACKEND") == "dx12" else "primary") / golden.stem
    copy_example(source, project, example_root=example_root)
    current = project / "screenshots/golden-current.png"
    proc = subprocess.run([spark, "golden", project, "--json", "--golden", file(golden),
                           "--frames", str(checks["golden_frames"]), "--size", checks["golden_size"],
                           "--tolerance", str(tolerance), "--max-bad", str(maximum)],
                          cwd=work, env=env, capture_output=True, timeout=120)
    try:
        result = json.loads(proc.stdout)
    except ValueError as error:
        raise ValueError(f"golden: invalid result (exit {proc.returncode}): {proc.stderr[-400:]!r}") from error
    if not isinstance(result, dict):
        raise ValueError("golden: expected a JSON object")
    mean, bad = result.get("mean_error"), result.get("bad_fraction")
    if (proc.returncode or result.get("command") != "golden" or result.get("ok") is not True
            or result.get("exit_code") != 0 or result.get("updated") or result.get("tolerance") != tolerance
            or result.get("max_bad") != maximum or type(mean) not in (int, float) or not 0 <= mean <= tolerance
            or type(bad) not in (int, float) or not 0 <= bad <= maximum):
        raise ValueError(f"golden mismatch (exit {proc.returncode}): {result}")
    return {"mean_error": mean, "bad_fraction": bad, "reference_sha256": checksum(golden),
            "image_sha256": checksum(file(current))}


def check_examples(spark, work, env, gate, installed, gpu, example_root=None, secondary=None):
    if example_root is None:
        example_root = ROOT / "examples"
    checks = MATRIX["checks"]
    for name, source in game_sources(example_root).items():
        project = work / "examples" / project_slot(name)
        copied = gate.check(f"example/{name}/fixture", lambda: copy_example(source, project, example_root=example_root), needs=installed)
        gate.check(f"example/{name}", lambda: run(spark, "check", project, "--frames", checks["check_frames"],
                                                 cwd=work, env=env, timeout=120), needs=copied)
        if example_scenarios(source, example_root=example_root):
            gate.check(f"example/{name}/scenario", lambda: test_project(spark, project, work, env), needs=copied)
        kind = "golden"
        if name in MATRIX["goldens"]:
            golden = golden_path(name)
        elif external := next((old for old in gate.report.get("external_goldens", {}) if example_name(old) == name), None):
            kind = "external-golden"
            golden = example_root.parent / "goldens" / f"{external}.png"
        else:
            continue
        gate.check(f"example/{name}/{kind}", lambda: compare_golden(spark, work, env, source, golden, example_root=example_root),
                   needs=copied and gpu or "example fixture or GPU probe failed")
        if secondary is not None:
            second_env, second_ready = secondary
            gate.check(f"dx12/{name}/{kind}", lambda: compare_golden(spark, work, second_env, source, golden, example_root=example_root),
                       needs=copied and second_ready or "example fixture or DX12 adapter probe failed")


def copy_example(source, project, *, example_root=None, scenario_root=None):
    """Build a throwaway runnable copy, preserving the original tests/ paths and replay bytes."""
    file(source / "main.luau")
    fixture = _fixture_dir(source, example_root, scenario_root)
    shutil.copytree(source, project, ignore=shutil.ignore_patterns("screenshots", "dist", "spark-crash.log", "error.log"))
    if fixture is None:
        return
    pending = [fixture]
    while pending:
        for path in pending.pop().iterdir():
            meta = path.lstat()
            if stat.S_ISLNK(meta.st_mode) or getattr(meta, "st_file_attributes", 0) & 0x400:
                raise ValueError(f"scenario files must not be links: {path}")
            if stat.S_ISDIR(meta.st_mode):
                pending.append(path)
                continue
            if not stat.S_ISREG(meta.st_mode):
                raise ValueError(f"expected regular scenario file: {path}")
            destination = project / "tests" / path.relative_to(fixture)
            destination.parent.mkdir(parents=True, exist_ok=True)
            with path.open("rb") as src, destination.open("xb") as dst:
                shutil.copyfileobj(src, dst)


def local_contact_probe(spark, work, env):
    """Isolate local occlusion from sun shadows and shadow maps in a fixed scene."""
    game = work / "lamp-contact"
    game.mkdir()
    source = """function start()
    sun(vec3(0, -1, 0), "white", 0)
    graphics.light_shadows = 0
    graphics.contact_shadows = STRENGTH
    graphics.contact_shadow_length = 1
    spawn(Mesh.plane(10), Material.pbr("#baac9c", 0, 0.9))
    for i = -2, 2 do
        spawn(Mesh.sphere(0.18), Material.pbr("#406080", 0, 0.6), {position = vec3(i * 0.55, 0.18, 0)})
    end
    light({position = vec3(-2, 1, -1), color = "#ffdfb0", intensity = 5, range = 6, shadows = false})
    camera.position = vec3(0, 1.8, 3)
    camera:look_at(vec3(0, 0.12, 0))
end
"""
    for strength in (0, 1):
        (game / "main.luau").write_text(source.replace("STRENGTH", str(strength)), encoding="utf-8")
        run(spark, "screenshot", game, "--size", "480x270", "--frames", "8", "--out", work / f"lamp-{strength}.png",
            cwd=work, env=env, timeout=60, capture=True)
    diff = json.loads(run(spark, "diff", work / "lamp-0.png", work / "lamp-1.png", "--tolerance", "0.05",
                          "--max-bad", "0.15", "--json", cwd=work, env=env, timeout=30, capture=True))
    if not 0.00001 < diff["mean_error"] < 0.1 or diff["bad_fraction"] <= 0:
        raise ValueError(f"expected a localized change below the spheres, got {diff}")
    return diff["mean_error"]


def pack_and_launch(spark, scene, work, env):
    checks = MATRIX["checks"]
    output = work / "build output"
    run(spark, "build", scene, "--out", output, cwd=work, env=env, timeout=180)
    elsewhere = work / "outside the project"
    elsewhere.mkdir()
    packed = elsewhere / (scene.name + SUFFIX)
    shutil.copy2(file(output / packed.name), packed)
    screenshot = elsewhere / "packed.png"
    run(packed, "--headless", "--frames", checks["pack_frames"], "--screenshot", screenshot,
        cwd=elsewhere, env=env, timeout=120)
    # A file with any bytes at all passed before, so a black or wrong picture was green. Compare the
    # packed build against the committed render of the same scene at the same frame count instead.
    shot = run(spark, "diff", file(screenshot), file(PACK_GOLDEN),
               "--tolerance", checks["golden_tolerance"], "--max-bad", checks["golden_max_bad"],
               "--json", cwd=work, env=env, timeout=60, capture=True)
    print(f"   packed vs {PACK_GOLDEN.name}: {shot}", flush=True)
    return "the packed render matches its committed golden, from a directory with only the executable"


def standalone_player(spark, project, work, env):
    output = work / (project.name + " build")
    report = json.loads(run(spark, "build", project, "--out", output, "--json",
                            cwd=work, env=env, timeout=180, capture=True))
    executable, = (Path(artifact["path"]) for artifact in report["artifacts"] if artifact["kind"] == "executable")
    archive, = (Path(artifact["path"]) for artifact in report["artifacts"] if artifact["kind"] == "archive")
    installed = work / (project.name + " installed")
    installed.mkdir()
    packed = installed / executable.name
    # Test what the player receives, not the adjacent build output. Extract only the expected regular file.
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as bundle:
            entry, = (item for item in bundle.infolist() if item.filename == packed.name)
            mode = entry.external_attr >> 16
            if not stat.S_ISREG(mode):
                raise ValueError(f"{packed.name} is not a regular file in {archive.name}")
            with bundle.open(entry) as src, packed.open("xb") as dst:
                shutil.copyfileobj(src, dst)
    else:
        with tarfile.open(archive, "r:gz") as bundle:
            entry, = (item for item in bundle if item.name == packed.name)
            if not entry.isfile():
                raise ValueError(f"{packed.name} is not a regular file in {archive.name}")
            mode = entry.mode
            with bundle.extractfile(entry) as src, packed.open("xb") as dst:
                shutil.copyfileobj(src, dst)
    if checksum(packed) != checksum(file(executable)):
        raise ValueError(f"{packed.name} differs from the player in {archive.name}")
    if not WINDOWS:
        if mode & 0o111 != 0o111:
            raise ValueError(f"{packed.name} is missing execute permissions in {archive.name}")
        packed.chmod(mode & 0o755)
    return packed


def pack_and_stream_world(spark, work, env, *, inputs=None):
    """The ordinary example check runs loose. The shipped player has no physical world/ directory."""
    project = work / "streamed world"
    inputs = acceptance_dir() if inputs is None else inputs
    copy_example(inputs / "fixtures/games/3d/open-world", project, scenario_root=inputs / "scenarios")
    packed = standalone_player(spark, project, work, env)
    # Cross the unload hysteresis band, then let the background loader catch up. Read the engine's
    # streaming counters directly, without modifying the sample or parsing its on-screen text.
    replay = work / "fly forward.txt"
    replay.write_text("60 key down w\n190 key up w\n", encoding="ascii")
    metrics = json.loads(run(packed, "--headless", "--bench", "--frames", "256", "--size", "320x180",
                             "--input", replay, "--save-file", work / "streamed world.json",
                             cwd=packed.parent, env=env, timeout=120, capture=True))
    stats = metrics.get("stream")
    required = {"active", "cell_size", "errors", "cells_loading", "cells_pending", "cells_loaded", "unloads",
                "loads", "max_cells_per_frame", "budget"}
    if not isinstance(stats, dict) or not required.issubset(stats) or not metrics.get("gpu"):
        raise ValueError("the standalone player did not report its stream statistics and GPU")
    expected = tomllib.loads(file(project / "world/world.toml").read_text(encoding="utf-8"))["world"]["cell_size"]
    if (not stats["active"] or stats["cell_size"] != expected or stats["errors"] or stats["cells_loading"]
            or stats["cells_pending"] or stats["cells_loaded"] <= 0 or stats["unloads"] <= 0
            or stats["loads"] - stats["unloads"] != stats["cells_loaded"]
            or not 0 < stats["max_cells_per_frame"] <= stats["budget"]):
        raise ValueError(f"the standalone player did not traverse the {expected} m grid cleanly: {stats}")
    return {"player_sha256": checksum(packed), "gpu": metrics["gpu"], "stream": stats}


def pack_and_restart_save_demo(spark, work, env, *, inputs=None):
    project = work / "save demo project"
    inputs = acceptance_dir() if inputs is None else inputs
    copy_example(inputs / "fixtures/games/beginner/06-save", project, scenario_root=inputs / "scenarios")
    packed = standalone_player(spark, project, work, env)
    installed = packed.parent
    replay = work / "click input.txt"
    replay.write_text("1 key down space\n2 key up space\n", encoding="ascii")
    slots = [work / "isolated save.json", work / "isolated save.dat"]
    command = [packed, "--headless", "--frames", "5", "--size", "320x180", "--input", replay, "--save-file"]
    for expected in (1, 2):
        for save_file in slots:
            run(*command, save_file, cwd=installed, env=env, timeout=120)
            actual = json.loads(file(save_file).read_text(encoding="utf-8")).get("clicks")
            if actual != expected:
                raise ValueError(f"packed save demo {save_file.name}: expected {expected} clicks, got {actual}")
    # A directory is not a valid output. A logged write error must not masquerade as success.
    failed = subprocess.run([*command, installed], cwd=installed, env=env, timeout=120, capture_output=True)
    diagnostics = failed.stdout + failed.stderr
    if failed.returncode != 1 or b"cannot read" not in diagnostics or b"run ended (exit 0)" in diagnostics:
        raise ValueError(f"bad save destination did not report an I/O failure (exit {failed.returncode})")
    return "two independent slots survived restarts; an unreadable path failed the packed player"


PACK_GOLDEN = TOOLS / MATRIX["checks"]["pack_golden"]


def make_install_kit(archive, gate):
    """Portable companion for a second desktop. Never add private fixtures or toolchains."""
    host, _ = local_platform()
    manifest = {
        "format": 2, "platform": host, "sha": gate.report["sha"], "source_mode": gate.report["mode"],
        "acceptance_pin": MATRIX["acceptance"], "source_digest": gate.report.get("source_digest"),
        "product_source_digest": gate.report.get("product_source_digest"),
        "qualification_kit_sha256": gate.report.get("qualification_kit_sha256"),
        "luau_declarations_sha256": checksum(file(ROOT / "docs/spark.d.luau")),
        "archive_sha256": checksum(archive), "binaries": {name: checksum(RELEASE / name) for name in FILES[:2]},
    }
    controls = acceptance_dir() / "fixtures/games"
    inputs = [TOOLS / "verify.py", TOOLS / "release-matrix.toml", ROOT / "Cargo.toml", ROOT / "rust-toolchain.toml",
              ROOT / ("install.ps1" if WINDOWS else "install.sh"), PACK_GOLDEN,
              controls / "beginner/06-save/game.toml", controls / "beginner/06-save/main.luau"]
    # Include only the required control data, never a project folder wholesale (tests, saves or editor state).
    sample = controls / "3d/open-world"
    world = sample / "world"
    cells = sorted(p for p in world.iterdir() if re.fullmatch(r"cell_-?[0-9]+_-?[0-9]+\.scene", p.name))
    if not cells:
        raise ValueError("the install kit needs a streamed cell to check the packed player")
    inputs.extend([sample / "game.toml", sample / "main.luau", world / "world.toml", world / "persistent.scene", *cells])
    path = archive.parent / f"spark-{host}-{manifest['sha'][:12]}-install-check.zip"
    with zipfile.ZipFile(path, "w") as kit:
        for src in inputs:
            relative = (Path("tests/fixtures/games") / src.relative_to(controls)
                        if src.is_relative_to(controls) else src.relative_to(ROOT))
            data = product_root() / "Cargo.toml" if relative == Path("Cargo.toml") else src
            kit.writestr(zipfile.ZipInfo(relative.as_posix()), file(data).read_bytes(), zipfile.ZIP_DEFLATED)
        kit.writestr(zipfile.ZipInfo("candidate.json"), json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    digest = checksum(path)
    path.with_name(path.name + ".sha256").write_text(f"{digest}  {path.name}\n", encoding="ascii", newline="\n")
    return {"file": path.name, "sha256": digest, "archive_sha256": manifest["archive_sha256"]}


class InstallReceipt(Gate):
    """Separate evidence: no Git lookup and no inference about how clean or independent the host is."""
    def __init__(self, candidate):
        self.dist = Path(tempfile.mkdtemp(prefix="spark-install-receipt-", dir=Path.cwd()))
        self.report = {
            "sha": candidate["sha"], "source": "installed desktop archive", "source_mode": candidate["source_mode"],
            "archive_sha256": candidate["archive_sha256"], "mode": "install-smoke", "self_contained": False,
            "acceptance_pin": candidate.get("acceptance_pin"), "source_digest": candidate.get("source_digest"),
            "product_source_digest": candidate.get("product_source_digest"),
            "qualification_kit_sha256": candidate.get("qualification_kit_sha256"),
            "release_evidence": False,
            "started_utc": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(),
            "architecture": platform.machine(), "gpu": None, "checks": [], "completed": False, "passed": False,
            "host_tools_on_path": [name for name in ("cargo", "rustc", "rustup") if shutil.which(name)],
            "independent_host_confirmed": False,
        }


def install_smoke(archive):
    """Check a trusted kit and candidate with stock Python, without Cargo, Git or a Spark source tree."""
    candidate = json.loads(file(ROOT / "candidate.json").read_text(encoding="utf-8"))
    host, config = local_platform()
    if (candidate.get("format") != 2 or candidate.get("platform") != host
            or candidate.get("source_mode") not in {"desktop", "desktop-external", "desktop-public", "desktop-playcheck"}
            or not re.fullmatch(r"[a-f0-9]{40}", candidate.get("sha", ""))
            or set(candidate.get("binaries", {})) != set(FILES[:2])
            or any(not isinstance(digest, str) or not re.fullmatch(r"[a-f0-9]{64}", digest)
                   for digest in [candidate.get("archive_sha256"), candidate.get("luau_declarations_sha256"),
                                  *candidate["binaries"].values()])):
        raise ValueError(f"not a matching {host} desktop verification kit")
    gate = InstallReceipt(candidate)
    gate.save()
    # Keep one private copy from the digest check through installation. On Unix an ordinary /tmp can be noexec.
    with tempfile.TemporaryDirectory(prefix="Spark install check ", dir=gate.dist) as tmp:
        work = Path(tmp)
        local = work / config["archive"]

        def verify_bytes():
            shutil.copyfile(file(archive), local)
            if checksum(local) != candidate["archive_sha256"]:
                raise ValueError("archive SHA-256 differs from the verification kit; installer not run")
            return candidate["archive_sha256"]

        if not gate.check("archive digest", verify_bytes):
            return gate.finish()
        env = {}
        if not gate.check("isolated profile without Rust", lambda: env.update(artifact_env(work))):
            return gate.finish()
        install = work / "installed Spark"
        spark, editor = (install / name for name in FILES[:2])
        if not gate.check("shipped installer, identity and binary hashes",
                          lambda: install_archive(local, install, work, env, candidate=candidate)):
            return gate.finish()
        gpu = gate.check("GPU adapter", lambda: probe_gpu(spark, work, env, gate, require_native=True))
        scene = check_templates(spark, work, env, gate, True, declarations_sha256=candidate["luau_declarations_sha256"])
        ready = (scene / "game.toml").is_file()
        gate.check("installed editor opens and renders a project",
                   lambda: run(editor, "--smoke", scene, cwd=work, env=env, timeout=120), needs=ready and gpu)
        gate.check("render exported game in isolation", lambda: pack_and_launch(spark, scene, work, env), needs=ready and gpu)
        gate.check("packed game saves across processes", lambda: pack_and_restart_save_demo(spark, work, env, inputs=ROOT / "tests"), needs=gpu)
        gate.check("packed game streams world cells", lambda: pack_and_stream_world(spark, work, env, inputs=ROOT / "tests"), needs=gpu)
    return gate.finish()


def gpu_minimum():
    """Every renderer test that can reach an adapter must be counted, or a skip is a pass again."""
    return int(MATRIX["checks"]["gpu_render_tests_min"])


def gpu_reached(count):
    minimum = gpu_minimum()
    if count < minimum:
        raise ValueError(
            f"only {count} renderer tests reached a GPU adapter; at least {minimum} are required "
            f"(the checked-in baseline in release-matrix.toml). A skipped GPU test is not a pass."
        )
    return f"{count} renderer tests reached a GPU adapter (baseline {minimum})"


def test_gpu(cargo, jobs, env):
    strict = {**env, "SPARK_REQUIRE_GPU_TESTS": "1"}
    output = run(*cargo, "test", "--locked", "--release", "-p", "spark-render", "--lib", *jobs,
                 "--", "--show-output", env=strict, capture=True, timeout=BUILD_TIMEOUT)
    return gpu_reached(output.count(GPU_INIT))


def analysis_tool():
    """The pinned `luau-lsp` for this platform, downloaded once into target/tools."""
    spec = MATRIX["analysis_tools"]["luau-lsp"]
    name, _ = local_platform()
    entry = spec[name]
    version = spec["version"]
    dest = GATE_ROOT / "tools" / f"luau-lsp-{version}"
    dest.mkdir(parents=True, exist_ok=True)
    archive = dest / entry["asset"]
    # A cached executable's --version proves neither its platform nor its bytes.
    # Keep sharing the pinned downloads, not the extracted programs, across hosts.
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        staged = Path(tmp)
        download = archive
        if not archive.is_file():
            url = f"https://github.com/JohnnyMorganz/luau-lsp/releases/download/{version}/{entry['asset']}"
            # A download with no timeout can hang the gate forever; urlretrieve has none.
            download = staged / archive.name
            with urllib.request.urlopen(url, timeout=NET_TIMEOUT) as response, download.open("wb") as stream:
                shutil.copyfileobj(response, stream)
        digest = checksum(download)
        if digest != entry["sha256"]:
            raise ValueError(f"{download} checksum is {digest}, expected {entry['sha256']}; discard the bad cache and retry")
        if download != archive:
            download.replace(archive)
        with zipfile.ZipFile(archive) as bundle:
            bundle.extractall(staged)
        binary = "luau-lsp.exe" if WINDOWS else "luau-lsp"
        files = [path for path in staged.rglob("*") if path.is_file()]
        found = [path for path in files if path.name == binary]
        if len(found) != 1:
            raise ValueError(f"{archive.name} must contain exactly one {binary}")
        install = dest / name
        exe = install / found[0].relative_to(staged)
        for src in files:
            dst = install / src.relative_to(staged)
            if not dst.parent.resolve().is_relative_to(dest.resolve()):
                raise ValueError(f"{dst} is outside the pinned analyzer cache")
            dst.parent.mkdir(parents=True, exist_ok=True)
            executable = dst == exe and not WINDOWS
            if executable:
                src.chmod(0o755)
            if (dst.is_symlink() or not dst.is_file() or checksum(src) != checksum(dst)
                    or (executable and not os.access(dst, os.X_OK))):
                src.replace(dst)
    got = run(exe, "--version", capture=True).strip()
    if got != version:
        raise ValueError(f"luau-lsp is {got}, expected {version}")
    return exe


def msrv_targets():
    for package, manifest, features in (
        ("spark-cli", ROOT / "Cargo.toml", ()),
        ("spark-editor", ROOT / "crates/spark-editor/Cargo.toml", ("--features", "gui")),
    ):
        config = tomllib.loads(manifest.read_text(encoding="utf-8"))
        msrv = (config["workspace"] if package == "spark-cli" else config)["package"]["rust-version"]
        version = msrv if msrv.count(".") == 2 else f"{msrv}.0"
        yield package, msrv, version, features


def install_tools(jobs):
    for version in sorted({target[2] for target in msrv_targets()}):
        run("rustup", "toolchain", "install", version, "--profile", "minimal", "--no-self-update",
            timeout=NET_TIMEOUT * 5)
    for name, version in MATRIX["dependency_tools"].items():
        run("cargo", f"+{PIN}", "install", "--locked", name, "--version", version, "-j", jobs,
            timeout=BUILD_TIMEOUT)
    print(f"luau-lsp {MATRIX['analysis_tools']['luau-lsp']['version']}: {analysis_tool()}", flush=True)


def check_dependency_tool(cargo, name, env):
    tool = "cargo-" + name
    expected = MATRIX["dependency_tools"][tool]
    lock = file(product_root() / "Cargo.lock")
    # cargo-audit has no --locked. Without --file it can run cargo update
    # when the lockfile is missing. Check the actual plugin, not an install receipt.
    flags = (("--file", lock) if name == "audit" else
             ("--locked", "--config", file(product_root() / "deny.toml"), "check", "--hide-inclusion-graph",
              "advisories", "licenses", "bans", "sources"))
    hint = f"{tool} {expected} required; run tools/release.py --install-tools"
    try:
        reported = run(*cargo, name, "--version", capture=True, env=env, timeout=30)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise ValueError(f"{hint} ({error})") from error
    if name not in reported or reported.split()[-1:] != [expected]:
        raise ValueError(f"{hint} (got {reported!r})")
    run(*cargo, name, *flags, cwd=product_root(), env=env, timeout=NET_TIMEOUT)
    return f"{tool} {expected} checked Cargo.lock"


def check_msrv(package, version, features, jobs, env):
    # A previous msrv-cli/ or msrv-editor/ is not ours to delete. Only use
    # this invocation's directory and an already provisioned compiler.
    with tempfile.TemporaryDirectory(prefix="msrv-", dir=TARGET, ignore_cleanup_errors=True) as target:
        run("rustup", "run", version, "cargo", "check", "--locked", "-p", package, *features, *jobs,
            cwd=product_root(), env={**env, "CARGO_TARGET_DIR": target}, timeout=BUILD_TIMEOUT)


def workspace_result(output):
    results = re.findall(r"^test result: ok\. (\d+) passed; .*?(\d+) filtered out", output, re.MULTILINE)
    if any(int(filtered) for _, filtered in results):
        raise ValueError("workspace tests were filtered; the gate requires the full suite")
    passed = sum(int(count) for count, _ in results)
    if not passed:
        raise ValueError("no tests ran in the workspace")
    return f"{passed} tests passed"


def workspace_tests(cargo, jobs, env):
    """Run the debug tests with the strict GPU policy and count the tests that reached an adapter.

    SPARK_REQUIRE_GPU_TESTS turns a renderer test that cannot create a device into a failure, and
    the count is compared with the checked-in baseline. Before this the step returned a green
    string when every GPU test skipped, so a broken device path looked like a passing workspace.
    """
    strict = {**env, "SPARK_REQUIRE_GPU_TESTS": "1"}
    output = run(*cargo, "test", "--locked", "--workspace", *jobs, "--", "--show-output",
                 env=strict, capture=True, timeout=BUILD_TIMEOUT)
    detail = gpu_reached(output.count(GPU_INIT))
    return f"{workspace_result(output)}; {detail}"


def measurement_budgets(cargo, jobs, env):
    """Run the ignored measurement tests, which assert recorded budgets instead of printing numbers.

    The budgets live next to the measurement (comments record the machine, the measured value and
    the headroom). Running them only by hand made them documentation; the gate runs them.
    """
    ran = []
    targets = MATRIX.get("budgets", {}).get("target", [])
    if not targets:
        raise ValueError("no release budget tests are configured")
    for target in targets:
        label = f"{target['package']}/{target['test']}"
        # --test-threads=1: two benchmark tests running at once measure each other's CPU time.
        output = run(*cargo, "test", "--locked", "--release", "-p", target["package"],
                     "--test", target["test"], *jobs, "--", "--ignored", "--nocapture", "--test-threads=1",
                     env=env, capture=True, timeout=BUILD_TIMEOUT)
        match = re.search(r"(\d+) passed; (\d+) failed", output)
        if not match:
            raise ValueError(f"{label}: the test binary printed no result line, so nothing was measured")
        if int(match[2]):
            raise ValueError(f"{label}: {match[2]} budget test(s) failed\n{output[-1200:]}")
        if int(match[1]) == 0:
            raise ValueError(
                f"{label}: no measurement test ran; an empty --ignored run is not a pass. "
                f"A crashed or skipped binary looks like this too, so here is its tail:\n{output[-1200:]}"
            )
        print(output, flush=True)
        ran.append(f"{label} ({match[1]} budget{'s' if match[1] != '1' else ''})")
    return "; ".join(ran) + " within the budgets recorded in the tests"


def release_workspace_tests(cargo, jobs, env):
    """The release half of the suite, under the strict GPU policy.

    It does not re-count the GPU marker: a release build of the whole workspace prints it a number of times
    that depends on test scheduling and output truncation ('--show-output' interleaves test threads), and the
    dedicated release renderer step above already asserts the checked-in baseline. What this step proves is
    that the whole suite passes in release mode, which is where optimisations and overflow behave differently.
    """
    strict = {**env, "SPARK_REQUIRE_GPU_TESTS": "1"}
    if not isinstance(jobs, tuple) or len(jobs) != 2 or jobs[0] != "-j":
        raise ValueError("jobs must be the full (-j, count) pair, not a test filter")
    output = run(*cargo, "test", "--locked", "--release", "--workspace", *jobs, "--", "--show-output",
                 env=strict, capture=True, timeout=BUILD_TIMEOUT)
    return workspace_result(output) + " in release mode"


def bless_pack_golden():
    """Rewrite the committed packed-game golden from the release build. Manual; review the picture."""
    spark = file(RELEASE / ("spark" + SUFFIX))
    with artifact_workspace("spark pack golden ") as tmp:
        work = Path(tmp)
        # The same game folder NAME the end-to-end script uses: the template draws its title in the corner,
        # so a different name is a different picture (measured 0.17 % of pixels, mean error 0.0002).
        scene = work / "game-scene"
        run(spark, "new", scene, "--template", "scene", cwd=work, timeout=60)
        output = work / "build output"
        run(spark, "build", scene, "--out", output, cwd=work, timeout=180)
        elsewhere = work / "elsewhere"
        elsewhere.mkdir()
        packed = elsewhere / ("game-scene" + SUFFIX)
        shutil.copy2(file(output / packed.name), packed)
        screenshot = elsewhere / "packed.png"
        run(packed, "--headless", "--frames", MATRIX["checks"]["pack_frames"], "--screenshot", screenshot,
            cwd=elsewhere, timeout=120)
        PACK_GOLDEN.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(file(screenshot), PACK_GOLDEN)
    print(f"wrote {PACK_GOLDEN}; review the picture before committing it")
    return 0


def can_create_symlinks():
    """True when this host grants symlink creation, so the dist exclusion assertions can run for real.

    The check creates one probe link under the target directory and removes it again; a host without
    SeCreateSymbolicLinkPrivilege (or Developer Mode) answers False and the gate records that limit
    instead of letting a test print "skipped" and pass.
    """
    try:
        TARGET.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="symlink-check-", dir=TARGET) as folder:
            target = Path(folder) / "target.txt"
            target.write_bytes(b"probe")
            link = Path(folder) / "link"
            link.symlink_to(target)
            return link.read_bytes() == b"probe"
    except (OSError, NotImplementedError):
        return False


def development_checks(gate, cargo, jobs, env):
    gate.check("gate regressions", lambda: run(sys.executable, "-B", TOOLS / "test_verify.py", env=env, timeout=30))
    gate.check("budget validation", lambda: run(sys.executable, "-B", TOOLS / "test_gpu_budget.py", env=env, timeout=30))
    gate.check("format", lambda: run(*cargo, "fmt", "--all", "--check", env=env, timeout=LINT_TIMEOUT))
    gate.check("Clippy", lambda: run(*cargo, "clippy", "--locked", "--workspace", "--all-targets", *jobs,
                                     "--", "-D", "warnings", env=env, timeout=LINT_TIMEOUT))
    gate.check("debug workspace tests", lambda: workspace_tests(cargo, jobs, env))


def pin_files(files, kind):
    actual = names_and_bytes(sorted(files.items()))
    if actual != MATRIX.get("external_fixtures", {}).get(kind + "_sha256"):
        raise ValueError(f"{kind}: names or bytes differ from the reviewed inputs (SHA-256 {actual})")
    return actual


def private_inputs(args, gate):
    """Read an explicit manifest, not any PNG found next to the executable or in the checkout."""
    root = args.private_inputs
    for directory in (root, root / "goldens"):
        meta = directory.lstat()
        if not stat.S_ISDIR(meta.st_mode) or getattr(meta, "st_file_attributes", 0) & 0x400:
            raise ValueError("the private input directory must not be a link or reparse point")

    def regular(path):
        meta = path.lstat()
        if not stat.S_ISREG(meta.st_mode) or getattr(meta, "st_file_attributes", 0) & 0x400:
            raise ValueError(f"expected regular private input: {path.name}")

    def reviewed(path, digest, limit):
        regular(path)
        with path.open("rb") as stream:
            data = stream.read(limit + 1)
        if len(data) > limit or hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"unexpected private input size or SHA-256: {path.name}")
        return data

    regular(root / "scenarios.zip")
    raw = reviewed(root / "manifest.json", args.private_sha256, 64 * 1024)

    def unique_keys(pairs):
        values = dict(pairs)
        if len(values) != len(pairs):
            raise ValueError("duplicate key in private input manifest")
        return values

    try:
        manifest = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_keys)
    except RecursionError as error:
        raise ValueError("invalid private input manifest") from error
    if (not isinstance(manifest, dict) or type(manifest.get("format")) is not int or manifest["format"] != 1
            or not isinstance(manifest.get("scenario_zip_sha256"), str)
            or not re.fullmatch(r"[a-f0-9]{64}", manifest["scenario_zip_sha256"])
            or not isinstance(manifest.get("golden_reference"), str)
            or not re.fullmatch(r"[a-f0-9]{40}", manifest["golden_reference"])
            or not isinstance(manifest.get("extra_goldens"), dict) or not manifest["extra_goldens"]):
        raise ValueError("invalid private input manifest")
    for key in ("bench_sha256", "scenarios_sha256"):
        if manifest.get(key) != MATRIX["external_fixtures"][key]:
            raise ValueError(f"private manifest does not match the reviewed {key}")

    # Keep these OUT of tests/golden, the official matrix, and the second-machine kit.
    # Require a separate proof for each existing game and never override a committed baseline.
    goldens = {}
    projects = set(game_sources(ROOT / "examples"))
    remaining = 4 * 1024 * 1024
    for name, digest in manifest["extra_goldens"].items():
        if (not re.fullmatch(r"[a-z0-9][a-z0-9_-]*", name) or example_name(name) in MATRIX["goldens"]
                or example_name(name) not in projects):
            raise ValueError(f"unknown or already covered external golden project: {name}")
        filename = name + ".png"
        data = reviewed(root / "goldens" / filename, digest, remaining)
        if not data.startswith(b"\x89PNG\r\n\x1a\n"):
            raise ValueError(f"not a PNG: {filename}")
        remaining -= len(data)
        goldens[filename] = data
    gate.report.update(private_manifest_sha256=args.private_sha256,
                       external_golden_reference=manifest["golden_reference"],
                       external_goldens=manifest["extra_goldens"],
                       expected_scenario_zip_sha256=manifest["scenario_zip_sha256"])
    return root / "scenarios.zip", manifest["scenario_zip_sha256"], root / "bench", goldens


def external_inputs(args, gate, stage):
    """Validate all bytes before staging. Never extract a ZIP into the source or run Python from it."""
    limit = 4 * 1024 * 1024
    if getattr(args, "private_inputs", None):
        pack, expected, evaluator, goldens = private_inputs(args, gate)
    else:
        pack, expected, evaluator, goldens = args.scenario_pack, args.scenario_sha256, args.bench_dir, {}
    with pack.open("rb") as stream:
        raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise ValueError("the scenario ZIP is too large")
    gate.report["scenario_zip_sha256"] = hashlib.sha256(raw).hexdigest()
    if gate.report["scenario_zip_sha256"] != expected:
        raise ValueError("the scenario ZIP does not match its expected SHA-256")
    scripts = {}
    try:
        with zipfile.ZipFile(io.BytesIO(raw)) as archive:
            members = archive.infolist()
            if len(members) != MATRIX["external_fixtures"]["scenarios_count"] or sum(m.file_size for m in members) > limit:
                raise ValueError("wrong number or size of external scenarios")
            for entry in members:
                name = entry.filename
                if (name != entry.orig_filename or name in scripts or entry.flag_bits & 1
                        or entry.compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
                        or stat.S_IFMT(entry.external_attr >> 16) not in (0, stat.S_IFREG)
                        or not re.fullmatch(r"examples/(?:[a-z0-9-]+/)+tests/[a-z0-9_-]+\.luau", name)):
                    raise ValueError("expected unique, regular examples/<game>/tests/<name>.luau files only")
                scripts[name] = archive.read(entry)
    except (zipfile.BadZipFile, RuntimeError, EOFError, zlib.error) as error:
        raise ValueError(f"invalid scenario ZIP: {error}") from error
    gate.report["scenarios_sha256"] = pin_files(scripts, "scenarios")

    # The runner and task commands are executable code, not just data. Keep the
    # verified bytes in memory and never import, run or re-read the caller's tree.
    bench = {}
    remaining = limit
    pending = [evaluator]
    while pending:
        path = pending.pop()
        meta = path.lstat()
        if stat.S_ISLNK(meta.st_mode) or getattr(meta, "st_file_attributes", 0) & 0x400:
            raise ValueError("external evaluator files must not be links or reparse points")
        if stat.S_ISDIR(meta.st_mode):
            pending.extend(p for p in path.iterdir() if p.name != "__pycache__"
                           and (path != evaluator or p.name in ("bench.py", "README.md", "tasks", "tests")))
            continue
        if not stat.S_ISREG(meta.st_mode):
            raise ValueError("expected only regular evaluator files")
        with path.open("rb") as stream:
            data = stream.read(remaining + 1)
        remaining -= len(data)
        if remaining < 0:
            raise ValueError("external evaluator is too large")
        bench[path.relative_to(evaluator).as_posix()] = data
    gate.report["bench_sha256"] = pin_files(bench, "bench")

    # Verify the original archive paths above, then remap names only in the private copy.
    staged_scripts = {}
    for name, data in scripts.items():
        relative, filename = name.removeprefix("examples/").rsplit("/tests/", 1)
        project = example_name(relative)
        # Pins refer to the original ZIP; controls now live outside the public catalog.
        roots = [root for root in ("examples", "tests/fixtures/games") if (ROOT / root / project).is_dir()]
        if len(roots) != 1:
            raise ValueError(f"missing or ambiguous scenario owner: {project}")
        destination = f"{roots[0]}/{project}/tests/{filename}"
        if destination in staged_scripts or (ROOT / "tests/scenarios" / project_slot(project) / filename).exists():
            raise ValueError(f"duplicate scenario destination: {destination}")
        staged_scripts[destination] = data
    shutil.copytree(ROOT / "examples", stage / "examples", symlinks=True)
    for directory in ("tests/fixtures/games", "tests/scenarios"):
        if (ROOT / directory).is_dir():
            shutil.copytree(ROOT / directory, stage / directory, symlinks=True)
    for parent, files in ((stage, staged_scripts), (stage / "tools/bench", bench), (stage / "goldens", goldens)):
        for name, data in files.items():
            path = parent / name
            if not path.parent.resolve().is_relative_to(parent.resolve()):
                raise ValueError("fixture path leaves the private staging directory")
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as stream:
                stream.write(data)
    summary = f"{len(scripts)} scenarios and {len(bench)} evaluator files, both trees matched"
    return summary + (f"; {len(goldens)} additional external goldens" if goldens else "")


def verify(args):
    private = getattr(args, "private_inputs", None) is not None
    external = private or getattr(args, "scenario_pack", None) is not None
    public = getattr(args, "public", False)
    mode = "desktop-external" if external else "desktop"
    if public:
        mode = "quick-public" if args.quick else "desktop-public"
    # Even a public quick check runs from HEAD: an untracked local suite must
    # neither turn a clean-source failure green nor change the public count.
    if (args.snapshot or public) and not (ROOT / SNAPSHOT).is_file():
        # A failed export must not leave the previous successful release report
        # in the output directory. The child replaces this only
        # after it starts inside the exported tree.
        pending = Gate(mode)
        pending.report["source"] = "snapshot export pending"
        pending.save()
        sha = pending.report["sha"]
        with snapshot_root(sha) as dest:
            print(f"== snapshot of {sha[:12]} at {dest}", flush=True)
            env = {**os.environ, "CARGO_TARGET_DIR": str(TARGET / "gate-build" / sha[:16]),
                   "SPARK_GATE_ROOT": str(TARGET), "SPARK_GATE_DIGEST": source_digest(dest)}
            cmd = [sys.executable, "-B", str(dest / "tools/verify.py"), "--jobs", str(args.jobs)]
            if getattr(args, "windows_graphics", False):
                cmd.append("--windows-graphics")
            if public:
                cmd.extend(["--public", "--quick" if args.quick else "--snapshot"])
            elif private:
                cmd.extend(["--snapshot", "--private-inputs", str(args.private_inputs.absolute()),
                            "--private-sha256", args.private_sha256])
            elif external:
                cmd.extend(["--snapshot", "--scenario-pack", str(args.scenario_pack.absolute()),
                            "--scenario-sha256", args.scenario_sha256, "--bench-dir", str(args.bench_dir.absolute())])
            elif getattr(args, "windows_graphics", False):
                cmd.append("--snapshot")
            return subprocess.run(cmd, cwd=dest, env=env, check=False).returncode
    gate = Gate("quick" if args.quick and not public else mode)
    if external:
        gate.report.update(source="committed product + pinned qualification overlay + external fixtures", self_contained=False)
        if private:
            gate.report["expected_private_manifest_sha256"] = args.private_sha256
        else:
            gate.report["expected_scenario_zip_sha256"] = args.scenario_sha256
    # Replace an older success before doing slow work. An interrupted run must
    # remain incomplete, including if the very first check never returns.
    gate.save()
    if external:
        with tempfile.TemporaryDirectory(prefix="spark-private-gate-") as tmp:
            stage = Path(tmp)
            if not gate.check("pinned external fixtures", lambda: external_inputs(args, gate, stage)):
                return gate.finish()
            return verify_candidate(args, gate, stage)
    return verify_candidate(args, gate, ROOT)


def evaluator_inputs(fixtures):
    evaluator = fixtures / "tools/bench"
    required = ("bench.py", "tasks/09-app-main-menu-start/reference/main.luau")
    missing = [item for item in required if not (evaluator / item).is_file()]
    if missing:
        raise ValueError("agent evaluator inputs missing: " + ", ".join(missing)
                         + "; the private fixture mode is separate from release acceptance (docs/dev/RELEASING.md)")


def check_evaluator(gate, fixtures, isolated, spark, work, installed):
    bench = fixtures / "tools/bench/bench.py"
    bench_env = isolated
    if fixtures != ROOT:
        bench_env = {k: v for k, v in isolated.items() if not k.upper().startswith("PYTHON")}
        bench_env.update(PYTHONSAFEPATH="1", PYTHONNOUSERSITE="1", PYTHONDONTWRITEBYTECODE="1")
        if WINDOWS:
            bench_env["PYTHON_MANAGER_AUTOMATIC_INSTALL"] = "false"
    gate.check("independent agent evaluator regressions",
               lambda: run(sys.executable, "-B", bench, "selftest", "--bin", spark, "--runs", work / "bench",
                           cwd=work, env=bench_env, timeout=120, capture=True), needs=installed)
    gate.check("agent benchmark gamepad contract",
               lambda: run(sys.executable, "-B", bench, "score", "--task", "9", "--bin", spark,
                           "--workspace", bench.parent / "tasks/09-app-main-menu-start/reference",
                           "--runs", work / "bench", "--out", "-", cwd=work, env=bench_env, timeout=120,
                           capture=True), needs=installed)


def build_archive(gate, cargo, jobs, env):
    """Build the exact pair sequentially. Even local previews must stamp both binaries with the same revision."""
    check_product()
    release_env = {**env, "SPARK_BUILD_REVISION": gate.report["sha"], "CARGO_TARGET_DIR": str(PRODUCT_TARGET)}
    built_cli = gate.check("locked release CLI", lambda: run(*cargo, "build", "--locked", "--release", "-p", "spark-cli", *jobs,
                                                             cwd=product_root(), env=release_env, timeout=BUILD_TIMEOUT))
    built_editor = gate.check("locked release GUI editor", lambda: run(*cargo, "build", "--locked", "--release", "-p", "spark-editor",
                                                                     "--features", "gui", *jobs, cwd=product_root(), env=release_env, timeout=BUILD_TIMEOUT))
    archive = gate.dist / local_platform()[1]["archive"]
    archive.parent.mkdir(parents=True, exist_ok=True)
    archive.unlink(missing_ok=True)
    archive.with_name(archive.name + ".sha256").unlink(missing_ok=True)
    unchanged = gate.check("unmodified product source after compilation", check_product, needs=built_cli and built_editor)
    packaged = gate.check("release archive", lambda: make_archive(archive, gate.report["sha"]), needs=unchanged)
    return archive, packaged


def verify_candidate(args, gate, fixtures):
    # CARGO_PROFILE_DEV_DEBUG=0 and the job count keep rust-lld inside this machine's memory: the
    # CEO gate audit reproduced os error 1455 (out of memory) with debug info at -j 4.
    env = {
        **os.environ,
        "CARGO_INCREMENTAL": "0",
        "CARGO_TARGET_DIR": str(TARGET),
        "CARGO_PROFILE_DEV_DEBUG": "0",
        "PYTHONDONTWRITEBYTECODE": "1",
        "CI": CI,
    }
    env.pop("SPARK_BLESS", None)
    cargo = ("cargo", f"+{PIN}")
    jobs = ("-j", str(args.jobs))
    sha = gate.report["sha"]
    public = gate.report["mode"] in PUBLIC_MODES
    graphics = getattr(args, "windows_graphics", False)
    primary = "vulkan" if graphics else unix_snapshot_backend(args.quick)
    if primary:
        gate.report["golden_backends"] = [primary, "dx12"] if graphics else [primary]
        env["WGPU_BACKEND"] = primary
    ready = True
    # The dist safety test can only prove the symlink exclusions where the host allows creating links.
    symlinks = can_create_symlinks()
    if symlinks:
        env["SPARK_REQUIRE_SYMLINKS"] = "1"
    if not args.quick or public or os.environ.get("SPARK_PRODUCT_ROOT"):
        ready = gate.check("clean checkout", lambda: clean(sha))
        if not ready:
            return gate.finish()
    if public:
        if not gate.check("public example and golden catalog", check_catalog):
            return gate.finish()
        gate.check("private acceptance", None, needs="public preview only; not release evidence", required=False)
    if not args.quick:
        if not gate.check("native platform", lambda: local_platform()[0]):
            return gate.finish()
        if not public:
            catalog = gate.check("example and golden catalog", lambda: check_catalog(fixtures / "examples"))
            if not catalog:
                return gate.finish()
            if fixtures != ROOT and not gate.check("agent evaluator inputs", lambda: evaluator_inputs(fixtures)):
                return gate.finish()
        if not symlinks:
            gate.check("symlink privilege", lambda: "this host cannot create symlinks: the dist exclusions "
                                                    "ran on a link-free tree (AUDIT SYMLINK-01)",
                       needs="desktop host", required=False)
    if args.quick:
        if not public and not gate.check("example and golden catalog", check_catalog):
            return gate.finish()
        development_checks(gate, cargo, jobs, env)
        if public or os.environ.get("SPARK_PRODUCT_ROOT"):
            gate.check("checkout unchanged", lambda: clean(sha))
        gate.check("-Quick scope", lambda: "-Quick is catalog, gate regressions, format, Clippy, and the "
                                          "debug workspace tests; desktop release steps did not run",
                   needs="quick development mode", required=False)
        return gate.finish()

    for name in ("audit", "deny"):
        gate.check(f"dependency/{name}", lambda: check_dependency_tool(cargo, name, env))
    for package, msrv, version, features in msrv_targets():
        gate.check(f"MSRV/{package}/{msrv}", lambda: check_msrv(package, version, features, jobs, env))
    archive, packaged = build_archive(gate, cargo, jobs, env)
    with artifact_workspace("spark desktop gate ") as tmp:
        work = Path(tmp)
        install = work / "installed Spark"
        spark, editor = (install / name for name in FILES[:2])
        isolated = {}
        def isolate():
            isolated.update(artifact_env(work))
        isolated_ok = gate.check("artifact environment without Rust on PATH", isolate)
        installed = gate.check("install release archive", lambda: install_archive(archive, install, work, isolated),
                               needs=packaged and isolated_ok)
        gate.check("portable install verification kit", lambda: make_install_kit(archive, gate), needs=installed)
        gate.check("installed CLI and editor build identity", lambda: check_build_identity(spark, editor, work, isolated, sha),
                   needs=installed)
        analyzer = {}

        def pinned_analyzer():
            analyzer["path"] = analysis_tool()
            return str(analyzer["path"])

        analyzer_ok = gate.check("pinned type analyzer", pinned_analyzer, needs=installed)
        gate.check(
            "type checking end to end",
            lambda: run(sys.executable, "-B", TOOLS / "e2e/typecheck.py", spark, work, analyzer["path"],
                        cwd=work, env=isolated, timeout=180, capture=True),
            needs=analyzer_ok,
        )
        gate.check("preview self-update refusal", lambda: check_preview_update(spark, work, isolated, archive), needs=installed)
        secondary = None
        if primary:
            isolated["WGPU_BACKEND"] = primary
        native = primary is not None or (ROOT / SNAPSHOT).is_file()
        gpu = gate.check("GPU adapter", lambda: probe_gpu(spark, work, isolated, gate, primary, require_native=native),
                         needs=installed)
        if graphics:
            dx12 = {**isolated, "WGPU_BACKEND": "dx12"}
            dx12_ready = gate.check("DX12 GPU adapter",
                                    lambda: probe_gpu(spark, work, dx12, gate, "dx12", require_native=True), needs=installed)
            secondary = (dx12, dx12_ready)
        gate.check("locked package checkout and recovery",
                   lambda: run(sys.executable, "-B", TOOLS / "e2e/packages.py", spark,
                               shutil.which("git") or "git", work, cwd=work, env=isolated, timeout=150, capture=True),
                   needs=installed and gpu)
        gate.check("required GPU renderer tests", lambda: test_gpu(cargo, jobs, env), needs=gpu)
        # Pass the whole jobs tuple: passing jobs[1] (the string "2") made the splat send "2" to cargo as a test-name
        # FILTER, so every budget test was filtered out and the step read "running 0 tests, 16 filtered out".
        gate.check("measurement budgets", lambda: measurement_budgets(cargo, jobs, env))
        gate.check("point light contact shadows", lambda: local_contact_probe(spark, work, isolated), needs=installed and gpu)
        scene = check_templates(spark, work, isolated, gate, installed)
        check_examples(spark, work, isolated, gate, installed, gpu, fixtures / "examples", secondary)
        game_ready = (scene / "game.toml").is_file()
        gate.check("installed editor opens and renders a project",
                   lambda: run(editor, "--smoke", scene, cwd=work, env=isolated, timeout=120), needs=installed and game_ready)
        gate.check("export and run installed-CLI pack", lambda: pack_and_launch(spark, scene, work, isolated),
                   needs=installed and game_ready and gpu)
        gate.check("packed game saves across processes", lambda: pack_and_restart_save_demo(spark, work, isolated),
                   needs=installed and gpu)
        gate.check("packed game streams world cells", lambda: pack_and_stream_world(spark, work, isolated),
                   needs=installed and gpu)

        def cli_end_to_end():
            shell = find_shell()
            # Use this gate's Python, not a WindowsApps alias. Keep Git's POSIX utilities
            # while retaining the isolated profile and a PATH free of the Rust toolchain.
            shell_env = {**isolated, "PYTHON": Path(sys.executable).as_posix(), "PYTHONDONTWRITEBYTECODE": "1"}
            if WINDOWS:
                root = shell.parent.parent
                shell_env["PATH"] = os.pathsep.join([str(root / "usr/bin"), str(root / "bin"), isolated["PATH"]])
            run(shell, (TOOLS / "e2e/e2e.sh").as_posix(), spark.as_posix(), cwd=work, env=shell_env, timeout=300)

        gate.check("CLI and MCP end to end", cli_end_to_end, needs=installed and gpu)
        gate.check("MCP answers a long tool without blocking the next one",
                   lambda: run(sys.executable, "-B", TOOLS / "e2e/mcp_parallel.py", spark.as_posix(),
                               cwd=work, env=isolated, timeout=180, capture=True),
                   needs=installed and gpu)
        if fixtures != ROOT:
            check_evaluator(gate, fixtures, isolated, spark, work, installed)
    gate.check("release workspace tests", lambda: release_workspace_tests(cargo, jobs, env))
    development_checks(gate, cargo, jobs, env)
    gate.check("checkout unchanged", lambda: clean(sha))
    return gate.finish()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--quick", action="store_true")
    mode.add_argument("--matrix", action="store_true", help="print the desktop target matrix")
    mode.add_argument("--export-acceptance", type=Path, metavar="FILE", help="export the pinned offline check kit")
    mode.add_argument("--install-tools", action="store_true", help="install MSRV toolchains, dependency checkers and luau-lsp")
    mode.add_argument("--check-archive", type=Path, help="test an archive on a second desktop from its trusted install-check kit")
    mode.add_argument("--snapshot", action="store_true",
                      help="export HEAD and run the full gate there: a shared working tree is not release evidence")
    mode.add_argument("--bless-pack-golden", action="store_true",
                      help="rewrite the packed-game golden from the release build (review the picture)")
    parser.add_argument("--jobs", type=int, default=None, help="parallel cargo jobs (default: memory-aware)")
    parser.add_argument("--windows-graphics", action="store_true",
                        help="require Vulkan and DX12 adapters and compare every golden on both (Windows snapshot)")
    parser.add_argument("--public", action="store_true",
                        help="public preview of exported HEAD with --quick or --snapshot; not release acceptance")
    parser.add_argument("--scenario-pack", type=Path, help="private scenario ZIP for extended snapshot checks only")
    parser.add_argument("--scenario-sha256", type=str.lower, help="expected SHA-256 of that ZIP")
    parser.add_argument("--bench-dir", type=Path, help="reviewed external evaluator directory (executes pinned Python)")
    parser.add_argument("--private-inputs", type=Path, help="reviewed external scenario, evaluator and golden directory")
    parser.add_argument("--private-sha256", type=str.lower, help="trusted SHA-256 of that directory's manifest.json")
    args = parser.parse_args()
    legacy = any(v is not None for v in (args.scenario_pack, args.scenario_sha256, args.bench_dir))
    if args.windows_graphics and not (WINDOWS and args.snapshot):
        parser.error("--windows-graphics requires --snapshot on Windows")
    if args.public and (not (args.quick or args.snapshot) or legacy
                        or args.private_inputs is not None or args.private_sha256 is not None):
        parser.error("--public requires --quick or --snapshot and cannot load external fixtures")
    if args.private_inputs is not None or args.private_sha256 is not None:
        if (legacy or not args.snapshot or not args.private_inputs
                or not re.fullmatch(r"[a-f0-9]{64}", args.private_sha256 or "")):
            parser.error("use --snapshot --private-inputs DIR --private-sha256 SHA256 without other fixture flags")
    elif legacy:
        if (not args.snapshot or not args.scenario_pack or not args.bench_dir
                or not re.fullmatch(r"[a-f0-9]{64}", args.scenario_sha256 or "")):
            parser.error("external verification requires --snapshot --scenario-pack ZIP --scenario-sha256 SHA256 --bench-dir DIR")
    if args.check_archive:
        try:
            return install_smoke(args.check_archive)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            parser.error(str(error))
    if ROOT == TOOLS.parent and (not (ROOT / SNAPSHOT).is_file() or not os.environ.get("SPARK_PRODUCT_ROOT")):
        parser.error("source verification requires the paired product and qualification snapshots (tools/release.py)")
    if args.jobs is None:
        args.jobs = default_jobs()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    if args.matrix:
        print(json.dumps({"include": [dict(name=name, **info) for name, info in MATRIX["platform"].items()]}))
        return 0
    if args.export_acceptance:
        try:
            data = acceptance_bytes(MATRIX["acceptance"])
            acceptance_files(data, MATRIX["acceptance"])
            with args.export_acceptance.open("xb") as stream:
                stream.write(data)
            print(f"{MATRIX['acceptance']['sha256']}  {args.export_acceptance}")
            return 0
        except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile) as error:
            parser.error(str(error))
    if args.install_tools:
        install_tools(args.jobs)
        return 0
    if args.bless_pack_golden:
        return bless_pack_golden()
    try:
        return verify(args)
    except (ValueError, zipfile.BadZipFile, tarfile.TarError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())

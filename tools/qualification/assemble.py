"""Reconstruct a pinned desktop QA overlay. This program never writes into the source checkout."""
import difflib
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile


BRIDGE = "tools/qualification/"
LIMIT = 32 * 1024 * 1024


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(obj):
    return json.dumps(obj, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


def checked(name):
    parts = name.split("/")
    if (not re.fullmatch(r"[a-zA-Z0-9_./-]+", name)
            or any(not part or part.endswith(".") or part.casefold() in {".git", ".gate-snapshot"}
                   or re.fullmatch(r"(?i)(?:aux|con|prn|nul|com[0-9]|lpt[0-9])(?:\..*)?", part)
                   for part in parts)):
        raise ValueError(f"unsafe source path: {name}")
    return name


def git(root, *args, data=None):
    """Object reads only; a partial clone cannot silently turn a release check into a fetch."""
    env = {**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": "", "GIT_OPTIONAL_LOCKS": "0",
           "GIT_TERMINAL_PROMPT": "0"}
    task = subprocess.run(["git", "--no-replace-objects", *args], input=data, capture_output=True,
                          timeout=90, cwd=root, env=env)
    if task.returncode:
        raise ValueError(f"Git {args[0]} failed: use a local clone with the pinned history or set SPARK_QA_KIT")
    return task.stdout


def tree(root, oid):
    result, seen = {}, set()
    for record in git(root, "ls-tree", "-r", "-z", oid).split(b"\0"):
        if not record:
            continue
        attributes, path = record.split(b"\t", 1)
        mode, kind, blob = attributes.split()
        name = checked(path.decode("utf-8"))
        if mode != b"100644" or kind != b"blob" or name.casefold() in seen:
            raise ValueError(f"expected a unique regular file: {name}")
        seen.add(name.casefold())
        result[name] = blob
    return result


def read_files(root, index):
    """Read Git blobs, not checkout-dependent line endings or filters."""
    names = sorted(index)
    payload = git(root, "cat-file", "--batch", data=b"".join(index[name] + b"\n" for name in names))
    if len(payload) > LIMIT * 2:
        raise ValueError("unexpected source size")
    stream = io.BytesIO(payload)
    result = {}
    for name in names:
        oid, kind, size = stream.readline().split()
        raw = stream.read(int(size))
        if (kind != b"blob" or index[name] != oid or stream.read(1) != b"\n"
                or hashlib.sha1(b"blob " + size + b"\0" + raw).hexdigest().encode() != oid):
            raise ValueError(f"Git blob mismatch: {name}")
        result[name] = raw
    return result


def delta(source, restored):
    """Store only omitted lines plus both file digests, not copies of whole product files."""
    a, b = [item.decode("utf-8").splitlines(keepends=True) for item in (source, restored)]
    edits = [[i, end, "".join(b[j:last])] for tag, i, end, j, last
             in difflib.SequenceMatcher(None, a, b).get_opcodes() if tag != "equal"]
    return {"source": digest(source), "restored": digest(restored), "edits": edits}


def reconstruct(root, pin):
    rich = tree(root, pin["tested_tree"])
    clean = tree(root, pin["split_tree"])
    controls = tree(root, pin["controls_tree"])
    updates = tree(root, pin["replacements_tree"])
    prefix = "tools/replacements/"
    # Resolve replacement IDs before any control bytes are read. An old asset is never packed
    # or staged. The only new file is the source of the synthetic motion probe.
    if updates.keys() - controls.keys() != {"fixtures/generate_probe_rig.py"} or updates != {
            name[len(prefix):]: oid for name, oid in rich.items() if name.startswith(prefix)}:
        raise ValueError("the reviewed control replacement set is missing or inconsistent")
    controls.update(updates)
    changed = {n for n in rich.keys() & clean.keys() if rich[n] != clean[n]}
    removed = rich.keys() - clean.keys()
    if clean.keys() - rich.keys() != {BRIDGE + "assemble.py", BRIDGE + "desktop.py"}:
        raise ValueError("unexpected production additions in test split")
    if any(not (n.endswith(".rs") or Path(n).name in {"Cargo.lock", "Cargo.toml"}) for n in changed):
        raise ValueError("the test split contains non-source changes")
    before = read_files(root, {n: rich[n] for n in changed})
    after = read_files(root, {n: clean[n] for n in changed})
    entries = {"changes.json": encode({n: delta(after[n], before[n]) for n in sorted(changed)})}
    only = {"files/" + n: rich[n] for n in removed if not n.startswith(prefix)}
    only.update({"files/tests/" + n: oid for n, oid in controls.items()})
    only["files/tools/verify.py"] = clean[BRIDGE + "desktop.py"]
    only["entry.py"] = clean[BRIDGE + "assemble.py"]
    entries.update(read_files(root, only))
    return pack(entries)


def pack(entries):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w") as archive:
        for name, body in sorted(entries.items()):
            info = zipfile.ZipInfo(checked(name))
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            archive.writestr(info, body)
    return stream.getvalue()


def restored_file(name, source, record):
    if digest(source) != record["source"]:
        raise ValueError(f"{name}: production source changed; review and repin its QA delta")
    lines = source.decode("utf-8").splitlines(keepends=True)
    cursor, parts = 0, []
    for start, stop, addition in record["edits"]:
        if not cursor <= start <= stop <= len(lines):
            raise ValueError(f"{name}: invalid QA range")
        parts.extend(lines[cursor:start])
        parts.append(addition)
        cursor = stop
    parts.extend(lines[cursor:])
    raw = "".join(parts).encode("utf-8")
    if digest(raw) != record["restored"]:
        raise ValueError(f"{name}: reconstructed QA source hash mismatch")
    return raw


def merge(source, data, pin):
    """Verify all paths and both sides of each edit before creating the first file."""
    if len(data) != pin["bytes"] or len(data) > LIMIT or digest(data) != pin["sha256"]:
        raise ValueError("qualification kit size or SHA-256 mismatch; cannot continue")
    restored = dict(source)
    seen = {name.casefold() for name in source}
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        names = set()
        budget = LIMIT
        for item in archive.infolist():
            name = checked(item.filename)
            budget -= item.file_size
            if (item.orig_filename != name or name.casefold() in names
                    or not stat.S_ISREG(item.external_attr >> 16) or item.external_attr & 0x400
                    or item.compress_type != zipfile.ZIP_STORED or item.compress_size != item.file_size
                    or budget < 0):
                raise ValueError(f"invalid qualification entry: {name}")
            names.add(name.casefold())
            if name in {"entry.py", "changes.json"}:
                continue
            path = name.removeprefix("files/")
            if path == name or path.casefold() in seen:
                raise ValueError(f"unexpected or conflicting QA file: {name}")
            seen.add(path.casefold())
            restored[path] = archive.read(item)
        if digest(archive.read("entry.py")) != pin["entry_sha256"]:
            raise ValueError("unexpected kit entry point")
        changes = json.loads(archive.read("changes.json"))
        for name, record in changes.items():
            if checked(name) not in source:
                raise ValueError(f"missing production source: {name}")
            restored[name] = restored_file(name, source[name], record)
    return restored


def write_tree(dest, files):
    dest.mkdir()
    for name, data in files.items():
        path = dest / checked(name)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as stream:
            stream.write(data)


def source_digest(files):
    result = hashlib.sha256()
    for name, data in sorted(files.items()):
        result.update(name.encode("utf-8") + b"\0")
        result.update(hashlib.sha256(data).digest())
    return result.hexdigest()


def propose(root, sha, files, pin, data, args):
    """Produce a review, not an accepted pin. Never write into a source or QA directory."""
    if len(args) != 3:
        raise ValueError("usage: --propose-kit EXPORTED_WORKSPACE NEW_REVIEW_DIRECTORY")
    qa, out = (Path(arg).resolve() for arg in args[1:])
    if (qa.is_relative_to(root) or root.is_relative_to(qa) or out.is_relative_to(root)
            or out.is_relative_to(qa) or out.exists() or not out.parent.is_dir()):
        raise ValueError("the QA input and new review directory must be separate, outside the checkout")

    def reviewed(name):
        path = qa / checked(name)
        if path.resolve() != path or not path.is_file() or path.stat().st_size > LIMIT:
            raise ValueError(f"expected a regular file in the exported workspace: {name}")
        return path.read_bytes()

    receipt = json.loads(reviewed(".spark-qualification.json"))
    base = receipt["source"]
    if (receipt["release_evidence"] is not False or receipt["kit"] != pin["sha256"]
            or not re.fullmatch("[0-9a-f]{40}", base)):
        raise ValueError("the manual workspace was not exported with the current pin")
    git(root, "merge-base", "--is-ancestor", base, sha)
    old = read_files(root, tree(root, base))
    baseline = merge(old, data, pin)
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        entries = {name: archive.read(name) for name in archive.namelist()}
    records = json.loads(entries["changes.json"])
    report = [f"Base product: {base}\nReviewed product: {sha}\nPrevious kit: {pin['sha256']}\n"]
    proposed = {}
    for name in sorted(baseline.keys() - old.keys()):
        if reviewed(name) != baseline[name]:
            raise ValueError(f"{name}: standalone controls require a separate reviewed fixture update")
    for name, previous in records.items():
        new = files[name]
        draft = reviewed(name)
        if old[name] == new and baseline[name] == draft:
            continue
        if baseline[name] == draft:
            raise ValueError(f"{name}: also mirror the product edits in the QA workspace")
        record = delta(new, draft)

        def omitted(source, changes):
            lines = source.decode("utf-8").splitlines(keepends=True)
            return [lines[start:end] for start, end, _ in changes["edits"] if end > start]

        if not record["edits"] or omitted(old[name], previous) != omitted(new, record):
            raise ValueError(f"{name}: cannot discard product lines or remove its entire QA delta")
        proposed[name] = draft
        records[name] = record
        for label, before, after in (("product", old[name], new), ("QA", baseline[name], draft)):
            report.extend(difflib.unified_diff(
                before.decode("utf-8").splitlines(True), after.decode("utf-8").splitlines(True),
                f"a/{label}/{name}", f"b/{label}/{name}"))
    if not proposed:
        raise ValueError("no edits to covered QA sources; no replacement kit needed")
    entries["changes.json"] = encode(records)
    candidate = pack(entries)
    updated = {**pin, "sha256": digest(candidate), "bytes": len(candidate), "portable_only": "required"}
    result = merge(files, candidate, updated)
    if any(result[name] != body for name, body in proposed.items()):
        raise ValueError("could not reproduce the proposed QA files")
    source = files["tools/release.py"].decode("utf-8")
    start = source.index("\nPIN = ") + len("\nPIN = ")
    value, end = json.JSONDecoder().raw_decode(source, start)
    if value != pin:
        raise ValueError("the committed launcher does not match the previous kit")
    launcher = source[:start] + json.dumps(updated, indent=4) + source[end:]
    report.append(f"\nProposed external kit: {updated['sha256']}\nNot release evidence.\n")
    write_tree(out, {"release.py": launcher.encode("utf-8"), "spark-qa.zip": candidate,
                     "review.diff": "".join(report).encode("utf-8")})
    print(f"Review {out} before adopting its external ZIP and launcher. No source was changed.")
    return 0


def run(root, pin, supplied, args):
    data = supplied.read_bytes() if supplied.is_file() else reconstruct(root, pin)
    if len(data) != pin["bytes"] or digest(data) != pin["sha256"]:
        raise ValueError("qualification kit size or SHA-256 mismatch; use the matching offline kit")
    if args and args[0] == "--export-kit":
        if len(args) != 2:
            raise ValueError("usage: --export-kit FILE.zip")
        with Path(args[1]).open("xb") as stream:
            stream.write(data)
        print(f"{pin['sha256']}  {args[1]}")
        return 0
    sha = git(root, "rev-parse", "--verify", "HEAD^{commit}").decode().strip()
    if git(root, "status", "--porcelain", "--untracked-files=no"):
        raise ValueError("tracked files differ from HEAD; commit the intended source before qualification")
    files = read_files(root, tree(root, sha))
    if any(n.startswith(("tests/", "fuzz/", BRIDGE)) or "/tests/" in n for n in files):
        raise ValueError("unexpected internal tests in product checkout")
    if args and args[0] == "--propose-kit":
        return propose(root, sha, files, pin, data, args)
    combined = merge(files, data, pin)
    with tempfile.TemporaryDirectory(prefix="spark-qa-") as work:
        product, qa = Path(work) / "product", Path(work) / "qualification"
        write_tree(product, files)
        write_tree(qa, combined)
        (qa / ".gate-snapshot").write_text(sha + "\n", encoding="ascii")
        out = Path(os.environ.get("CARGO_TARGET_DIR", root / "target")).resolve()
        target = out / "gate-build" / sha[:16]
        env = {**os.environ, "SPARK_PRODUCT_ROOT": str(product), "SPARK_PRODUCT_DIGEST": source_digest(files),
               "SPARK_GATE_DIGEST": source_digest(combined), "SPARK_QUALIFICATION_DIGEST": pin["sha256"],
               "CARGO_TARGET_DIR": str(target / "checks"), "SPARK_PRODUCT_TARGET": str(target / "product"),
               "SPARK_GATE_ROOT": str(out), "PYTHONDONTWRITEBYTECODE": "1", "PYTHONNOUSERSITE": "1"}
        for name in ("SPARK_BLESS", "SPARK_ACCEPTANCE_KIT", "SPARK_QA_KIT", "PYTHONPATH", "PYTHONHOME",
                     "GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_OBJECT_DIRECTORY"):
            env.pop(name, None)
        os.environ.clear()
        os.environ.update(env)
        sys.path.insert(0, str(qa / "tools"))
        import verify
        verify.clean(sha)
        print(f"Product {sha} ({len(files)} files); verified external overlay: {verify.check_catalog()}", flush=True)
        if args == ["--catalog"]:
            return 0
        if args and args[0] == "--export-workspace":
            if len(args) != 2:
                raise ValueError("use --export-workspace NEW_DIRECTORY outside the source checkout")
            folder = Path(args[1]).absolute()
            dest = folder.resolve()
            if (folder.exists() or folder.is_symlink() or folder.is_relative_to(root)
                    or dest.is_relative_to(root) or not dest.parent.is_dir()):
                raise ValueError("manual QA export needs a new directory outside the source checkout")
            write_tree(dest, combined)
            receipt = {"source": sha, "kit": pin["sha256"], "release_evidence": False}
            (dest / ".spark-qualification.json").write_bytes(encode(receipt))
            print(f"Manual QA copy: {dest} (not release evidence)")
            return 0
        if not args:
            args = ["--quick"]
        command = "verify.py"
        if args[0] == "--playcheck":
            command, args = "playcheck.py", args[1:]
            if args and not args[0].startswith("-"):
                args[0] = str(Path(args[0]).resolve())
        for option in ("--private-inputs", "--scenario-pack", "--bench-dir"):
            if option in args and args.index(option) + 1 < len(args):
                index = args.index(option) + 1
                args[index] = str(Path(args[index]).resolve())
        status = subprocess.run([sys.executable, "-B", qa / "tools" / command, *args], cwd=qa, env=env).returncode
        verify.clean(sha)
        return status


if __name__ == "__main__":
    try:
        sys.exit(run(Path(sys.argv[1]), json.loads(sys.argv[2]), Path(sys.argv[3]), sys.argv[4:]))
    except (OSError, KeyError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile) as exc:
        sys.exit(f"Qualification blocked: {exc}")

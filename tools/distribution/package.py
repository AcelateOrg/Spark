"""Package the two matching release binaries. Run from the repository root."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tomllib
import zipfile

version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
windows = sys.platform == "win32"
suffix = ".exe" if windows else ""
dist = Path("dist")
dist.mkdir(exist_ok=True)
programs = [Path("target/release") / (name + suffix) for name in ("spark", "spark-editor")]
docs = [Path("LICENSE"), Path("THIRD_PARTY_LICENSES.md"), Path("tools/distribution/README.md")]


def verify(folder):
    for program in programs:
        exe = (folder / program.name).resolve()
        data = json.loads(subprocess.check_output([exe, "--version", "--json"]))
        if data["version"] != version or data["revision"] != os.environ["SPARK_BUILD_REVISION"]:
            raise SystemExit(f"Wrong build: {exe} {data}")
    for example in ("3d", "2d", "app", "empty"):
        subprocess.run([folder.resolve() / programs[0].name, "check", f"examples/{example}", "--frames", "60"], check=True)


def linux():
    root = Path("target/debian")
    if root.exists():
        raise SystemExit("Use a clean target/debian staging directory")
    for folder, files in [("usr/bin", programs), ("usr/share/doc/spark-editor", docs),
                          ("usr/share/applications", [Path("tools/distribution/spark-editor.desktop")])]:
        dest = root / folder
        dest.mkdir(parents=True)
        for file in files:
            shutil.copy(file, dest)
    icons = root / "usr/share/icons/hicolor/64x64/apps"
    icons.mkdir(parents=True)
    shutil.copy("crates/spark-editor/assets/spark-mark.png", icons / "spark-editor.png")
    (root / "DEBIAN").mkdir()
    (root / "DEBIAN/control").write_text(f"""Package: spark-editor
Version: {version}
Architecture: amd64
Maintainer: Acelate <AcelateOrg@users.noreply.github.com>
Section: devel
Priority: optional
Homepage: https://github.com/AcelateOrg/Spark
Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6, libasound2, libudev1, libdbus-1-3, libvulkan1, libxkbcommon0, libwayland-client0, libx11-6, libxcursor1, libxi6, libxrandr2
Description: Spark Editor and command-line tools for Luau games
""")
    subprocess.run(["dpkg-deb", "--build", "--root-owner-group", root, dist / "spark-editor_amd64.deb"], check=True)
    with tarfile.open(dist / "spark-linux-x64.tar.gz", "w:gz") as archive:
        for path in programs + docs + [Path("install.sh")]:
            archive.add(path, arcname=path.name)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        verify(Path(sys.argv[1]))
        sys.exit()
    verify(programs[0].parent)
    if windows:
        with zipfile.ZipFile(dist / "spark-windows-x64.zip", "w", zipfile.ZIP_DEFLATED) as archive:
            for path in programs + docs + [Path("install.ps1")]:
                archive.write(path, path.name)
    else:
        linux()
    for package in list(dist.iterdir()):
        if package.name.endswith((".msi", ".deb", ".tar.gz", ".zip")):
            with package.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            (dist / (package.name + ".sha256")).write_bytes(f"{digest}  {package.name}\n".encode())

"""Package the two matching release binaries and the engine for browsers. Run from the repository root.

target/release/web is made by `spark build --web --engine-only` (one job of the workflow makes it for all systems).
"""
import hashlib
import json
import os
import plistlib
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile

version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
windows = sys.platform == "win32"
macos = sys.platform == "darwin"
suffix = ".exe" if windows else ""
dist = Path("dist")
dist.mkdir(exist_ok=True)
programs = [Path("target/release") / (name + suffix) for name in ("spark", "spark-editor")]
web = Path("target/release/web")
docs = [Path("LICENSE"), Path("THIRD_PARTY_LICENSES.md"), Path("tools/distribution/README.md")]


def verify(folder):
    for program in programs:
        exe = (folder / program.name).resolve()
        data = json.loads(subprocess.check_output([exe, "--version", "--json"]))
        if data["version"] != version or data["revision"] != os.environ["SPARK_BUILD_REVISION"]:
            raise SystemExit(f"Wrong build: {exe} {data}")
    for example in ("3d", "2d", "app", "empty"):
        subprocess.run([folder.resolve() / programs[0].name, "check", f"examples/{example}", "--frames", "60"], check=True)
    # The engine for browsers next to the program is found and is of the same build.
    with tempfile.TemporaryDirectory() as out:
        env = {k: v for k, v in os.environ.items() if k not in ("SPARK_SOURCE_DIR", "SPARK_WEB_ENGINE")}
        subprocess.run([folder.resolve() / programs[0].name, "build", "--web", "examples/3d", "--out", out], check=True, env=env)


def archive(name, extra):
    """Everything in one folder: what `install.sh` installs and `spark build --for` takes the player from."""
    with tarfile.open(dist / name, "w:gz") as out:
        for path in programs + docs + extra:
            out.add(path, arcname=path.name)
        out.add(web, arcname="web")


def mac():
    app = Path("target/dmg/Spark Editor.app")
    if app.parent.exists():
        raise SystemExit("Use a clean target/dmg staging directory")
    inside = app / "Contents/MacOS"
    resources = app / "Contents/Resources"
    inside.mkdir(parents=True)
    resources.mkdir()
    for file in programs:
        shutil.copy(file, inside)
    for file in docs:
        shutil.copy(file, resources)
    shutil.copytree(web, resources / "web")
    icons = Path("target/spark.iconset")
    icons.mkdir()
    for size in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            name = f"icon_{size}x{size}{'@2x' if scale == 2 else ''}.png"
            pixels = str(size * scale)
            subprocess.run(["sips", "-z", pixels, pixels, "crates/spark-editor/assets/spark-mark.png", "--out", icons / name],
                           check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["iconutil", "-c", "icns", icons, "-o", resources / "spark.icns"], check=True)
    with (app / "Contents/Info.plist").open("wb") as out:
        plistlib.dump({
            "CFBundleName": "Spark Editor", "CFBundleDisplayName": "Spark Editor", "CFBundleExecutable": "spark-editor",
            "CFBundleIdentifier": "io.github.acelateorg.spark-editor", "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": version, "CFBundleVersion": version, "CFBundleIconFile": "spark",
            "NSHighResolutionCapable": True, "LSMinimumSystemVersion": "11.0",
            "NSMicrophoneUsageDescription": "Games you run from the editor may use the microphone.",
        }, out)
    # Without a certificate: a Mac runs no program for Apple Silicon that has no signature at all.
    subprocess.run(["codesign", "--force", "--deep", "--sign", "-", app], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    (app.parent / "Applications").symlink_to("/Applications")
    subprocess.run(["hdiutil", "create", "-volname", "Spark Editor", "-srcfolder", app.parent, "-format", "UDZO",
                    dist / "Spark-Editor-arm64.dmg"], check=True)
    archive("spark-macos-arm64.tar.gz", [Path("install.sh")])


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
    shutil.copytree(web, root / "usr/lib/spark/web")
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
    archive("spark-linux-x64.tar.gz", [Path("install.sh")])


if __name__ == "__main__":
    if len(sys.argv) > 1:
        verify(Path(sys.argv[1]))
        sys.exit()
    verify(programs[0].parent)
    if not (web / "engine.json").is_file():
        raise SystemExit("target/release/web is missing: spark build --web --engine-only --out target/release/web")
    if windows:
        with zipfile.ZipFile(dist / "spark-windows-x64.zip", "w", zipfile.ZIP_DEFLATED) as out:
            for path in programs + docs + [Path("install.ps1")]:
                out.write(path, path.name)
            for path in sorted(web.iterdir()):
                out.write(path, f"web/{path.name}")
    elif macos:
        mac()
    else:
        linux()
    for package in list(dist.iterdir()):
        if package.name.endswith((".msi", ".deb", ".dmg", ".tar.gz", ".zip")):
            with package.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            (dist / (package.name + ".sha256")).write_bytes(f"{digest}  {package.name}\n".encode())

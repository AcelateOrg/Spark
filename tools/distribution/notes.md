## What is new

- **Rendering:** ray tracing, virtual geometry for meshes of millions of triangles, baked light, volumetric clouds,
  mirrors, HDR output, material graphs and compute shaders.
- **Worlds and characters:** tiled terrain with foliage, levels from solids and blocks, hair and fur, clothes, crowds,
  soft bodies, boats, aircraft and tanks.
- **Platforms:** games in the browser, builds for another system with `spark build --for`, and Spark Editor for macOS.
- **Networking:** encrypted traffic, up to 1000 players, and joining a host behind a home router.
- **Spark Editor:** a new welcome screen, Git and Packages panels, a timeline, graphs for materials and animation, a
  script debugger and extensions in Luau.

Versions 1.0.1 and 1.0.2 cannot play together. Read *Changed* in the
[changelog](https://github.com/AcelateOrg/Spark/blob/main/CHANGELOG.md) before moving a game to 1.0.2.

## Install Spark Editor

- **Windows 10/11 x64** — run **Spark-Editor-x64.msi**, then open Spark Editor from Start.
- **Linux x64 (experimental)** — on Ubuntu 22.04 or newer run `sudo apt install ./spark-editor_amd64.deb`. Use a Vulkan driver.
- **macOS on Apple Silicon (experimental)** — open **Spark-Editor-arm64.dmg** and drag Spark Editor to Applications. Allow the first start under System Settings, Privacy & Security.
- **Portable** — unpack the Windows ZIP or the tar.gz for Linux or macOS and keep both programs together.

Restart your terminal and run `spark --version`. Remove older portable copies from PATH if they take precedence.
These builds are unsigned. Each download has a companion SHA-256 checksum.

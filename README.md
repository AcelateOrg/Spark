<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/spark-logo-white.png">
    <img src="docs/assets/spark-logo-dark.png" alt="Spark" width="280">
  </picture>
</h1>

<p align="center">
  <a href="README.ru.md">Русский</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="examples/README.md">Examples</a>
</p>

**Spark is a native 2D and 3D game engine built in Rust.** Write gameplay in
Luau, lay out a level in Spark Editor and export a single executable with
your game and its assets inside. Players don't need Spark or Rust installed.

- **Edit the same level in code or on screen.** Scenes and prefabs are
  [text files](docs/SCENE_FORMAT.md) you can review in Git. In the
  [editor](crates/spark-editor/README.md), pause a running game and step
  through it one frame at a time.
- **Build a 2D level.** Paint a platform on
  a Tiled JSON map and try jumping onto it in the editor.
  [2D collisions and joints](docs/api/physics-2d.md) run independently of 3D physics.
- **Stream a 3D world.** Load [nearby cells](docs/api/world-streaming.md)
  as the camera moves. Import [animated glTF models](docs/api/animation.md)
  with PBR materials. The wgpu renderer supports dynamic shadows, ray tracing
  on cards with ray queries, meshes of millions of triangles and
  custom [WGSL shaders](docs/SPARK_SHADERS.md).
- **Play together.** [Network games](docs/api/networking.md) replicate objects over
  encrypted connections, and friends can join a host behind a home router.
- **Change the game while it runs.** Save a shader or a Luau module that
  returns a table to [reload it in place](docs/api/game-structure.md).
  Saving `main.luau` restarts the game.
- **Work from the terminal.** Each new game comes with Luau definitions and
  an API reference. Try `spark api search camera` offline, inspect a scene
  as JSON or [connect a coding agent](docs/MCP.md) to the same tools.

**Spark 1.0.2 is a preview.** See [what is new](CHANGELOG.md). The desktop target is Windows 10/11 x64
(Vulkan and Direct3D 12). Linux x64 (Vulkan) and macOS on Apple Silicon (Metal) are
built from the same sources and are for development until graphics, sound and
input are verified on hardware. Games also run in [browsers with WebGPU](docs/api/save-misc.md#web).

## Your first scene

[Build Spark](#build-from-source) if you don't have it yet. Keep `spark` and
`spark-editor` in the same folder on your `PATH`. In a terminal, create a
project and open its level:

```sh
spark new spin --template 3d
spark editor spin/scenes/main.scene
```

1. Press **F5**. Watch the orange crate turn, then stop with **Shift+F5**.
2. Select **Crate**. In the Inspector, change the script's `speed` from
   `1.0` to `-2.0`. Save with **Ctrl+S** and press **F5** again.
3. The crate now turns twice as fast in the opposite direction. In
   `spin/src/spinner.luau`, this is where the scene setting takes effect:

```lua
function Spinner:update(dt)
    self.object:rotate_y(self.speed * dt)
end
```

Press **Shift+F5** again. In the same terminal, launch the game in its own
window. Close that window to continue with the last two commands.

```sh
spark spin
spark check spin
spark build spin
```

By default, `spark check` runs the game for 60 frames without a window.
To see the new `speed` in the saved project, run `spark map spin --json`.

The build puts the player and archive in `spin/dist/`. Build on Windows for
`spin.exe` and `spin.zip`, or on Linux for `spin` and `spin.tar.gz`.
`spark build spin --for linux` makes a build for another system, and
`spark build --web spin` makes a folder for a site.

`spark new mygame` creates a scene with a cube on a ground plane. For 2D use `spark new mygame --template 2d` instead.
Run `spark new --list-templates` to see all starters.

## Install

Download [Spark Editor](https://github.com/AcelateOrg/Spark/releases) for your system.

- **Windows x64** — run `Spark-Editor-x64.msi` as administrator. Launch **Spark Editor** from Start. Remove it under Installed apps.
- **Ubuntu 22.04+ x64 (experimental)** — run `sudo apt install ./spark-editor_amd64.deb`. Launch it from Applications. Remove with `sudo apt remove spark-editor`.
- **macOS on Apple Silicon (experimental)** — open `Spark-Editor-arm64.dmg` and drag **Spark Editor** to Applications. The app is not notarized: allow the first start under System Settings, Privacy & Security.

Open a new terminal and run `spark --version`. Remove obsolete portable installations from PATH if necessary. Preview packages are unsigned.

### Portable archives

Use a trusted engine archive if one is available. If you have a larger
download that contains examples or reports, use the **inner** engine archive.
Before extracting anything, compare its SHA-256 with the value from a trusted
source. On Windows run
`Get-FileHash -LiteralPath .\spark-windows-x64.zip -Algorithm SHA256`;
on Linux run `sha256sum spark-linux-x64.tar.gz`. Stop if the hash is missing
or differs. A checksum checks the bytes; it does not sign the archive.

Extract the matching installer from the verified archive and keep it beside
the archive. The installers do **not** check SHA-256 in local mode.

**Windows PowerShell**

```powershell
$env:SPARK_ZIP = (Resolve-Path -LiteralPath '.\spark-windows-x64.zip').Path
.\install.ps1
```

**Linux**

```sh
SPARK_ARCHIVE="$PWD/spark-linux-x64.tar.gz" sh ./install.sh
```

Use `SPARK_BIN` to choose another folder. Set `SPARK_NO_PATH=1` to leave the
Windows user PATH untouched; on Linux it hides the PATH hint. Check the
installed pair with `spark --version --json` and `spark editor --version --json`.
If you don't have a trusted archive, build from source.

## Build from source

Clone this repository or download the branch as a ZIP and extract it.
Install [rustup](https://rustup.rs). In the repository root, Cargo uses
the [pinned Rust toolchain](rust-toolchain.toml).

**Windows:** install Visual Studio Build Tools with **Desktop development
with C++**, the x64 MSVC tools and a Windows SDK. Use Developer PowerShell.

**Linux:** use an X11 or Wayland session with a Vulkan driver.

<details>
<summary>Linux build dependencies</summary>

Debian / Ubuntu:

```sh
sudo apt install build-essential pkg-config \
  libasound2-dev libudev-dev libxkbcommon-dev \
  libdbus-1-dev libwayland-dev libffi-dev
```

Fedora:

```sh
sudo dnf install gcc-c++ pkgconf-pkg-config \
  alsa-lib-devel systemd-devel libxkbcommon-devel \
  dbus-devel wayland-devel libffi-devel
```

</details>

Build both programs from the same checkout:

```sh
cargo build --locked --release -p spark-cli -p spark-editor
```

Add the output folder to this terminal's path, then
[open your first scene](#your-first-scene).

```powershell
# Windows PowerShell
$env:Path = "$PWD\target\release;$env:Path"
```

```sh
# Linux
export PATH="$PWD/target/release:$PATH"
```

If the game window won't open, run `spark doctor` to see which graphics
adapter and backend Spark found.

## Starter projects

[Four starters](examples/README.md) are available in the editor and CLI. Try `spark examples/3d` or `spark examples/app`.

## Documentation

- **Making games:** [Luau API](docs/SPARK_API.md), [recipes](docs/GAME_RECIPES.md),
  [common pitfalls](docs/PITFALLS.md) and [the agent guide](docs/AI_GUIDE.md).
- **Upgrading:** [compare your Luau definitions](docs/migration/LUAU_PREVIEW_MIGRATION.md)
  before running `spark docs .` in the game folder. `spark update` updates
  project packages only. Engine self-update is disabled in this preview.
- **Working on Spark:** [contributing](CONTRIBUTING.md),
  [architecture](docs/dev/ARCHITECTURE.md), [roadmap](docs/dev/ROADMAP.md)
  and [release checklist](docs/dev/RELEASING.md).

## License and credits

Spark is developed by [Acelate](https://acelate.com/spark) and contributors
under the [Mozilla Public License 2.0](LICENSE).
See [third-party notices](THIRD_PARTY_LICENSES.md),
[asset credits](ASSETS.md) and the [Noto Sans license](crates/spark-ui/assets/fonts/OFL.txt).

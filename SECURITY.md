# Security policy

## Reporting a vulnerability
Open a private security advisory on GitHub (Security > Report a vulnerability) for this repository. Please do not file a public
issue for something exploitable. Include the Spark version (`spark --version`), OS, and a minimal game folder or file that
reproduces it. You can expect an acknowledgement within a week.

## What counts
- A game script reading or writing files outside its game folder (and the `save` folder)
- Crashes, hangs or unbounded memory from untrusted files: glTF/FBX models, images, audio, game packs, `save.json`, devtools traffic
- Tampering risks in `spark update`, the installers and release archives

## Trust model today
- Game scripts are trusted code (they run Luau with the full Spark API), in a sandboxed VM (read-only built-in tables) with a
  memory limit. Asset and `require` paths are confined to the game folder.
- Devtools listens on `127.0.0.1` only; commands need the token the editor gives the game it starts.
- `spark update [NAME]` updates project packages. Engine self-update (`spark update --self`) is disabled in this
  preview and runs no installer. To update the engine, check the published `.sha256` before installing a release
  archive. The manual installers check downloads by default; verify a local archive
  yourself before passing it to an installer. The checksum comes from the same release, so it detects corruption but
  cannot authenticate the publisher. No trusted signing key is embedded. If a trusted `spark.pub` is made available,
  a signed release can be checked manually with `minisign -Vm SHA256SUMS -p spark.pub` and the archive's checksum.

Known open issues are listed in [Open risks](docs/dev/ROADMAP.md#open-risks).

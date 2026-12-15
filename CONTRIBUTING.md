# Contributing to Spark

The [repository guide](AGENTS.md) has the rules for engine work.
See [build prerequisites](README.md#build-from-source) before building.
For security reports, follow the [security policy](SECURITY.md).

## Check a change

While editing, check the source tree:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace -- -D warnings
```

Verify the behavior through the surface people actually use: Luau, the CLI,
the editor or the file format. For a bug fix, reproduce the failure first
and keep one focused regression check. For a refactor, demonstrate that
existing behavior still works. Put engine checks in the separate QA suite,
not in public source files. A game's own `spark test` scenarios still work.

To check the committed candidate, start from a clean Git checkout.
Install the pinned tools with Python 3.11 or later. Use `python3` if
that is the name on your system:

```sh
python tools/release.py --install-tools
```

Inspect the catalog and run the quick gate:

```sh
python tools/release.py --catalog
python tools/release.py --quick --jobs 2
```

The public checkout does not include the engine QA suite. Compiling a
Rustdoc example does not run that suite. `--quick` and `--snapshot`
export committed `HEAD` and verify it in a temporary copy. They do not
include uncommitted changes or add test files to the checkout. The quick
gate is for development, not release acceptance.

A full clone containing the pinned QA tree can reconstruct the suite.
To pass it to a shallow clone or a machine without that Git object, export
it from a full clone:

```sh
python tools/release.py --export-kit ../spark-qa.zip
```

Set `SPARK_QA_KIT` to the ZIP's absolute path on the receiving machine.
Do not unpack it into your checkout. The [offline check kit](docs/dev/RELEASING.md#offline-check-kit)
explains how the archive is pinned and verified. Keep the pinned commits
reachable when merging; a squash can leave a fresh clone without the kit.

Before publishing, run the desktop gate on the exact candidate:

```sh
python tools/release.py --snapshot --jobs 2
```

Use the [release checklist](docs/dev/RELEASING.md) for native graphics,
clean installation and the required reports for each platform.

## Code and docs

- Don't suppress lints globally. Explain any narrowly scoped exception.
- Don't use `unwrap` or `expect` on user data. Report the file, the cause and
  how to fix it.
- Resolve game paths through `spark_core::vfs`, not directly through
  `std::fs`. Convert Luau numbers with `convert::Num` or `to_num` so NaN
  and infinity are rejected.
- Document user-visible changes in `CHANGELOG.md`. Deprecate public
  Luau API and `game.toml` behavior before removing it.
- When the API changes, update the declaration and guide sources.
  Follow the reference generation steps below instead of editing the
  generated pages by hand.
- Keep code and docs in English and the two root READMEs in sync.
  Record architecture decisions in `docs/dev/adr/NNNN-title.md`.

## Regenerate the Luau reference

Update `docs/spark.d.luau` outside its generated sections and update
`docs/api/_guide.md`. Commit the intended inputs first. From the clean
checkout, export `HEAD` to a new directory beside it:

```sh
python tools/release.py --export-workspace ../spark-qa
cd ../spark-qa
```

Run the generator **in that separate copy**. On Linux:

```sh
SPARK_BLESS=1 cargo test --locked -p spark-api --lib generated_files_are_current
```

On Windows PowerShell, use a temporary session:

```powershell
$env:SPARK_BLESS = '1'
cargo test --locked -p spark-api --lib generated_files_are_current
Remove-Item Env:SPARK_BLESS
```

Review and copy back only the generated reference and topic pages,
`docs/spark.d.luau`, `docs/api.json` and `llms.txt`. Do not copy the QA
workspace into the repository. If the kit rejects a changed source file,
review and update the QA pin with the release maintainer before continuing.

# Fuzzing the loaders

Targets (`fuzz_targets/`):

- `fbx`: binary and ASCII FBX through `ModelData::load_bytes`
- `gltf`: glTF / GLB through `ModelData::load_bytes`
- `scene`: `.scene` / `.prefab` text (parse, migrate, load into a world)
- `command`: the JSON commands of devtools and MCP
- `pack`: the game pack at the end of an executable
- `net`: session frames on both sides (a host reading `hello`, `msg` and engine data; a client reading `welcome`,
  `refuse`, `clock` and `msg`)

The contract: any bytes give `Ok` or `Err(String)`, or events and a refusal; never a panic, hang or unbounded
allocation.

```
cargo install cargo-fuzz        # once; needs a nightly toolchain
cd fuzz
cargo +nightly fuzz run fbx    # gltf, scene, command, pack, net
```

The network seeds are tracked in `fuzz/seeds/net/`. From the `fuzz/` directory, put new inputs in the ignored corpus:

```
mkdir -p corpus/net
cargo +nightly fuzz run net corpus/net seeds/net
```

Run `sh tools/fuzz.sh` from a clean repository root to exercise all targets (one hour each by default). It writes logs under
`target/evidence/fuzz/<sha>/` and fails if any run crashes.

## Windows

`cargo fuzz` cannot link on `x86_64-pc-windows-msvc`: libFuzzer's coverage needs the linker to define
`__start___sancov_cntrs` / `__stop___sancov_pcs` for the sections rustc's `sancov-module` pass emits, and neither MSVC
`link.exe` nor `rust-lld` synthesizes `__start_` / `__stop_` symbols (checked with a minimal program). libFuzzer also
rejects `-sanitize-coverage=trace-pc`, the only section-free mode. Run the hour-long campaigns on Linux or macOS.

For a local regression check without libFuzzer, run the relevant library tests from the repository root.
For example, these check invalid world cell sizes and malformed command trees:

```sh
cargo test --locked -p spark-scene --lib the_manifest_defaults_and_rejects_bad_sizes
cargo test --locked -p spark-devtools --lib spawn_rejects_malformed_subtrees_instead_of_silently_truncating_them
```

These checks do not replace a coverage-guided run of the six targets.

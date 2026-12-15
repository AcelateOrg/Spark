# ADR 0013: one asset identity, the GUID, with the path as its alias

Status: accepted. This records the decision the W3-ASSETS change implements; the game-facing half of it is the
"Asset ids and renames" section of `docs/SCENE_FORMAT.md`, which describes the reference form and the cache file to a
game author. Where a mechanism already exists at `0822620` it is named as shipping; where the change introduces one,
the contract below is what the row must land with.

## Context

Spark has three unrelated names for an asset today, and only one of them survives a restart:

1. **Runtime handles**: dense `u32` newtypes (`MeshId`, `TextureId`, `CubemapId` in `crates/spark-core/src/assets.rs`).
   Cheap, dense, meaningless outside the process.
2. **A `u64` uid** kept in the engine asset table, bumped when a slot is reused, deliberately not serialized
   (`assets.rs`, the `uid` table and its accessors). The renderer keys its GPU copies by it, so a freed and reloaded
   texture is a different GPU row.
3. **The registry label**: `spark.assets.toml`, one row per asset (`id`, `path`, `sha256`, `size`, `kind`), written by
   `Registry::update` in `crates/spark-project/src/assets.rs` and parsed back by the same module. The `id` is the
   human label `a0001`, assigned by a counter in path order; the `sha256` is the hash of the file bytes, computed with
   `spark_core::sha256::hex`, and is used to detect a changed file and to recognise a rename.

None of the three is a scene reference. Scenes and prefabs reference assets by project-relative path, which
[ADR 0003](0003-scene-and-prefab-format.md) fixed as the file format, and every engine loader is path-keyed:
`Assets::load_texture`, `load_model`, `load_cubemap`, and `Assets::resolve`, which returns a path and never an id.
The registry is, in its own words, data for tools and agents (`crates/spark-project/src/assets.rs`, module doc); the
Luau `asset(...)` global and `resolve_id` in `crates/spark-script/src/lib.rs` read it to turn a label into a path and
feed the same path-based loaders.

What is missing is an identity that (a) the engine itself knows, not just the registry, (b) survives a rename, and
(c) a scene can carry without giving up the path form that every existing file, reader and packer already uses.

## Decision

### 1. The GUID is the identity

- Every asset file has one 16-byte GUID, `spark_core::assets::guid::AssetGuid`, kept by the engine in
  `spark.import_cache` at the game folder root: tab-separated text, a `version 1` header, one asset per line (32 hex
  digits, relative path, sha256 or `-`), sorted by id, written by `spark assets --update` and safe to commit. The same
  value is mirrored as a `guid = "..."` line in `spark.assets.toml`, beside `id`, `path`, `sha256`, `size` and `kind`.
  Two stores, one value: the registry and the engine cache cannot disagree about what an asset is.
- An engine reference to an asset is `guid:<32 lowercase hex>`. `guid_of_reference` in
  `crates/spark-project/src/assets.rs` accepts that prefix and nothing else.
- The GUID is 16 bytes, not a content hash and not a counter. Its value is assigned by `AssetGuid::from_path(path)`
  when no record exists, so a registry or cache that predates this decision still yields the same GUID the engine
  would assign, with no migration pass and no second rule.

### 2. The path is the alias, and it never stops working

- A path is not an identity reference: `guid_of_reference` returns `None` for one, so tooling cannot confuse the two.
- Every path-keyed mechanism keeps its key and its behavior: the engine loaders, the import artifact cache
  (`spark-import/*.sptex` and `*.spmdl`, keyed by the source path), glTF dependency URIs resolved per owning file
  (`vfs::asset_relative`), editor preview and hot reload (`Assets::uses_file`), and the packer that ships the cache
  beside the sources.
- A scene may name either form. A path resolves as it does today; a `guid:` resolves through the map built by
  `identity_index(registry, cache)`, which merges the registry rows and the engine cache into one GUID to path table.
- An unknown GUID is a **broken reference**, reported like a path that does not exist, never guessed and never
  silently dropped.
- A `guid:` token is only an asset reference. A `prefab`, a node `id` and a script `path` are file paths and reject it,
  so the new form cannot leak into addresses that must stay human-readable.
- The writer is conservative: a scene is written with `guid:` only for an asset the game folder cache already knows,
  and loading a scene that names a path registers that id in the cache in memory. The effect is intentional drift: once
  `spark assets --update` has recorded an asset, the next save of a scene references it by GUID and the path form keeps
  loading for everything written before that.

### 3. A rename keeps the GUID; the label stays a label

- Moving a file through the tooling changes the path and keeps the GUID: the rename path (`plan_rename` / `commit`,
  and the `Renamed { id, guid, edits }` result) carries the GUID from the registry row, rewrites the textual
  references and reports which files it touched. The `sha256` still detects that a move happened; the GUID is what
  survives it.
- The `a0001` id stays what it is today: a short, stable label for tools and agents, stable across edits and renames
  once assigned, and not an identity. `guid_by_id` bridges the two when a tool has only the label.

### 4. What this decision does not change

- No Luau API change: `asset(name_or_id)` keeps returning a path, and scripts keep passing paths to loaders.
- No scene format break: the path form stays valid; the GUID form is additive. `docs/SCENE_FORMAT.md` already reads a
  table `{ guid = "...", path = "..." }` asset value; the W3-ASSETS change must document the `guid:<32 hex>` string
  form next to it.
- No compressed-format or import-settings decision: the importer still emits BC3 or RGBA8 and LODs geometry; the
  cache key stays the path.

## Consequences

- **A raw file move keeps the GUID only while the content or the name is enough to find it.** The cache records the
  path and the sha256 of the file. At load, a recorded path that no longer exists is resolved by that hash, or, with no
  hash recorded, by the only file with the same name under the game folder, and the path is rewritten in memory. Only a
  move outside the tooling that changes both path and content loses the trail: the file is re-scanned with a new GUID
  and every `guid:` reference to the old one is reported broken with the path as the suggested repair. `spark assets`
  is the supported way to move an asset; everything else is a best-effort recovery with a detectable failure.
- **Two stores to keep in step.** `spark assets --check` reports a registry row whose GUID disagrees with the engine
  cache; the packer is the other reader, so a mismatch fails before a game ships.
- **The reference checker gains a second kind of brokenness**, with the same reporting path as a missing file: it
  names the reference, the file that holds it, and the GUID it could not resolve.
- **Tools that only know labels keep working** through `guid_by_id`, and tools that only know paths keep working
  through the alias route.

## What proves it

Shipping at `0822620` and still the acceptance for the parts that already work:

- `ids_survive_edits_and_renames_and_new_files_get_the_next_number` and
  `rename_moves_the_file_and_rewrites_every_style_of_reference` (`crates/spark-project/src/assets.rs` tests): a label
  and a reference are stable across edits and a move.
- `scan_lists_assets_with_stable_hashes_and_skips_the_rest` and `a_damaged_registry_is_an_error_not_a_guess`: the
  registry has one row per asset, hashed, and a corrupt file is an error, not a guess.
- `an_id_gives_the_current_path` and `loaders_accept_ids` (`crates/spark-script/tests/asset_ids.rs`): the label
  resolve-and-load round trip a game uses.

The W3-ASSETS change must add, before its row can be `done`:

- a GUID round trip through registry write, registry read and the engine cache, including a registry written before
  this decision (no `guid` lines), which must yield `AssetGuid::from_path` and therefore the engine value;
- a `guid:<32 hex>` reference that resolves across a rename and a `guid:` the game does not know, reported broken;
- the cache recovery: a recorded path that is gone and whose hash still matches one file resolves to it, and a path
  whose both hash and name are gone is a broken reference rather than a guess;
- the write side: a scene loaded with paths is saved with `guid:` references once the cache knows the assets, and is
  byte-identical to the same scene saved again;
- the first direct tests of the import cache (`texture_import` and `model_import` have none today): a stale artifact
  is rejected and rebuilt, and a current one is reused without decoding.

## Alternatives rejected

- **The content hash as the identity.** It changes on every edit, so touching a single pixel would break every scene
  that names the asset, and two identical files would claim one identity. The hash keeps its current job: detecting a
  changed file and recognising a move.
- **A random UUID assigned once.** Nothing can derive it when reading a registry written before the decision or a
  checkout without the cache, so the registry and the engine could hold different identities for the same file, which
  is the failure this decision exists to prevent.
- **The `a0001` label as the identity.** It lives only in the registry, so a game run, a pack or a cache-less checkout
  has no id at all, and a rebuilt registry renumbers from path order.
- **The session `u64` uid as the identity.** It is deliberately not serialized and changes across restarts; it is the
  right key for a GPU row and the wrong one for a scene.
- **The path as the identity.** That is today: a move breaks every reference, and rename-safety is the requirement.
- **Making paths invalid and rewriting every scene to GUIDs.** A format break for every existing file, reader and
  human, for no behavior the alias does not already give.
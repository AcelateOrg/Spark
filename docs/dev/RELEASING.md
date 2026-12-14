# Releasing Spark

## Current preview scope

- **Windows 10/11 x64** is the preview target. The [locally tested archive documented below](#windows-preview-18fceb8)
  is from `18fceb8`, not the current source tree. It passed the installation and gameplay checks below
  on a development PC. A new archive needs its own results, including a clean installation on a second
  system. Check real devices and complete the signing steps before claiming stable support.
- **Linux x64** has a development CLI, not a desktop release. At `5bc6a90` the CLI built on Debian 13;
  rewind, sensor contacts, material import and local GI ran with software rendering where required.
  The GUI, native hardware Vulkan, audio and input still need a desktop run.
- **macOS** is postponed and does not block this preview. Keep its Metal checks for a future release.
  Android, iOS and Web are not part of this desktop preview.

### Source checks after the Windows archive

The changes in `03f1c858be13` (`git rev-parse 03f1c858be13:crates` →
`887532a25ec0f05ddcad3aaff11c360457ee80cf`) were checked with a local Windows development CLI
(SHA-256 `af9c0a592f56f4407bb5491ee1752d7909ec4832982ccd45796f53d4090f9339`).
They are not in the `18fceb8` archive above. This is targeted evidence, not a desktop release gate.

- On a GTX 1660 SUPER, two rooms baked to 128 probes (5,236 bytes). All 16 replay frames matched
  byte for byte across Vulkan, DX12 and the Vulkan standalone player. A changed room retraced
  without disturbing its neighbour. A failed export preserved the previous cache.
- The two fountains in `examples/showcase/particle-bursts` emitted 8,192 particles. At frames 36
  and 53 on Vulkan and DX12, the mean scene RGB difference against the same CPU seeds was
  at most 0.00171 on the 0–255 scale, excluding the HUD. In a separate Vulkan overlap
  check with 12,288 particles, fallback to the CPU differed by at most one colour step.
- With the corrected direct sheen, only `examples/_golden/fabrics.png` was replaced after review.
  At frame 40 (480×270), Vulkan and DX12 differed by one red level in two pixels; `spark diff`
  reported mean RGBA error 1.51295×10⁻⁸ and zero bad pixels at the original 0.001 thresholds.
- `spark api compat` compared with `18fceb8` found eight additions, no breaks and no review items.
  Compared with `243a1f0`, it found 75 additions and the same five breaks and six cases listed
  in the [preview migration](LUAU_PREVIEW_MIGRATION.md).

## Local checks

For a short local gameplay pass run `python tools/playcheck.py target/debug/spark.exe` after building the CLI.
For a packaged preview, commit the intended changes and run **one** command instead:

```powershell
python tools/playcheck.py --package --jobs 2
```

The second form exports HEAD without local files, builds a locked release CLI and editor, creates and reinstalls
the distribution in a temporary profile, and runs the checks against the installed CLI. It also produces a
[portable installation kit](#second-desktop-test-the-actual-archive-without-a-checkout) marked `desktop-playcheck`.
The first build may take time; its per-commit build cache is separate from the desktop gate.

Both forms stage each [release route](../../tests/README.md) with its example, including
`graphics/material-import` and `graphics/particle-bursts`. The report retains the full relative game path.
They replay cloud and night controls, check local light occlusion and five reference scenes on hardware
(Vulkan **and** DX12 on Windows), and test standalone save recovery and world streaming. The `gi-probes`
timings report 90 measured frames after 10 warm-up frames, not a universal frame budget. Inspect `report.json`
and images in the printed `target/playcheck-*` directory. These checks are **not release evidence**:
they cannot confirm a second clean machine, physical devices, signing or the full native gate.

A release is built and verified locally. A push or pull request does not start verification.

The ordinary `--snapshot` gate runs the tracked gameplay scenarios, including the crane,
character controller, ragdoll recovery and vehicle routes. The optional evaluator and its
private scenarios run only with explicit external inputs. Neither a
[public preview](#public-preview) nor a [private run](#private-fixture-run-not-a-self-contained-release)
qualifies an archive for publication.

### Windows Preview 18fceb8

**Проверен архив из `18fceb87592aa128cfb5f86b27e36af4e34b1219`** от 13 декабря 2026 г.
Это обновлённый Windows x64 Preview с игровым примером `cutscene`, режимами `wireframe` и `overdraw`,
исправленным направлением прижимной силы, диагностикой деклараций Luau и обновлённым ночным небом.
Команда в чистой рабочей копии этой ревизии: `python -B tools/playcheck.py --package --jobs 2`.

| Файл | SHA-256 |
| --- | --- |
| `spark-windows-x64.zip` | `55397190bd39ead27ee2d9a2c5f0214395a69a5c91d91235f431433f4954517e` |
| `spark-windows-x64-18fceb87592a-install-check.zip` | `39746fe58f65ecb5dbbe951a3bf1066ee1e58beae7fbb94d11a9f1ba0303853b` |

`desktop-playcheck`: 46/46. Проверены установка и повторная установка в изолированный профиль,
версии обоих исполняемых файлов, 15/15 игровых сценариев, управление небом, свет и пять эталонов
на каждом из Vulkan и DX12, два независимых сохранения после перезапуска, неверный путь и потоковая
загрузка мира в автономной игре. Контрольная сумма исходного снимка не изменилась.

`gi-probes`, NVIDIA GeForce GTX 1660 SUPER, 480×270, 10 кадров прогрева и 90 измерений:

| API | p50 / p95 / p99, мс | Дольше 16,67 мс |
| --- | --- | --- |
| Vulkan | 1,033 / 1,576 / 1,778 | 0/90 |
| DX12 | 1,576 / 2,044 / 2,386 | 0/90 |

Это одна сцена на одном ПК. Нет подтверждения полной проверки `verify.py --snapshot`, установки
на втором чистом ПК, физического ввода и звука, других GPU или подписи. Версии для Linux и macOS
этим прогоном не проверялись. Последующие исправления перемотки, зеркальных скелетов, отражений
и диагностики путей Luau, а также подключение звука при свёрнутом окне доступны в исходниках и не входят в этот ZIP.

### Windows Preview 6977f43

**Аудит сборки Windows x64, 13 декабря 2026 г.** Архив собран из снимка
`6977f43fdb6881ce57511336bf0c67121e7b8634`. Этот отчёт добавлен отдельным коммитом после проверки.
Чтобы повторить проверку, в чистой рабочей копии этой ревизии запустите
`python -B tools/playcheck.py --package --jobs 2`. Хеши относятся к проверенным файлам, а не к любой пересборке.

| Файл | SHA-256 |
| --- | --- |
| `spark-windows-x64.zip` | `f3e46ec4845df8b628a3178606c9a3f0990b12268b2beaa711451935117ae3a9` |
| `spark-windows-x64-6977f43fdb68-install-check.zip` | `24f964884a58587bf4be575747416560915b8550e1a999a241ad11659ff8e20f` |

**Результат `desktop-playcheck`:** пройдено 46 из 46 обязательных проверок. В каталоге 46 примеров и
29 эталонов; запущены 15/15 игровых сценариев из установленного пакета. Проверены установка и переустановка
в изолированный профиль, два слота сохранений при перезапуске, отказ при неверном пути и потоковая
загрузка мира в автономной игре (35 загрузок, 5 выгрузок, ошибок нет). На Vulkan и DX12 проверены
смена неба и затенение от локальной лампы, проведены
пять сравнений на каждом API: `contact-shadows`, `gi-probes`, `foggy-street`, `glass`, `temporal-upscale`.
Исправлена потеря слоёв GI на DX12. После проверки рендера обновлён только эталон `foggy-street`:
туман больше не светится за пределами видимого луча. Оба порога остались 0,001.

`gi-probes`, установленный CLI, NVIDIA GeForce GTX 1660 SUPER, 480×270, 10 кадров прогрева и 90 измерений.
Это замер одной сцены, не гарантия 60 кадров/с.

| API | p50 / p95 / p99, мс | Дольше 16,67 мс |
| --- | --- | --- |
| Vulkan | 1,241 / 1,903 / 2,001 | 0/90 |
| DX12 | 1,478 / 2,553 / 2,780 | 0/90 |

**Совместимость и исправления.** По `spark api compat` относительно `101c160` добавлено 17 объявлений
Luau, несовместимых и требующих проверки нет. Относительно `e8fd304` есть 5 несовместимых изменений
и 10 для ручной проверки. Сравните прежние объявления до `spark docs .`, см. [миграцию](../api/object-scripts.md#type-checking).
При пакетном удалении `World` не удаляет объекты, повторно занявшие тот же слот. Исправлена очистка
привязок к звукам, таймеров, подписок и членства в префабах. Проверены слои анимации и снимки v3,
восстановление v1, `retarget_humanoid`, `motion_warp` и масса коллайдера до импульса в том же кадре.
В `full_body_ik` при развороте на 180° ошибка обеих целей в контрольном скелете упала до нуля.
Эти точечные проверки дополняют пакетный прогон и не входят в его счётчик.

**Ограничения.** Это неподписанная предварительная сборка, не результат полного `verify.py --snapshot`.
Отдельно нужны чистый второй ПК, физические устройства ввода и звука, другие GPU и бюджеты на рабочих
сценах. Не проверялись редактор как среда разработки, сеть, Web, мобильные платформы и оценка ИИ.
Для этой версии не закрыты изоляция аудио и аниматора, массовая регистрация префабов, журнал тел
для физического бэкенда, смещённый центр масс машины и владение общими мешами ткани. За пределами сборки остаются загрузка
нескольких запечённых сеток GI, хранение сцены на GPU, потоковые мешлеты, масштабируемые GPU-частицы,
режимы каркаса и перекрытия пикселей и проверка материалов на широком наборе glTF.

### Проверки исходников после Windows Preview

Эти изменения **не входят** в ZIP `6977f43`. Для новой версии сравнение Luau с ним показало
16 добавлений без несовместимых изменений и без сигнатур для ручной проверки. В новой сборке прошли
игровые сценарии `cutscene`, `vehicle-demo` и `ragdoll-demo`; `spark check examples/cutscene --json`
выполнил 60 кадров. На Vulkan и DX12 проверены каркас, перекрытие поверхностей и ночной режим.
На обоих графических API силуэты теперь видны; линии каркаса могут различаться на один пиксель.

Сравнивались две сборки целиком: `e54d432` и набор исходников с деревом `crates`
`a3a58e985f9ae79f04d2f0559fe653e264a42799` (проверка: `git rev-parse HEAD:crates`).
На той же GTX 1660 SUPER, профиль dev без отладочных символов и инкрементальной сборки:

```powershell
$env:WGPU_BACKEND = 'vulkan'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_INCREMENTAL = '0'
cargo build --locked -p spark-cli --bin spark -j 2
.\target\debug\spark.exe bench examples/showcase/city-100k --frames 40 --size 480x270 --json
```

После 5 кадров прогрева на 35 измерениях p50/p95 времени записи команд уменьшились
с 62,145/72,550 до 54,069/55,063 мс, времени кадра с 71,479/82,557 до 58,004/59,055 мс.
В отдельном сравнении совпали 2 кадра облёта и 9 кадров с перемещением объектов, сменой материала
и повторным использованием слотов. Это сравнение совокупности изменений, не изолированный эффект
одной оптимизации и не достижение 60 кадров/с.

### Public preview

Use the following on a GPU-equipped desktop. Both commands export HEAD to a fresh directory, even for
the quick run. Save and commit your changes first. Neither command imports local untracked files:

```sh
python3 tools/verify.py --public --quick --jobs 2
python3 tools/verify.py --public --snapshot --jobs 2
```

`quick-public` checks the source catalog, gate regressions, format, Clippy and debug workspace tests.
`desktop-public` also builds and installs the archive, runs the public examples and templates, exercises
packaging, streaming and saves, and checks all public goldens, GPU and performance budgets. The ordinary
thresholds on those checks still apply. The private gameplay suite, agent evaluator and four additional
images are out of scope, not passes. Reports in `target/release-gate/public/` say `release_evidence: false`
and never replace the normal or extended reports.

Run `python -B tools/verify.py --public --quick --jobs 2` locally for source checks.
For a Windows x64 preview with both native graphics APIs, use
`python -B tools/verify.py --snapshot --public --windows-graphics --jobs 2` instead.
Keep the report, verified ZIP, matching install-check kit and their SHA-256 files together.

To check that exact archive on a clean Windows VM, transfer only the verified files, not a build
directory. Follow [the second-desktop procedure](#second-desktop-test-the-actual-archive-without-a-checkout).
Retain the receipt even when the VM has no hardware adapter: individual installer checks are useful,
but a failed or skipped GPU check is not a desktop pass. Do not lower the gate's requirements for a VM.

## 1. Prepare

1. Close every release-blocking risk in `STATUS.md` or state the platform the release does not support.
2. Update `[workspace.package].version` in `Cargo.toml` and the matching `CHANGELOG.md` section.
3. Prepare the exact candidate commit in a clean checkout on each platform being accepted. Install Python 3.11+ and Rustup. On
   Windows, install Git for Windows and the Visual Studio Build Tools C++ desktop workload with the x64 MSVC headers,
   libraries and a Windows SDK. If a native dependency reports missing `stddef.h`, check the MSVC
   and SDK UCRT include directories in an x64 Developer PowerShell before rebuilding. No permanent
   environment change is required. On Linux, install the [desktop build dependencies](../../README.md#build-from-source)
   and check `pkg-config --cflags --libs wayland-client` before the long build. The separate `spark-script`
   benchmark links the Wayland client directly even if the CLI and editor build with dynamic loading. A version
   query alone can overlook a missing dependency such as `libffi.pc` in a custom sysroot. For window tests, use a
   running display server or Xvfb. A usable wgpu adapter is required: a renderer test that cannot create a device
   fails the gate instead of skipping.
4. Run `python tools/verify.py --install-tools --jobs 2` (`python3` on Unix if needed) to install the CLI and editor
   minimum Rust versions through Rustup, the pinned Cargo dependency checkers and the verified luau-lsp analyzer.
   The gate checks the plugin versions against `tools/release-matrix.toml` and runs `spark check --types` with the analyzer.
   A locked build is not an offline build: dependency checks still refresh advisory databases and registry metadata.
   A failed update must not be bypassed by accepting stale or incomplete results.
   Run the desktop gate:

```powershell
python tools/verify.py --snapshot --jobs 2
```

```sh
python3 tools/verify.py --snapshot --jobs 2
```

   `--snapshot` exports HEAD to a fresh directory under `target/gate-snapshot/`, checks the source digest before and
   after the run, and keeps Cargo outputs separate by revision in `target/gate-build/<sha16>`.
   The full gate refuses a dirty checkout on purpose; use
   `python tools/verify.py --quick` (format, Clippy, the gate's regressions, debug workspace tests) while iterating.
   The gate runs the ignored measurement tests with their recorded budgets and compares every golden, including
   the packed game, against the committed image.

5. Read `target/release-gate/report.json`. Check the run timestamps, `completed`, `passed` and source first.
   A working tree with `dirty_at_start: true` names its parent commit, not a verified release. The snapshot
   reports the digest of the exported files. The report records the commit SHA, platform, architecture, detected GPU, and
   each check's result and any failure or skip reason. Every required check must pass. Preserve the report
   alongside the archive. Quick mode is a development check.
6. Perform the manual editor, input, audio and native-dialog checks on each supported platform, including a clean
   machine without the Rust development toolchain. The automated artifact smoke uses a temporary installation and
   a PATH with no Rust tools. It opens the scene project in the installed GUI editor and waits for a frame.
   Apply these checks to each platform before promoting it from its [current scope](#current-preview-scope).

### Windows graphics matrix

Add `--windows-graphics` to a Windows snapshot command to require a real Vulkan adapter and a
real Direct3D 12 adapter. The command builds and installs once,
then compares each approved image twice using the same frame count, size and matrix tolerances.
The installed CLI reports the actual adapter, device type and backend in `spark doctor --json`.
A fallback API, software adapter or missing comparison fails the run. The report lists both adapters,
the comparison errors and baseline digest for each image. The primary example rows are Vulkan; the
`dx12/` rows are Direct3D 12. Extra private goldens stay separate from the public 29 on both APIs.
Other installed-player checks remain on Vulkan. Two APIs on one GPU are not two hardware targets.

The minimum renderer-test count in the matrix is a coverage floor, not a count of physical devices.
A renderer test can initialize on software Vulkan. Record the actual adapter for every required API;
a software run cannot replace hardware verification on the target desktop.

### Frame and memory budgets

Use the installed **release** CLI, a quiet machine and the same driver. Save each JSON result along with the
executable's `spark --version --json`. Capture each target separately; two APIs on the same board are not two GPUs.

```sh
python tools/gpu_budget.py /path/to/spark --scene graphics/reflection-probes --sweep --frames 360 --size 960x540
python tools/gpu_budget.py /path/to/spark --scene graphics/day-cycle --sweep --frames 360 --size 960x540
python tools/gpu_budget.py /path/to/spark --scene graphics/gi-probes --sweep --frames 360 --size 960x540
```

Each command runs one `spark report` against a temporary copy. `--sweep` adds TAA, a moving foreground cube and
a lateral camera move that cuts to the other side every 90 ticks. The gallery refreshes a 32-pixel probe
continuously. The GI sweep replaces the small fixed volume with a camera-following 17×17×17 grid at
2 m spacing and moves an emissive cube through it. For a meaningful p95, the total and peak upload
sizes must prove that more than 5% of steady draws updated the atlas, even after discounting warmup.
The grid must still be refreshing on the final draw. Without `--sweep` the GI example
measures an already settled room after warmup. Any example works as-is without `--sweep`;
`--input` takes a replay path relative to it.
The report records the full executable hash, scene hash, adapter, driver, output and internal sizes, warmup,
p50/p95/p99, missed 60 Hz budgets and probe publication latency. These are offscreen CPU timings through
submission and completion, **not** presented FPS. Review motion boundaries separately; a timing run does not
prove image quality.

Choose ceilings before testing a candidate. Repeat the command with the **previous** capture's `--match KEY`
and one or more limits: `--max-p95-ms`, `--max-p99-ms`, `--max-probe-p95-ms`, `--max-gi-cpu-p95-ms`,
`--max-allocated-mib`,
`--max-dedicated-mib`, `--max-shared-mib`. For example, append `--match KEY --max-p95-ms 16.67` for a 60 Hz
p95 target, not a universal promise. Use `--backend dx12` on Windows for a separate capture. Missing metrics,
a different workload or driver, a debug build or a software adapter cannot pass a hardware budget.
A capture without limits is only `recorded`. Reflection publication latency is distinct from CPU time preparing
diffuse GI on active draws. Where available, the latter's trace, request, application and atlas upload peaks
are checked separately, including startup; a run without steady samples cannot meet a time limit.

The allocator snapshot is taken at the last frame and is **not** peak VRAM. Windows dedicated/shared figures
are separate, sampled OS counters for the report PID, including startup, approximately every 100 ms. They can
miss spikes. A counter error, multiple devices or fewer than two paired samples makes the limits unavailable;
increase the run length if necessary. Do not sum these peaks or add them to the wgpu snapshot.

### Matched scene-node workload

```sh
python tools/compare_actors.py /path/to/spark /path/to/godot
```

This optional local comparison runs Spark, Godot 4, Godot 4, Spark in separate processes. Each edits 576
individual cubes sharing one mesh and material. Both scripts perform the same coordinate arithmetic; a
separate reference checks the final transforms. Each run keeps 180 samples after 30 warmup updates. The default
times **only the script loop**; it excludes startup, rendering and work deferred until after the callback.
Spark still needs a Vulkan adapter for initialization. Godot uses its dummy display. The preflight separately
checks that Spark submitted all 6,912 triangles at 960×540. A Godot editor binary is not an exported player;
compare like builds and keep the reported versions, hashes and per-run distributions.

On a hardware Vulkan desktop at 100% scaling, add `--windowed` for 960×540 callback intervals with VSync
requested off. Keep the windows visible. Both use a 60° vertical FOV, an unlit white grid, no shadows and
no AA. The capture checks the reported Vulkan adapter name, Godot Forward+, physical viewport and drawn
frames. On systems with identical adapters verify device selection separately. Window intervals include other
engine work and scheduling; they are neither hardware timestamps nor a guarantee of screen refresh. Neither
mode ranks entire engines or replaces native release acceptance.

### Linux and macOS graphics

Full snapshots, including public previews, select Vulkan on Linux x64 and Metal on macOS ARM64 for
the renderer tests and the installed CLI. The report lists the requested API in `golden_backends` and
the actual `spark doctor --json` result in `graphics_adapters`. A different API, a missing adapter or a
device not reported as integrated or discrete blocks this check. Software or virtual rendering can still
be inspected with `spark screenshot`; it is not native GPU acceptance. The quick source check does not
force a backend. Passing a headless image comparison does not verify a window, audio or input.

### Private fixture run (not a self-contained release)

The snapshot runs the gate and matrix committed at HEAD. It never imports untracked scenarios
or an evaluator from the working tree by default. Missing required inputs block acceptance.
The quick check uses the working tree, including local tests, and is not release evidence.

To run the same checks with explicitly supplied, reviewed inputs, use all three options together:

```sh
python3 tools/verify.py --snapshot --jobs 2 --scenario-pack /private/scenarios.zip --scenario-sha256 "$ZIP_SHA256" --bench-dir /private/bench
```

The ZIP must contain only the original 14 files named `examples/<game>/tests/<name>.luau`
(no directory entries). The evaluator directory supplies `bench.py`, `README.md`, `tasks/` and `tests/`;
results and Python caches are not inputs. It contains executable Python and task commands. Use only a
trusted evaluator. The gate pins the relative names and bytes of both trees in the release matrix and
checks the ZIP hash separately before staging private copies outside the exported source. A digest
identifies reviewed code; it is not a sandbox. The ordinary selftest and task 9 still run.

The `desktop-external` report and archives go only to `target/release-gate/external-fixtures/`.
The report records the commit, unmodified source digest, ZIP and fixture digests, and `self_contained: false`.
Even a pass here does not replace the ordinary snapshot report or qualify its archive for publication.

A reviewed set with additional visual references can instead be supplied with:

```sh
python3 tools/verify.py --snapshot --jobs 2 --private-inputs /private/inputs --private-sha256 "$MANIFEST_SHA256"
```

The directory contains the same `scenarios.zip` and `bench/` as above, plus `goldens/<game>.png`
and a UTF-8 `manifest.json`. Obtain its SHA-256 separately from the reviewer. Manifest format 1
uses `format: 1`, `bench_sha256` and `scenarios_sha256` from the release matrix, `scenario_zip_sha256`,
`golden_reference` (the reviewed reference commit) and `extra_goldens` (game name → PNG SHA-256).
Hashes are lowercase hex. Extra images name top-level examples only; they cannot replace official
baselines. The same tolerances apply. The report lists each as `example/<game>/external-golden`,
separate from the committed catalog. This mode is still private, never a self-contained release,
and does not score a model. Neither the distribution nor the install-check kit contains these inputs.

### Second desktop: test the actual archive without a checkout

After verifying its install, the desktop gate creates a separate `spark-<platform>-<sha12>-install-check.zip`
beside the release archive. Copy **both** archives to the intended platform. Check their SHA-256 values against
the trusted gate report before running anything; a checksum bundled with an untrusted download is not a signature.
Extract only the check kit to a fresh, writable, executable directory. From it, using Python 3.11+:

```sh
python tools/verify.py --check-archive /path/to/spark-windows-x64.zip
```

On Unix use `python3` and the matching `.tar.gz`. No Git, Cargo, SDK or source checkout is required. The kit
compares the archive, installed executables and embedded build identities to that exact candidate, checks a hardware
GPU, creates and runs the templates, briefly opens the editor and compares a standalone player's render against the
committed golden. It extracts just the player from each game archive and verifies two independent save slots across
launches. In `open-world`, a recorded flight must load and unload cells within budget with no streaming errors.
The receipt includes the player hash, adapter and streaming counters. The shipped installer runs in a temporary profile without
changing PATH. A changed archive fails **before** its installer runs.

Collect the new `spark-install-receipt-*/report.json` and separately record the host, whether it is a second clean
machine without Rust, and real keyboard, controller and audio checks. `host_tools_on_path` is an observation, not
proof that a toolchain is absent. The receipt is explicitly an installation smoke, never a build or platform sign-off.
A kit made with external fixtures retains `source_mode: desktop-external` and cannot turn that run into a release.

## 2. Build distribution files

The full gate builds the locked release CLI and GUI editor, packages both executables, tests a fresh install and
reinstall, and verifies that a missing, broken or mismatched editor is rejected without replacing the old pair or
unrelated files in the install directory. Both installed executables must report the
candidate version and commit. The gate enumerates templates with `spark new --list-templates`, finds games under
`examples/` and their routes under `tests/scenarios/`, and compares the baselines listed in [the desktop matrix](../../tools/release-matrix.toml). The installed CLI builds
a packed game, which is then copied out of the project and run without source files. The archive and its SHA-256
file are in `target/release-gate/`. Keep the archive that passed these checks for the candidate SHA.

Close running Spark processes before updating. Both installers compare CLI and editor versions and revisions
before replacing either executable. Legacy pairs without a revision are compared by version only. For a CLI-only
archive, explicitly set `SPARK_CLI_ONLY=1` and choose a `SPARK_BIN` with no existing editor. This never updates just
the CLI beside an older editor. If Windows keeps a backup locked, the installer prints its exact path. Check the
new installation and close the old process before removing that backup. Incomplete rollback leaves the recovery
directory in place and reports its location.

Assemble `SHA256SUMS` from the individual `.sha256` files produced by the gate for this release.

## 3. Sign and publish

Signing is optional for pre-alpha builds but required before a stable trust claim:

```sh
minisign -G -p spark.pub -s spark.key
minisign -Sm SHA256SUMS -s spark.key
```

Keep `spark.key` offline and never commit it. Publish `spark.pub` in the repository and website. Preview self-update
is disabled. Keep it disabled until the updater verifies a signed checksum list using the published key.

Create and push the version tag only after the local artifacts are reproducible:

```sh
git tag vX.Y.Z
git push origin vX.Y.Z
```

Attach archives, individual `.sha256` files, `SHA256SUMS`, its signature when available, and the manual installers.
Test a fresh install against the draft. The desktop gate checks that the installed preview's `spark update --self` refuses
unsigned and corrupt local inputs without replacing the installed pair. Publish after the owner approves distribution.

## 4. Post-release verification

On one clean machine per supported platform:

1. Install from the public release.
2. Create one 2D, one 3D and one app template.
3. Run `spark check`, `spark test`, one golden comparison and a packaged executable.
4. Open and save a scene in `spark-editor`.
5. Record only pass/fail and platform in `STATUS.md`; add open risks to its table.

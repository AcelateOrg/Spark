# 0017 FMOD Studio and Wwise as guests

Status: accepted. Date: 2026-12-23.

## Context

Studios bring their sound in FMOD Studio or Wwise. Both are licensed: their headers, libraries and samples may be neither in
this repository nor in a release of Spark, and nobody who builds Spark should need them. FMOD has a C interface. Wwise has a
C++ interface that differs between releases, so no table of its functions can be written down once.

## Decision

- **The user brings the libraries, the engine finds the functions by name at run time.** They lie in `native/bin/<system>/`, the
  folder of native modules. So the trust question of a downloaded project (`spark native trust`), the copy that runs and what
  `spark build` ships are the ones that exist. A second folder would have needed all of it again.
- **FMOD through its C functions.** `spark-middleware/src/ffi/studio.rs` declares only what is used, and only functions that are
  the same in 2.02 and 2.03. `FMOD_Studio_System_Create` takes the version of the header and refuses another one; nothing
  else is called before it agreed. Without `version` in `game.toml` the known versions are asked one by one. Sizes of the three
  structs are checked when Spark is compiled.
- **Wwise through a bridge.** Spark ships the source of a small C library (`spark-middleware/sdk/`), the user compiles it with
  their SDK. Its interface is ours and has a number; Spark asks for the number first.
- **One interface above both.** `spark_core::audio::middleware` knows voices, emitters, kept parameters, pause and listeners, and
  is part of `world.audio`: mute, the debugger, a restart and a moved origin reach it like Spark's own sound. A backend
  implements `Backend` and only passes things on. What an engine cannot do (a bus volume in Wwise) is an error that names
  the way the engine has for it, not an imitation.
- **Callbacks are lists.** The engines call from their own threads. The callback copies what it heard into a list, the frame
  reads the list, and scripts get events (`middleware_marker`) at the place in the frame where the beats of `sound.music` come.
- **All unsafe code is in `spark-middleware/src/ffi`.** Libraries are never unloaded. A stale handle is an error of the engine
  behind it, not a crash.

## Consequences

- Spark's mixer and the guest share nothing: two outputs, no common buses, occlusion or reverb zones.
- Banks are read into memory, so a built game stays one file. Files that Wwise streams need a folder on the disk.
- The browser has no libraries to load: `middleware` answers with an error, `spark build --web` stops.
- No test of the repository runs a real FMOD or Wwise. The code was checked against stand-in libraries with the same functions
  that write down their calls. A new release of either has to be tried by somebody who has a licence.

## Rejected

- Crates that bind FMOD or Wwise: they need the SDK to compile, and tie Spark to one release.
- A module of the game (`native.load`) instead of a part of the engine: positions, pause and the end of the game would be the
  work of every game.

# 0015 Engine-native video playback

Status: accepted. Date: 2026-12-10.
Roadmap: MEDIA-VIDEO.

## Context

A game needs cut-scenes, an intro, a tutorial clip or a looping background screen. Shipping a video decoder in the
engine must not drag in a system codec (Media Foundation, AVFoundation, GStreamer), a ffmpeg DLL or a C dependency, and
the result has to behave the same on Windows, Linux and macOS. At the same time the simulation has to stay
deterministic: the same script and the same fixed steps must show the same frame on every run, including in headless
`spark check` and `spark test`.

No existing Rust crate gives a small, dependency-free, cross-platform container plus decoder that we control. The
container is also trivial compared with a real codec, so the engine owns it.

## Decision

The engine ships `spark-video`, a pure-Rust crate with the container, an RLE decoder, an encoder for authoring tools and
a background player. The game-facing API is `Video.load(path, opts)` in Luau; the world-side glue lives in
`spark-core/src/video.rs`.

### Container: Spark Video v1 (`.spv`)

A fixed 36-byte header, a frame table, then an optional WAV blob and the frame blobs:

| offset | field | |
|---|---|---|
| 0 | magic `SPKVID01` | 8 bytes |
| 8 | version `u16` | 1 |
| 10 | flags `u16` | bit 0: embedded audio |
| 12 | width `u16` | pixels |
| 14 | height `u16` | pixels |
| 16 | fps numerator `u32` | rate = num / den |
| 20 | fps denominator `u32` | |
| 24 | frame count `u32` | |
| 28 | audio byte length `u32` | 0 without audio |
| 32 | reserved `u32` | 0 |
| 36 | frame table | `frame_count * (u32 offset, u32 length)` |
| after the table | audio | RIFF/WAVE |
| after the audio | frames | back to back |

Every frame is RGBA8, row-major, top-left origin, and is stored as a sequence of tokens:

- `TOKEN_REPEAT = 1`: `u16 count` then one RGBA pixel, repeated `count` times.
- `TOKEN_LITERAL = 2`: `u16 count` then `count` RGBA pixels.

The decoder rejects a header that does not match, a table or blob that runs past the end, a token that would overrun
the frame, and a frame count, size or audio length over the documented limits, with a `VideoError` that carries a
stable message. Nothing panics on bad input, and nothing reads outside the file.

The format is deliberately not a general codec: no inter-frame prediction, no delta frames, no alpha modes. That keeps
the decoder small enough to audit, makes seeking O(1) (a frame blob is indexed by its table entry) and lets an authoring
helper write the file from any source without linking the engine. A 64x36 12-frame clip with flat art is tens of
kilobytes; a photo-like clip is large, which is the expected trade for a codec-free format.

### Playback

`Player` owns a worker thread. The thread decodes frame `n` and sends it to the frame thread; the simulation clock is
advanced only by `Player::update(dt)` inside the animation phase, so playback time is a function of the fixed steps,
not of wall time or decode speed. Automatic playback may therefore display a frame one update behind the clock;
`seek` waits (bounded by `SEEK_TIMEOUT`) for the exact frame and makes scrubbing deterministic. Decoder generations
prevent a late reply for an older position from overwriting a newer seek. Looping wraps with `rem_euclid`; a
non-looping clip stops at the duration, keeps its last frame and reports `ended` once through `video_ended`.

The first frame is decoded during `Video.load`, so the texture is ready before the first draw. `Video.load` starts
paused unless `autoplay` is set. The frame is uploaded with the existing `Assets::add_texture` /
`update_texture` path and pinned across `assets.reload()`; `destroy` frees and unpins it. Each clip also owns an audio
handle for its embedded WAV, created paused and driven by `play`, `pause`, `seek`, `stop`, `set_volume` and the loop
wrap, so picture and soundtrack stay together. A missing audio device is the existing `unavailable` case: calls do
nothing and the picture still plays.

`MAX_VIDEOS` clips per world is a named limit because each clip holds a decoder thread and a full frame texture; a game
that needs more destroys clips it no longer shows.

## Consequences

- No system codec, no ffmpeg at runtime, no C dependency; the workspace stays pure Rust for this feature.
- Authoring is an offline step: an encoder (`spark_video::Encoder`) and optionally a helper that uses ffmpeg on the
  author's machine. The engine never needs ffmpeg.
- Large or photographic clips are big. The format favors short cut-scenes, UI loops and stylized art.
- The texture path reuses the existing GPU upload, so a clip is drawn with the same material and filtering as any
  other texture.
- The background worker means a dropped frame behind the clock is visible during normal playback; use `seek` when an
  exact frame matters (a cut, a screenshot, a test).

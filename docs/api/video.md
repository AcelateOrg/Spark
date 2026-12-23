# Video playback

> Engine-native `.spv` clips with an optional soundtrack: load, draw on a material, seek, loop and end.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Video

Engine-native `.spv` clips, decoded in pure Rust: no system codec, no ffmpeg, the same file on Windows, Linux and macOS.
The format is RLE-compressed RGBA frames plus an optional WAV soundtrack (ADR 0015 in the engine repository). Author the
clip once (the encoder is `spark_video::Encoder`; an ffmpeg-based helper can build `.spv` from a video on the author's
machine), ship it under `assets/` and load it like any other asset.

- `Video.load(path, { looping=false, volume=1, autoplay=false })` -> Video; starts paused on the first frame unless
  `autoplay`, so the picture is ready before the first draw. `Video.max` is the per-world limit (destroy clips you no
  longer show).
- Fields: `width`, `height`, `fps`, `duration` (seconds), `time` (seconds, follows the simulation clock), `frame` (index
  shown now), `texture` (the current frame as a Texture), `playing`, `paused`, `looping`, `ended`.
- Methods: `play()`, `pause()`, `seek(seconds)`, `stop()`, `set_volume(v)`, `set_looping(on)`, `destroy()` (true when it
  removed the clip).
- Draw it on a material: `spawn(Mesh.quad(16, 9), Material.texture(clip.texture):with_unlit(true))`. The texture is
  updated in place every frame, so the quad keeps sampling the newest frame.
- `seek` waits for that exact frame, which makes it deterministic and good for scrubbing; normal playback may show a
  frame one update behind the clock because decoding runs on a worker thread.
- A non-looping clip stops at its duration and sets `ended` once; `on("video_ended", function(clip) ... end)` reports it.
  Playing an ended clip starts it again from the first frame. A looping clip wraps with `rem_euclid`.
- The embedded soundtrack starts, pauses, seeks and loops with the picture.

```lua
local clip = Video.load("assets/intro.spv", { autoplay = true })
spawn(Mesh.quad(16, 9), Material.texture(clip.texture):with_unlit(true), { position = vec3(0, 2, 0) })
camera.position = vec3(0, 2, 12)
camera:look_at(vec3(0, 2, 0))
on("video_ended", function() clip:destroy() end)
```

### Recording

`recording.start({ fps = 60 })` writes what the game shows and plays into an `.avi` file that any player opens, in the
`recordings` folder next to the saves; it returns the path. `recording.stop()` finishes the file: one that was not
finished does not play. While it runs, `recording.active` is true and `recording.time` counts.

```lua
function update()
    if input.pressed("f9") then
        if recording.active then recording.stop() else print("recording to", recording.start()) end
    end
end
```

- The files are large (about 100 MB a minute at 1080p). A new part (`name-2.avi`) begins before 2 GB and when the window
  changes its size.
- The volume of the speakers is not in the recording, the volume of the buses is.
- Checks, tests and servers record nothing.
- For a trailer: `spark mygame --headless --frames 1800 --size 3840x2160 --record trailer.avi` draws every frame, however
  long it takes, with even steps of time and without sound. `--record` with a window records it as it is played.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `Video` (table)

```luau
Video.load(path: string, opts: VideoOptions?) -> Video
Video.max: number
```

- `load`: engine-native `.spv` clip with an optional WAV soundtrack; the first frame is ready when it returns
- `max`: the most clips one world can hold

### `Video` (class)

A `.spv` clip decoded at runtime with no system codec (`Video.load`). Its texture follows the playback position.

```luau
video.width: number
video.height: number
video.fps: number
video.duration: number
video.time: number
video.paused: boolean
video.playing: boolean
video.looping: boolean
video.ended: boolean
video.frame: number
video.texture: Texture
video:play()
video:pause()
video:seek(seconds: number)
video:stop()
video:set_volume(volume: number)
video:set_looping(on: boolean)
video:destroy() -> boolean
```

- `width`: frame size in pixels
- `fps`: frames per second
- `duration`: length in seconds
- `time`: playback position in seconds; it follows the simulation clock
- `paused`: true while the clock is frozen
- `playing`: true while the clock is advancing
- `looping`: wrap at the end instead of ending
- `ended`: true once a non-looping clip reached its end
- `frame`: index of the frame the texture shows now
- `texture`: the pixels of the current frame; a material with this texture moves as the clip plays
- `seek`: jump to `seconds` and show that exact frame; the soundtrack follows
- `stop`: rewind to the first frame and pause
- `destroy`: stops the soundtrack and drops the texture; true when this call removed the clip (false when it was already gone)

### `VideoOptions` (type)

```luau
type VideoOptions = { looping: boolean?, volume: number?, autoplay: boolean?, }
```

- `looping`: `boolean?` - wrap to the first frame instead of ending (the soundtrack restarts too)
- `volume`: `number?` - soundtrack volume, 1 = original
- `autoplay`: `boolean?` - start playing immediately; the default shows the first frame and waits for `play`


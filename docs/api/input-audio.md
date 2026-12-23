# Input, time and sound

> Keyboard, mouse, gamepad and IME input; time; sound and buses.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Input and time

- `input.down(key)`, `input.pressed(key)` (this frame), `input.released(key)`
- `input.repeated(key)` - went down **or auto-repeated** this frame (key held, OS repeat rate): menus, text fields, held Backspace
- `input.text()` -> string typed this frame (keyboard layout and IME aware: `"A"` with shift, `"ё"`, `"日本"`; no control
  characters - check `"enter"` / `"backspace"` with `input.pressed` / `input.repeated`). `""` when nothing was typed.
  ```lua
  name ..= input.text()
  if input.repeated("backspace") and #name > 0 then name = string.sub(name, 1, utf8.offset(name, -1) - 1) end
  ```
- keys (physical positions, US layout names; work the same on every OS):
  - letters / digits: `"a"`..`"z"`, `"0"`..`"9"`
  - `space enter escape tab backspace left right up down`
  - modifiers: `shift ctrl alt super` (either side) or `lshift rshift lctrl rctrl lalt ralt lsuper rsuper`
    (`super` = Windows key / Cmd on macOS; aliases `meta cmd win`)
  - punctuation: `minus equal bracketleft bracketright backslash semicolon quote comma period slash backquote`
    (or the character itself: `"-" "=" "[" "]" "\\" ";" "'" "," "." "/" "`"`)
  - `insert delete home end pageup pagedown capslock numlock scrolllock printscreen pause menu`
    (aliases `ins del pgup pgdn`)
  - numpad: `numpad0`..`numpad9`, `numpad_add numpad_subtract numpad_multiply numpad_divide numpad_decimal`
    (numpad Enter is `enter`)
  - `f1`..`f24`; `esc`, `return` also work. An unknown name is an error that lists every key.
- `input.mouse_down(btn="left")`, `input.mouse_pressed(btn)`, `input.mouse_released(btn)`;
  buttons `left right middle back forward` (side buttons 4 / 5; aliases `mouse4 mouse5`)
- `input.mouse()` -> x, y in pixels; `input.mouse_delta()` -> dx, dy; `input.wheel()` -> number
- `input.lock_mouse(on=true)` - hide and capture the cursor for FPS mouse look (`mouse_delta` = raw motion); released automatically when the window loses focus, re-locked on focus. `input.mouse_locked()` -> bool. Typical: lock on click, unlock on Escape.
- Gamepads (XInput / DirectInput / SDL mappings, hot-plug). `pad` = 1-based pad number; omit it to accept any pad.
  - `input.pad_down(button, pad?)`, `input.pad_pressed(button, pad?)`, `input.pad_released(button, pad?)`
  - buttons (Xbox names; PlayStation: a = cross, b = circle, x = square, y = triangle):
    `a b x y lb rb lt rt back start lstick rstick up down left right` (d-pad = `up down left right`)
  - `input.pad_axis(axis, pad?)` -> number; axes `left_x left_y right_x right_y` (-1..1, up = +1, dead zone applied),
    `lt rt` (0..1). `input.pad_stick("left"|"right", pad?)` -> x, y
  - `input.pads()` -> number connected, `input.pad_name(pad=1)` -> string or nil
  - `input.rumble(low, high, seconds, pad?)`: vibration, 0..1 for the heavy and the light motor; `input.rumble(0)` stops it
  - `input.motion(pad?)`: motion sensors (DualShock 4 and DualSense, by cable or Bluetooth; `nil` for other pads): `gyro` in
    radians per second, `acceleration` in g, `down` = where the ground is. Aiming with the pad:
    `local m = input.motion() if m then yaw += m.gyro.y * time.dt pitch += m.gyro.x * time.dt end`. Steering with it:
    `math.atan2(m.down.x, -m.down.y)` is how far it is rolled (right = positive). The first call turns the sensors on, and drift is removed
    while the pad lies still. Not in the browser. On Linux the player needs access to the `hidraw` devices (Steam sets that up)
- `input.any_pressed()` -> any key, mouse button or pad button this frame ("press any key")
- `time.dt`, `time.elapsed` (seconds), `time.frame`, `time.fps`, `time.unscaled_dt`, `time.unscaled_elapsed`
- `time.scale` (read/write: 1 normal, 0.5 slow motion, 0 pause), `time.fixed_dt` (read/write, default 1/60). Presses made during a
  pause are seen by `update`, never by `fixed_update` after it

### Actions (rebindable input)

Use WASD or the left stick to move the sphere. Hold the left mouse button to go faster.
Press Space or the gamepad's A button to return to the center.

In strict Luau, give the bindings table a type before passing it to `input.bind`.
This lets actions with a single binding and actions with a list share the same table.

```luau
--!strict
local controls: {[string]: string | {string}} = {
    reset = { "space", "pad:a" }, boost = "mouse:left",
    left = { "a", "pad:left_x-" }, right = { "d", "pad:left_x+" },
    down = { "s", "pad:left_y-" }, up = { "w", "pad:left_y+" },
}
local hero: Object

function start()
    input.bind(controls)
    hero = spawn(Mesh.sphere(0.35), "#74e9cf", { name = "Hero" })
    camera.position = vec3(0, 5, 8)
    camera:look_at(hero.position)
end

function update(dt: number)
    local move = input.vector("left", "right", "down", "up")
    local speed = if input.action("boost") then 8 else 4
    hero.x = math.clamp(hero.x + move.x * speed * dt, -3, 3)
    hero.z = math.clamp(hero.z - move.y * speed * dt, -3, 3) -- forward is -Z
    if input.action_pressed("reset") then hero.position = vec3(0, 0, 0) end
end
```

- Bindings: a key name, `mouse:left`, `pad:a` (any pad), `pad:left_x+` / `pad:left_x-` (half of an axis; down from 0.5 on), and several
  at once: `ctrl+s`, `pad:lb+pad:a`
- `input.held(a)` -> seconds it has been held; `input.held(a, 0.6)` -> true in the frame the press gets that long; `input.tapped(a)` -> let go
  after a short press
- Action sets: `input.action_set("menu", { confirm = "enter" })`, `input.use_sets("menu")`. An action of a set that is off is up; the key that
  turned a set on counts there only after it was let go.
- Combos: `input.combo("hadouken", { "down", "right", "punch" }, 0.3)`, then `if input.combo("hadouken") then ... end`
- `input.bind(action, binding_or_list)` / `input.bind({ action = bindings, ... })` replace the bindings; `input.bindings(action?)` reads them
- `input.action(a)`, `input.action_pressed(a)`, `input.action_released(a)` (also correct in `fixed_update`), `input.strength(a)` 0..1,
  `input.axis(minus, plus)` -1..1, `input.vector(left, right, down, up)` -> vector with `x`, `y` and length at most 1.
  A key counts 1, a stick binding its analog value. An unknown action is an error.
- `input.dead_zone(value)` sets a radial dead zone for the sticks, 0..0.95 (default 0.15): inside it an axis is 0, and the
  remaining travel is rescaled to 0..1, so the output has no jump at the edge.
- Controls menu: `local b = input.captured()` is what was pressed this frame (`"k"`, `"pad:x"`, nil), bind it and keep it
  with `save.set("controls", input.save_bindings())`; at start `local c = save.get("controls") if c then input.load_bindings(c) end`.
  `save_bindings()` returns plain data (`{ jump = { "space" } }`); `load_bindings(t)` checks it first (an unknown binding is an
  error naming the action and the text) and replaces every action.
- `restart()` and hot reload forget the actions: bind them in `start()`.

## Sound

kira. Paths are relative to the game folder. wav, ogg, mp3, flac.

- `sound.play(path, { volume=1, pitch=1, pan=0, loop=false, fade_in=0, bus })` -> Sound
- 3D sound: `sound.play(path, { at = vec3(...) | object, range = 20, loop = true })` - volume falls to 0 at `range`, panned relative to the camera, follows the object every frame; `s:set_position(vec_or_obj)` moves it (only for a sound played with `at`; on a 2D sound it is an error)
- Add `hrtf = true` to a positional sound for analytic binaural headphone playback. It models interaural delay and
  frequency-dependent head shadow using a generic head; recorded individual HRTF measurements are not required.
  The sound follows the camera orientation and is mixed through the requested bus.
- `occlusion = true`: a physics body between the camera and the sound makes it quieter and removes its high
  frequencies. The change is smoothed over a quarter second, so a wall appearing or vanishing is not a click.
- `bend = true`: behind a wall the sound comes around it. The engine looks for the shortest way through the open doors and
  past the corners: the sound is heard from the corner, as loud as the way is long, and duller the more it turns. With no
  way around it is only damped, as with `occlusion`. The search takes a few rays a frame for each such sound, so the
  corner may take a moment to be found.
- `doppler = true`: the pitch follows the relative speed of the source and the listener - it rises while they close
  in and falls while they move apart. The camera counts as the listener, and teleporting a source does not create a
  sonic boom.
- `s:pause(fade=0)` and `s:resume(fade=0)` affect just this voice, not its bus.
- `s:stop(fade=0)`, `s:set_volume(v, fade=0)`, `s:set_pitch(v, fade=0)`, `s:set_pan(-1..1)`, `s.playing`
- `sound.volume` (master, read/write), `sound.stop_all(fade=0)`, `sound.enabled()` (false when no audio device, e.g. tests; calls then do nothing)
- Missing file or unknown option -> error with the looked-up path.
- `near` keeps the full volume up to a distance, and `falloff` shapes the way from there to `range`: `"smooth"` (default),
  `"linear"`, `"inverse"` (the open air), `"flat"`, or your own points `{ { 0, 1 }, { 0.2, 0.5 }, { 1, 0 } }` (share of the
  way, volume).

**Sounds with a name.** Steps, shots and hits need several recordings, or the ear hears the machine. `sounds.toml` next to
`game.toml` describes them once, and `sound.play` takes the name instead of a path:

```toml
[step_grass]
files = ["sounds/grass1.ogg", "sounds/grass2.ogg", { path = "sounds/twig.ogg", volume = 0.6 }]
volume = [0.8, 1]
pitch = [0.94, 1.06]
range = 15
bus = "sfx"

[alarm]
files = "sounds/alarm.ogg"
range = 80
near = 5
falloff = "inverse"
limit = 1
cooldown = 2
```

- `pick = "shuffle"` (default) plays every file once in a random order, never the same twice in a row; `"random"` follows
  the `weight` of the files, `"order"` goes down the list.
- `limit` is the most of them at once: the oldest makes room, or with `steal = false` the new one is not played. The same goes
  for `cooldown` seconds after one was played. `sound.play` then returns a sound that is not `playing`.
- `sound.define(name, spec)` does the same from a script, `sound.names()` lists them. Options of `sound.play` go on top.
- A surface can carry the name: `step = "step_grass"` in `surfaces.toml`, then `sound.play(physics.surface(name).step, { at = p })`.

**The sound of an object** is its `sound` component: `radio:sound({ sound = "sounds/radio.ogg", range = 12 })`, or the
Inspector. It starts with the scene (`autoplay = false` waits for `radio:sound():play()`), loops, follows the object and
ends with it.

**Voices.** At most `sound.max_voices` sounds (128) are heard at once, and `bus.max_voices` limits a bus. The higher
`priority` stays, then the louder and the newer one. A loop that lost its voice, or that is out of range, costs nothing: it
goes on in silence and comes back at the place it would have reached. `sound.voices()` counts both kinds.

Reverb zones: a box in world metres gives every sound the reverb of the room its listener stands in. Zones fade in
over 3 metres beyond their edge, so walking from a hall into a cave crossfades the two instead of switching.
Presets are `"hall"` (large, long tail), `"room"` (small), `"cave"` (long and bright) and `"outdoor"` (short and damped).

- `local z = sound.reverb_zone({ min = vec3(-8, 0, -8), max = vec3(8, 4, 8), preset = "cave", mix = 0.6 })`
- Your own walls: `decay` (seconds until a sound is gone) and `damping` (how much of the highs they swallow, 0..1) instead of
  a preset or on top of one; `fade` is the width of the edge in metres. A tiled bathroom is `{ decay = 1.2, damping = 0.05 }`.
- `z.mix` (0..1, read/write), `z.decay`, `z.damping` (read/write), `z.preset` (read), `z:remove()`; overlapping zones add up and clamp at 1.
- A restart drops the zones, so a game that creates them in `start` does not stack them across runs.

Mixer buses: groups of sounds with their own volume / pause / stop (music, sfx, ui, voice...). A bus is created
by name on first use; sounds without `bus` go straight to the master output (`sound.volume` affects everything).

- `sound.bus(name)` -> Bus; `sound.play(path, { bus = "music" })` (name or Bus)
- `b.volume` (read/write, instant), `b:set_volume(v, fade=0)`, `b.paused` (read/write), `b:pause(fade=0)`,
  `b:resume(fade=0)`, `b:stop(fade=0)` (stops every sound on the bus), `b.name`
- `b:effects({ lowpass = 800, reverb = 0.4, room = 0.9 }, fade=0)`: under water, caves; `lowpass = false` / `reverb = 0` turn them off
- `sound.playlist({"music/one.ogg", "music/two.ogg"}, { bus = "music", crossfade = 2, looped = true })` starts a sequence, crossfading tracks using the actual playback position. The handle exposes `index` (1-based), `playing`, `paused`, `next`, `stop`, `play`, `pause`, `resume`, and `destroy`. Without an audio backend it is silent but still runs: `playing` is true and `index` advances by the length of each track in game time (`time.scale` does not change the pace, a pause stops it), so logic that follows the playlist works in tests.
- Bus effects also accept `compressor_threshold` and `compressor_makeup` (dB), `compressor_ratio`, `compressor_attack` and `compressor_release` (seconds). Set ratio to 1 to disable compression. The three-band EQ takes `eq_low`, `eq_mid`, `eq_high` (dB), `eq_low_frequency`, `eq_mid_frequency`, `eq_high_frequency` (Hz), and `eq_mid_q`.
- `delay_time` sets an echo delay between 0.001 and 2 seconds, `delay_feedback` controls repeats (0..0.99), and `delay_mix` controls the wet signal (0..1).

- Colour: `chorus_mix` with `chorus_rate` (Hz) and `chorus_depth`; `phaser_mix` with `phaser_rate` and `phaser_feedback`;
  `distortion_mix` with `distortion_drive` (dB); `pitch_shift` in semitones at the same speed; `limiter` in dB is a ceiling
  nothing gets through (`false` = off). A radio voice is `{ eq_low = -18, eq_high = -12, distortion_mix = 0.5 }`.
- `music:duck("voice")` turns the music bus down while something can be heard on the voice bus. `{ to = 0.35, attack = 0.15,
  hold = 0.3, release = 0.8 }` are the defaults, `music:duck("voice", false)` ends it.

If the output stream fails, the game keeps running and Spark tries to open the current default output.
Changing the OS default alone need not interrupt a working stream. After 20 failed attempts Spark reports
`unavailable` / `gave-up` but keeps probing every five seconds while the mixer is updated. There is no
guaranteed time to recovery. Reopening restores the mixer (bus volumes, effects and pause state) and resumes
playlists on the same track. One-shot and 3D sounds are not replayed.

`spark report --json` always includes `audio`. Without `--audio` it reports `unavailable` / `no-device`; with
`--audio` it tries to open the default output, reporting `open-failed` if that fails. Check `status`, not just
`device`: an `active` or `recovered` stream can have an empty name if the OS could not provide one. During an
outage the status is `lost` or `unavailable`. The `event` values are `opened`, `stream-error`, `lost`, `reopened`,
`reopen-failed`, `gave-up`, `no-device`, `open-failed` and `unreported`. The report also includes `recoveries`,
`last_gap_ms` (last completed outage, capped at 60,000 ms), the buses and `active_streams`. These numbers
describe the backend, not a measured audible interruption. With no backend, `sound.enabled()` is false.

**Music that follows the game** is made of sections, and a section of layers that play in step. The clock of the output device
starts them, so layers never drift apart and a change comes on the bar line:

```lua
local music = sound.music({
    bus = "music",
    sections = {
        { name = "calm", tempo = 96, layers = { pads = "music/pads.ogg", drums = { path = "music/drums.ogg", volume = 0.8 } } },
        { name = "fight", tempo = 140, bars = 16, layers = { all = "music/fight.ogg" } },
        { name = "won", tempo = 140, layers = { all = "music/won.ogg" }, next = "calm" },
    },
})
music:layer("drums", 0) -- not yet
function on_danger(on) music:layer("drums", if on then 1 else 0, 1.5) end
function on_fight() music:go("fight", { at = "bar", stinger = "music/hit.ogg" }) end
on("music_beat", function(m, bar, beat) if beat == 1 then emit("pulse") end end)
```

- `music:go(section, { at = "bar", fade = 0 })`: `"now"`, `"beat"`, `"bar"` (default) or `"end"`. With a `fade` both sections
  overlap.
- `bars` cuts a loop to a length; the files must be at least that long. `next` names the section that follows by itself.
- `music.section`, `music.bar`, `music.beat`, `music:set_volume(v, fade)`, `music:pause(fade)`, `music:resume(fade)`,
  `music:stop(fade)`. Without an audio device the music keeps its time and its beats, so a game that follows it can be tested.

**Sounds from numbers.** `sound.synth` makes a sound without a file:

```lua
sound.synth({ wave = "square", frequency = "A5", sweep = { to = "A4", time = 0.12 }, length = 0.12 })          -- a jump
sound.synth({ wave = "noise", decay = 0.5, sustain = 0, length = 0.6, filter = { cutoff = 900, envelope = 2 } }) -- a blast
local engine = sound.synth({ waves = { "saw", { wave = "square", ratio = 0.5 } }, frequency = 60,
    filter = { cutoff = 400 } }, { at = car, range = 60 })
function update() engine.frequency = 60 + speed * 3; engine.cutoff = 400 + speed * 40 end
```

- Without a `length` it goes on until `release()` (it fades within its release time) or `stop()`.
- The options are those of `sound.play`; `engine.sound` is the Sound itself for volume, position and pauses.
- `sound.render(patch, seconds)` gives the samples in a buffer of f32 (`buffer.readf32`), and
  `sound.from_samples(buffer, rate, opts)` plays samples of your own.

**The microphone** is closed until `mic.start()`. `mic.level` is how loud it is now, and `mic.read()` gives what was heard since
the last call. A device that is unplugged or that the player forbids closes it and leaves the reason in `mic.error`. In a
browser there is no microphone yet. Tests speak with `test.speak(samples)`.

```lua
-- pause menu: game sounds stop, the menu keeps its own bus
sound.bus("sfx"):pause(0.2)
```

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `input` (table)

```luau
input.down(key: Key) -> boolean
input.pressed(key: Key) -> boolean
input.released(key: Key) -> boolean
input.repeated(key: Key) -> boolean
input.text() -> string
input.mouse_down(button: MouseButton?) -> boolean
input.mouse_pressed(button: MouseButton?) -> boolean
input.mouse_released(button: MouseButton?) -> boolean
input.mouse() -> (number, number)
input.mouse_delta() -> (number, number)
input.wheel() -> number
input.lock_mouse(on: boolean?)
input.mouse_locked() -> boolean
input.pad_down(button: PadButton, pad: number?) -> boolean
input.pad_pressed(button: PadButton, pad: number?) -> boolean
input.pad_released(button: PadButton, pad: number?) -> boolean
input.pad_axis(axis: PadAxis, pad: number?) -> number
input.pad_stick(stick: "left" | "right", pad: number?) -> (number, number)
input.dead_zone(value: number)
input.pads() -> number
input.pad_name(pad: number?) -> string?
input.motion(pad: number?) -> PadMotion?
input.any_pressed() -> boolean
input.rumble(low: number, high: number?, seconds: number?, pad: number?) -> boolean
input.rumbling(pad: number?) -> (number, number)
input.action_set(set: string, actions: { [string]: string | { string } })
input.use_sets(...string)
input.sets() -> { string }
input.held: ((action: string) -> number) & ((action: string, seconds: number) -> boolean)
input.tapped(action: string, seconds: number?) -> boolean
input.combo: ((name: string, steps: { string }, window: number?) -> ()) & ((name: string) -> boolean)
input.bind: ((action: string, bindings: string | { string }) -> ()) & ((all: { [string]: string | { string } }) -> ())
input.bindings: ((action: string) -> { string }) & (() -> { [string]: { string } })
input.save_bindings() -> { [string]: { string } }
input.load_bindings(bindings: { [string]: string | { string } })
input.action(action: string) -> boolean
input.action_pressed(action: string) -> boolean
input.action_released(action: string) -> boolean
input.strength(action: string) -> number
input.axis(minus: string, plus: string) -> number
input.vector(left: string, right: string, down: string, up: string) -> vector
input.captured() -> string?
```

- `repeated`: went down or auto-repeated this frame (key held): menus, text fields
- `text`: text typed this frame (keyboard layout and IME aware, no control characters); "" if none
- `dead_zone`: radial dead zone of the sticks, 0..0.95 (default 0.15): inside it an axis is 0, the rest is rescaled to 0..1
- `motion`: Motion sensors of a pad (DualShock 4, DualSense), or of the first pad that has them; nil without sensors. The first call turns them on, so it also gives nil until they answer.
- `rumble`: vibrates a gamepad, or all: the heavy and the light motor 0..1 (default: the same), seconds (default 0.2, at most 10). Vibrations add up; 0 stops them. False when there is no gamepad.
- `rumbling`: how strongly the two motors turn now
- `action_set`: actions that work only while their set is on: "menu", "driving"
- `use_sets`: turns these sets on and every other one off; actions outside sets always work
- `held`: seconds the action has been held (0 = up); with `seconds`, true in the one frame it gets that long
- `tapped`: let go this frame after a press of at most `seconds` (default 0.25)
- `combo`: names a series of actions, at most `window` seconds apart (default 0.35); without `steps`: was it finished this frame
- `bind`: Actions: names bound to keys ("space"), "mouse:left", "pad:a", "pad:left_x+". Replaces the old bindings.
- `save_bindings`: the bindings as plain data for save.set: { action = { "space", "pad:a" } }
- `load_bindings`: replaces all bindings from save_bindings; an unknown binding text is an error naming the action and the text
- `strength`: 0..1 (how far a stick or trigger is pressed)
- `axis`: strength(plus) - strength(minus): -1..1
- `vector`: (x, y) from four actions: x = axis(left, right), y = axis(down, up), length at most 1 (diagonals are not faster)
- `captured`: what was pressed this frame, as a binding (a "press a key" menu); nil if nothing

### `PadMotion` (type)

```luau
type PadMotion = { gyro: vector, acceleration: vector, down: vector, }
```

Axes as the player holds the pad: x to the right, y up out of its face, z towards the player.

- `gyro`: `vector` - turning in radians per second, counter-clockwise: x = nose up, y = to the left, z = rolling to the left
- `acceleration`: `vector` - in g; a pad at rest reads 1 g upwards
- `down`: `vector` - where the ground is: a steady unit vector

### `time` (table)

```luau
time.dt: number
time.elapsed: number
time.frame: number
time.fps: number
time.unscaled_dt: number
time.unscaled_elapsed: number
time.scale: number
time.fixed_dt: number
```

### `sound` (table)

```luau
sound.play(path: string, opts: SoundOptions?) -> Sound
sound.synth(patch: SynthPatch, opts: SoundOptions?) -> Synth
sound.render(patch: SynthPatch, seconds: number?, rate: number?) -> buffer
sound.from_samples(samples: buffer | { number }, rate: number?, opts: SoundOptions?) -> Sound
sound.note(name: Pitch) -> number
sound.define(name: string, spec: SoundSpec)
sound.names() -> { string }
sound.music(opts: { sections: { MusicSection }, bus: (string | Bus)?, volume: number?, fade_in: number? }) -> Music
sound.playlist(tracks: { string }, opts: { volume: number?, pitch: number?, bus: (string | Bus)?, crossfade: number?, looped: boolean? }?) -> Playlist
sound.reverb_zone(opts: ReverbZoneOptions) -> ReverbZone
sound.bus(name: string) -> Bus
sound.volume: number
sound.max_voices: number
sound.voices() -> (number, number)
sound.stop_all(fade: number?)
sound.enabled() -> boolean
```

- `play`: A file, or the name of a sound from `sound.define` or `sounds.toml`; `volume` and `pitch` then multiply its own.
- `synth`: Plays a sound made from a description, with no file.
- `render`: The samples of such a sound: a buffer of f32, one channel. `seconds` counts when the patch has no length (default 1), `rate` is 48000 when left out.
- `from_samples`: Plays samples: a buffer of f32 or a list of numbers from -1 to 1, one channel, at most 2880000.
- `note`: The frequency of a note in Hz.
- `names`: Names of the defined sounds.
- `music`: Starts with the first section.
- `max_voices`: Most sounds at once (default 128, at most 512); playlists and music do not count.
- `voices`: How many are heard now, and how many loops go on in silence.

### `mic` (table)

The microphone of the player. It is closed until the game opens it, and the system may ask the player first.

```luau
mic.start(device: string?) -> (boolean, string?)
mic.stop()
mic.devices() -> { string }
mic.read() -> buffer
mic.on: boolean
mic.level: number
mic.rate: number
mic.error: string?
```

- `start`: The device of the system, or one of `mic.devices()`. False and the reason when there is none. What goes wrong while opening shows a moment later in `mic.error`.
- `read`: What was heard since the last call, at most ten seconds: a buffer of f32, one channel, `mic.rate` a second.
- `level`: loudness now, 0..1
- `rate`: 48000

### `Sound` (class)

```luau
sound.playing: boolean
sound:pause(fade: number?)
sound:resume(fade: number?)
sound:stop(fade: number?)
sound:set_volume(volume: number, fade: number?)
sound:set_pitch(pitch: number, fade: number?)
sound:set_pan(pan: number)
sound:set_position(at: vector | Object)
```

- `pause`: Pause or resume this voice without touching the rest of its mixer bus.
- `set_position`: Moves a 3D sound (one played with `at`); a 2D sound rejects this with an error.

### `Synth` (class)

A sound from `sound.synth`. What is set changes while it plays, without a click.

```luau
synth.sound: Sound
synth.playing: boolean
synth.frequency: Pitch
synth.cutoff: number
synth.fm: number
synth:release()
synth:stop(fade: number?)
```

- `fm`: how much the second sine bends the first
- `release`: The key is let go: the sound ends within the release time of the patch.

### `ReverbZone` (class)

The reverb the listener gets inside a box (`sound.reverb_zone`). Its edge fades over 3 metres, so walking from
one zone into another crossfades their presets instead of switching.

```luau
reverbZone.mix: number
reverbZone.preset: string?
reverbZone.decay: number
reverbZone.damping: number
reverbZone:remove()
```

- `mix`: share of the reverb inside the box, 0..1 (read/write)
- `preset`: "hall" | "room" | "cave" | "outdoor" (read), nil for walls of your own
- `remove`: removes the zone; later reads on this handle are errors

### `Music` (class)

Music from `sound.music`. `on("music_beat", fn(music, bar, beat))` hears every beat.

```luau
music.section: string
music.bar: number
music.beat: number
music.playing: boolean
music:go(section: string, opts: { at: ("now" | "beat" | "bar" | "end")?, fade: number?, stinger: string? }?)
music:layer(name: string, volume: number, fade: number?)
music:set_volume(volume: number, fade: number?)
music:pause(fade: number?)
music:resume(fade: number?)
music:stop(fade: number?)
```

- `bar`: both count from 1
- `go`: Goes to a section "now", on the next "beat", on the next "bar" (default) or at the "end" of this one. `stinger` is a sound that plays over the change. Asking again before it happens replaces the order.
- `layer`: Volume of a layer, in this and every later section that has it.

### `SoundEmitter` (class)

The player of an object's `sound` component (`obj:sound()`).

```luau
soundEmitter.playing: boolean
soundEmitter.volume: number
soundEmitter.pitch: number
soundEmitter.voice: Sound?
soundEmitter:play()
soundEmitter:stop(fade: number?)
```

- `voice`: What it plays now.

### `Playlist` (class)

```luau
playlist.index: number
playlist.playing: boolean
playlist.paused: boolean
playlist:play()
playlist:stop(fade: number?)
playlist:pause(fade: number?)
playlist:resume(fade: number?)
playlist:next()
playlist:destroy(fade: number?)
```

### `Bus` (class)

```luau
bus.name: string
bus.volume: number
bus.paused: boolean
bus.max_voices: number?
bus:duck(under: string | Bus, how: (false | { to: number?, attack: number?, hold: number?, release: number? })?)
bus:effects(effects: { lowpass: (number | boolean)?, reverb: number?, room: number?, compressor_threshold: number?, compressor_ratio: number?, compressor_attack: number?, compressor_release: number?, compressor_makeup: number?, eq_low: number?, eq_mid: number?, eq_high: number?, eq_low_frequency: number?, eq_mid_frequency: number?, eq_high_frequency: number?, eq_mid_q: number?, delay_time: number?, delay_feedback: number?, delay_mix: number?, chorus_rate: number?, chorus_depth: number?, chorus_mix: number?, phaser_rate: number?, phaser_feedback: number?, phaser_mix: number?, distortion_drive: number?, distortion_mix: number?, pitch_shift: number?, limiter: (number | false)? }, fade: number?)
bus:set_volume(volume: number, fade: number?)
bus:pause(fade: number?)
bus:resume(fade: number?)
bus:stop(fade: number?)
```

- `max_voices`: Most sounds at once on this bus; nil = only `sound.max_voices` counts.
- `duck`: Goes down to `to` (0..1, default 0.35) while something can be heard on the other bus, in `attack` seconds (0.15); it comes back in `release` seconds (0.8), `hold` seconds after the last sound (0.3). `false` ends it.
- `effects`: Frequencies are Hz, gains and compressor threshold are dB, attack/release are seconds.

### `Key` (type)

```luau
type Key = "a" | "b" | "c" | "d" | "e" | "f" | "g" | "h" | "i" | "j" | "k" | "l" | "m" | "n" | "o" | "p" | "q" | "r" | "s" | "t" | "u" | "v" | "w" | "x" | "y" | "z" | "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "space" | "enter" | "escape" | "tab" | "backspace" | "left" | "right" | "up" | "down" | "lshift" | "rshift" | "lctrl" | "rctrl" | "lalt" | "ralt" | "lsuper" | "rsuper" | "shift" | "ctrl" | "control" | "alt" | "super" | "meta" | "cmd" | "win" | "esc" | "return" | "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12" | "f13" | "f14" | "f15" | "f16" | "f17" | "f18" | "f19" | "f20" | "f21" | "f22" | "f23" | "f24" | "minus" | "equal" | "bracketleft" | "bracketright" | "backslash" | "semicolon" | "quote" | "comma" | "period" | "slash" | "backquote" | "-" | "=" | "[" | "]" | "\\" | ";" | "'" | "," | "." | "/" | "`" | "insert" | "delete" | "home" | "end" | "pageup" | "pagedown" | "del" | "ins" | "pgup" | "pgdn" | "capslock" | "numlock" | "scrolllock" | "printscreen" | "pause" | "menu" | "numpad0" | "numpad1" | "numpad2" | "numpad3" | "numpad4" | "numpad5" | "numpad6" | "numpad7" | "numpad8" | "numpad9" | "numpad_add" | "numpad_subtract" | "numpad_multiply" | "numpad_divide" | "numpad_decimal"
```

Keys accepted by input.down / pressed / released / repeated and sent by key_pressed / key_released
(physical US-layout positions). Aliases: shift ctrl alt super esc return - = [ ] \ ; ' , . / ` del ins pgup pgdn ...

### `MouseButton` (type)

```luau
type MouseButton = "left" | "right" | "middle" | "back" | "forward"
```

### `PadButton` (type)

```luau
type PadButton = "a" | "b" | "x" | "y" | "lb" | "rb" | "lt" | "rt" | "back" | "start" | "lstick" | "rstick" | "up" | "down" | "left" | "right"
```

### `PadAxis` (type)

```luau
type PadAxis = "left_x" | "left_y" | "right_x" | "right_y" | "lt" | "rt"
```

### `SoundOptions` (type)

```luau
type SoundOptions = { occlusion: boolean?, bend: boolean?, doppler: boolean?, hrtf: boolean?, volume: number?, pitch: number?, pan: number?, loop: boolean?, fade_in: number?, bus: (string | Bus)?, at: (vector | Object)?, range: number?, near: number?, falloff: (SoundFalloff | { { number } })?, priority: number?, caption: string?, speaker: string?, voice: boolean?, }
```

- `occlusion`: `boolean?` - quieter and duller behind walls (physics bodies); for sounds with `at`, the filter is built when the sound starts
- `bend`: `boolean?` - behind a wall it is heard from the corner it comes around, when there is one; turns `occlusion` on
- `doppler`: `boolean?` - pitch follows the relative speed of the source and the listener; for sounds with `at`
- `hrtf`: `boolean?` - analytic binaural spatialization for headphone playback (requires `at`)
- `volume`: `number?`
- `pitch`: `number?`
- `pan`: `number?`
- `loop`: `boolean?`
- `fade_in`: `number?`
- `bus`: `(string | Bus)?`
- `at`: `(vector | Object)?`
- `range`: `number?` - silent from here on, in metres (default 20)
- `near`: `number?` - full volume up to here, in metres (default 0)
- `falloff`: `(SoundFalloff | { { number } })?` - how it gets quieter in between: a name, or points { share of the way 0..1, volume } (default "smooth")
- `priority`: `number?` - who is heard when there are more sounds than voices, 0..1 (default 0.5)
- `caption`: `string?` - what a player who cannot hear it reads (a text or the key of one), and who says it
- `speaker`: `string?`
- `voice`: `boolean?` - spoken: played in the language of the game (see locale.asset), with the `.srt` or `.vtt` file next to it as subtitles

### `SoundFalloff` (type)

```luau
type SoundFalloff = "smooth" | "linear" | "inverse" | "flat"
```

"smooth" falls fast at first, "inverse" is the open air (half as loud at every doubling of the distance beyond
`near`), "flat" is equally loud everywhere within the range.

### `SoundFile` (type)

```luau
type SoundFile = { path: string, volume: number?, pitch: number?, weight: number?, }
```

- `path`: `string`
- `volume`: `number?`
- `pitch`: `number?`
- `weight`: `number?` - how often it comes with `pick = "random"`, against the others (default 1)

### `SynthPatch` (type)

```luau
type SynthPatch = { wave: Wave?, pulse: number?, waves: { Wave | { wave: Wave?, ratio: number?, volume: number?, pulse: number? } }?, frequency: Pitch?, attack: number?, decay: number?, sustain: number?, release: number?, length: number?, sweep: { to: Pitch, time: number }?, vibrato: { rate: number?, depth: number? }?, tremolo: { rate: number?, depth: number? }?, fm: { ratio: number?, depth: number?, decay: number? }?, arpeggio: { notes: { number }, rate: number? }?, filter: { type: ("lowpass" | "highpass" | "bandpass")?, cutoff: number?, q: number?, envelope: number? }?, drive: number?, seed: number?, }
```

How a made sound is made (`sound.synth`, `sound.render`). Every field may be left out.

- `wave`: `Wave?` - default "sine"; `pulse` is the share of the period a square is up (default 0.5)
- `pulse`: `number?`
- `waves`: `{ Wave | { wave: Wave?, ratio: number?, volume: number?, pulse: number? } }?` - several at once instead of `wave`, at most 16; `ratio` multiplies the frequency
- `frequency`: `Pitch?` - default 440
- `attack`: `number?` - seconds up to full volume (0.005), down to `sustain` (0), and away after the end (0.05)
- `decay`: `number?`
- `sustain`: `number?` - volume after the decay, 0..1 (default 1)
- `release`: `number?`
- `length`: `number?` - seconds until the release begins; without it the sound goes on until `release()`
- `sweep`: `{ to: Pitch, time: number }?` - the frequency glides to another one
- `vibrato`: `{ rate: number?, depth: number? }?` - the pitch trembles: times a second (5) and semitones (0.3)
- `tremolo`: `{ rate: number?, depth: number? }?` - the volume trembles: times a second (5) and how much, 0..1 (0.5)
- `fm`: `{ ratio: number?, depth: number?, decay: number? }?` - a second sine bends the first (bells, metal): its frequency as a multiple (1), how much (1), seconds to half of that (0 = stays)
- `arpeggio`: `{ notes: { number }, rate: number? }?` - semitones played one after another, `rate` a second (12)
- `filter`: `{ type: ("lowpass" | "highpass" | "bandpass")?, cutoff: number?, q: number?, envelope: number? }?` - cutoff in Hz (1000), q (0.7; more whistles), and the octaves the volume envelope opens it by (0)
- `drive`: `number?` - overdrive in decibels, up to 60
- `seed`: `number?` - of the noise: the same number is the same noise

### `Wave` (type)

```luau
type Wave = "sine" | "triangle" | "saw" | "square" | "noise" | "pink" | "brown"
```

### `Pitch` (type)

```luau
type Pitch = number | string
```

A frequency in Hz, or a note: "A4", "C#5", "Eb3".

### `SoundSpec` (type)

```luau
type SoundSpec = { files: string | { string | SoundFile }, pick: ("shuffle" | "random" | "order")?, volume: (number | { number })?, pitch: (number | { number })?, bus: string?, range: number?, near: number?, falloff: SoundFalloff?, looping: boolean?, fade_in: number?, priority: number?, occlusion: boolean?, bend: boolean?, doppler: boolean?, hrtf: boolean?, limit: number?, steal: boolean?, cooldown: number?, caption: string?, speaker: string?, voice: boolean?, }
```

A sound with a name (`sound.define`, `sounds.toml`).

- `files`: `string | { string | SoundFile }` - one path, or a list of paths and tables
- `pick`: `("shuffle" | "random" | "order")?` - "shuffle" (default) plays all of them in a random order and never one twice in a row
- `volume`: `(number | { number })?` - a number, or { min, max } to be a little different every time
- `pitch`: `(number | { number })?`
- `bus`: `string?`
- `range`: `number?`
- `near`: `number?`
- `falloff`: `SoundFalloff?`
- `looping`: `boolean?`
- `fade_in`: `number?`
- `priority`: `number?`
- `occlusion`: `boolean?`
- `bend`: `boolean?` - behind a wall it is heard from the corner it comes around, when there is one; turns `occlusion` on
- `doppler`: `boolean?`
- `hrtf`: `boolean?`
- `limit`: `number?` - most of them at once (0 = any number); the oldest makes room, or with `steal = false` the new one is not played
- `steal`: `boolean?`
- `cooldown`: `number?` - seconds before it can be played again
- `caption`: `string?` - what a player who cannot hear it reads (a text or the key of one), and who says it
- `speaker`: `string?`
- `voice`: `boolean?` - spoken: played in the language of the game (see locale.asset), with the `.srt` or `.vtt` file next to it as subtitles

### `SoundEmitterSpec` (type)

```luau
type SoundEmitterSpec = { sound: string?, autoplay: boolean?, looping: boolean?, volume: number?, pitch: number?, range: number?, near: number?, falloff: SoundFalloff?, bus: string?, priority: number?, occlusion: boolean?, bend: boolean?, doppler: boolean?, hrtf: boolean?, }
```

The `sound` component of an object. With the name of a sound from `sound.define` only `volume` and `pitch` count, on
top of what the named sound says.

- `sound`: `string?`
- `autoplay`: `boolean?` - starts with the scene (default true)
- `looping`: `boolean?` - default true
- `volume`: `number?`
- `pitch`: `number?`
- `range`: `number?` - 0 = heard everywhere (default 20)
- `near`: `number?`
- `falloff`: `SoundFalloff?`
- `bus`: `string?`
- `priority`: `number?`
- `occlusion`: `boolean?`
- `bend`: `boolean?` - behind a wall it is heard from the corner it comes around, when there is one; turns `occlusion` on
- `doppler`: `boolean?`
- `hrtf`: `boolean?`

### `MusicSection` (type)

```luau
type MusicSection = { name: string, layers: { [string]: string | { path: string, volume: number? } }, tempo: number?, beats: number?, bars: number?, looping: boolean?, next: string?, }
```

- `name`: `string`
- `layers`: `{ [string]: string | { path: string, volume: number? } }` - recordings that play in step; they should be equally long
- `tempo`: `number?` - beats per minute (default 120) and beats per bar (default 4)
- `beats`: `number?`
- `bars`: `number?` - length; without it the longest layer counts
- `looping`: `boolean?` - plays again when it ends (default true, false with `next`)
- `next`: `string?` - the section that follows

### `ReverbZoneOptions` (type)

```luau
type ReverbZoneOptions = { min: vector, max: vector, preset: ("hall" | "room" | "cave" | "outdoor")?, decay: number?, damping: number?, fade: number?, mix: number?, }
```

A box in world metres whose reverb reaches the listener inside it.

- `min`: `vector` - opposite corners of the box, any order
- `max`: `vector`
- `preset`: `("hall" | "room" | "cave" | "outdoor")?` - hall (large, long tail), room (small), cave (long and bright) or outdoor (short and damped); default "room"
- `decay`: `number?` - walls of your own: seconds until a sound is gone, and how much of the highs they swallow, 0..1
- `damping`: `number?`
- `fade`: `number?` - metres beyond the box over which it fades (default 3)
- `mix`: `number?` - share of the reverb inside the box, 0..1 (default 1)

### `PlayOptions` (type)

```luau
type PlayOptions = { loop: boolean?, speed: number?, fade: number?, restart: boolean?, inertial: boolean? }
```

`inertial`: the body keeps its speed and flows into the new clip at once, instead of mixing both clips during the fade.

- `loop`: `boolean?`
- `speed`: `number?`
- `fade`: `number?`
- `restart`: `boolean?`
- `inertial`: `boolean?`


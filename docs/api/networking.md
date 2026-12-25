# Networking and Discord

> Multiplayer join, peer identities, reconnects, messages, the dedicated server and Discord presence.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Networking (net)

Multiplayer: one game **hosts**, others **join** it, and they send each other **named messages** with Luau data.
Objects can also follow the host by themselves: `net.replicate(obj)` spawns them on every client and streams their
transform with interpolation, client prediction for an owned body and `net.rpc` calls (see Replication below).

```lua
-- the host
net.host({ port = 7777, max_players = 8 })       -- 127.0.0.1 only; public = true lets other machines join
net.on("join", function(peer) net.send(peer, "welcome", { map = "arena" }) end)
net.on("move", function(peer, data)
    players[peer].position = data.position
    net.send("all", "moved", { peer = peer, position = data.position })   -- pass it on to everybody
end)
net.on("leave", function(peer, reason) players[peer]:destroy() end)

-- a client
net.join("192.168.1.5:7777")                      -- returns at once; "join" when the host welcomed us
net.on("join", function(host) print("connected") end)
net.on("leave", function(host, reason) print("not connected:", reason) end)   -- wrong game, full, timeout, ...
net.on("welcome", function(host, data) load_level(data.map) end)
function update(dt)
    if net.connected then net.send("all", "move", { position = me.position }, { channel = "sequenced" }) end
end
```

- **Peers** are numbers: the host is `1`, clients `2, 3, ...` in join order. `net.id`, `net.is_host`, `net.connected`,
  `net.joining` (a client waiting for the answer), `net.reconnecting`, `net.tick` (the host's count of fixed steps;
  on a client the host's tick now, estimated: the shared time of a match), `net.peers()`, `net.kick(peer)`, `net.close()`,
  `net.stats(peer)` (`rtt` in seconds, `loss` 0..1, `bytes_sent`, `bytes_received`).
  `net.peers()` lists the other side only: on the host its clients, on a client just `{ 1 }` (the host); it is empty while
  joining or closed and never includes `net.id`.
  `net.id` is nil until the welcome and after close. During a transient reconnect it stays the same: the host
  keeps the player's slot for up to 10 seconds. New reliable corrections and messages wait in order during recovery;
  a replaceable state update is dropped. A deliberate leave and rejoin gets a new number. Remove the old character
  in `net.on("leave", ...)`. For local host/client processes with the same game title use a different `--save-file`
  path for each process if both write saves: two players should not overwrite each other's progress.
- `max_players` counts **clients**, not the host: `net.host({ max_players = 8 })` seats 8 clients plus the host, and the
  host is always `1`.
- **Channels** (`net.send(to, name, data, { channel = ... })`): `"reliable"` (default: arrives once, in order, resent
  when lost; menus, chat, events), `"unreliable"` (may be lost; effects), `"sequenced"` (may be lost, an older one is
  never handed out after a newer one; positions and other state that is sent again and again).
- **Handlers** (`net.on(name, fn)`, one per name; `nil` removes it) run at the start of the frame, before
  `fixed_update`, in the order the messages arrived. `"join"` gets the peer, `"leave"` the peer and a reason:
  `"closed"`, `"kicked"`, `"flood"`, `"timeout"` or, while joining, why the host refused.
- **Lost links come back:** a client whose link dies (Wi-Fi drop) dials the host again for 10 s and keeps its number;
  reliable messages sent meanwhile, both ways, wait and arrive. Only after that it is a `"timeout"` leave on both sides.
- **Data:** nil, booleans, numbers, strings, vectors and tables of them (as in `save`), at most 64 KiB per message.
  Anything else (a function, an object, a cycle) is an error at `net.send`. Names: letters, digits, `_ - . :`.
- **Same game only:** a client of another game (`title` in game.toml, else the folder name), another Spark network
  version or a wrong `password` is refused, with the reason on both sides.
- **Limits:** a peer that sends more than 2048 messages (or 1 MiB) between two frames is disconnected (`"flood"`).
- **Players who cannot keep up:** a player for whom more than 4096 reliable messages or 4 MB wait is disconnected
  (`"too slow"`), and nobody else notices. A message to someone who left a moment ago is dropped; one to a number that is no
  player any more is an error.
- **Failing handlers:** on a host, an error in `net.on` for a player's message is logged and the match goes on, so one
  player's data cannot stop it for everybody. On a client and in `spark test` it is an error as usual.
- **Encryption:** everything after the greeting is encrypted and signed, with new keys for every connection: others on the
  way can neither read, change nor repeat it. A host also checks that a player really is at the address it writes from.
- **Behind a router:** other networks cannot reach a host at home by themselves. Two options of `net.host` change that, and
  `net.invite` is the line a player sends to friends:

  ```lua
  net.host({ public = true, open_port = true, server = "meet.example.com:7790" })
  function update()
      if net.reach and net.reach.code then code_label.text = "Code: " .. net.reach.code end
  end
  -- the friend, with the invite from a chat or the code read out aloud
  net.join(invite)
  net.join("K7QPXM", { server = "meet.example.com:7790" })
  ```

  `open_port` asks the router to let the port through (UPnP) and closes it at the end. It needs nothing else, but some
  routers refuse, and some providers give no public address. `server` names a meeting server, which works nearly always: it
  tells both sides where the other one is, so that they connect directly, and carries the encrypted traffic itself when
  that fails too (`net.relayed(peer)`). It cannot read or change anything. The players notice nothing of all this:
  `net.join` tries every way and takes the first that works.

  Spark runs no such server for you. Start one on any machine with a public address and an open UDP port, a small rented
  one is enough:

  ```
  spark relay --port 7790
  ```

  `--password` (or `SPARK_RELAY_PASSWORD`) lets only hosts in that have `server = "password@meet.example.com:7790"`; guests
  need none. Whoever has the game files can read a password in them. `--rate` limits each relayed player (1024 KB per
  second), `--rooms` the hosts (1000), `--no-relay` turns the relay off. Traffic it carries counts twice, in and out.
  When it is started again, the matches it carries go on after a second or two.
- **Whose host is it?** By default a client trusts whoever answers at the address. To be sure, give the host a lasting
  identity and the clients its public key:

  ```lua
  -- once, on the server: keep the secret private, publish net.host_key
  local secret = save.get("host_secret") or net.new_secret()
  save.set("host_secret", secret)
  net.host({ port = 7777, public = true, secret = secret })
  print(net.host_key)
  -- the clients
  net.join("play.example.com:7777", { key = "the printed key" })   -- another host there is refused
  ```

  In `spark test` players talk inside one process: `net.host_key` is nil and `key` is ignored.
- **Many players:** `max_players` goes up to 1000. The cost grows with players times objects in sight: give each player an
  object it owns, set `net.relevance`, and lower `net.send_rate` or `net.bandwidth` before raising the number. A game of
  that size belongs on a dedicated server (`spark serve`).
- **Voice chat:** `voice.talk = input.down("v")` sends what the microphone hears while the key is held; silence is not sent.
  Every player hears the others at once. The host decides who hears whom, and the packets of others never reach a player
  who may not hear them. It takes at most 75 voice packets a second from each player (speech is 50):

  ```lua
  voice.set("all", { range = 25, bend = true })
  net.on("join", function(player) voice.set(player, { at = avatars[player] }) end)
  if net.is_host then voice.route = function(from, to) return team[from] == team[to] end end
  function render()
      for _, player in voice.speakers() do draw.text(names[player], 20, 40 * player) end
  end
  ```

  `voice.set(player, { muted = true })` silences one player here, `{ volume = 0.5 }` makes them quieter, and `at = false`
  brings a voice back from the world. About 3 KB a second go up for each speaker, and down for each voice that is heard. The
  sound is some 80 ms late on a steady line and waits longer when packets come unevenly.
- **The host leaves, the match goes on:** with `net.host({ migrate = true })` a client takes over when the host closes its
  game or is silent for longer than a link takes to come back. Its number becomes 1, everybody else keeps theirs, and
  `net.on("migrate", ...)` runs on all sides with the number the new host had until then:

  ```lua
  net.on("migrate", function(player)
      scores[1], scores[player] = scores[player], nil     -- what the game keeps by player number moves with it
      if net.is_host then
          say("You are the host now")
          net.replicate(ball, { sync = { "color" }, validate = inside_field })   -- validate has to be set again
      end
  end)
  ```

  Replicated objects stay where they are, bodies are simulated by the new host with the speed they had, and `sync`,
  `always` and the owners stay as they were. What only the old host knew (variables of its scripts, objects that are not
  replicated) is gone, so keep what matters in `sync` fields or send it around. The next host is the longest-standing
  player others can reach at the address the host sees: in a local network that always works, over the internet that player
  needs a public address or a forwarded port. The new host learns the password and can decide anything, as any host does:
  for a ranked game use a dedicated server instead. `net.close({ migrate = false })` on the host ends the match for all.
- **Transport:** UDP (datagrams of at most 1200 bytes, bigger messages are split and put together again). Players in a browser come over WebSocket.
- `restart()` and saving `main.luau` close the connections (a new game starts). The editor's preview (Edit mode) has
  no network: `net.host` / `net.join` are an error there until you press Play.

### Replication

The host's objects can appear on every client and follow it, without messages:

```lua
-- host
local crate = spawn(Mesh.cube(), "orange", { name = "crate", body = { type = "dynamic" } })
net.replicate(crate, { sync = { "color" } })   -- sent to every client (also to those who join later)
crate:destroy()                                 -- gone on every client too
```

- The object and its children are sent as a scene document (meshes from files or primitives, prefabs, materials, bodies,
  scripts, tags). Meshes and textures made by code cannot be sent, nor can an object that takes more than 64 KiB with its
  children (some 300 plain ones): `net.replicate` says so. Replicate the parts of something large one by one.
- Thousands of objects go to a new player as fast as the connection takes them, in the order they were replicated. Until
  an object has arrived, `net.rpc` on it does nothing for that player.
- The transform (position to 1 mm, rotation, scale) always follows; `sync` lists other fields (`color`, script props
  ...). A field that does not exist is an error at `net.replicate`. Sync fields together must fit in 16,328 JSON bytes; send larger payloads separately.
- `net.send_rate` (20 per second), `net.bandwidth` (64 KiB per second per client; what does not fit waits),
  `net.interpolation` (0.1 s: clients show objects that much in the past, smoothly, also when states are lost) and
  `net.correction_speed` / `net.snap_distance` (how an owner's own body closes a gap with the host, below).
  The state budget carries over between sends (bounded burst); the dirty queue rotates between objects.
  Earlier baseline: 100 objects moving every frame took about 38 KiB/s per client; remeasure after scheduling changes.
- The host decides: on clients replicated bodies are kinematic and what a client writes to a replicated transform is
  overwritten. Scripts on replicated objects run everywhere: check `net.is_host`. `net.replicated(obj)` tells whether an
  object is replicated (on the host or a client).
- When motion stops, up to two position-only follow-ups tell observers to stop extrapolating. They share the
  normal state budget and carry the latest position, never a saved old pose. A periodic key frame still covers longer losses.
- Closing or losing a client session destroys its replicated copies. A subsequent session recreates its own copies.
- Message names that start with `spark:` belong to the engine.

**Objects a player moves** (its character): `net.replicate(obj, { owner = peer })`. That client moves the object itself on
the same frame as the key press, without waiting for the host (no lag), and sends the move 20 times a second together with
a move number; the host applies it and passes it to the others. `validate = function(peer, position, rotation) return ok end`
lets the host refuse a move (too fast, through a wall).

The host stays authoritative and the owner is corrected without a visible snap:

- Once per send the host acknowledges the newest move it applied, with the pose it has there, so the owner can measure how
  far its own prediction was off.
- A gap under `net.snap_distance` (4 m) is not a jump: the owner removes it over the next frames at `net.correction_speed`
  metres per second (20 by default; 0 = at once), position only. A lagging or lossy link therefore makes the body drift
  back, not jitter.
- A refused move, or a gap bigger than `net.snap_distance`, puts the body at the host's pose at once and forgets the moves
  the host never applied, so a refused move is never replayed. `net.correct(obj)` on the host does exactly that (a
  teleport, a respawn). With a current host and owner, a correction starts a new move stream:
  moves and acknowledgements already in flight cannot undo the respawn. A legacy protocol-5 peer
  still connects, but does not support this extra ordering guarantee.
- `net.prediction(obj)` reports `sequence` (the last acknowledged move number), `pending` (moves not confirmed yet),
  `error` (metres of the last measured disagreement) and `position` (the host's pose at that acknowledgement); nil for an
  object this client does not own.
`net.owner(obj)` is the owner (1 = the host). When the owner leaves, the host owns its objects.

**Shots (lag compensation):** a player aims at what it sees, and that is the past: others are drawn `net.interpolation`
late, and the message needs time to arrive. `net.rewind(peer, fn)` on the host puts the replicated objects where that
player saw them, runs `fn` and puts them back, so a ray inside hits what was under the crosshair:

```lua
-- client
net.send(1, "shot", { from = camera.position, dir = camera.forward, seen = net.view_tick })
-- host
net.on("shot", function(peer, shot)
    local hit = net.rewind(peer, function()
        return raycast(shot.from, shot.dir, 200, { ignore = players[peer] })
    end, { tick = shot.seen })
    if hit then hit.object:damage(10) end
end)
```

`tick` is optional: without it the host estimates it from the round trip. A client cannot reach back further than
`net.max_rewind` (0.5 s). The player's own objects stay where they are. Only what queries see moves: bodies keep their
speed and contacts. Check `from` against where the host has the player, as with every value from a client.

**RPCs:** `net.rpc(obj, "rpc_open", args...)` calls `rpc_open(self, peer, args...)` of the object's script on the other
side: from a client on the host, from the host on every client. Only methods whose names start with `rpc_` can be
called over the network, so a client cannot call anything else; `peer` says who called (check it, e.g.
`if peer ~= net.owner(self.object) then return end`).

**Relevance:** `net.relevance = 50` (metres): a client gets no *state updates* of objects farther than that from its
first owned object (they wait and are sent when they come near). The object itself still appears: the initial scene and
every `net.replicate` spawn are sent to a joining client whatever the distance, and `always = true` keeps its states
coming too.

**Dedicated server:** `spark serve path/to/game --port 7777` or `game.exe --serve --port 7777` runs the game in
real time without a window, GPU or sound. It does not start a match on its own. The read-only `net.dedicated`
is true from `start()`, even before `net.host`. It is false in a normal `--headless` run, editor Play and
`spark test`. Use `net.is_host` to ask whether a session is actually hosting.

For a repeatable local input sequence, add `--input controls.txt --frames 180` to either command.
For example, put `1 key down right` and `61 key up right` on separate lines. Events run once before
the numbered logic frame, starting at 1. Each process reads its own file. This scripts local controls,
not packet timing or remote input. Leave `--public` off for loopback testing.

```lua
function start()
    if net.dedicated then net.host({ port = 7777 }) end
end
```

`--port` overrides the port requested by `net.host`. The default bind is local to this PC. `--public` or
`public = true` listens on every IPv4 interface. The traffic is encrypted, but anyone who reaches the port can join: set a `password` for a private game.
Call `quit()` to stop. A script error exits with code 1.

## Discord Rich Presence

Shows what the player is doing on their Discord profile. Talks to the local Discord client over IPC on a
background thread, so it never stalls a frame, survives hot reload, and needs no Discord SDK or login. If Discord
is not running nothing happens; it connects by itself when Discord starts (checked every 15 s) and puts the
presence back if Discord restarts. Updates go out at most once per 4 s (Discord's rate limit), always the latest,
so calling `discord.set` every frame is fine.

Create an application at discord.com/developers/applications: its name is the "Playing ..." title, its
Application ID goes to `discord.connect`, images uploaded under Rich Presence -> Art Assets are referenced by key.

- `discord.connect(app_id)` - the Application ID (a string of digits); again with the same id does nothing
- `discord.set({ details, state, large_image, large_text, small_image, small_text, start, finish, buttons })` - all optional:
  `details` / `state` are the two text lines, `*_image` are art asset keys, `*_text` their tooltips,
  `start = true` shows time elapsed since the game started (or unix seconds, `os.time()`), `finish` a countdown to unix seconds,
  `buttons = { { label = "Steam", url = "https://..." } }` at most 2 (other players see them, not you)
- `discord.clear()` - remove the presence (still "Playing <app>"), `discord.shutdown()` - disconnect
- `discord.status()` -> `"off"`, `"connecting"` (Discord not found yet) or `"connected"`

Texts are cut to 128 characters. A presence Discord refuses (unknown image key, bad URL) is logged as a warning.
Engines built without the `discord` feature keep the global with no-op functions.

```lua
discord.connect("123456789012345678")
discord.set({ details = "Main menu", large_image = "logo", start = true })
```

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `net` (table)

Named messages between a host and its clients (UDP; ADR 0008, 0009). Handlers run at the start of the frame.

```luau
net.id: number?
net.dedicated: boolean
net.is_host: boolean
net.connected: boolean
net.joining: boolean
net.reconnecting: boolean
net.tick: number?
net.port: number?
net.host_key: string?
net.view_tick: number?
net.host(options: { port: number?, max_players: number?, public: boolean?, password: string?, secret: string?, migrate: boolean?, web: boolean?, open_port: boolean?, server: string? }?) -> number
net.invite: string?
net.reach: { asking: boolean, address: string?, code: string?, errors: { string } }?
net.relayed(peer: number) -> boolean
net.join(address: string, options: { password: string?, key: string?, server: string? }?)
net.new_secret() -> string
net.send(to: "all" | number, name: string, data: any, options: { channel: ("reliable" | "unreliable" | "sequenced")? }?)
net.on(name: string, handler: ((peer: number, data: any) -> ())?)
net.peers() -> { number }
net.kick(peer: number)
net.close(options: { migrate: boolean? }?)
net.send_rate: number
net.bandwidth: number
net.interpolation: number
net.relevance: number?
net.correction_speed: number
net.snap_distance: number
net.replicate(obj: Object, options: { sync: { string }?, owner: number?, validate: ((peer: number, position: vector, rotation: vector) -> boolean)?, always: boolean? }?)
net.owner(obj: Object) -> number?
net.prediction(obj: Object) -> { sequence: number, pending: number, error: number, position: vector }?
net.correct(obj: Object)
net.rewind<T...>(peer: number, look: () -> T..., options: { tick: number? }?) -> T...
net.max_rewind: number
net.rpc(obj: Object, method: string, ...any)
net.replicated(obj: Object) -> boolean
net.stats(peer: number) -> { rtt: number, loss: number, bytes_sent: number, bytes_received: number }?
```

- `id`: Peer number (host 1, clients 2, 3, ...); nil before welcome or after close. Unchanged during reconnect.
- `dedicated`: Read-only: true when launched by `spark serve` or `--serve`, even before net.host; false in ordinary headless runs.
- `joining`: A client that sent its hello and waits for the host's answer
- `reconnecting`: A client whose link was lost and that dials the host again (up to 10 s; reliable messages wait)
- `tick`: Host: its fixed-step tick; client: the host's tick now (estimated); nil when not connected
- `port`: Port the host listens on (a client: the host's port)
- `host_key`: The public key of the host as text (a client: of its host): what `join` takes as `key`. nil in `spark test`.
- `view_tick`: The tick a client shows the objects of others at (`interpolation` behind `tick`); the host: its tick
- `host`: Starts hosting; returns the port. Only 127.0.0.1 unless `public = true`. Clients of another game (title) are refused. max_players counts clients (default 8); the host is always player 1 and is not counted. max_players: 1 to 1000. migrate: when the host is gone, a client goes on as the host, see net.on("migrate") secret: keeps `host_key` the same after a restart (from net.new_secret, saved by the game); never send it to anyone web: players in a browser can join too: the host also listens on the TCP port of the same number. A game in a browser cannot be the host open_port: asks the router (UPnP) to let the port through until the session ends. server: a meeting server ("host:port", "password@host:port", see `spark relay`) for players no open port helps. Both need public = true
- `invite`: Host: one line with everything `join` needs (addresses, key, password, server). Read it when you show it: it gets better when the router answers. nil on a client and in `spark test`
- `reach`: Host: who can reach it. asking: an answer is missing yet; address: public, the router let the port through; code: six characters for `join` with the same server; errors: what did not work. nil on a client
- `relayed`: Whether the meeting server carries the traffic of this player, because no direct way was found
- `join`: Starts joining "host:port"; net.on("join") runs when welcomed, net.on("leave") with the reason when refused or after 5 s key: only the host with this `host_key` is accepted, whoever answers at the address Also takes an `invite`, or with `server` a code: then it tries every way to the host for up to 12 s In a browser the host needs `web = true`, and the address may also be "wss://..." (see "Web" in the guide)
- `new_secret`: A new secret for `host`
- `send`: "all" (host: every client; client: the host) or a peer number. Data: numbers, strings, booleans, vectors, tables; <= 64 KiB
- `on`: One handler per name: "join" (peer), "leave" (peer, reason), "migrate" (the number the new host had) or a message name (peer, data); nil removes it
- `peers`: The other side only: the host's clients, or { 1 } on a client; empty while joining or closed, never includes id.
- `close`: migrate = false: a session that could go on with another host ends for everybody
- `send_rate`: Replication: states per second (1..120, default 20)
- `bandwidth`: Replication: bytes per second per client (default 65536)
- `interpolation`: Replication: seconds clients show objects in the past (0..1, default 0.1)
- `relevance`: Replication: clients get no state updates of objects farther than this (metres) from their first owned object; the initial scene and spawns still arrive. nil = no limit.
- `correction_speed`: Replication: metres per second an owner removes its disagreement with the host (0 = all at once, default 20)
- `snap_distance`: Replication: a disagreement bigger than this (metres) snaps to the host's pose instead of being smoothed (default 4)
- `replicate`: Host: sends the object (and its children) to every client and keeps transform and `sync` fields in step. owner: the player who moves it (default 1, the host); validate(peer, position, rotation) may refuse its moves; always: sent whatever the distance (net.relevance)
- `owner`: The player who moves a replicated object (1 = the host); nil when not replicated
- `prediction`: The player's own body: the last move the host acknowledged, how many moves are unconfirmed and how far the last one disagreed (metres); nil when this client does not own the object or nothing was acknowledged yet
- `correct`: Host: the owner jumps to where the host has the object
- `rewind`: Host: runs `look` while the replicated objects stand where the player saw them when it sent the message being handled, and returns what it returned. For shots: raycasts and overlaps inside hit what the player aimed at. tick: the `view_tick` the player sent along, more exact than the estimate
- `max_rewind`: Host: the furthest `rewind` goes back, in seconds (0..2, default 0.5)
- `rpc`: Calls the method named by `method` (an rpc_... name, e.g. "rpc_open") on the object's script on the other side: method(self, peer, ...) (client -> host, host -> every client)
- `replicated`: Whether the object is replicated (host: sent; client: received)
- `stats`: Link quality: rtt (seconds), loss (0..1), bytes_sent, bytes_received; nil for an unknown peer

### `voice` (table)

Players of a network game talk to each other.

```luau
voice.talk: boolean
voice.talking: boolean
voice.set(who: number | "all", opts: VoiceOptions)
voice.level(player: number) -> number
voice.speakers() -> { number }
voice.route: ((from: number, to: number) -> boolean)?
voice.gate: number
voice.auto_level: boolean
voice.bitrate: number
voice.echo: boolean
```

- `talk`: While true, what the microphone hears is sent. The microphone opens by itself.
- `talking`: whether something is sent right now
- `set`: How a player is heard, or everybody with "all". What is not named stays as it was.
- `level`: loudness of a player now, 0..1
- `speakers`: the players who are heard now
- `route`: Host: whether `to` may hear `from`. Asked about four times a second for every pair; without it all hear all.
- `gate`: Quieter than this is not sent, 0..1 (default 0.01); 0 sends everything.
- `auto_level`: Brings quiet and loud microphones to the same volume (default true).
- `bitrate`: bits per second, 6000 to 128000 (default 24000)
- `echo`: The player hears themself, also without a session: for a settings screen.

### `VoiceOptions` (type)

```luau
type VoiceOptions = { volume: number?, muted: boolean?, at: (vector | Object | false)?, range: number?, near: number?, falloff: (SoundFalloff | { { number } })?, occlusion: boolean?, bend: boolean?, hrtf: boolean?, bus: (string | Bus)?, }
```

How another player is heard (`voice.set`).

- `volume`: `number?`
- `muted`: `boolean?`
- `at`: `(vector | Object | false)?` - where the voice comes from: a place, an object, or false for everywhere (default)
- `range`: `number?`
- `near`: `number?`
- `falloff`: `(SoundFalloff | { { number } })?`
- `occlusion`: `boolean?`
- `bend`: `boolean?`
- `hrtf`: `boolean?`
- `bus`: `(string | Bus)?`

### `discord` (table)

```luau
discord.connect(app_id: string)
discord.set(presence: { details: string?, state: string?, large_image: string?, large_text: string?, small_image: string?, small_text: string?, start: (boolean | number)?, finish: number?, buttons: { { label: string, url: string } }?, })
discord.clear()
discord.shutdown()
discord.status() -> "off" | "connecting" | "connected"
```


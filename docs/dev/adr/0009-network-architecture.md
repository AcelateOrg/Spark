# ADR 0009: network architecture (transports, sessions, replication, online services)

Status: accepted (stage G); steps 1, 2, 3, 5, 6 and 7 done (step 4 waits for the owner's decision on the crates). Extends ADR 0008, which stays as layer 3 below. Replaces its "TCP is the transport".

## How the big engines do it

| | Godot 4 | Unreal 5 | Spark |
|---|---|---|---|
| Transport | `MultiplayerPeer`: ENet (UDP) by default, WebSocket, WebRTC; Steam via the GodotSteam plugin | `NetDriver`: IpNetDriver (UDP), WebSocket; Steam sockets via a plugin | `Transport` trait: UDP (own reliability), WebSocket, loopback; Steam / EOS as optional crates |
| Messages | `@rpc` functions | RPCs on actors | named messages (ADR 0008) and RPCs on objects |
| State | `MultiplayerSpawner`, `MultiplayerSynchronizer` | property replication, relevancy, prediction (GAS / CMC) | replication from the type registry: networked objects, synced fields |
| Online services | not in the engine (plugins) | `OnlineSubsystem` interface, Steam / EOS backends as plugins | `online` interface, backends as optional crates; none in the core |

Two lessons both teach: the **transport is swappable** (the game code does not know whether it is UDP, a browser socket or
Steam), and **platform services are never in the core** (Steam's SDK is closed, per platform, and has its own terms).
Spark follows both. Platform services enter through explicit interfaces.

## Layers

```
5  online       lobbies, friends, invites, achievements      optional backends: steam, eos, discord   (not core)
4  replication  networked objects, synced fields, RPCs,     built on the type registry (ADR 0004)
                interpolation, prediction, relevance
3  messages     net.send / net.on (ADR 0008)                 stays as it is
2  session      handshake, peer ids, authority, heartbeat,   one implementation
                RTT, tick clock, reconnect
1  transport    reliable-ordered, unreliable, sequenced      udp (default), websocket (web), loopback (tests),
                channels; fragmentation; encryption          steam-sockets (optional crate)
```

Every layer has tests that do not need a second machine: the loopback transport and a link conditioner (latency, jitter,
loss, duplication, reordering) make lag and loss reproducible in `cargo test` and `spark test`.

### 1. Transport

```rust
pub trait Transport: Send {
    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError>;
    fn poll(&mut self, out: &mut Vec<TransportEvent>);     // Connected, Disconnected(reason), Packet(peer, channel, bytes)
    fn disconnect(&mut self, peer: PeerId, reason: &str);
    fn stats(&self, peer: PeerId) -> Option<LinkStats>;    // rtt, loss, bytes in / out
}
pub enum Channel { Reliable, Unreliable, Sequenced }        // sequenced = unreliable, newest wins
```

- **UDP, default.** Packets of at most 1200 bytes (fits every MTU). Reliable channel: sequence numbers, ack bitfields,
  resend after RTT + 4 * jitter, ordered delivery; messages over a packet are fragmented and reassembled (up to 64 KiB,
  the ADR 0008 limit). Unreliable and sequenced channels skip resends. Heartbeat every 250 ms, timeout 10 s.
  Congestion: a send budget from the measured RTT and loss (no flooding a bad link).
- **Encryption and authentication**, in the style of netcode.io: the host gives a connect token (random 32 bytes, shown
  for LAN play as part of the address, or handed out by a lobby); every packet after the handshake is sealed with
  ChaCha20-Poly1305 using keys from an X25519 exchange. Needs two small audited crates (`chacha20poly1305`, `x25519-dalek`):
  adding them is a decision of the owner (downloads, licenses: both MIT / Apache-2.0).
- **TCP goes.** It stalls every message behind a lost packet (head-of-line blocking): fine for chat, wrong for movement.
  The ADR 0008 API is unchanged; its tests run on the new transport.
- **WebSocket** for the web build (browsers have no UDP); **WebRTC data channels** later for browser peer-to-peer.
- **Hosts behind routers:** UPnP, hole punching and a relay, inside the UDP transport (ADR 0020).
- **Loopback** in one process, with the link conditioner.
- **`spark-steam`** (optional crate, off by default, not shipped in the default build): Steam Networking Sockets as a
  transport (NAT traversal and relay through Valve) plus the Steam backend of layer 5. Built only by games that ship on Steam,
  with the owner's Steamworks SDK.

### 2. Session

- One **authority**: the host (server or listen server). Clients send requests and input; the host decides.
- **Tick:** the network runs on `fixed_update` (60 Hz by default, `net.tick_rate`); every packet carries the tick. Clients
  estimate the host tick from RTT (clock sync), so interpolation and prediction have one time base.
- Handshake as in ADR 0008 (game, protocol, password) plus the connect token; **reconnect** within 10 s keeps the peer id.
- **Dedicated server:** `spark serve path/to/game --port 7777` runs a game headless with `net.host` and no window or GPU.

### 3. Messages

ADR 0008, unchanged for games: `net.send(to, name, data, { channel = "unreliable" })` gets the channel option.

### 4. Replication

Built on the type registry, so whatever is in a scene can be networked without new code:

```lua
local player = spawn("prefabs/player.prefab")
net.replicate(player, { sync = { "health", "ammo" } })   -- host: every client gets it; transform and sync fields follow
function Door:open() ... end
door:rpc("open")                                    -- runs on the host (authority); the host may rpc("all", ...)
```

- **Spawn and destroy** of networked objects go to every client (with the prefab or the components, as the scene format
  writes them, so the format is shared with files and the live link).
- **Snapshots (as built):** at `net.send_rate` the host sends, per client, the parts of each object that changed since
  that client was last told (position in whole millimetres, rotation as four 16-bit numbers, scale, synced fields), in a
  binary form on the sequenced channel, within `net.bandwidth` (what does not fit waits, oldest first). A full key frame
  each second repairs whatever a lost state left wrong (instead of acknowledgements per snapshot: simpler, and a client is
  never wrong for longer than a second). Spawns and destroys go on the reliable channel.
- **Interpolation** on clients: 100 ms behind the newest snapshot (`net.interpolation`), extrapolation for one missed tick.
- **Prediction (as built):** the owner of an object (its player) moves it on the same frame as the input, without
  waiting for the host, and sends the move (20 times a second) with its sequence and the pose it predicted. The host
  applies a move after the game's `validate(peer, position, rotation)` and, once per send and for every object that
  client owns, acknowledges the newest move it applied together with the pose it has ('A', unreliable); the client
  compares that against the prediction it kept for that move and drops every move the host has applied. A disagreement
  under `net.snap_distance` is removed over the next frames at `net.correction_speed` metres per second (position
  only); a bigger one, a refused move and `net.correct(obj)` put the body at the host's pose at once and clear the
  unconfirmed moves. This is owner authority with host validation and acknowledgement of the moves that were applied
  (as in many shipped games and Godot's authority model), not simulation replay: the host does not re-run the game's
  movement code, so it cannot evaluate a client's input before that input reaches it. Input replay with rewind
  (Unreal's character movement) needs a deterministic step of the game's own movement code and is a later step with
  its own ADR; the API (`owner`, `validate`, `prediction`) stays.
- **RPCs (as built):** `net.rpc(obj, "rpc_name", ...)` calls `rpc_name(self, peer, ...)` of the object's script on the
  other side; only `rpc_` methods can be called, and a call to anything else is refused by both sides.
- **Relevance:** objects farther than `net.relevance` from a client's camera or player are not sent (interest management),
  per object `always_relevant`.
- **Bandwidth budget** per client per tick; the most important (nearest, changed most) first.
- Physics is simulated on the host; clients run bodies as kinematic copies (no divergent simulations).

### 5. Online services

```lua
online.backend   -- "none", "steam", "eos", "discord" (what the build was made with)
online.lobbies.create({ max = 4 }), online.lobbies.list(), online.lobbies.join(id)   -- returns an address / token for net.join
online.user.name, online.friends(), online.invite(friend), online.achievements.unlock("first_win")
```

One interface, backends as optional crates. Without a backend every call is an error that says so (no silent stubs).
The core never links a platform SDK.

## Tooling

- `spark test` scenarios with several instances (`test.peers(2)`, `test.network({ latency = 0.1, loss = 0.05 })`).
- Network panel in the debug overlay and the editor: peers, RTT, loss, bytes per second, objects sent per tick.
- `spark check` warns on a synced field that changes every frame without being sequenced, and on RPCs to the wrong side.

## Order (each step has its own tests and docs before the next)

1. Transport trait, loopback transport and link conditioner; ADR 0008's TCP host moved behind the trait (no change for games).
2. UDP transport with the three channels, fragmentation, heartbeat, congestion; TCP removed. Channel option of `net.send`.
3. Session: tick clock, reconnect, `spark serve`.
4. Encryption (after the owner agrees to the two crates).
5. Replication: networked spawn / destroy, synced fields, snapshots with deltas, interpolation.
6. RPCs, prediction and reconciliation, relevance, bandwidth budget.
7. Multi-instance `spark test`, network overlay. Done: `-- players: N` runs a test on N instances stepped together on a `NetLab` (loopback by port, no sockets), `test.player` / `test.players` / `test.sync`, per-player snapshots; the F1 overlay lists
   role, tick and rtt / loss / bytes per second of every peer. The link conditioner times delays in real time, so lag in a
   `spark test` is not reproducible yet (the test runs faster than real time); the editor's network panel comes with the editor.
8. WebSocket transport (with the web build).
9. `online` interface; `spark-steam` and others as optional crates (owner: SDK and terms).

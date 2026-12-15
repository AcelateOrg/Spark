# ADR 0008: networking (messages between game instances)

Status: accepted (stage G, first part). Builds on ADR 0002 (sandbox). The API stays; the TCP transport was replaced by the
UDP transport of [ADR 0009](0009-network-architecture.md) (steps G1, G2), and `net.join` no longer blocks: the answer comes as
`net.on("join")` or `net.on("leave", reason)`.

## Problem

Multiplayer games need to send state between machines. Godot has high-level multiplayer (RPCs, a synchronizer
node) over ENet / WebRTC / WebSocket; Unreal replicates actors. Both are large and both are hard to use right
without knowing networking. Spark is written by AI agents: the first step must be small, impossible to misuse
silently, and testable headless.

## Decision

**Client-server messages, named and with Luau tables as data.** One game is the host (the server), others join it.
There is no peer-to-peer and no automatic replication of objects in this version: the game sends what it wants,
by name, and handles what it gets.

```lua
net.host({ port = 7777, max_players = 8 })      -- or net.join("192.168.1.5:7777")
net.on("join", function(peer) net.send(peer, "welcome", { map = "arena" }) end)
net.on("move", function(peer, data) players[peer].position = data.position end)
net.send("all", "move", { position = player.position })   -- host: to every peer; a client sends to the host
```

- **Transport: TCP**, one connection per client, frames of `u32` length + body. Reliable and ordered; no NAT punching,
  no encryption (games on a LAN or behind a port forward; the docs say so). An unreliable channel (UDP) for fast
  state is later work with its own ADR; the message API stays the same and gets an option.
- **Handshake:** magic `SPKNET`, protocol version, the game's name (`title` of game.toml) and an optional
  password. A different game, version or password is refused with a reason both sides see.
- **Data:** nil, booleans, numbers, strings, vectors and tables of those (no functions, objects or cycles), at most
  64 KiB per message and 64 levels deep, encoded as JSON with vectors tagged. A message over the limit, or data that
  cannot be sent, is an error at `net.send`, not a silent drop.
- **Delivery in the frame:** network threads never call Luau. Messages wait in a queue and are handled at the start of
  the frame, with the input events, in the order they arrived; `join` / `leave` too. So handlers run where the game
  expects them and the scheduler's time limit applies.
- **Limits:** at most 2048 messages or 1 MiB of one peer waiting for the game (between two frames); a peer that sends
  more is disconnected (`leave` with reason `"flood"`). A peer that does not read what it is sent (4096 messages
  waiting to be written) is disconnected too (`"too slow"`). The host listens on all addresses only with `public = true`;
  by default it listens on 127.0.0.1 (local tests, two windows on one machine).
- **Leave reasons:** `"closed"` (the other side closed the game or called `net.close()`), `"kicked"`, `"flood"`,
  `"too slow"`, or the socket error.
- **Peers** are numbers: the host is 1, clients get 2, 3, ... in join order and never reused in a session.
- **Packed builds** can host and join; the editor's frozen preview cannot (networking starts only in a running game).

## Not in this version

Object replication, RPC on objects, interpolation, lag compensation, UDP, WebSocket / WebRTC (the web build),
relay servers, matchmaking. Each needs its own ADR; this one is the message layer they build on.

## Consequences

- A multiplayer game is possible now and can be tested headless with two instances on 127.0.0.1.
- The web build will need a WebSocket transport behind the same API.

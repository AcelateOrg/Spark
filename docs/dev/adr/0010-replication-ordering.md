# ADR 0010: independent replication deltas and ordering

Status: implementation in progress, acceptance tests pending. Builds on ADR 0009.

Protocol 5 reports ownership changes reliably and resets replication state when a session is explicitly replaced.
Changes are queued for all peers before sends and serialization is completed before advancing the host cache.

## Owner acknowledgements (W5-NET), no version bump

The owner stream gained one additive message: the host's acknowledgement of an owner's moves (tag `'A'` in the
replication raw stream: number, incarnation, the host's position and rotation, and the newest move number it applied;
unreliable, 31 bytes per owned object per send, not charged to the client's byte budget). Owner move numbers now start
at 1, so 0 means "no move applied yet".

It is additive, so `spark_net::PROTOCOL` stays 5 and both directions stay compatible: a newer client talking to an
older host gets no acknowledgements (it reports nothing through `net.prediction` and snaps on corrections as before),
and an older client drops the unknown tag in `read_state` before any replica changes, exactly as it drops an unknown
chunk. No field of an existing tag changed width, order or meaning; interpolation, key frames and the correction
semantics are untouched.

## Ordering an owner teleport without changing observer identity

The host can receive an old absolute position even after issuing a reliable correction. An old
acknowledgement can also reach the owner after the correction. Clock comparisons cannot prove
which moves incorporated it. New clients advertise `owner_epochs: true` in the session hello. A host
records this per player, across resumptions, not globally. A legacy peer in either direction
keeps the previous protocol-5 behavior (a zero correction sequence, no epoch change).

For a negotiated owner, the reliable correction names the current owner epoch, initially the
spawn incarnation. Its previously zero sequence carries a fresh non-zero epoch drawn from the
same counter as spawns. After successful enqueue the host expects this new epoch in owner moves,
and uses it in acknowledgements only after accepting fresh input. The client switches atomically
when applying the correction, clearing prior predictions and smoothing. Consecutive corrections
chain over the ordered reliable stream. Observer snapshots, ownership changes and despawns still
use the original object identity. No per-packet bytes or extra channel are required.

## Problem

The previous host state stream sent independent chunks through one sequenced channel. A later chunk
can arrive first, causing an earlier chunk for unrelated objects to be discarded. A lost delta also
means that later deltas using unchanged-field omission may be interpreted against stale data. Periodic
key frames repair some loss but must not be relied on as the sole ordering mechanism.

A second issue was that client state updated last pose before it tested history timestamps,
so merely switching to an unordered transport would allow older packets to overwrite newer fields.
The simulation tick is a presentation/interpolation clock, not necessarily a unique transmission counter.

## Proposed contract

- Keep reliable spawn/despawn and RPC semantics separate from state deltas.
- Send state chunks independently; assign a monotonically increasing transmission sequence, independent
  of simulation tick, and compare freshness per entity and per field group (position, rotation, scale,
  reflected fields). Keep interpolation history ordered by simulation tick.
- Handle wrap-around explicitly; include entity generation or spawn incarnation to reject old packets
  for a reused replication index. Preserve reliable authority transfer and correction semantics separately.
- Parse/validate a complete chunk before applying effects; reject invalid lengths, masks, numbers and
  malformed JSON, without updating freshness or pose. Limit per-object field payload; never truncate JSON.
- Keep bounded bandwidth credit and round-robin scheduling. Account for message headers and measure
  transport overhead separately; key frames do not reset scheduling fairness.
- A new player gets the replicated objects in their order, as many as fit into 256 KiB of waiting messages, then the next
  ones. States, corrections and RPCs of an object that still waits are left out: its spawn tells how it is by then.
- Changed objects are sent before those that are only refreshed by a key frame. One send in four begins with the
  refreshes, so neither can hold up the other for good.
- Define late join: a state arriving before its reliable spawn is ignored, and a subsequent refresh
  supplies a complete state. Test delayed spawn and despawn followed by index reuse.
- Bump the protocol version when changing the wire contract and reject incompatible peers with a
  structured diagnostic. No silent dual-format interpretation.

## Acceptance

1. Reorder independent state chunks for different objects: both are applied.
2. Reorder deltas for the same object/field: stale data never replaces fresh data.
3. Drop a position-only packet, then receive rotation-only: the next full refresh converges.
4. Deliver a state from an old incarnation after despawn/index reuse: it cannot mutate the new object.
5. Send malformed lengths, JSON, masks and non-finite values: no partial mutation or panic.
6. Stress 100 moving objects with bounded bandwidth, latency, loss and reordering; all objects progress
   and converge after traffic settles.
7. Test clocks across pause, reconnect, tick reset and counter wrap. Retain authoritative correction tests.

Do not mark NET-03 complete until these tests pass on the loopback conditioner and UDP transport.

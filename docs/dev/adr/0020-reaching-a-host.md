# ADR 0020: Reaching a host behind a router

Status: accepted (1.0.2)

## Context

A host behind a home router could only be joined from its own network, or after its owner had opened a UDP port by hand. Many providers give no public address at all (carrier NAT), and then even that does not help. It concerns a session of the editor (ADR 0018) and every game with `net.host`.

What others do:

- **Godot** has UPnP: the game asks the router to open the port. Free, and useless with carrier NAT or a router that refuses.
- **Unity Relay, Epic Online Services, Steam Datagram Relay**: a server of the company introduces the players by a join code and carries the traffic when they cannot reach each other. Works nearly always; somebody runs the servers.
- **Unreal's Multi-User Editing** leaves it to the user: a local network or a VPN.

## Decision

All ways under one invite, tried together, the best one wins. A client never has to know what kind of router anybody has.

1. **Directly**, at every address the host has in its networks (a VPN between the players is one of them), and at the public one when the router opened the port (UPnP IGD, `upnp.rs`).
2. **Through the hole two routers make** when both sides send first. A *meeting server* tells each side the address of the other.
3. **Relayed** by the same server, when 1 and 2 brought no answer within 1.2 seconds.

The meeting server is `spark relay`: one UDP port, no files, no accounts. Spark does not depend on it: without one the first way remains. No address of a server is built in; it is a setting of the editor and an option of `net.host`, and an invite carries it to the others.

### Where it lives

Under the transport, inside `Udp`, on the same socket: a hole in a router belongs to the socket that made it. The session, replication and collaboration above do not know about it. A relayed peer has an address like any other: the channel number inside `100::/64`, a range that is never routed. `Udp` wraps datagrams to such an address for the server and unwraps those that come from it, so reliability, encryption and limits are the same code for every way.

`Udp` works on the `Datagrams` trait instead of a socket, so routers of every kind can be simulated in one process.

### Rooms

A room is the public key of the host. The host signs its registration, so nobody can take the room of another, and an invite needs no further secret: it had the key before. The server also gives a room a code of six characters for people who have to type it. The code follows from the key and is the same after a restart of the server. Who joins by code learns the key from the server and trusts it for that; who joins by invite does not. A code is short: while a host is away, somebody who tried enough keys could take its code, and would see the password of a guest who types it. A game that needs more uses invites. After the first connection a guest comes back by key, never by code.

A host that ends says so with a signature, and its room is free at once. A host that vanishes keeps it for 35 seconds.

### What the server can and cannot do

Traffic is encrypted between the players with the key of the host, so the server sees addresses, sizes and times, and nothing else. It cannot change anything or pose as a host towards an invite.

It answers nobody with more bytes than they sent before they proved their address with a cookie, keeps nothing about unproven addresses, and limits rooms, calls, channels and checked signatures per address, rooms and channels in total, and the bytes per second of each channel. A guest that repeats its call is passed on at most every 150 ms. A datagram above the limit is dropped, which the congestion control of the transport takes as a full line. A password can be required to open rooms; guests never need it, and it is not in the invite.

A host sends to addresses the server tells it. Except for the one the server sees itself they have to be private ones, or the public address with another port, so a guest cannot point a host at a stranger. A call also carries the nonce of the host's registration, which only the server knows; otherwise anybody who forges the address of the server could make a host send. What the host sends there carries the number of the channel. A router that uses a new port for every destination is recognised by it: the guest answers to where the number came from.

### When the server restarts or an address changes

The number of a channel is a hash of the guest's nonce and the room, so the server needs no memory to give out the same again. It answers a datagram of a channel it does not know, or from an address it does not know for it, with `LOST`. The host then registers again and the guest calls again, both at once, and the connection goes on in the same channel; the session above notices a gap of about a second. Without this the players would only be missed after 10 seconds, the time a new connection has as well.

The server's name is looked up on a thread of its own, and again every 30 seconds while the server cannot be used.

### One guest, several ways

A guest greets at every address with the same nonce and keeps to the first that answers. If the host sees one nonce from two addresses, it moves the connection as long as nothing sealed has arrived in it, and ignores the second one afterwards. So a guest never becomes two players.

A refusal is not signed, and another computer in the network of the guest may have the private address of the host. So a refusal only ends that way; the others have three more seconds.

### The router

UPnP runs on its own thread, for an hour at a time, renewed while the session runs and taken back at its end. A session that ends does not take back a port that the next one has asked for in the meantime. When the router does not answer, it is looked for again after a minute. A description is only fetched from the private address that answered, with limits on size and time. A public address that is itself private or in 100.64.0.0/10 is reported as "no public address" and not put in the invite.

## Consequences

- Somebody has to run `spark relay` for the ways 2 and 3. It needs a public address and an open UDP port; relayed players cost its bandwidth twice, in and out.
- A connection keeps the way it began with. When it is lost, all ways are tried again. Moving a relayed connection to a direct way later was considered and left out: the relay is used only after all direct ways were silent for 1.2 seconds, so mostly two routers for which there is no direct way. A move would need a new kind of datagram that proves a path to both sides before either changes its address, and a host that looks for the connection of datagrams from unknown addresses, which is work a stranger can cause.
- A host names its private addresses to every guest, and a guest its own to the host. Who joins through a server can see them.
- A direct connection whose address changes is not moved either: it is lost after 10 seconds and comes back through the session's reconnect.
- A session that goes on without its host (`migrate`) works through the server too: every possible successor registers with its own key. Successors that are relayed themselves come last, since a player who joined without a server cannot reach them.
- IPv4 only, as the hosts listen on IPv4.
- Players in browsers cannot use it: a page has no UDP.

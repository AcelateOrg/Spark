# ADR 0018: Several people edit one project

Status: accepted (1.0.2)

## Context

Two people who build one level had to take turns or merge scene files afterwards. The editor already has what a shared session needs: every edit is a command, a scene is a tree of nodes with stable ids, `spark-net` connects computers with encryption and host keys, and `spark merge` joins two versions of a file. What was missing is a rule for edits that happen at the same time, and that rule has to give the same document everywhere.

Three ways were considered.

- **Sending commands.** They address the live world: a `Spawn` holds an expanded prefab, a restored material holds texture handles, and the inverse of an old command puts back what somebody else has changed since. Two worlds that ran the same commands in different orders drift apart.
- **A CRDT for the whole scene.** Works without a host, but a tree with moves, instances with overrides and "delete wins" needs a lot of history, and the project files need one authority anyway.
- **Operations on the file form, ordered by one host.** Small, checkable, and the text of the file is the proof that two editors agree.

## Decision

The third way, in the crate `spark-collab`, which knows nothing of the GUI. One editor hosts; it is the only one that puts things in order.

### The document

`Model` is a scene or prefab as the file has it: nodes by id, an instance of a prefab is one node with overrides. Siblings are ordered by a text key between the keys of their neighbours, so moving one node does not renumber the rest.

There are four operations: `Set` one value by path (or remove it), `Create`, `Delete` (with everything below), `Move`. `Model::apply` decides from the document alone what an operation does, and doing nothing is a valid answer. This makes the result the same everywhere:

- The last writer of a value wins, per field of a component. Lists, vectors and meshes are one value.
- Deleting beats editing: an edit of a node that is gone does nothing.
- A node that hangs from a part of an instance goes when the part is deleted, and hangs from the object itself when the instance is unpacked. Otherwise two edits at the same moment would leave a file nobody can open. What only the file of the prefab tells (a part below a deleted part, a part the prefab no longer has) every editor repairs with the same operations.
- A move that would make a cycle, a node below a missing parent and a value the registry does not accept do nothing.

### Order and optimism

An editor applies its own edit at once and sends it as a numbered batch. The host gives every batch its place and sends it to everyone, the author included. `Replica` holds the confirmed document with the own unconfirmed batches on top; when a batch of someone else comes first, the own ones are lifted, the other is applied and they are put back. No operation is ever transformed.

A part of a prefab cannot be moved out of its instance during a session, because the file has no place for it.

The host refuses a batch that touches a node someone else has locked. A lock is optional and ends with the person's session.

### The world

`Mirror` stands between the document and the `World` the editor shows. After a local edit it reads the touched nodes back in file form and compares them with how it read them last; so every tool of the editor works in a session without knowing about it. The other way round it changes only the nodes an update touched. What cannot be shown yet, because its prefab or model is still on the way, is part of the document already and is shown when the file arrives.

### Undo

A step remembers what its operations changed. Undo makes new operations that put the old values back, but only where the present value is still the one this person left. What others changed since stays, and the editor says so.

### Files

Everything below the project folder is shared except hidden folders, `target`, `dist` and links. The host tells hashes, and a guest asks for what differs. A change travels with the version it was made from: if the host has another one by now, scenes are merged as by `spark merge` and texts line by line. What cannot be merged is a question to the author. Nothing is replaced without a copy when both sides differ; copies go to `.spark/collab-backup/`.

The file of an open scene is written by a save and by nothing else: anybody can save, the host writes it, everyone gets it. When another program changes such a file, its edits go into the open document as operations.

Paths from the network are checked like paths from a script, and more strictly: relative, no hidden parts, no names some system cannot have, no link on the way. Received scripts are files. The game runs only when the person presses Play, and extensions of the editor that arrive in a session wait for the person's consent even in a trusted project.

### Connection

Messages are cut into frames over the reliable channel of `spark-net`, at most 512 KiB on their way, and numbered: what got lost with a link that was dialed again is sent once more. Messages go in front of the parts of files. Who is where goes over the sequenced channel, a few times a second. An editor of another version is refused before anything else is said.

A guest cannot fill the memory of the host. Before the greeting is accepted a message has at most 64 KiB, afterwards 32 MiB (files have their own limit), what is read from a message may take 16 MiB and 16 times its length, and a document that is not a tree is refused. A guest for whom more than 256 MiB wait asks for more than it reads and is sent away.

When the connection is gone, a guest goes on editing. After it is back the host sends the whole document; edits that touch nothing the others changed are sent, otherwise the person decides. When the host leaves, the session is over: every editor keeps its files and its open documents with their unsaved edits.

## Consequences

- The host's computer must stay on. How others reach it over the internet is ADR 0020.
- A session cannot be continued by a guest when the host is gone; they host a new one.
- Every new field of a component is shared without further work, because operations use the reflected values. A new component needs a line in `NodeDoc::component`; without it the engine does not compile. A new kind of data in the scene file that is not a component needs a path in `model.rs`.
- Undo in a session does not return to an exact earlier state of the scene when others work on the same values.
- Changing what an operation does is a change of the protocol, as much as changing a message.

# Editing a project together

> Several editors in one project at the same time: a host, an invite, shared scenes and files.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## Editing a project together

Several people can edit one project at the same time. **View > Collaborate** (or the people icon) opens the panel; it is a part
of the editor, a game knows nothing about it.

1. One person opens the project and presses **Start a session**. Their editor is the host: it listens on a UDP port (7788
   unless changed). **Copy the invite** puts one line on the clipboard: address, key and password. Whoever has it can read and
   change the project, so it goes only to the people who should join.
2. The others paste it under **Join a session**, with their copy of the project open. Whoever has no copy takes **Join a
   session** on the start screen and chooses an empty folder: the project is received first, then opened.
3. When copies differ, a list asks file by file whose version stays. A replaced file goes to `.spark/collab-backup/`. Files
   only the host has are received; files only you have stay with you until you save them again.

In a local network the invite works at once. Over the internet the editor finds a way by itself: it asks the router to open the
port, and with a **Meeting server** it also gets through routers that let nobody in. The panel says who can use the invite.
The server is `spark relay` on a machine with a public address (see "Behind a router" under [Networking](networking.md)); only
the host names it, the invite tells the others. A VPN that puts everyone into one network works too, without
any change: the invite has the addresses of the host in all its networks.

The connection is encrypted and the key in the invite proves the host, also through a server. All need the same version of
Spark; another one is refused with a message that names both.

- **The open scene** is one document for everyone who has it open. Moving, creating, deleting, reparenting, components and prefabs
  appear at the others at once. Two changes of the same property: the later one stays. An object that was deleted stays deleted.
- **Undo** (Ctrl+Z) takes back your own steps only, and leaves a value alone that someone else changed after you.
- **Saving** saves for everyone. When the last person closes a scene, the host saves what was not saved.
- **Who is where**: selections are outlined in the colour of the person, cameras are drawn as frames with a name, and the hierarchy
  has a dot for each. The eye in the panel looks along with someone, also into another scene, until you move the view.
  **Lock the selection** keeps the selected objects from being changed by anyone else until you unlock them or leave.
- **Other files** (scripts, materials, textures, terrain) are sent when they are saved, whichever program wrote them. If two people
  changed one text file, both changes are merged; where they collide, the person whose save came second is asked.
- **Without a connection** you can go on. Your edits are sent when it is back; if others changed the same things, you are asked.
- **When the host leaves**, the session is over. Everyone keeps the files, and a scene that is open stays open with what was not
  saved yet. A scene only others had open is saved in the project of the host.
- Parts of a prefab stay in their instance while a session runs: the scene file has no place for a part that was moved out.

Not shared: hidden files and folders such as `.git` and `.spark`, build output, links, files above 256 MB. Paths that lead out of
the project are refused. Received scripts are files like any other: the game runs them when you press Play. Editor extensions run
without Play, so when one arrives, extensions stop and the editor asks again whether you trust them.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.


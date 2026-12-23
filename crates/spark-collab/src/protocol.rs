//! What the editors say to each other.

use spark_core::NodeId;
use spark_core::file_tx::Revision;

use crate::files::Entry;
use crate::model::{Model, Op};
use crate::wire::{Wire, wire_enum, wire_struct};

/// Changes with every change of the messages or of what an operation does.
pub const PROTOCOL: u32 = 1;
/// The name `spark-net` compares before anything else.
pub const GAME: &str = "spark-collab";
/// The person who hosts.
pub const HOST: u32 = 1;

/// An editor, as long as its session lasts: a person who comes back is known again.
pub type Uid = String;

/// Someone in the session.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub id: u32,
    pub name: String,
    pub colour: [f32; 3],
    /// The connection stands.
    pub online: bool,
}
wire_struct!(Person { id, name, colour, online });

/// Where someone looks from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub pos: [f32; 3],
    /// Radians.
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    /// Half the height of a flat view; `None` = perspective.
    pub ortho: Option<f32>,
}
wire_struct!(Camera { pos, yaw, pitch, roll, ortho });

/// What someone is doing now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presence {
    /// The scene or prefab in front.
    pub scene: Option<String>,
    pub selected: Vec<NodeId>,
    pub camera: Option<Camera>,
}
wire_struct!(Presence { scene, selected, camera });

/// Why nobody was let in.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The host runs this other version.
    Version {
        host: String,
    },
    Full,
    Password,
    /// The invite is of another session, or somebody stands in between.
    Key,
    NoAnswer,
    Other {
        why: String,
    },
}
wire_enum!(Refusal { 0 => Version { host }, 1 => Full, 2 => Password, 3 => Key, 4 => NoAnswer, 5 => Other { why } });

/// To the host.
#[derive(Clone, Debug)]
pub enum Up {
    Hello {
        protocol: u32,
        version: String,
        uid: Uid,
        name: String,
    },
    /// `mine`: the document with its unsaved edits. Only from the host's own editor.
    Open {
        path: String,
        mine: Option<Box<Model>>,
    },
    /// The last one who closes a document leaves it saved.
    Close {
        path: String,
    },
    Batch {
        path: String,
        epoch: u64,
        no: u64,
        ops: Vec<Op>,
    },
    Save {
        path: String,
    },
    Lock {
        path: String,
        node: NodeId,
        on: bool,
    },
    Chat {
        text: String,
    },
    Need {
        path: String,
    },
    /// Deleted here; `base` = the version that was deleted.
    Remove {
        path: String,
        base: Revision,
    },
}
wire_enum!(Up {
    0 => Hello { protocol, version, uid, name },
    1 => Open { path, mine },
    2 => Close { path },
    3 => Batch { path, epoch, no, ops },
    4 => Save { path },
    5 => Lock { path, node, on },
    6 => Chat { text },
    7 => Need { path },
    8 => Remove { path, base },
});

/// From the host.
#[derive(Clone, Debug)]
pub enum Down {
    Welcome {
        you: u32,
        project: String,
        files: Vec<(String, Entry)>,
    },
    Refuse {
        refusal: Refusal,
    },
    People {
        people: Vec<Person>,
    },
    Doc {
        path: String,
        event: DocEvent,
    },
    Chat {
        from: u32,
        name: String,
        text: String,
    },
    /// `entry`: `None` = deleted.
    Changed {
        path: String,
        entry: Option<Entry>,
        by: u32,
    },
    /// The answer to a file or a [`Up::Remove`]: it is part of what the host has now, unless `clash`.
    Taken {
        path: String,
        entry: Option<Entry>,
        clash: bool,
    },
    Ended,
}
wire_enum!(Down {
    0 => Welcome { you, project, files },
    1 => Refuse { refusal },
    2 => People { people },
    3 => Doc { path, event },
    4 => Chat { from, name, text },
    5 => Changed { path, entry, by },
    6 => Taken { path, entry, clash },
    7 => Ended,
});

/// What happened to a shared document.
#[derive(Clone, Debug)]
pub enum DocEvent {
    /// The whole document, after [`crate::Ask::Open`]. `last` = the last own batch that is in it.
    Snapshot {
        epoch: u64,
        seq: u64,
        last: u64,
        model: Box<Model>,
    },
    Ordered {
        epoch: u64,
        seq: u64,
        author: u32,
        no: u64,
        ops: Vec<Op>,
    },
    /// A batch was not taken: `who` has locked `node`.
    Refused {
        epoch: u64,
        no: u64,
        node: NodeId,
        who: u32,
    },
    Saved {
        by: u32,
    },
    Locks {
        locks: Vec<(NodeId, u32)>,
    },
    Failed {
        why: String,
    },
}
wire_enum!(DocEvent {
    0 => Snapshot { epoch, seq, last, model },
    1 => Ordered { epoch, seq, author, no, ops },
    2 => Refused { epoch, no, node, who },
    3 => Saved { by },
    4 => Locks { locks },
    5 => Failed { why },
});

/// A file on its way.
pub struct Blob {
    pub path: String,
    /// The version it was made from.
    pub base: Option<Revision>,
    /// Who wins where both changed the same: `true` = the sender. `None` = ask.
    pub mine: Option<bool>,
    pub bytes: Vec<u8>,
}
wire_struct!(Blob { path, base, mine, bytes });

/// Someone's [`Presence`], outside of the order of the other messages.
pub struct Seen {
    pub who: u32,
    pub presence: Presence,
}
wire_struct!(Seen { who, presence });

/// Raw packets of the reliable channel are frames of a [`crate::pipe::Pipe`]; presence has its own channel.
pub(crate) fn presence_packet(who: u32, presence: &Presence) -> Vec<u8> {
    let mut presence = presence.clone();
    presence.selected.truncate(256);
    let mut out = Vec::new();
    Seen { who, presence }.put(&mut out);
    out
}

/// Told before a file of someone else is written here.
pub(crate) type Announce = Box<dyn Fn(&str) + Send>;

/// A text of a person, without what could disturb the interface.
pub(crate) fn plain(text: &str, most: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().to_owned()
}

//! Replication of objects (ADR 0009, step G5): the host's objects appear on every client and follow it.
//!
//! ```lua
//! -- host
//! local crate = spawn(Mesh.cube(), "orange", { name = "crate", body = { kind = "dynamic" } })
//! net.replicate(crate, { sync = { "color" } })   -- every client gets it, then its transform and `color`
//! ```
//!
//! - **Spawn:** the object and its children are sent once, reliably, as a scene document (the same format as `.scene`
//!   files, so prefabs, meshes, materials, bodies, scripts and tags all come along), with a short number for the states.
//!   A client that joins later gets every replicated object first. Destroying the object on the host destroys it on
//!   every client.
//! - **State:** `net.send_rate` times a second (20 by default) the host sends independently delivered binary chunks
//!   with changes to position (to 1 mm), rotation, scale and synced fields. Each group tracks freshness separately.
//!   Position changes queue two budgeted follow-ups: a stationary pose ends extrapolation even after a lost packet.
//!   Each client has a byte budget per second (`net.bandwidth`, 64 KiB by default); what does not fit waits for the next
//!   send, oldest first. Once a second a client gets everything again (a key frame), so a lost state never leaves it
//!   wrong for long.
//! - **Interpolation:** a client shows each object `net.interpolation` seconds (0.1 by default) in the past, between the
//!   two states around that time; past the newest state it goes on for one interval, then holds.
//! - **Prediction (the player's own body):** the owner moves its object on the same frame as the input, without waiting
//!   for the host, and sends the move (20 a second) together with its sequence and the pose it predicted. The host
//!   applies a move after the game's `validate(peer, position, rotation)` and tells the owner, once per send, the pose
//!   it has and the newest move it applied ('A', unreliable, one entry per object that client owns). A disagreement
//!   smaller than `net.snap_distance` is not a jump: the client removes it over the next frames at
//!   `net.correction_speed` metres per second (position only; small errors leave the rotation alone). A refused move
//!   (a 'C' correction) or a disagreement bigger than `net.snap_distance` puts the body at the host's pose at once and
//!   clears the unconfirmed moves, so a move the host never accepted is not replayed. `net.prediction(obj)` reports the
//!   newest acknowledged move, how many are unconfirmed and how far the last one disagreed. Cost: an acknowledgement is
//!   31 bytes per owned object, `net.send_rate` times a second (620 B/s per owned object at 20 Hz), outside
//!   `net.bandwidth`.
//! - **Authority:** the host. On clients replicated bodies are kinematic (the host simulates), and what a client
//!   writes to a replicated object's transform is overwritten by the next state - except the object it owns, which it
//!   moves itself. Scripts attached to replicated objects run on every side: check `net.is_host` where only the host
//!   may decide.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

use mlua::{Lua, Table, Value};
use serde_json::Value as Json;
use spark_core::{NodeId, ObjectId, Quat, Vec3};

use crate::convert::*;

/// Engine message names (games cannot send or handle names that start with `spark:`).
pub(crate) const SPAWN: &str = "spark:spawn";
pub(crate) const DESPAWN: &str = "spark:despawn";
pub(crate) const OWNER: &str = "spark:owner";
pub(crate) const RPC: &str = "spark:rpc";
/// The new player has every spawn. After a change of the host, what was not among them is gone.
pub(crate) const SPAWNED: &str = "spark:spawned";
const KEY_FRAME: Duration = Duration::from_secs(1);
/// States kept per object for interpolation.
const HISTORY: usize = 16;
/// Largest binary state message (a send is split into several when it has more).
const STATE_BYTES: usize = 16 * 1024;
const STATE_HEADER_BYTES: usize = 15;
// Header, index/incarnation/mask (7), transform (32), field length (2).
const MAX_FIELD_BYTES: usize = STATE_BYTES - STATE_HEADER_BYTES - 41;
/// Most objects replicated at once (their numbers are 16 bits).
pub(crate) const MAX_REPLICATED: usize = 65_535;
/// Moves the owner keeps to compare against the host (its unconfirmed window).
const WINDOW: usize = 64;
/// Longest frame a correction is smoothed over, seconds (a hitch does not remove a shift in one jump).
const MAX_FRAME_DT: f32 = 0.25;
/// Index/incarnation/mask (7), position (12), rotation (8), the newest applied move (4).
const ACK_ENTRY_BYTES: usize = 31;

const POS: u8 = 1;
const ROT: u8 = 2;
const SCALE: u8 = 4;
const FIELDS: u8 = 8;
const ALL: u8 = POS | ROT | SCALE | FIELDS;
/// Tag of a binary state message.
const STATE_TAG: u8 = b'S';
/// Tag of a host's correction of an owned object (applied at once, by the owner too).
const CORRECTION_TAG: u8 = b'C';
/// Tag of an owner's moves (client to host).
const OWNED_TAG: u8 = b'O';
/// Tag of the host's acknowledgement of an owner's moves (host to the owner only).
const ACK_TAG: u8 = b'A';

/// Transform of an object as it travels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    pub(super) pos: Vec3,
    pub(super) rot: Quat,
    pub(super) scale: Vec3,
}

impl Pose {
    pub(super) fn lerp(a: Self, b: Self, t: f32) -> Self {
        Self { pos: a.pos.lerp(b.pos, t), rot: a.rot.slerp(b.rot, t), scale: a.scale.lerp(b.scale, t) }
    }
}

/// A replicated object on the host.
pub(super) struct Sent {
    pub(super) node: NodeId,
    pub(super) oid: ObjectId,
    pub(super) index: u16,
    pub(super) incarnation: u32,
    /// The object's incarnation on the owner stream only. A respawn fences off in-flight moves
    /// without re-spawning the node or disturbing interpolation on other clients.
    pub(super) owner_epoch: u32,
    pub(super) last_owned_sequence: Option<u32>,
    pub(super) sync: Vec<String>,
    /// The player who moves it (`HOST`: the host itself).
    pub(super) owner: u32,
    /// `validate(peer, position, rotation)` of the host for the owner's moves.
    pub(super) validate: Option<mlua::RegistryKey>,
    /// Sent to every client whatever the distance.
    pub(super) always: bool,
    /// What the clients were last told (on the wire's precision).
    pub(super) pos: [i32; 3],
    pub(super) rot: [i16; 4],
    pub(super) scale: Vec3,
    pub(super) fields: Vec<u8>,
    /// (tick, pose as sent), oldest first, for [`rewind`]. An object that stands still has one.
    pub(super) past: VecDeque<(f64, PastPose)>,
    /// Taken over from the old host, whose `validate` is unknown here: `net.replicate` may be called for it once more.
    pub(super) inherited: bool,
    /// It could not be sent to a new player, and that was reported.
    pub(super) failed: bool,
}

/// Position, rotation and scale on the wire's precision, so it does not depend on the origin of the world.
pub(super) type PastPose = ([i32; 3], [i16; 4], Vec3);

/// A replicated object on a client.
pub(super) struct Received {
    pub(super) oid: ObjectId,
    pub(super) incarnation: u32,
    /// The owner stream can advance independently of the observer stream.
    pub(super) owner_epoch: u32,
    /// (host tick, pose), oldest first.
    pub(super) history: VecDeque<(f64, Pose)>,
    /// The last full pose (a state may carry only the parts that changed).
    pub(super) last: Pose,
    pub(super) freshness: Freshness,
    pub(super) owner: u32,
    /// This client owns it: it moves it and sends the moves to the host; the host's states do not move it here.
    pub(super) owned: bool,
    /// Owned: the moves sent and not confirmed by the host yet, `(sequence, the pose predicted when it was sent)`,
    /// oldest first, at most [`WINDOW`] of them.
    pub(super) pending: VecDeque<(u32, Pose)>,
    /// Owned: the newest move sequence sent (0: none yet).
    pub(super) sent: u32,
    /// Owned: the last acknowledgement, `(the move it confirmed, the host's pose for it)`.
    pub(super) last_ack: Option<(u32, Pose)>,
    /// Owned: how far the last acknowledgement disagreed, in metres (for `net.prediction`).
    pub(super) error: f32,
    /// Owned: the position error still to be removed, a little each frame (`net.correction_speed`).
    pub(super) shift: Vec3,
    /// The options of the host and what its bodies are, should this client become the host.
    pub(super) sync: Vec<String>,
    pub(super) always: bool,
    pub(super) bodies: Vec<(ObjectId, spark_core::physics::BodyKind)>,
    /// The host changed and the new one did not mention this object yet.
    pub(super) stale: bool,
}

impl Received {
    fn new(oid: ObjectId, incarnation: u32, last: Pose, owner: u32, owned: bool) -> Self {
        Self {
            oid,
            incarnation,
            owner_epoch: incarnation,
            history: VecDeque::new(),
            last,
            freshness: Freshness::default(),
            owner,
            owned,
            pending: VecDeque::new(),
            sent: 0,
            last_ack: None,
            error: 0.0,
            shift: Vec3::ZERO,
            sync: Vec::new(),
            always: false,
            bodies: Vec::new(),
            stale: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Freshness {
    pub(super) pos: Option<u32>,
    pub(super) rot: Option<u32>,
    pub(super) scale: Option<u32>,
    pub(super) fields: Option<u32>,
    pub(super) newest_pose: Option<u32>,
}

pub(super) fn advance_sequence(previous: &mut Option<u32>, sequence: u32) -> bool {
    if previous.is_none_or(|old| (1..(1 << 31)).contains(&sequence.wrapping_sub(old))) {
        *previous = Some(sequence);
        true
    } else {
        false
    }
}

/// Only the mask is encoded. The follow-ups belong to this client: a congested peer
/// must still learn that motion stopped even after another peer has caught up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PendingState {
    /// Changed since it was last sent.
    mask: u8,
    /// Sent again only in case it was lost: it waits behind the changes ([`Client::turn`]).
    refresh: u8,
    followups: u8,
    /// The object itself has not been sent yet ([`Client::arriving`]). It goes out as it is then, so changes do not count.
    waiting: bool,
}

impl PendingState {
    /// The client has just got the object as it is. `inherited`: it kept its own copy, which may be a little off.
    fn after_spawn(inherited: bool) -> Self {
        let (mask, refresh) = if inherited { (ALL, 0) } else { (0, ALL) };
        Self { mask, refresh, followups: 0, waiting: false }
    }

    fn parts(&self) -> u8 {
        self.mask | self.refresh
    }
}

/// Parts (POS, ROT, ...) of each object (by number) not sent yet. A flat list: every change of every object is noted for
/// every client.
#[derive(Default)]
pub(super) struct Dirty(Vec<PendingState>);

impl Dirty {
    fn entry(&mut self, index: u16) -> &mut PendingState {
        let i = usize::from(index);
        if i >= self.0.len() {
            self.0.resize(i + 1, PendingState::default());
        }
        &mut self.0[i]
    }

    fn insert(&mut self, index: u16, state: PendingState) {
        *self.entry(index) = state;
    }

    fn get_mut(&mut self, index: u16) -> Option<&mut PendingState> {
        self.0.get_mut(usize::from(index)).filter(|p| p.parts() != 0)
    }

    fn remove(&mut self, index: u16) {
        if let Some(p) = self.0.get_mut(usize::from(index)) {
            *p = PendingState::default();
        }
    }

    /// What is changed, or else what is only to be refreshed: from `cursor` to the end, then from the start.
    fn ordered(&self, cursor: u16, kind: Kind) -> impl Iterator<Item = (u16, u8, Kind)> {
        let (before, after) = self.0.split_at(usize::from(cursor).min(self.0.len()));
        let from = before.len();
        let after = after.iter().enumerate().map(move |(i, p)| (i + from, p));
        after
            .chain(before.iter().enumerate())
            .filter(move |(_, p)| if kind == Kind::Change { p.mask != 0 } else { p.mask == 0 && p.refresh != 0 })
            .map(move |(i, p)| (i as u16, p.parts(), kind))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Change,
    Refresh,
}

/// One send in so many begins with the refreshes, so that they go on when the changes alone would fill the line.
const REFRESH_TURN: u8 = 4;

/// Bytes that may wait for a player before the next object is sent: far from what makes it "too slow", and enough for a
/// second of a fast line.
const SPAWNS_AHEAD: usize = 256 * 1024;

/// What one client still has to get.
#[derive(Default)]
pub(super) struct Client {
    /// Objects to be sent, in the order of `Replication::sent`. Thousands at once would be more than a line takes.
    pub(super) arriving: VecDeque<u16>,
    /// It heard that it has everything there was when it came.
    pub(super) complete: bool,
    dirty: Dirty,
    pub(super) last_key: Option<f64>,
    pub(super) credit: f64,
    /// Where the next send goes on, for each [`Kind`].
    cursor: [u16; 2],
    turn: u8,
    /// A change did not fit into the last send: it gets what is saved up since.
    blocked: bool,
}

impl Client {
    fn replenish(&mut self, bytes: f64, capacity: f64) -> usize {
        self.credit = (self.credit + bytes).min(capacity);
        self.credit as usize
    }

    fn changed(&mut self, index: u16, mask: u8, moved: bool) {
        let pending = self.dirty.entry(index);
        if pending.waiting {
            return;
        }
        pending.mask |= mask;
        if moved {
            // The first equal sample supplies zero velocity. A second covers one
            // lost state without continuously resending every stationary object.
            pending.followups = 2;
        }
    }

    fn sent_or_skipped(&mut self, index: u16, sent: bool) {
        if sent
            && let Some(pending) = self.dirty.get_mut(index)
            && pending.followups > 0
        {
            pending.mask = POS;
            pending.refresh = 0;
            pending.followups -= 1;
        } else {
            self.dirty.remove(index);
        }
    }

    /// The object will be sent when there is room for it.
    fn queue(&mut self, index: u16) {
        self.dirty.insert(index, PendingState { waiting: true, ..PendingState::default() });
        self.arriving.push_back(index);
    }

    pub(super) fn is_waiting(&mut self, index: u16) -> bool {
        self.dirty.entry(index).waiting
    }

    fn refresh(&mut self, index: u16) {
        let pending = self.dirty.entry(index);
        if !pending.waiting {
            pending.refresh = ALL;
        }
    }

    /// The changes, then the refreshes: a thousand still objects must not hold up the one that moves.
    fn ordered_dirty(&self) -> impl Iterator<Item = (u16, u8, Kind)> {
        let refresh_first = self.turn == 0 && !self.blocked;
        let order = if refresh_first { [Kind::Refresh, Kind::Change] } else { [Kind::Change, Kind::Refresh] };
        order.into_iter().flat_map(|kind| self.dirty.ordered(self.cursor[kind as usize], kind))
    }
}

pub(crate) struct Replication {
    /// Client: the origin of the world the poses in `received` were written for.
    pub(super) origin: Vec3,
    /// Host: in replication order (parents before children).
    pub(super) sent: Vec<Sent>,
    pub(super) next_index: u16,
    pub(super) next_incarnation: u32,
    pub(super) next_sequence: u32,
    /// Host: players that get the objects.
    pub(super) clients: BTreeMap<u32, Client>,
    pub(super) last_send: Option<f64>,
    /// Client: by the host's number.
    pub(super) received: HashMap<u16, Received>,
    /// Client: node id -> number (despawns name the node).
    pub(super) numbers: HashMap<NodeId, u16>,
    pub send_rate: f64,
    pub interpolation: f64,
    /// Bytes per second per client.
    pub bandwidth: f64,
    /// Objects farther than this from a client's first owned object get no states (`None`: all of them do).
    pub relevance: Option<f64>,
    /// Client: metres per second a disagreement with the host is removed (0: all at once).
    pub correction_speed: f64,
    /// Client: a disagreement bigger than this (metres) is a snap, never smoothed.
    pub snap_distance: f64,
    /// Host: the furthest [`rewind`] goes back, in seconds.
    pub max_rewind: f64,
    /// Client: when its owned objects were last sent.
    pub(super) last_own_send: Option<f64>,
}

impl Default for Replication {
    fn default() -> Self {
        Self::new()
    }
}

impl Replication {
    /// Client: the origin of the world may have moved since the poses came in.
    pub(super) fn follow_origin(&mut self, lua: &Lua) -> LuaResult<()> {
        with(lua, |w| {
            let by = self.origin - w.origin.at();
            if by == Vec3::ZERO {
                return Ok(());
            }
            self.origin = w.origin.at();
            for r in self.received.values_mut().filter(|r| spark_core::origin::carries(&w.scene, r.oid)) {
                r.last.pos += by;
                r.history.iter_mut().for_each(|(_, pose)| pose.pos += by);
                r.pending.iter_mut().for_each(|(_, pose)| pose.pos += by);
                if let Some((_, pose)) = &mut r.last_ack {
                    pose.pos += by;
                }
            }
            Ok(())
        })
    }

    /// How many objects are replicated (host: sent, client: received).
    pub(crate) fn len(&self) -> usize {
        self.sent.len().max(self.received.len())
    }

    /// Remove client-side copies when their session ends. Host objects belong to the game.
    pub(crate) fn clear_received(self, lua: &Lua) -> LuaResult<()> {
        let mut received: Vec<_> = self.received.into_iter().collect();
        received.sort_by_key(|(index, _)| *index);
        for (_, replica) in received {
            if !with(lua, |w| Ok(w.scene.contains(replica.oid)))? {
                continue;
            }
            crate::object_scripts::before_destroy(lua, replica.oid)?;
            with(lua, |w| Ok(w.destroy_object(replica.oid)))?;
        }
        Ok(())
    }

    /// An empty replication with the same settings: what stands in while the real one is out (game code that runs
    /// meanwhile may read or change the settings; [`Replication::take_settings`] brings the changes back).
    pub(crate) fn placeholder(&self) -> Self {
        Self {
            send_rate: self.send_rate,
            interpolation: self.interpolation,
            bandwidth: self.bandwidth,
            relevance: self.relevance,
            correction_speed: self.correction_speed,
            snap_distance: self.snap_distance,
            max_rewind: self.max_rewind,
            ..Self::new()
        }
    }

    /// The settings of `other` (a placeholder) into this one.
    pub(crate) fn take_settings(&mut self, other: &Self) {
        self.send_rate = other.send_rate;
        self.interpolation = other.interpolation;
        self.bandwidth = other.bandwidth;
        self.relevance = other.relevance;
        self.correction_speed = other.correction_speed;
        self.snap_distance = other.snap_distance;
        self.max_rewind = other.max_rewind;
    }

    pub(crate) fn new() -> Self {
        Self {
            origin: Vec3::ZERO,
            sent: Vec::new(),
            next_index: 0,
            next_incarnation: 0,
            next_sequence: 0,
            clients: BTreeMap::new(),
            last_send: None,
            received: HashMap::new(),
            numbers: HashMap::new(),
            send_rate: 20.0,
            interpolation: 0.1,
            bandwidth: 64.0 * 1024.0,
            relevance: None,
            correction_speed: 20.0,
            snap_distance: 4.0,
            max_rewind: 0.5,
            last_own_send: None,
        }
    }
}

/// `net.replicate(obj, { sync = { ... } })` on the host: sends the object to every client now and keeps it in sync.
/// Options of `net.replicate`.
pub(crate) struct Options {
    pub sync: Vec<String>,
    /// `None`: the host.
    pub owner: Option<u32>,
    pub validate: Option<mlua::Function>,
    pub always: bool,
}

mod client;
mod codec;
mod heir;
mod host;

pub(crate) use client::{client_frame, client_message, client_send_owned, client_states, prediction};
pub(crate) use heir::{expect_host, take_over};
pub(crate) use host::{correct, host_frame, past_places, prepare_owned, replicate, take_move};
pub(crate) fn owner(rep: &Replication, oid: ObjectId) -> Option<u32> {
    if let Some(s) = rep.sent.iter().find(|s| s.oid == oid) {
        return Some(s.owner);
    }
    rep.received.values().find(|r| r.oid == oid).map(|r| r.owner)
}

/// The node id of a replicated object, for an RPC.
pub(crate) fn node_of(lua: &Lua, rep: &Replication, oid: ObjectId) -> LuaResult<Option<NodeId>> {
    if !is_replicated(rep, oid) {
        return Ok(None);
    }
    with(lua, |w| Ok(w.node_id(oid)))
}

/// Runs an RPC that arrived: `self:<method>(peer, args...)` of the object's script. Anything wrong (no such object, a
/// method that is not an `rpc_` one, a failing method) is the `Some` of the result, never fatal for the receiver.
pub(crate) fn run_rpc(lua: &Lua, rep: &Replication, from: u32, data: &Json) -> LuaResult<Option<String>> {
    let (Some(node), Some(method)) = (data.get("node").and_then(Json::as_str), data.get("m").and_then(Json::as_str)) else {
        return Ok(None);
    };
    let shown: String = method.chars().filter(|c| !c.is_control()).take(64).collect();
    if !method.starts_with("rpc_") {
        return Ok(Some(format!("\"{shown}\" is not an rpc_ method; ignored")));
    }
    let Ok(node) = NodeId::new(node) else { return Ok(None) };
    let Some(oid) = with(lua, |w| Ok(w.find_node(&node)))? else { return Ok(None) };
    if !is_replicated(rep, oid) {
        return Ok(None);
    }
    let Some((this, f)) = crate::object_scripts::method(lua, oid, method)? else {
        return Ok(Some(format!("rpc \"{shown}\": the object's script has no such method")));
    };
    let given = data.get("a").and_then(Json::as_array).map(Vec::as_slice).unwrap_or_default();
    let mut args = vec![Value::Table(this), Value::Integer(from as mlua::Integer)];
    for a in given {
        match codec::decode_field(lua, a) {
            Ok(v) => args.push(v),
            Err(e) => return Ok(Some(format!("rpc \"{shown}\": {e}"))),
        }
    }
    let result = crate::debugger::call::<()>(lua, &f, mlua::MultiValue::from_vec(args));
    Ok(result.err().map(|e| format!("rpc \"{shown}\": {e}")))
}

/// The arguments of an RPC as JSON.
pub(crate) fn rpc_args(args: &[Value]) -> LuaResult<Json> {
    Ok(Json::Array(args.iter().map(|a| codec::encode_field(a, "rpc argument")).collect::<LuaResult<Vec<_>>>()?))
}
/// Client, every frame: each replicated object is put where the host had it `interpolation` seconds ago; the body this
/// client owns has the disagreement of its last acknowledgement removed a little each frame.
pub(crate) fn is_replicated(rep: &Replication, oid: ObjectId) -> bool {
    rep.sent.iter().any(|s| s.oid == oid) || rep.received.values().any(|r| r.oid == oid)
}

/// The `{ sync = {...} }` option.
pub(crate) fn sync_option(opts: Option<&Table>) -> LuaResult<Vec<String>> {
    let Some(t) = opts else { return Ok(Vec::new()) };
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, _) = pair?;
        let k = k.to_string()?;
        if !matches!(k.as_str(), "sync" | "owner" | "validate" | "always") {
            return Err(rt(format!("net.replicate: unknown option '{k}' (allowed: sync, owner, validate, always)")));
        }
    }
    let Some(list) = t.get::<Option<Table>>("sync")? else { return Ok(Vec::new()) };
    list.sequence_values::<String>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| rt("net.replicate: sync is a list of field names, e.g. { \"color\", \"hp\" }"))
}

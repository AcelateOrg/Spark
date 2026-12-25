use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};

use mlua::{Lua, ObjectLike, Value};
use serde_json::json;
use spark_core::glam::Vec3;
use spark_core::{NodeId, ObjectId};

use super::client::clock;
use super::codec::*;
use super::*;
use crate::types::Obj;

pub(crate) fn replicate(lua: &Lua, rep: &mut Replication, net: &mut spark_net::Net, obj: &Obj, opts: Options) -> LuaResult<()> {
    let Options { sync, owner, validate, always } = opts;
    let given = owner;
    let owner = owner.unwrap_or(spark_net::HOST);
    if owner != spark_net::HOST && !net.is_gone(owner) && !net.peers().contains(&owner) {
        return Err(rt(format!("net.replicate: owner {owner} is not a connected player (players: {:?})", net.peers())));
    }
    let oid = obj.0;
    must_exist(lua, oid)?;
    let known = rep.sent.iter().position(|s| s.oid == oid);
    if known.is_some_and(|i| !rep.sent[i].inherited) {
        return Err(rt("net.replicate: this object is replicated already"));
    }
    if rep.sent.len() >= MAX_REPLICATED {
        return Err(rt(format!("net.replicate: {MAX_REPLICATED} objects are replicated already (the most there can be)")));
    }
    // A child of a replicated object comes with it.
    let inside = with(lua, |w| {
        let mut p = w.scene.get(oid).and_then(|o| o.parent());
        while let Some(x) = p {
            if rep.sent.iter().any(|s| s.oid == x) {
                return Ok(true);
            }
            p = w.scene.get(x).and_then(|o| o.parent());
        }
        Ok(false)
    })?;
    if inside {
        return Err(rt("net.replicate: a child of a replicated object is replicated with it already"));
    }
    let contains_replicated = with(lua, |w| {
        for sent in &rep.sent {
            let mut parent = w.scene.get(sent.oid).and_then(|object| object.parent());
            while let Some(id) = parent {
                if id == oid {
                    return Ok(true);
                }
                parent = w.scene.get(id).and_then(|object| object.parent());
            }
        }
        Ok(false)
    })?;
    if contains_replicated {
        return Err(rt("net.replicate: a descendant is replicated already; replicate the parent before its children"));
    }
    // Every sync field must be readable now: a typo is an error here, not a silent nothing on the clients.
    let ud = lua.create_userdata(Obj(oid))?;
    let mut initial_fields = serde_json::Map::new();
    for f in &sync {
        if matches!(f.as_str(), "position" | "rotation" | "scale" | "x" | "y" | "z") {
            return Err(rt(format!("net.replicate: \"{f}\" is always synced (the transform); list other fields in sync")));
        }
        let v: Value = ud.get(f.as_str()).map_err(|e| rt(format!("net.replicate: sync field \"{f}\": {e}")))?;
        initial_fields.insert(f.clone(), encode_field(&v, f)?);
    }
    let initial_fields = serialize_fields(initial_fields)?;
    if let Some(i) = known {
        // The new host says again how it keeps the object; the clients have it already.
        let s = &mut rep.sent[i];
        s.inherited = false;
        (s.sync, s.always) = (sync, always);
        s.validate = validate.map(|f| lua.create_registry_value(f)).transpose()?;
        if given.is_some_and(|new| new != s.owner) {
            s.owner = owner;
            net.send(
                spark_net::Target::All,
                OWNER,
                &json!({ "index": s.index, "incarnation": s.incarnation, "owner": owner }),
                spark_net::Channel::Reliable,
            )
            .map_err(|e| rt(format!("net.replicate: {e}")))?;
        }
        return Ok(());
    }
    // Free the number of a destroyed object only when no number is left: numbers then stay unique for a long time.
    let index = (0..=u16::MAX)
        .map(|i| rep.next_index.wrapping_add(i))
        .find(|i| !rep.sent.iter().any(|s| s.index == *i))
        .ok_or_else(|| rt("net.replicate: limit of 65535 replicated objects reached"))?;
    rep.next_index = index.wrapping_add(1);
    let incarnation = rep.next_incarnation;
    rep.next_incarnation = incarnation.wrapping_add(1);
    let (node, msg) = spawn_message(lua, oid, index, incarnation, Told { owner, sync: &sync, always })?;
    let validate = validate.map(|f| lua.create_registry_value(f)).transpose()?;
    let sent = Sent {
        node,
        oid,
        index,
        incarnation,
        owner_epoch: incarnation,
        last_owned_sequence: None,
        sync,
        owner,
        validate,
        always,
        pos: [i32::MIN; 3],
        rot: [0; 4],
        scale: Vec3::NAN,
        fields: initial_fields,
        past: VecDeque::new(),
        inherited: false,
        failed: false,
    };
    track_spawn(rep, sent);
    for (&peer, client) in &mut rep.clients {
        // At once when there is room, so that a message of the game about the object comes after it.
        if client.arriving.is_empty() && net.queued(peer) <= SPAWNS_AHEAD {
            net.send(spark_net::Target::Peer(peer), SPAWN, &msg, spark_net::Channel::Reliable)
                .map_err(|e| rt(format!("net.replicate: {e}")))?;
            client.dirty.insert(index, PendingState::after_spawn(false));
        } else {
            client.queue(index);
        }
    }
    Ok(())
}

/// SPAWN already replaces a client's previous copy of this node. When a game
/// recreates it between host frames, retire the old registration now: a later
/// node-only DESPAWN for that object would destroy the replacement as well.
pub(super) fn track_spawn(rep: &mut Replication, object: Sent) {
    let replaced = rep.sent.iter().position(|old| old.node == object.node).map(|i| rep.sent.remove(i).index);
    for client in rep.clients.values_mut() {
        if let Some(index) = replaced {
            client.dirty.remove(index);
        }
    }
    rep.sent.push(object);
}

/// The spawn message of a subtree: its node id, its parent's node id, its number and the scene document.
pub(crate) fn host_frame(lua: &Lua, rep: &mut Replication, net: &mut spark_net::Net) -> LuaResult<()> {
    let peers = net.peers();
    rep.clients.retain(|p, _| peers.contains(p));
    // An owner that left: the host moves its objects from now on.
    for s in &mut rep.sent {
        if s.owner != spark_net::HOST && !peers.contains(&s.owner) {
            net.send(
                spark_net::Target::All,
                OWNER,
                &json!({ "index": s.index, "incarnation": s.incarnation, "owner": spark_net::HOST }),
                spark_net::Channel::Reliable,
            )
            .map_err(|e| rt(format!("net: {e}")))?;
            s.owner = spark_net::HOST;
        }
    }
    // Destroyed on the host: gone everywhere.
    let gone: Vec<(NodeId, u16)> =
        with(lua, |w| Ok(rep.sent.iter().filter(|s| !w.scene.contains(s.oid)).map(|s| (s.node.clone(), s.index)).collect()))?;
    for (node, index) in &gone {
        net.send(spark_net::Target::All, DESPAWN, &json!({ "node": node.as_str() }), spark_net::Channel::Reliable)
            .map_err(|e| rt(format!("net: {e}")))?;
        for c in rep.clients.values_mut() {
            c.dirty.remove(*index);
        }
    }
    if !gone.is_empty() {
        let gone: HashSet<u16> = gone.iter().map(|(_, i)| *i).collect();
        rep.sent.retain(|s| !gone.contains(&s.index));
    }
    // New players: everything that exists, parents first.
    for &p in &peers {
        // One that is on its way back from a lost link hears it when it is here.
        if rep.clients.contains_key(&p) || !net.is_linked(p) {
            continue;
        }
        let mut client = Client::default();
        rep.sent.iter().for_each(|s| client.queue(s.index));
        rep.clients.insert(p, client);
    }
    send_arriving(lua, rep, net)?;
    let now = clock(lua)?;
    let interval = 1.0 / rep.send_rate.max(0.5);
    if rep.last_send.is_some_and(|t| now - t < interval) || rep.sent.is_empty() || rep.clients.is_empty() {
        return Ok(());
    }
    let elapsed = rep.last_send.map_or(interval, |t| now - t);
    let tick = net.tick();
    let rate = net.tick_rate();
    // What the clients see is `interpolation` older than the trip of their message.
    let (last_tick, oldest) = (tick - elapsed * rate, tick - (rep.max_rewind + 0.1) * rate);
    rep.last_send = Some(now);
    // Read every field before advancing any cached state. A serialization error
    // on one object must not silently consume changes to earlier objects.
    let mut snapshots = Vec::with_capacity(rep.sent.len());
    for s in &rep.sent {
        let fields = fields_of(lua, s)?;
        let transform = with(lua, |w| {
            Ok(w.scene
                .get(s.oid)
                .map(|o| (mm(o.transform.position, spark_core::origin::offset(w, s.oid)), quat16(o.transform.rotation), o.transform.scale)))
        })?;
        snapshots.push((transform, fields));
    }
    let mut changes = Vec::new();
    for (s, (transform, fields)) in rep.sent.iter_mut().zip(snapshots) {
        let Some((pos, rot, scale)) = transform else { continue };
        let mut mask = 0;
        if pos != s.pos {
            mask |= POS;
        }
        if rot != s.rot {
            mask |= ROT;
        }
        // A NaN distance (the first time: nothing sent yet) counts as changed.
        if scale.distance(s.scale).partial_cmp(&1e-4) != Some(std::cmp::Ordering::Less) {
            mask |= SCALE;
        }
        if fields != s.fields {
            mask |= FIELDS;
        }
        // The uninitialised cache (NaN scale) is a spawn, not motion.
        let moved = mask & POS != 0 && s.scale.is_finite();
        (s.pos, s.rot, s.scale, s.fields) = (pos, rot, scale, fields);
        remember(&mut s.past, tick, last_tick, (s.pos, s.rot, s.scale), oldest);
        if mask != 0 {
            changes.push((s.index, mask, moved));
        }
    }
    let replenishment = rep.bandwidth * elapsed;
    let capacity = (rep.bandwidth / rep.send_rate.max(0.5)).max(STATE_BYTES as f64);
    let by_index: HashMap<u16, usize> = rep.sent.iter().enumerate().map(|(i, s)| (s.index, i)).collect();
    // Where each client is: its first owned object.
    let viewpoints: HashMap<u32, Vec3> = with(lua, |w| {
        let mut v = HashMap::new();
        for s in &rep.sent {
            if s.owner != spark_net::HOST
                && !v.contains_key(&s.owner)
                && let Some(o) = w.scene.get(s.oid)
            {
                v.insert(s.owner, near(mm(o.transform.position, spark_core::origin::offset(w, s.oid)), Vec3::ZERO));
            }
        }
        Ok(v)
    })?;
    // Record changes for every client before attempting any sends. A failure for one
    // peer must not make later peers miss updates after the host's cache advances.
    for c in rep.clients.values_mut() {
        for &(index, mask, moved) in &changes {
            c.changed(index, mask, moved);
        }
        if c.last_key.is_none_or(|t| now - t >= KEY_FRAME.as_secs_f64()) {
            c.last_key = Some(now);
            for s in &rep.sent {
                c.refresh(s.index);
            }
        }
    }
    for (&peer, c) in &mut rep.clients {
        let budget = c.replenish(replenishment, capacity);
        // Round-robin order and saved credit ensure even large entries eventually fit.
        let mut message = state_header(STATE_TAG, tick, rep.next_sequence);
        let mut count = 0u16;
        let mut spent = 0usize;
        let mut done = Vec::new();
        let mut cursor = c.cursor;
        let mut blocked = false;
        for (index, mask, kind) in c.ordered_dirty() {
            let Some(&i) = by_index.get(&index) else {
                done.push((index, false));
                continue;
            };
            let s = &rep.sent[i];
            // The owner moves it itself: it gets no states of it (corrections go apart).
            if s.owner == peer {
                done.push((index, false));
                continue;
            }
            // Too far from this player: it waits (dirty) until it comes near.
            if let (Some(range), Some(view), false) = (rep.relevance, viewpoints.get(&peer), s.always) {
                let p = near(s.pos, Vec3::ZERO);
                if f64::from(p.distance(*view)) > range {
                    continue;
                }
            }
            let entry = encode_entry(s, mask);
            let split = message.len() + entry.len() > STATE_BYTES;
            let header = if count == 0 || split { STATE_HEADER_BYTES } else { 0 };
            if spent + header + entry.len() > budget {
                cursor[kind as usize] = index;
                blocked = kind == Kind::Change;
                break;
            }
            if split {
                finish_state(&mut message, count);
                net.post(peer, &message, spark_net::Channel::Unreliable);
                rep.next_sequence = rep.next_sequence.wrapping_add(1);
                message = state_header(STATE_TAG, tick, rep.next_sequence);
                count = 0;
            }
            spent += header + entry.len();
            cursor[kind as usize] = index.wrapping_add(1);
            message.extend_from_slice(&entry);
            count += 1;
            done.push((index, true));
        }
        if count > 0 {
            finish_state(&mut message, count);
            net.post(peer, &message, spark_net::Channel::Unreliable);
            rep.next_sequence = rep.next_sequence.wrapping_add(1);
        }
        // What the host applied of this client's moves, for the objects it owns: the client measures its prediction
        // against it. Not charged to the client's credit: it is bookkeeping about moves the client already sent.
        acknowledge_owned(net, &rep.sent, peer, tick, rep.next_sequence)?;
        c.cursor = cursor;
        (c.turn, c.blocked) = ((c.turn + 1) % REFRESH_TURN, blocked);
        c.credit -= spent as f64;
        for (i, sent) in done {
            c.sent_or_skipped(i, sent);
        }
    }
    Ok(())
}

/// The objects players still wait for, as many as their lines take now.
fn send_arriving(lua: &Lua, rep: &mut Replication, net: &mut spark_net::Net) -> LuaResult<()> {
    let Replication { sent, clients, .. } = rep;
    if clients.values().all(|c| c.complete && c.arriving.is_empty()) {
        return Ok(());
    }
    let by_index: HashMap<u16, usize> = sent.iter().enumerate().map(|(i, s)| (s.index, i)).collect();
    // Many players can wait for the same object.
    let mut made: HashMap<u16, serde_json::Value> = HashMap::new();
    for (&peer, c) in clients {
        while net.queued(peer) <= SPAWNS_AHEAD && !net.is_gone(peer) {
            let Some(index) = c.arriving.pop_front() else {
                if !std::mem::replace(&mut c.complete, true) {
                    net.send(spark_net::Target::Peer(peer), SPAWNED, &serde_json::Value::Null, spark_net::Channel::Reliable)
                        .map_err(|e| rt(format!("net: {e}")))?;
                }
                break;
            };
            // Destroyed meanwhile, or its number is of another object now.
            let Some(s) = by_index.get(&index).map(|i| &mut sent[*i]).filter(|_| c.is_waiting(index)) else { continue };
            let msg = match made.entry(index) {
                Entry::Occupied(made) => made.into_mut(),
                Entry::Vacant(place) => {
                    let told = Told { owner: s.owner, sync: &s.sync, always: s.always };
                    match spawn_message(lua, s.oid, s.index, s.incarnation, told) {
                        Ok((_, msg)) => place.insert(msg),
                        Err(e) => {
                            // It was fine when it was replicated. One object must not stop the match for everyone.
                            if !std::mem::replace(&mut s.failed, true) {
                                log::error!("net: \"{}\" cannot be sent to new players any more: {e}", s.node.as_str());
                            }
                            c.dirty.remove(index);
                            continue;
                        }
                    }
                }
            };
            net.send(spark_net::Target::Peer(peer), SPAWN, msg, spark_net::Channel::Reliable).map_err(|e| rt(format!("net: {e}")))?;
            c.dirty.insert(index, PendingState::after_spawn(s.inherited));
        }
    }
    Ok(())
}

/// Tag, tick (f64), sequence (u32), count (u16, filled in by [`finish_state`]).
fn acknowledge_owned(net: &mut spark_net::Net, sent: &[Sent], peer: u32, tick: f64, sequence: u32) -> LuaResult<()> {
    // Until the first post-correction move there is no new prediction to acknowledge.
    let mut ready =
        sent.iter().filter(|s| s.owner == peer && (s.owner_epoch == s.incarnation || s.last_owned_sequence.is_some())).peekable();
    if ready.peek().is_none() {
        return Ok(());
    }
    let mut message = state_header(ACK_TAG, tick, sequence);
    let mut count = 0u16;
    for s in ready {
        if count > 0 && message.len() + ACK_ENTRY_BYTES > STATE_BYTES {
            finish_state(&mut message, count);
            net.post(peer, &message, spark_net::Channel::Unreliable);
            message = state_header(ACK_TAG, tick, sequence);
            count = 0;
        }
        encode_ack(&mut message, s);
        count += 1;
    }
    finish_state(&mut message, count);
    net.post(peer, &message, spark_net::Channel::Unreliable);
    Ok(())
}

/// One move of an owner that passed the checks of [`prepare_owned`].
pub(crate) struct Move {
    pub oid: ObjectId,
    pub pos: Vec3,
    pub rot: spark_core::glam::Quat,
    pub validate: Option<mlua::Function>,
}

/// Host: the moves of `from` for the same bodies and move epochs, newest only. The caller runs `validate` with nothing
/// borrowed, so game code can use `net` there, and then calls [`take_move`] or [`correct`].
pub(crate) fn prepare_owned(lua: &Lua, rep: &mut Replication, from: u32, bytes: &[u8]) -> LuaResult<Vec<Move>> {
    let Some(StateChunk { tag: OWNED_TAG, sequence, entries, .. }) = read_state(bytes) else { return Ok(Vec::new()) };
    // Looked up once: a message has room for thousands of entries.
    let mut mine: HashMap<u16, &mut Sent> = rep.sent.iter_mut().filter(|s| s.owner == from).map(|s| (s.index, s)).collect();
    let mut out = Vec::new();
    for StateEntry { index, incarnation, pos, rot, .. } in entries {
        let (Some(pos), Some(rot)) = (pos, rot) else { continue };
        let Some(s) = mine.get_mut(&index).filter(|s| s.owner_epoch == incarnation) else { continue };
        if !advance_sequence(&mut s.last_owned_sequence, sequence) {
            continue;
        }
        let validate = s.validate.as_ref().map(|key| lua.registry_value(key)).transpose()?;
        out.push(Move { oid: s.oid, pos: near(pos, offset_of(lua, s.oid)?), rot, validate });
    }
    Ok(out)
}

/// Host: puts the object where its owner says.
pub(crate) fn take_move(lua: &Lua, m: &Move) -> LuaResult<()> {
    with(lua, |w| {
        if let Some(o) = w.scene.get_mut(m.oid) {
            o.transform.position = m.pos;
            o.transform.rotation = m.rot;
        }
        Ok(())
    })
}

/// Remembers the pose sent at `tick` and drops what is older than `oldest`.
fn remember(past: &mut VecDeque<(f64, PastPose)>, tick: f64, last: f64, pose: PastPose, oldest: f64) {
    match past.back() {
        Some((_, old)) if *old == pose => {}
        Some((_, old)) => {
            // It stood still until the last send, not on the way here since long ago.
            let old = *old;
            if past.back().is_some_and(|(t, _)| *t < last) {
                past.push_back((last, old));
            }
            past.push_back((tick, pose));
        }
        None => past.push_back((tick, pose)),
    }
    // The newest one that is too old still says where the object was at `oldest`.
    while past.get(1).is_some_and(|(t, _)| *t <= oldest) {
        past.pop_front();
    }
}

/// Host: where `peer` saw every replicated object at `tick`, except its own ones, which it sees where it moves them.
pub(crate) fn past_places(lua: &Lua, rep: &Replication, peer: u32, tick: f64) -> LuaResult<Vec<(ObjectId, spark_core::Transform)>> {
    let mut out = Vec::new();
    for s in rep.sent.iter().filter(|s| s.owner != peer) {
        let Some((newest, _)) = s.past.back() else { continue };
        // Newer than the last send: it is there still.
        if tick >= *newest {
            continue;
        }
        let offset = offset_of(lua, s.oid)?;
        let of = |(p, r, scale): PastPose| Pose { pos: near(p, offset), rot: unquat16(r), scale };
        let at = s.past.iter().position(|(t, _)| *t > tick).unwrap_or(0);
        let pose = match (at.checked_sub(1).map(|i| s.past[i]), s.past[at]) {
            (None, (_, first)) => of(first),
            (Some((t0, a)), (t1, b)) => Pose::lerp(of(a), of(b), ((tick - t0) / (t1 - t0).max(1e-9)) as f32),
        };
        out.push((s.oid, spark_core::Transform { position: pose.pos, rotation: pose.rot, scale: pose.scale }));
    }
    Ok(out)
}

/// Host: tells the owner of `oid` where the host has it (the owner jumps there). Also `net.correct(obj)`.
pub(crate) fn correct(lua: &Lua, rep: &mut Replication, net: &mut spark_net::Net, oid: ObjectId) -> LuaResult<()> {
    let Some(i) = rep.sent.iter().position(|s| s.oid == oid) else {
        return Err(rt("net.correct: the object is not replicated"));
    };
    let owner = rep.sent[i].owner;
    if owner == spark_net::HOST {
        return Ok(());
    }
    let Some((pos, rot, scale)) = with(lua, |w| {
        Ok(w.scene
            .get(oid)
            .map(|o| (mm(o.transform.position, spark_core::origin::offset(w, oid)), quat16(o.transform.rotation), o.transform.scale)))
    })?
    else {
        return Ok(());
    };
    let s = &rep.sent[i];
    // Before the initial spawn, the new owner has no copy yet. Its first SPAWN
    // will already contain the corrected transform and original incarnation.
    if rep.clients.get_mut(&owner).is_none_or(|c| c.is_waiting(s.index)) || net.is_gone(owner) {
        return Ok(());
    }
    // A previous absolute position can still be in flight in both directions.
    // Allocate from the spawn namespace so a reused object number cannot match.
    let epoch = if net.supports_owner_epochs(owner) { rep.next_incarnation.max(1) } else { 0 };
    let mut m = state_header(CORRECTION_TAG, net.tick(), epoch);
    encode_entry_header(&mut m, s.index, s.owner_epoch, POS | ROT | SCALE);
    encode_transform(&mut m, POS | ROT | SCALE, pos, rot, scale);
    finish_state(&mut m, 1);
    net.post(owner, &m, spark_net::Channel::Reliable);
    // Advance only after successful enqueue. Corrections are reliable and ordered;
    // a second one sent before the first arrives simply chains from this epoch.
    if epoch != 0 {
        rep.next_incarnation = epoch.wrapping_add(1);
        rep.sent[i].owner_epoch = epoch;
        rep.sent[i].last_owned_sequence = None;
    }
    Ok(())
}

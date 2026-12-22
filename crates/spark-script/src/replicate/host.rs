use std::collections::HashMap;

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
    if owner != spark_net::HOST && !net.peers().contains(&owner) {
        return Err(rt(format!("net.replicate: owner {owner} is not a connected player (players: {:?})", net.peers())));
    }
    let oid = obj.0;
    must_exist(lua, oid)?;
    if rep.sent.iter().any(|s| s.oid == oid) {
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
    // Free the number of a destroyed object only when no number is left: numbers then stay unique for a long time.
    let index = (0..=u16::MAX)
        .map(|i| rep.next_index.wrapping_add(i))
        .find(|i| !rep.sent.iter().any(|s| s.index == *i))
        .ok_or_else(|| rt("net.replicate: limit of 65535 replicated objects reached"))?;
    rep.next_index = index.wrapping_add(1);
    let incarnation = rep.next_incarnation;
    rep.next_incarnation = incarnation.wrapping_add(1);
    let (node, mut msg) = spawn_message(lua, oid, index, incarnation)?;
    msg["owner"] = json!(owner);
    let validate = validate.map(|f| lua.create_registry_value(f)).transpose()?;
    for peer in rep.clients.keys().copied().collect::<Vec<_>>() {
        net.send(spark_net::Target::Peer(peer), SPAWN, &msg, spark_net::Channel::Reliable)
            .map_err(|e| rt(format!("net.replicate: {e}")))?;
    }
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
    };
    track_spawn(rep, sent);
    Ok(())
}

/// SPAWN already replaces a client's previous copy of this node. When a game
/// recreates it between host frames, retire the old registration now: a later
/// node-only DESPAWN for that object would destroy the replacement as well.
pub(super) fn track_spawn(rep: &mut Replication, object: Sent) {
    let replaced = rep.sent.iter().position(|old| old.node == object.node).map(|i| rep.sent.remove(i).index);
    for client in rep.clients.values_mut() {
        if let Some(index) = replaced {
            client.dirty.remove(&index);
        }
        client.dirty.insert(object.index, PendingState::FULL);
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
            c.dirty.remove(index);
        }
    }
    rep.sent.retain(|s| !gone.iter().any(|(_, i)| *i == s.index));
    // New players: everything that exists, parents first.
    for &p in &peers {
        if rep.clients.contains_key(&p) {
            continue;
        }
        for s in &rep.sent {
            let (_, mut msg) = spawn_message(lua, s.oid, s.index, s.incarnation)?;
            msg["owner"] = json!(s.owner);
            net.send(spark_net::Target::Peer(p), SPAWN, &msg, spark_net::Channel::Reliable).map_err(|e| rt(format!("net: {e}")))?;
        }
        rep.clients.insert(p, Client::default());
    }
    let now = clock(lua)?;
    let interval = 1.0 / rep.send_rate.max(0.5);
    if rep.last_send.is_some_and(|t| now - t < interval) || rep.sent.is_empty() || rep.clients.is_empty() {
        return Ok(());
    }
    let elapsed = rep.last_send.map_or(interval, |t| now - t);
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
        if mask != 0 {
            changes.push((s.index, mask, moved));
        }
    }
    let replenishment = rep.bandwidth * elapsed;
    let capacity = (rep.bandwidth / rep.send_rate.max(0.5)).max(STATE_BYTES as f64);
    let tick = net.tick();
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
                c.changed(s.index, ALL, false);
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
        for (&index, mask) in c.ordered_dirty() {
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
                cursor = index;
                break;
            }
            if split {
                finish_state(&mut message, count);
                net.send_raw(peer, &message, spark_net::Channel::Unreliable).map_err(|e| rt(format!("net: {e}")))?;
                rep.next_sequence = rep.next_sequence.wrapping_add(1);
                message = state_header(STATE_TAG, tick, rep.next_sequence);
                count = 0;
            }
            spent += header + entry.len();
            cursor = index.wrapping_add(1);
            message.extend_from_slice(&entry);
            count += 1;
            done.push((index, true));
        }
        if count > 0 {
            finish_state(&mut message, count);
            net.send_raw(peer, &message, spark_net::Channel::Unreliable).map_err(|e| rt(format!("net: {e}")))?;
            rep.next_sequence = rep.next_sequence.wrapping_add(1);
        }
        // What the host applied of this client's moves, for the objects it owns: the client measures its prediction
        // against it. Not charged to the client's credit: it is bookkeeping about moves the client already sent.
        acknowledge_owned(net, &rep.sent, peer, tick, rep.next_sequence)?;
        c.cursor = cursor;
        c.credit -= spent as f64;
        for (i, sent) in done {
            c.sent_or_skipped(i, sent);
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
            net.send_raw(peer, &message, spark_net::Channel::Unreliable).map_err(|e| rt(format!("net: {e}")))?;
            message = state_header(ACK_TAG, tick, sequence);
            count = 0;
        }
        encode_ack(&mut message, s);
        count += 1;
    }
    finish_state(&mut message, count);
    net.send_raw(peer, &message, spark_net::Channel::Unreliable).map_err(|e| rt(format!("net: {e}")))
}

/// Host: apply owner input only to the same body and move epoch.
pub(crate) fn host_owned(lua: &Lua, rep: &mut Replication, net: &mut spark_net::Net, from: u32, bytes: &[u8]) -> LuaResult<()> {
    let Some(StateChunk { tag: OWNED_TAG, sequence, entries, .. }) = read_state(bytes) else { return Ok(()) };
    let epoch = crate::net::session_epoch(lua)?;
    for StateEntry { index, incarnation, pos, rot, .. } in entries {
        let (Some(pos), Some(rot)) = (pos, rot) else { continue };
        let Some(s) = rep.sent.iter_mut().find(|s| s.index == index && s.owner_epoch == incarnation && s.owner == from) else { continue };
        if !advance_sequence(&mut s.last_owned_sequence, sequence) {
            continue;
        }
        let pos = near(pos, offset_of(lua, s.oid)?);
        let ok = match &s.validate {
            Some(key) => {
                let f: mlua::Function = lua.registry_value(key)?;
                // A broken validate refuses (and is reported), it never lets a move through.
                // Like obj.rotation: Euler angles in radians.
                match crate::debugger::call::<Value>(lua, &f, (from, vv(pos), vv(euler(rot)))) {
                    Ok(v) => !matches!(v, Value::Boolean(false) | Value::Nil),
                    Err(e) => {
                        log::error!("net.replicate validate: {e}");
                        false
                    }
                }
            }
            None => true,
        };
        if crate::net::session_epoch(lua)? != epoch {
            return Ok(());
        }
        let oid = s.oid;
        if ok {
            with(lua, |w| {
                if let Some(o) = w.scene.get_mut(oid) {
                    o.transform.position = pos;
                    o.transform.rotation = rot;
                }
                Ok(())
            })?;
        } else {
            correct(lua, rep, net, oid)?;
        }
    }
    Ok(())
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
    if !rep.clients.contains_key(&owner) && net.peers().contains(&owner) {
        return Ok(());
    }
    // A previous absolute position can still be in flight in both directions.
    // Allocate from the spawn namespace so a reused object number cannot match.
    let epoch = if net.supports_owner_epochs(owner) { rep.next_incarnation.max(1) } else { 0 };
    let mut m = state_header(CORRECTION_TAG, net.tick(), epoch);
    encode_entry_header(&mut m, s.index, s.owner_epoch, POS | ROT | SCALE);
    encode_transform(&mut m, POS | ROT | SCALE, pos, rot, scale);
    finish_state(&mut m, 1);
    net.send_raw(owner, &m, spark_net::Channel::Reliable).map_err(|e| rt(format!("net: {e}")))?;
    // Advance only after successful enqueue. Corrections are reliable and ordered;
    // a second one sent before the first arrives simply chains from this epoch.
    if epoch != 0 {
        rep.next_incarnation = epoch.wrapping_add(1);
        rep.sent[i].owner_epoch = epoch;
        rep.sent[i].last_owned_sequence = None;
    }
    Ok(())
}

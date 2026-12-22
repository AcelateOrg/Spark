use std::collections::VecDeque;

use mlua::{Lua, ObjectLike};
use serde_json::Value as Json;
use spark_core::ObjectId;
use spark_core::glam::Vec3;

use super::codec::*;
use super::*;
use crate::types::Obj;

pub(crate) fn client_message(lua: &Lua, rep: &mut Replication, name: &str, data: &Json, my_id: u32) -> LuaResult<()> {
    match name {
        SPAWN => {
            let (Some(node), Some(text), Some(index), Some(incarnation)) = (
                data.get("node").and_then(Json::as_str),
                data.get("scene").and_then(Json::as_str),
                data.get("index").and_then(Json::as_u64),
                data.get("incarnation").and_then(Json::as_u64),
            ) else {
                return Ok(());
            };
            let (Ok(node), Ok(index), Ok(incarnation)) = (NodeId::new(node), u16::try_from(index), u32::try_from(incarnation)) else {
                return Ok(());
            };
            let owner = data.get("owner").and_then(Json::as_u64).and_then(|o| u32::try_from(o).ok()).unwrap_or(spark_net::HOST);
            let sync: Vec<String> =
                data.get("sync").and_then(Json::as_array).into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect();
            let always = data.get("always").and_then(Json::as_bool).unwrap_or(false);
            if rep.numbers.get(&node) == Some(&index)
                && let Some(r) = rep.received.get_mut(&index).filter(|r| r.stale)
                && with(lua, |w| Ok(w.scene.contains(r.oid)))?
            {
                // The new host has the object this client already shows: it stays, scripts keep hold of it.
                let sent = r.sent;
                *r = Received { bodies: std::mem::take(&mut r.bodies), ..Received::new(r.oid, incarnation, r.last, owner, owner == my_id) };
                (r.sent, r.sync, r.always) = (sent, sync, always);
                return Ok(());
            }
            rep.numbers.retain(|old_node, old_index| *old_index != index || *old_node == node);
            for old in
                [rep.received.remove(&index).map(|r| r.oid), rep.numbers.remove(&node).and_then(|i| rep.received.remove(&i)).map(|r| r.oid)]
                    .into_iter()
                    .flatten()
            {
                // Sent again (after a reconnect): the old copy goes.
                crate::object_scripts::before_destroy(lua, old)?;
                with(lua, |w| Ok(w.destroy_object(old)))?;
            }
            let parent = data.get("parent").and_then(Json::as_str).and_then(|p| NodeId::new(p).ok());
            let mut bodies = Vec::new();
            let (oid, pose) = with(lua, |w| {
                let file = spark_scene::parse(text).map_err(|e| rt(format!("net: a replicated object from the host: {e}")))?;
                spark_core::doc::instantiate(&file.file, w).map_err(|e| rt(format!("net: a replicated object from the host: {e}")))?;
                let oid = w.find_node(&node).ok_or_else(|| rt("net: a replicated object without its root"))?;
                if let Some(p) = parent.as_ref().and_then(|p| w.find_node(p)) {
                    let was = spark_core::origin::offset(w, oid);
                    let _ = w.scene.set_parent(oid, Some(p));
                    // Without its parent it was taken for something that moves with the origin.
                    let gone = was - spark_core::origin::offset(w, oid);
                    if let Some(o) = w.scene.get_mut(oid) {
                        o.transform.position += gone;
                    }
                }
                // The host simulates: here the bodies only follow.
                let mut stack = vec![oid];
                while let Some(o) = stack.pop() {
                    if let Some(obj) = w.scene.get_mut(o) {
                        if let Some(b) = obj.body.as_mut() {
                            bodies.push((o, b.kind));
                            b.kind = spark_core::physics::BodyKind::Kinematic;
                        }
                        stack.extend(obj.child_ids().iter().copied());
                    }
                }
                let t = &w.scene[oid].transform;
                Ok((oid, Pose { pos: t.position, rot: t.rotation, scale: t.scale }))
            })?;
            rep.numbers.insert(node, index);
            rep.received.insert(index, Received { sync, always, bodies, ..Received::new(oid, incarnation, pose, owner, owner == my_id) });
        }
        OWNER => {
            let index = data.get("index").and_then(Json::as_u64).and_then(|v| u16::try_from(v).ok());
            let incarnation = data.get("incarnation").and_then(Json::as_u64).and_then(|v| u32::try_from(v).ok());
            let owner = data.get("owner").and_then(Json::as_u64).and_then(|v| u32::try_from(v).ok());
            if let (Some(index), Some(incarnation), Some(owner)) = (index, incarnation, owner)
                && let Some(obj) = rep.received.get_mut(&index)
                && obj.incarnation == incarnation
            {
                obj.owner = owner;
                obj.owned = owner == my_id;
            }
        }
        SPAWNED => {
            let mut gone: Vec<u16> = rep.received.iter().filter(|(_, r)| r.stale).map(|(&i, _)| i).collect();
            gone.sort_unstable();
            for index in gone {
                rep.numbers.retain(|_, i| *i != index);
                let Some(r) = rep.received.remove(&index) else { continue };
                if with(lua, |w| Ok(w.scene.contains(r.oid)))? {
                    crate::object_scripts::before_destroy(lua, r.oid)?;
                    with(lua, |w| Ok(w.destroy_object(r.oid)))?;
                }
            }
        }
        DESPAWN => {
            if let Some(node) = data.get("node").and_then(Json::as_str)
                && let Ok(node) = NodeId::new(node)
                && let Some(index) = rep.numbers.remove(&node)
                && let Some(r) = rep.received.remove(&index)
            {
                crate::object_scripts::before_destroy(lua, r.oid)?;
                with(lua, |w| Ok(w.destroy_object(r.oid)))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A little reader of the binary state.
pub(crate) fn client_states(lua: &Lua, rep: &mut Replication, bytes: &[u8]) -> LuaResult<()> {
    let Some(StateChunk { tag, tick, sequence, entries }) = read_state(bytes) else { return Ok(()) };
    if tag == OWNED_TAG {
        return Ok(());
    }
    let correction = tag == CORRECTION_TAG;
    let acknowledgement = tag == ACK_TAG;
    let snap = rep.snap_distance as f32;
    rep.follow_origin(lua)?;
    for StateEntry { index, incarnation, pos, rot, scale, fields, ack } in entries {
        let Some(obj) = rep.received.get_mut(&index) else { continue };
        let expected = if acknowledgement || correction { obj.owner_epoch } else { obj.incarnation };
        if expected != incarnation {
            continue;
        }
        let pos = match pos {
            Some(pos) => Some(near(pos, offset_of(lua, obj.oid)?)),
            None => None,
        };
        if acknowledgement {
            // Only the body this client owns; an acknowledgement of anything else is not ours.
            if !obj.owned {
                continue;
            }
            let (Some(pos), Some(rot), Some(acked)) = (pos, rot, ack) else { continue };
            // An acknowledgement names a move this client sent; anything newer is not ours (a garbled chunk, or one
            // from a session that ended).
            if obj.sent.wrapping_sub(acked) >= 1 << 31 {
                continue;
            }
            // An unreliable acknowledgement may arrive out of order: never go back to an older one (that would
            // move `net.prediction(obj).sequence` backwards and re-apply a correction already under way).
            if obj.last_ack.is_some_and(|(previous, _)| acked.wrapping_sub(previous) >= 1 << 31) {
                continue;
            }
            // The host's pose now, measured against what this client predicted for the newest move it applied.
            let host = Pose { pos, rot, scale: obj.last.scale };
            let oid = obj.oid;
            let current = with(lua, |w| {
                Ok(w.scene.get(oid).map(|o| Pose { pos: o.transform.position, rot: o.transform.rotation, scale: o.transform.scale }))
            })?;
            if reconcile(obj, acked, host, current, snap) {
                // A disagreement this big is a teleport: the body goes there now (smoothing it would fly through
                // walls), and the moves still unconfirmed are dropped by `acknowledge`.
                with(lua, |w| {
                    if let Some(o) = w.scene.get_mut(oid) {
                        o.transform.position = host.pos;
                        o.transform.rotation = host.rot;
                    }
                    Ok(())
                })?;
            }
            continue;
        }
        if obj.owned != correction {
            continue;
        }
        if correction {
            // The host overrides the owner: it jumps there, and the moves it did not apply are forgotten (a refused
            // move must never be replayed).
            if sequence != 0 {
                // A reliable correction carries the next move epoch. Older hosts sent zero.
                // Do not let an earlier measurement steer this body back after a teleport.
                obj.owner_epoch = sequence;
                obj.last_ack = None;
                obj.error = 0.0;
            }
            obj.pending.clear();
            obj.shift = Vec3::ZERO;
            let oid = obj.oid;
            with(lua, |w| {
                if let Some(o) = w.scene.get_mut(oid) {
                    o.transform.position = pos.unwrap_or(o.transform.position);
                    o.transform.rotation = rot.unwrap_or(o.transform.rotation);
                    o.transform.scale = scale.unwrap_or(o.transform.scale);
                }
                Ok(())
            })?;
            continue;
        }
        let pos = pos.filter(|_| advance_sequence(&mut obj.freshness.pos, sequence));
        let rot = rot.filter(|_| advance_sequence(&mut obj.freshness.rot, sequence));
        let scale = scale.filter(|_| advance_sequence(&mut obj.freshness.scale, sequence));
        if pos.is_some() || rot.is_some() || scale.is_some() {
            obj.last = Pose { pos: pos.unwrap_or(obj.last.pos), rot: rot.unwrap_or(obj.last.rot), scale: scale.unwrap_or(obj.last.scale) };
            if advance_sequence(&mut obj.freshness.newest_pose, sequence) {
                if obj.history.back().is_some_and(|(t, _)| tick < *t) {
                    // A newer transmission moved the simulation clock backwards.
                    obj.history.clear();
                }
                if obj.history.back().is_some_and(|(t, _)| *t == tick) {
                    obj.history.pop_back();
                }
                obj.history.push_back((tick, obj.last));
                if obj.history.len() > HISTORY {
                    obj.history.pop_front();
                }
            } else if let Some((_, pose)) = obj.history.back_mut() {
                // Merge a late group's values into the newest pose without rewinding the interpolation clock.
                *pose = obj.last;
            }
        }
        if let Some(m) = fields
            && advance_sequence(&mut obj.freshness.fields, sequence)
        {
            let ud = lua.create_userdata(Obj(obj.oid))?;
            for (k, v) in m {
                let v = decode_field(lua, &v)?;
                if let Err(e) = ud.set(k.as_str(), v) {
                    log::warn!("net: sync field \"{k}\" of a replicated object: {e}");
                }
            }
        }
    }
    Ok(())
}

/// Record the host's measurement. Returns true only for an immediate teleport.
pub(super) fn reconcile(obj: &mut Received, acked: u32, host: Pose, current: Option<Pose>, snap: f32) -> bool {
    // The host can move a body without receiving a newer owner input, so equal
    // move numbers alone do not identify duplicate acknowledgements.
    if obj.last_ack == Some((acked, host)) {
        return false;
    }
    let measured = acknowledge(&mut obj.pending, acked, host, current, snap);
    obj.last_ack = Some((acked, host));
    if let Some(error) = measured.error {
        obj.error = error;
    }
    // A measurement replaces (never adds to) the remaining shift. A missing
    // prediction while newer moves are pending is not a measurement of zero.
    if measured.snapped || measured.error.is_some() {
        obj.shift = measured.shift;
    }
    measured.snapped
}

/// What an acknowledgement says about the client's prediction.
pub(super) struct Correction {
    /// Metres of disagreement (the host's pose against the predicted one); `None` when the confirmed move is no
    /// longer in the window, so there is nothing to compare against.
    pub(super) error: Option<f32>,
    /// The disagreement is too big to smooth: the body goes to the host's pose at once.
    pub(super) snapped: bool,
    /// The position error this acknowledgement adds, to remove over the next frames (zero when it snapped).
    pub(super) shift: Vec3,
}

/// Measures an acknowledgement against the prediction and drops every move the host has applied (the confirmed one
/// and the older ones), so none of them is replayed. `current` is where the body is now, used as the prediction when the
/// client has no unconfirmed move at all (then it must be where the host has it). `snap` is `net.snap_distance` in metres.
pub(super) fn acknowledge(pending: &mut VecDeque<(u32, Pose)>, acked: u32, host: Pose, current: Option<Pose>, snap: f32) -> Correction {
    let predicted = pending.iter().find(|entry| entry.0 == acked).map(|(_, pose)| *pose);
    // A sequence that came before `acked` (in the wrapping order) is confirmed too.
    pending.retain(|(sequence, _)| acked.wrapping_sub(*sequence) >= 1 << 31);
    // Nothing unconfirmed: the body is not waiting for the host to catch up with anything, so its own pose is the
    // prediction that the host's pose has to match (the host moved it, or the client has not sent a move yet).
    let predicted = if let Some(predicted) = predicted {
        Some(predicted)
    } else if pending.is_empty() {
        current
    } else {
        None
    };
    let Some(predicted) = predicted else {
        return Correction { error: None, snapped: false, shift: Vec3::ZERO };
    };
    let delta = host.pos - predicted.pos;
    let error = delta.length();
    if !error.is_finite() {
        // Nothing measurable to smooth: put the body where the host has it rather than spread a NaN through it.
        pending.clear();
        return Correction { error: None, snapped: true, shift: Vec3::ZERO };
    }
    if error > snap.max(0.0) {
        pending.clear();
        return Correction { error: Some(error), snapped: true, shift: Vec3::ZERO };
    }
    Correction { error: Some(error), snapped: false, shift: delta }
}

/// Records a move the client sent: its sequence and the pose the client predicted for it, at most [`WINDOW`] moves.
pub(super) fn predict(pending: &mut VecDeque<(u32, Pose)>, sequence: u32, pose: Pose) {
    pending.push_back((sequence, pose));
    while pending.len() > WINDOW {
        pending.pop_front();
    }
}

/// How much of `shift` to remove this frame and what is left: at most `speed` metres per second, all of it at once
/// when the speed is 0.
pub(super) fn smooth(shift: Vec3, speed: f32, dt: f32) -> (Vec3, Vec3) {
    let length = shift.length();
    if !length.is_finite() || length <= 0.0 {
        return (Vec3::ZERO, Vec3::ZERO);
    }
    if speed <= 0.0 {
        return (shift, Vec3::ZERO);
    }
    let dt = if dt.is_finite() { dt.clamp(0.0, MAX_FRAME_DT) } else { 0.0 };
    let step = (speed * dt).min(length);
    let step = shift / length * step;
    (step, shift - step)
}

/// What `net.prediction(obj)` reports.
pub(crate) struct Prediction {
    /// The last move the host applied.
    pub sequence: u32,
    /// Moves sent and not confirmed yet.
    pub pending: usize,
    /// Metres of the last measured disagreement.
    pub error: f32,
    /// The host's position at that acknowledgement.
    pub position: Vec3,
}

/// The prediction state of an object this client owns (`None`: not replicated here, not ours, or no ack yet).
pub(crate) fn prediction(rep: &Replication, oid: ObjectId) -> Option<Prediction> {
    let replica = rep.received.values().find(|r| r.oid == oid && r.owned)?;
    let (sequence, host) = replica.last_ack?;
    Some(Prediction { sequence, pending: replica.pending.len(), error: replica.error, position: host.pos })
}

/// The clock replication paces itself by: game time that does not depend on how fast frames run (a scenario test steps frames faster than real time).
pub(super) fn clock(lua: &Lua) -> LuaResult<f64> {
    with(lua, |w| Ok(w.time.unscaled_elapsed))
}

/// Client: sends the moves of the objects it owns to the host, at the send rate.
pub(crate) fn client_send_owned(lua: &Lua, rep: &mut Replication, net: &mut spark_net::Net) -> LuaResult<()> {
    let now = clock(lua)?;
    if rep.last_own_send.is_some_and(|t| now - t < 1.0 / rep.send_rate.max(0.5)) {
        return Ok(());
    }
    let owned: Vec<(u16, ObjectId, u32)> =
        rep.received.iter().filter(|(_, r)| r.owned).map(|(&index, r)| (index, r.oid, r.owner_epoch)).collect();
    if owned.is_empty() {
        return Ok(());
    }
    rep.last_own_send = Some(now);
    rep.follow_origin(lua)?;
    let tick = net.tick();
    // Move numbers start at 1: the host's acknowledgement uses 0 for "no move applied yet".
    rep.next_sequence = rep.next_sequence.wrapping_add(1);
    let sequence = rep.next_sequence;
    let mut m = state_header(OWNED_TAG, tick, sequence);
    let mut messages = Vec::new();
    let mut count = 0u16;
    let mut predicted: Vec<(u16, Pose)> = Vec::new();
    with(lua, |w| {
        for &(index, oid, incarnation) in &owned {
            let Some(o) = w.scene.get(oid) else { continue };
            if m.len() + 27 > STATE_BYTES {
                finish_state(&mut m, count);
                messages.push(std::mem::replace(&mut m, state_header(OWNED_TAG, tick, sequence)));
                count = 0;
            }
            encode_entry_header(&mut m, index, incarnation, POS | ROT);
            encode_transform(
                &mut m,
                POS | ROT,
                mm(o.transform.position, spark_core::origin::offset(w, oid)),
                quat16(o.transform.rotation),
                Vec3::ONE,
            );
            predicted.push((index, Pose { pos: o.transform.position, rot: o.transform.rotation, scale: o.transform.scale }));
            count += 1;
        }
        Ok(())
    })?;
    // Remember what this move predicted, for the host's acknowledgement to be measured against.
    for (index, pose) in predicted {
        if let Some(replica) = rep.received.get_mut(&index) {
            predict(&mut replica.pending, sequence, pose);
            replica.sent = sequence;
        }
    }
    if count > 0 {
        finish_state(&mut m, count);
        messages.push(m);
    }
    for message in messages {
        net.send_raw(spark_net::HOST, &message, spark_net::Channel::Unreliable).map_err(|e| rt(format!("net: {e}")))?;
    }
    Ok(())
}

/// Smooth owner corrections locally and sample the other objects on the delayed host clock.
pub(crate) fn client_frame(lua: &Lua, rep: &mut Replication, host_tick: f64, rate: f64) -> LuaResult<()> {
    rep.follow_origin(lua)?;
    let at = host_tick - rep.interpolation * rate;
    let interval = rate / rep.send_rate.max(0.5);
    let speed = rep.correction_speed as f32;
    with(lua, |w| {
        rep.received.retain(|_, r| w.scene.contains(r.oid));
        // The real frame delta, not the fixed step and not the simulation delta: removing the disagreement is
        // presentation (the body is drawn moving), so it keeps going at the same speed while the game is paused
        // (`time.scale = 0` freezes `time.dt`) and is clamped to a sane range against a hitch.
        let dt = if w.time.unscaled_dt.is_finite() { w.time.unscaled_dt.clamp(0.0, MAX_FRAME_DT) } else { 0.0 };
        for r in rep.received.values_mut().filter(|r| r.owned) {
            if r.shift == Vec3::ZERO {
                continue;
            }
            let (step, left) = smooth(r.shift, speed, dt);
            r.shift = left;
            if step != Vec3::ZERO
                && let Some(o) = w.scene.get_mut(r.oid)
            {
                o.transform.position += step;
            }
        }
        for r in rep.received.values().filter(|r| !r.owned) {
            let Some(pose) = displayed_pose(&r.history, at, interval) else { continue };
            if let Some(o) = w.scene.get_mut(r.oid) {
                o.transform.position = pose.pos;
                o.transform.rotation = pose.rot;
                o.transform.scale = pose.scale;
            }
        }
        Ok(())
    })
}

/// Stop the display clock at the extrapolation horizon while waiting for the next packet.
/// Sampling raw time past that horizon would snap back to the last authoritative pose on
/// the first late frame. A lost packet must not double the distance we can predict either.
pub(super) fn displayed_pose(h: &VecDeque<(f64, Pose)>, at: f64, interval: f64) -> Option<Pose> {
    let newest = h.back()?.0;
    let previous = h.iter().rev().nth(1).map_or(newest, |(tick, _)| *tick);
    let lead = (newest - previous).min(interval).max(0.0);
    sample(h, at.min(newest + lead))
}

/// The pose at host tick `at`: between the two states around it, extrapolated for at most one send interval past the
/// newest, the oldest before the first.
pub(super) fn sample(h: &VecDeque<(f64, Pose)>, at: f64) -> Option<Pose> {
    let (first, last) = (h.front()?, h.back()?);
    if at <= first.0 {
        return Some(first.1);
    }
    for i in 1..h.len() {
        let ((t0, a), (t1, b)) = (h[i - 1], h[i]);
        if at <= t1 {
            let t = ((at - t0) / (t1 - t0).max(1e-9)) as f32;
            return Some(Pose::lerp(a, b, t.clamp(0.0, 1.0)));
        }
    }
    // Past the newest state: go on as the last two went, for as long as the gap between them.
    if h.len() >= 2 {
        let (t0, a) = h[h.len() - 2];
        let gap = last.0 - t0;
        if gap > 0.0 && at - last.0 <= gap {
            let t = ((at - t0) / gap) as f32;
            return Some(Pose { pos: a.pos.lerp(last.1.pos, t), rot: last.1.rot, scale: last.1.scale });
        }
    }
    Some(last.1)
}

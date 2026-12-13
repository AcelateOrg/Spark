use super::client::*;
use super::codec::*;
use super::host::*;
use super::*;
use crate::types::Obj;
use serde_json::json;

fn pose(x: f32) -> Pose {
    Pose { pos: Vec3::new(x, 0.0, 0.0), rot: Quat::IDENTITY, scale: Vec3::ONE }
}

#[test]
fn clients_accumulate_credit_and_rotate_dirty_order() {
    let mut c = Client::default();
    for id in 1..=3 {
        c.changed(id, ALL, false);
    }
    assert_eq!(c.replenish(100.0, 1000.0), 100);
    assert_eq!(c.replenish(100.0, 1000.0), 200);
    assert_eq!(c.replenish(1000.0, 1000.0), 1000);
    c.cursor = 3;
    assert_eq!(c.ordered_dirty().map(|(&i, _)| i).collect::<Vec<_>>(), [3, 1, 2]);
}

#[test]
fn stopped_motion_supplies_zero_velocity_after_a_delayed_or_lost_state() {
    // Duel: a remote player releases the key at -1.5 m. Without a stop sample
    // extrapolation drifts another quarter metre while waiting for the key frame.
    for lost in 0..3 {
        let mut c = Client::default();
        let mut history = VecDeque::from([(0.0, pose(-1.0)), (3.0, pose(-1.25))]);
        c.changed(7, POS | ROT, true);
        for sample in 0..3 {
            if sample == 1 {
                c.changed(7, FIELDS, false);
            }
            let expected = [POS | ROT, POS | FIELDS, POS][sample];
            // Reading the queue without enough credit does not consume a repeat.
            for _ in 0..2 {
                assert_eq!(c.ordered_dirty().next(), Some((&7, expected)));
            }
            if sample != lost {
                history.push_back((6.0 + sample as f64 * 3.0, pose(-1.5)));
            }
            c.sent_or_skipped(7, true);
        }
        assert!(c.dirty.is_empty(), "stationary players do not consume bandwidth forever");
        assert_eq!(displayed_pose(&history, 36.0, 3.0).unwrap().pos.x, -1.5);
        c.changed(7, ALL, false);
        c.sent_or_skipped(7, true);
        assert!(c.dirty.is_empty(), "a key frame alone must not trigger repeats");
    }
}

#[test]
fn respawning_a_node_before_the_next_host_frame_retires_its_old_owner_and_updates() {
    let make = |oid, index, owner| Sent {
        node: NodeId::new("runner").unwrap(),
        oid,
        index,
        incarnation: u32::from(index),
        owner_epoch: u32::from(index),
        last_owned_sequence: None,
        sync: Vec::new(),
        owner,
        validate: None,
        always: false,
        pos: [0; 3],
        rot: quat16(Quat::IDENTITY),
        scale: Vec3::ONE,
        fields: Vec::new(),
    };
    let mut rep = Replication::new();
    rep.clients.insert(3, Client::default()); // An observer stays while the runner leaves and rejoins.
    let (old, next) = (ObjectId::from_bits(0), ObjectId::from_bits(1));
    track_spawn(&mut rep, make(old, 7, 2));
    assert_eq!(owner(&rep, old), Some(2));
    assert_eq!(rep.clients[&3].dirty.get(&7), Some(&PendingState::FULL));
    track_spawn(&mut rep, make(next, 8, 4));
    assert_eq!(rep.sent.len(), 1, "no old node left to despawn after its replacement");
    assert_eq!(owner(&rep, old), None);
    assert_eq!(owner(&rep, next), Some(4));
    assert_eq!(rep.clients[&3].dirty, BTreeMap::from([(8, PendingState::FULL)]));
}

#[test]
fn oversized_sync_fields_are_rejected_instead_of_truncated() {
    let mut fields = serde_json::Map::new();
    fields.insert("payload".into(), json!("x".repeat(MAX_FIELD_BYTES)));
    assert!(serialize_fields(fields).unwrap_err().to_string().contains("send large data separately"));
    let bytes = serialize_fields(serde_json::Map::from_iter([("hp".into(), json!(3))])).unwrap();
    assert_eq!(serde_json::from_slice::<Json>(&bytes).unwrap(), json!({"hp": 3}));
}

#[test]
fn sampling_interpolates_extrapolates_and_clamps() {
    let h: VecDeque<(f64, Pose)> = [(0.0, pose(0.0)), (3.0, pose(3.0)), (6.0, pose(6.0))].into_iter().collect();
    assert_eq!(sample(&h, -5.0).unwrap().pos.x, 0.0);
    assert!((sample(&h, 1.5).unwrap().pos.x - 1.5).abs() < 1e-5);
    assert!((sample(&h, 4.5).unwrap().pos.x - 4.5).abs() < 1e-5);
    // One interval past the newest: extrapolated; further: held.
    assert!((sample(&h, 8.0).unwrap().pos.x - 8.0).abs() < 1e-4);
    assert_eq!(sample(&h, 20.0).unwrap().pos.x, 6.0);
    assert!(sample(&VecDeque::new(), 1.0).is_none());
    // The presentation clock freezes at the predicted position instead of rewinding
    // once the requested tick leaves the valid window of the stateless sampler.
    let shown = [8.0, 9.0, 10.0, 20.0].map(|at| displayed_pose(&h, at, 3.0).unwrap().pos.x);
    assert_eq!(shown, [8.0, 9.0, 9.0, 9.0]);
    let gap = VecDeque::from([(0.0, pose(0.0)), (6.0, pose(6.0))]);
    assert_eq!(displayed_pose(&gap, 20.0, 3.0).unwrap().pos.x, 9.0);
}

/// 10 % of the states lost: the shown position still moves smoothly (no step bigger than a frame's worth of motion
/// with some slack), because the samples in between are interpolated across the gap.
#[test]
fn lost_states_do_not_make_jumps() {
    let mut h = VecDeque::new();
    let mut seed = 12345u64;
    for k in 0..200 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        if seed.is_multiple_of(10) {
            continue; // lost
        }
        let tick = f64::from(k * 3);
        h.push_back((tick, pose(tick as f32 * 0.1)));
        while h.len() > HISTORY {
            h.pop_front();
        }
        // Show 6 ticks behind the newest state, one tick per frame.
        if k > 5 {
            let at = tick - 6.0;
            let a = sample(&h, at - 1.0).unwrap().pos.x;
            let b = sample(&h, at).unwrap().pos.x;
            assert!((b - a - 0.1).abs() < 0.05, "tick {at}: {a} -> {b}");
        }
    }
}

/// The wire keeps positions to a millimetre and rotations to about 1/30000; an entry of a moving object without
/// fields is 19 bytes.
#[test]
fn entries_are_small_and_precise() {
    let s = Sent {
        node: NodeId::new("a").unwrap(),
        oid: ObjectId::from_bits(0),
        index: 7,
        incarnation: 2,
        owner_epoch: 2,
        last_owned_sequence: None,
        sync: Vec::new(),
        owner: spark_net::HOST,
        validate: None,
        always: false,
        pos: mm(Vec3::new(1.23456, -7.0, 0.0004)),
        rot: quat16(Quat::from_rotation_y(-2.5)),
        scale: Vec3::splat(2.0),
        fields: br#"{"hp":3}"#.to_vec(),
    };
    assert_eq!(encode_entry(&s, POS).len(), 19);
    let mut m = state_header(STATE_TAG, 42.0, 0);
    m.extend(encode_entry(&s, ALL));
    finish_state(&mut m, 1);
    let mut rep = Replication::new();
    rep.received.insert(7, Received::new(ObjectId::from_bits(0), 2, pose(0.0), spark_net::HOST, false));
    let lua = Lua::new();
    // Fields need a world; check the transform part only.
    let mut no_fields = state_header(STATE_TAG, 42.0, 0);
    no_fields.extend(encode_entry(&s, POS | ROT | SCALE));
    finish_state(&mut no_fields, 1);
    client_states(&lua, &mut rep, &no_fields).unwrap();
    let (t, p) = rep.received[&7].history[0];
    assert_eq!(t, 42.0);
    assert!(p.pos.distance(Vec3::new(1.235, -7.0, 0.0)) < 1e-4, "{}", p.pos);
    assert!(p.rot.dot(Quat::from_rotation_y(-2.5)).abs() > 0.99999);
    assert_eq!(p.scale, Vec3::splat(2.0));
    // Truncated and foreign messages are ignored.
    client_states(&lua, &mut rep, &m[..m.len() - 3]).unwrap();
    client_states(&lua, &mut rep, b"xyz").unwrap();
    client_states(&lua, &mut rep, &[]).unwrap();

    // A valid first entry in a truncated chunk must not touch the object.
    let mut partial = state_header(STATE_TAG, 43.0, 1);
    partial.extend(encode_entry(&s, POS));
    finish_state(&mut partial, 2);
    client_states(&lua, &mut rep, &partial).unwrap();
    assert_eq!(rep.received[&7].history.len(), 1);
}

#[test]
fn invalid_state_entries_are_rejected() {
    let chunk = |mask, data: &[u8]| {
        let mut chunk = state_header(STATE_TAG, 42.0, 0);
        chunk.extend([7, 0, 2, 0, 0, 0, mask]);
        chunk.extend(data);
        finish_state(&mut chunk, 1);
        chunk
    };
    assert!(read_state(&chunk(0, &[])).is_none());
    assert!(read_state(&chunk(ALL + 1, &[])).is_none());
    assert!(read_state(&chunk(POS, &[0; 13])).is_none());
    assert!(read_state(&chunk(ROT, &[0; 8])).is_none());
    assert!(read_state(&chunk(SCALE, &f32::INFINITY.to_le_bytes().repeat(3))).is_none());
    assert!(read_state(&chunk(FIELDS, b"\x01\x00{")).is_none());
    assert!(read_state(&chunk(FIELDS, b"\x02\x00[]")).is_none());
    assert!(read_state(&chunk(FIELDS, b"\x00\x00")).is_some());

    let mut bad_tick = chunk(POS, &[0; 12]);
    bad_tick[1..9].copy_from_slice(&f64::NAN.to_le_bytes());
    assert!(read_state(&bad_tick).is_none());

    // An acknowledgement carries both parts and the newest applied move, exactly and nothing else.
    let ack = |mask: u8, data: &[u8]| {
        let mut chunk = state_header(ACK_TAG, 42.0, 0);
        chunk.extend([7, 0, 2, 0, 0, 0, mask]);
        chunk.extend(data);
        finish_state(&mut chunk, 1);
        chunk
    };
    // A valid one: position, rotation and the move number (an all-zero rotation is not one, hence the bytes).
    let mut good = [0u8; 24];
    good[12..20].copy_from_slice(&quat16(Quat::IDENTITY).map(i16::to_le_bytes).concat());
    assert!(read_state(&ack(POS | ROT, &good[..20])).is_none(), "the move number is missing");
    assert!(read_state(&ack(POS | ROT, &good[..23])).is_none(), "half a move number");
    assert!(read_state(&ack(POS | ROT, &[good.as_slice(), &[0; 4]].concat())).is_none(), "trailing bytes");
    assert!(read_state(&ack(POS | ROT, &good)).is_some());
    assert!(read_state(&ack(POS, &good[..16])).is_none(), "an acknowledgement has position and rotation");
    assert!(read_state(&ack(POS | ROT | SCALE, &good)).is_none(), "and nothing else");
    let mut no_entries = ack(POS | ROT, &good);
    no_entries[13..15].copy_from_slice(&0u16.to_le_bytes());
    assert!(read_state(&no_entries).is_none(), "no entries");
    let mut bad_ack_tick = ack(POS | ROT, &good);
    bad_ack_tick[1..9].copy_from_slice(&f64::INFINITY.to_le_bytes());
    assert!(read_state(&bad_ack_tick).is_none());

    // A correction is exactly one entry (an acknowledgement, unlike it, covers every owned object).
    let mut two = state_header(CORRECTION_TAG, 42.0, 0);
    for _ in 0..2 {
        encode_entry_header(&mut two, 7, 2, POS | ROT | SCALE);
        encode_transform(&mut two, POS | ROT | SCALE, [0; 3], quat16(Quat::IDENTITY), Vec3::ONE);
    }
    finish_state(&mut two, 2);
    assert!(read_state(&two).is_none());
}

/// An acknowledgement chunk as the host builds it: the pose it has and the newest move it applied.
fn ack_chunk(tick: f64, entries: &[(u16, u32, [i32; 3], Quat, u32)]) -> Vec<u8> {
    let mut m = state_header(ACK_TAG, tick, 0);
    for &(index, incarnation, pos, rot, sequence) in entries {
        encode_entry_header(&mut m, index, incarnation, POS | ROT);
        encode_transform(&mut m, POS | ROT, pos, quat16(rot), Vec3::ONE);
        m.extend_from_slice(&sequence.to_le_bytes());
    }
    finish_state(&mut m, entries.len() as u16);
    m
}

/// The new tag on the wire, and the old ones unchanged around it.
#[test]
fn acknowledgements_round_trip_and_leave_the_old_tags_alone() {
    let rot = Quat::from_rotation_y(0.5);
    let chunk = ack_chunk(42.0, &[(7, 2, [1234, -2000, 0], rot, 19), (9, 3, mm(Vec3::new(1.0, 2.0, 3.0)), Quat::IDENTITY, 0)]);
    let parsed = read_state(&chunk).unwrap();
    assert_eq!((parsed.tag, parsed.entries.len()), (ACK_TAG, 2));
    let first = &parsed.entries[0];
    assert_eq!((first.index, first.incarnation, first.ack), (7, 2, Some(19)));
    assert!(first.pos.unwrap().distance(Vec3::new(1.234, -2.0, 0.0)) < 1e-4);
    assert!(first.rot.unwrap().dot(rot).abs() > 0.99999);
    assert!(first.scale.is_none() && first.fields.is_none());
    assert_eq!(parsed.entries[1].ack, Some(0), "0: no move applied yet");

    let s = Sent {
        node: NodeId::new("a").unwrap(),
        oid: ObjectId::from_bits(0),
        index: 7,
        incarnation: 2,
        owner_epoch: 2,
        last_owned_sequence: None,
        sync: Vec::new(),
        owner: 2,
        validate: None,
        always: false,
        pos: mm(Vec3::new(1.0, 2.0, 3.0)),
        rot: quat16(rot),
        scale: Vec3::ONE,
        fields: Vec::new(),
    };
    // 7 header, 12 position, 8 rotation, 4 sequence: what the doc says it costs.
    let mut entry = Vec::new();
    encode_ack(&mut entry, &s);
    assert_eq!(entry.len(), ACK_ENTRY_BYTES);
    assert_eq!(ACK_ENTRY_BYTES, 31);

    // The older tags parse exactly as before, with no acknowledgement in their entries.
    let mut states = state_header(STATE_TAG, 42.0, 0);
    states.extend(encode_entry(&s, POS));
    finish_state(&mut states, 1);
    let states = read_state(&states).unwrap();
    assert_eq!((states.tag, states.entries[0].ack), (STATE_TAG, None));
    assert_eq!(states.entries[0].pos, Some(Vec3::new(1.0, 2.0, 3.0)));
    let mut moves = state_header(OWNED_TAG, 42.0, 0);
    encode_entry_header(&mut moves, 7, 2, POS | ROT);
    encode_transform(&mut moves, POS | ROT, [0; 3], quat16(Quat::IDENTITY), Vec3::ONE);
    finish_state(&mut moves, 1);
    let moves = read_state(&moves).unwrap();
    assert_eq!((moves.tag, moves.entries[0].ack), (OWNED_TAG, None));
    let mut correction = state_header(CORRECTION_TAG, 42.0, 0);
    encode_entry_header(&mut correction, 7, 2, POS | ROT | SCALE);
    encode_transform(&mut correction, POS | ROT | SCALE, [0; 3], quat16(Quat::IDENTITY), Vec3::ONE);
    finish_state(&mut correction, 1);
    assert_eq!(read_state(&correction).unwrap().tag, CORRECTION_TAG);
}

/// A disagreement under the snap distance is removed at `net.correction_speed`, and no frame removes more than
/// speed * dt: 0.6 m at 20 m/s and 1/60 s is gone in at most three frames (the acceptance bound).
#[test]
fn a_small_disagreement_is_removed_at_the_correction_speed() {
    let mut pending = VecDeque::new();
    for sequence in 1..=5 {
        predict(&mut pending, sequence, pose(0.0));
    }
    let measured = acknowledge(&mut pending, 2, Pose { pos: Vec3::new(0.6, 0.0, 0.0), ..pose(0.0) }, None, 4.0);
    assert!(!measured.snapped);
    assert!((measured.error.unwrap() - 0.6).abs() < 1e-5);
    assert_eq!(
        pending.iter().map(|(sequence, _)| *sequence).collect::<Vec<_>>(),
        [3, 4, 5],
        "the confirmed move and the older ones are gone"
    );
    assert!((measured.shift - Vec3::new(0.6, 0.0, 0.0)).length() < 1e-5);

    let mut shift = measured.shift;
    let mut frames = 0;
    while shift.length() > 1e-6 {
        frames += 1;
        assert!(frames <= 10, "the disagreement never went away");
        let (step, left) = smooth(shift, 20.0, 1.0 / 60.0);
        assert!(step.length() <= 20.0 / 60.0 + 1e-6, "a frame removed {} m", step.length());
        shift = left;
    }
    assert!(frames <= 3, "took {frames} frames");

    // 0 m/s removes all of it at once; a frame of no length removes nothing.
    let (step, left) = smooth(Vec3::new(0.6, 0.0, 0.0), 0.0, 1.0 / 60.0);
    assert_eq!(left, Vec3::ZERO);
    assert!((step.length() - 0.6).abs() < 1e-6);
    let (step, left) = smooth(Vec3::new(0.6, 0.0, 0.0), 20.0, 0.0);
    assert_eq!((step, left), (Vec3::ZERO, Vec3::new(0.6, 0.0, 0.0)));
}

/// The host moved a body it granted to a client that has nothing unconfirmed: its own pose is the prediction, so the
/// gap is measured against it. And an acknowledgement measured against the confirmed move replaces the outstanding
/// shift instead of adding to it, so a correction converges exactly once and never overshoots.
#[test]
fn an_acknowledgement_measures_against_the_confirmed_move_or_the_own_pose() {
    // Nothing unconfirmed (the move numbers of a client that just joined are still 0): the own pose is the reference.
    let mut pending = VecDeque::new();
    let mut current = pose(0.0);
    let host = Pose { pos: Vec3::new(0.6, 0.0, 0.0), ..pose(0.0) };
    let measured = acknowledge(&mut pending, 0, host, Some(current), 4.0);
    assert!(!measured.snapped);
    assert!((measured.error.unwrap() - 0.6).abs() < 1e-5);
    assert!((measured.shift - Vec3::new(0.6, 0.0, 0.0)).length() < 1e-5);
    // Unconfirmed moves of the same client: the reference is the move the host confirmed, never the own pose.
    let mut pending = VecDeque::new();
    predict(&mut pending, 1, pose(0.0));
    predict(&mut pending, 2, pose(0.0));
    let measured = acknowledge(&mut pending, 1, host, Some(pose(0.0)), 4.0);
    assert!((measured.shift - Vec3::new(0.6, 0.0, 0.0)).length() < 1e-5);
    assert_eq!(pending.iter().map(|(sequence, _)| *sequence).collect::<Vec<_>>(), [2]);

    // Two acknowledgements, three frames apart, at 20 m/s and 1/60 s: the second one names the remaining error
    // (the client sent its new pose), so the shifts add up to exactly the 0.6 m and the body never passes it.
    let (speed, dt) = (20.0f32, 1.0 / 60.0);
    let mut shift = Vec3::ZERO;
    let mut applied = 0.0f32;
    for _ in 0..2 {
        for _ in 0..3 {
            let (step, left) = smooth(shift, speed, dt);
            applied += step.x;
            shift = left;
        }
        current = Pose { pos: Vec3::new(applied, 0.0, 0.0), ..pose(0.0) };
        let mut pending = VecDeque::new();
        predict(&mut pending, 7, current);
        let measured = acknowledge(&mut pending, 7, host, Some(current), 4.0);
        assert!(!measured.snapped, "0.6 m is under the snap distance");
        assert!((measured.shift.x - (0.6 - applied)).abs() < 1e-4, "the remaining error, not the whole one again");
        shift = measured.shift;
    }
    assert!(applied <= 0.6 + 1e-4, "the correction overshot: {applied} m");
    // Two acknowledgements later the body is at the host's pose and nothing is left over: no accumulation, no overshoot.
    for _ in 0..10 {
        let (step, left) = smooth(shift, speed, dt);
        applied += step.x;
        shift = left;
    }
    assert!(shift.length() < 1e-4, "the correction never finished: {} m left", shift.length());
    assert!((applied - 0.6).abs() < 1e-3, "the correction applied {applied} m for a 0.6 m gap");
    // With nothing unconfirmed and no current pose given, nothing can be measured: the ack is ignored.
    let mut pending = VecDeque::new();
    assert!(acknowledge(&mut pending, 0, host, None, 4.0).error.is_none());
}

/// A disagreement over the snap distance is never smoothed; the window keeps the newest 64 moves.
#[test]
fn a_big_disagreement_snaps_and_the_window_keeps_64_moves() {
    let mut pending = VecDeque::new();
    for sequence in 1..=6 {
        predict(&mut pending, sequence, pose(0.0));
    }
    let measured = acknowledge(&mut pending, 3, Pose { pos: Vec3::new(5.0, 0.0, 0.0), ..pose(0.0) }, None, 4.0);
    assert!(measured.snapped);
    assert_eq!(measured.shift, Vec3::ZERO, "a teleport is not smoothed");
    assert!((measured.error.unwrap() - 5.0).abs() < 1e-5);
    assert!(pending.is_empty(), "a teleport replays nothing");

    let mut window = VecDeque::new();
    for sequence in 1..=WINDOW as u32 + 10 {
        predict(&mut window, sequence, pose(sequence as f32));
    }
    assert_eq!(window.len(), WINDOW);
    assert_eq!(window.front().map(|(sequence, _)| *sequence), Some(11));
    assert_eq!(window.back().map(|(sequence, _)| *sequence), Some(WINDOW as u32 + 10));
}

#[test]
fn duplicate_acknowledgements_neither_cancel_smoothing_nor_repeat_a_snap() {
    let mut body = Received::new(ObjectId::from_bits(0), 2, pose(0.0), 2, true);
    predict(&mut body.pending, 5, pose(0.0));
    predict(&mut body.pending, 6, pose(1.0));
    body.sent = 6;
    assert!(!reconcile(&mut body, 5, pose(1.0), Some(pose(0.0)), 4.0));
    let (_, left) = smooth(body.shift, 2.0, 0.125);
    body.shift = left;
    assert_eq!(left.x, 0.75);
    assert!(!reconcile(&mut body, 5, pose(1.0), Some(pose(0.25)), 4.0));
    assert_eq!(body.shift, left, "the second copy must not discard the unfinished correction");
    assert!(!reconcile(&mut body, 5, pose(1.25), Some(pose(0.25)), 4.0));
    assert_eq!(body.shift, left, "a later sample without a matching prediction cannot measure a new shift");
    assert_eq!(body.pending.front().unwrap().0, 6);
    assert!(!reconcile(&mut body, 6, pose(1.0), Some(pose(1.0)), 4.0));
    assert!(body.pending.is_empty() && body.shift == Vec3::ZERO);
    // At rest the host can move the body without confirming another move.
    assert!(reconcile(&mut body, 6, pose(11.0), Some(pose(1.0)), 4.0));
    assert!(!reconcile(&mut body, 6, pose(11.0), Some(pose(3.0)), 4.0));
}

/// The client side of the acknowledgement: the disagreement is measured against the prediction, an older one that
/// arrives late changes nothing, another object's is not ours, and a big one snaps at once.
#[test]
fn acknowledgements_measure_and_move_the_owned_body() {
    let lua = Lua::new();
    lua.set_app_data(Shared(Default::default()));
    let oid = with(&lua, |w| Ok(w.spawn_empty())).unwrap();
    let mut rep = Replication::new();
    let mut body = Received::new(oid, 2, pose(0.0), 1, true);
    predict(&mut body.pending, 5, pose(0.0));
    body.sent = 5;
    rep.received.insert(7, body);
    let other = with(&lua, |w| Ok(w.spawn_empty())).unwrap();
    rep.received.insert(8, Received::new(other, 2, pose(0.0), spark_net::HOST, false));
    assert!(prediction(&rep, oid).is_none(), "no acknowledgement yet");

    // The host applied move 5 and has the body 1 m further: a metre to remove, not a snap.
    client_states(&lua, &mut rep, &ack_chunk(42.0, &[(7, 2, mm(Vec3::new(1.0, 0.0, 0.0)), Quat::IDENTITY, 5)])).unwrap();
    let info = prediction(&rep, oid).unwrap();
    assert_eq!((info.sequence, info.pending), (5, 0));
    assert!((info.error - 1.0).abs() < 1e-5);
    assert_eq!(info.position, Vec3::new(1.0, 0.0, 0.0));
    let body = &rep.received[&7];
    assert!((body.shift - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-5);

    // A late acknowledgement of an older move is ignored: the report never goes backwards.
    client_states(&lua, &mut rep, &ack_chunk(41.0, &[(7, 2, mm(Vec3::new(0.5, 0.0, 0.0)), Quat::IDENTITY, 4)])).unwrap();
    let late = prediction(&rep, oid).unwrap();
    assert_eq!(late.sequence, 5, "the older move is not reported");
    assert!((late.error - 1.0).abs() < 1e-5, "and measures nothing again");
    assert!((rep.received[&7].shift - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-5, "and adds no second correction");

    // An acknowledgement of an object this client does not own is not ours, and neither is one of a move it never
    // sent (a garbled chunk, or one from a session that ended).
    client_states(&lua, &mut rep, &ack_chunk(42.0, &[(8, 2, mm(Vec3::new(9.0, 0.0, 0.0)), Quat::IDENTITY, 5)])).unwrap();
    assert!(rep.received[&8].last_ack.is_none());
    client_states(&lua, &mut rep, &ack_chunk(44.0, &[(7, 2, mm(Vec3::new(2.0, 0.0, 0.0)), Quat::IDENTITY, 99)])).unwrap();
    assert_eq!(prediction(&rep, oid).unwrap().sequence, 5, "a move that was never sent is not acknowledged");

    // Ten metres are a teleport: the body goes there now and the window is emptied.
    let mut far = VecDeque::new();
    predict(&mut far, 7, pose(1.0));
    rep.received.get_mut(&7).unwrap().pending = far;
    rep.received.get_mut(&7).unwrap().sent = 7;
    client_states(&lua, &mut rep, &ack_chunk(43.0, &[(7, 2, mm(Vec3::new(11.0, 0.0, 0.0)), Quat::IDENTITY, 7)])).unwrap();
    let body = &rep.received[&7];
    assert_eq!(body.shift, Vec3::ZERO, "a teleport is not smoothed");
    assert!(body.pending.is_empty());
    let position = with(&lua, |w| Ok(w.scene[oid].transform.position)).unwrap();
    assert_eq!(position, Vec3::new(11.0, 0.0, 0.0));
}

/// A refused move (a correction from the host) snaps the owner there at once and forgets the moves the host did not
/// apply, so a refused move is never replayed.
#[test]
fn a_refused_move_snaps_and_forgets_the_moves_the_host_did_not_apply() {
    let lua = Lua::new();
    lua.set_app_data(Shared(Default::default()));
    let oid = with(&lua, |w| Ok(w.spawn_empty())).unwrap();
    let mut rep = Replication::new();
    let mut body = Received::new(oid, 2, pose(0.0), 1, true);
    for sequence in 1..=4 {
        predict(&mut body.pending, sequence, pose(0.0));
    }
    body.shift = Vec3::new(0.2, 0.0, 0.0);
    rep.received.insert(7, body);

    let mut chunk = state_header(CORRECTION_TAG, 42.0, 0);
    encode_entry_header(&mut chunk, 7, 2, POS | ROT | SCALE);
    encode_transform(&mut chunk, POS | ROT | SCALE, mm(Vec3::new(1.0, 2.0, 3.0)), quat16(Quat::IDENTITY), Vec3::ONE);
    finish_state(&mut chunk, 1);
    client_states(&lua, &mut rep, &chunk).unwrap();

    let body = &rep.received[&7];
    assert_eq!(body.owner_epoch, 2, "a legacy correction keeps the same owner stream");
    assert!(body.pending.is_empty(), "a refused move is not replayed");
    assert_eq!(body.shift, Vec3::ZERO);
    let position = with(&lua, |w| Ok(w.scene[oid].transform.position)).unwrap();
    assert_eq!(position, Vec3::new(1.0, 2.0, 3.0));
}

#[test]
fn reordered_chunks_merge_by_replica_and_field_across_wrap() {
    let lua = Lua::new();
    let mut rep = Replication::new();
    let deliver = |rep: &mut Replication, index: u16, incarnation: u32, sequence, tick, mask, data: &[u8]| {
        let mut chunk = state_header(STATE_TAG, tick, sequence);
        chunk.extend(index.to_le_bytes());
        chunk.extend(incarnation.to_le_bytes());
        chunk.push(mask);
        chunk.extend(data);
        finish_state(&mut chunk, 1);
        client_states(&lua, rep, &chunk).unwrap();
    };
    let position = |x: i32| [x, 0, 0].into_iter().flat_map(i32::to_le_bytes).collect::<Vec<_>>();
    let replica = |incarnation| Received::new(ObjectId::from_bits(0), incarnation, pose(0.0), spark_net::HOST, false);
    deliver(&mut rep, 7, 2, 0, 42.0, POS, &position(1000));
    rep.received.insert(7, replica(2));
    rep.received.insert(8, replica(3));
    assert!(rep.received[&7].history.is_empty());

    deliver(&mut rep, 7, 2, 0, 42.0, POS, &position(2000));
    deliver(&mut rep, 8, 3, u32::MAX, 42.0, POS, &position(1000));
    deliver(&mut rep, 7, 2, u32::MAX, 42.0, POS, &position(1000));
    let scale = 2.0_f32.to_le_bytes().repeat(3);
    deliver(&mut rep, 7, 2, u32::MAX, 41.0, SCALE, &scale);
    assert_eq!(rep.received[&8].last.pos.x, 1.0);
    assert_eq!(rep.received[&7].history[0].0, 42.0);
    assert_eq!(rep.received[&7].history[0].1.pos.x, 2.0);
    assert_eq!(rep.received[&7].history[0].1.scale, Vec3::splat(2.0));

    // Same simulation tick after a pause, then a tick reset.
    deliver(&mut rep, 7, 2, 1, 42.0, POS, &position(3000));
    assert_eq!(rep.received[&7].history.len(), 1);
    assert_eq!(rep.received[&7].history[0].1.pos.x, 3.0);
    deliver(&mut rep, 7, 2, 2, 0.0, POS, &position(4000));
    assert_eq!(rep.received[&7].history[0].0, 0.0);
    assert_eq!(rep.received[&7].history[0].1.pos.x, 4.0);

    rep.received.insert(7, replica(4));
    deliver(&mut rep, 7, 2, 2, 42.0, POS, &position(4000));
    assert!(rep.received[&7].history.is_empty());
    deliver(&mut rep, 7, 4, 3, 0.0, POS, &position(5000));
    assert_eq!(rep.received[&7].last.pos.x, 5.0);
    assert!(!advance_sequence(&mut Some(0), 1 << 31));
}

/// ADR 0010 acceptance 3 and 5.
#[test]
fn a_lost_position_packet_converges_on_the_next_full_refresh() {
    let lua = Lua::new();
    let mut rep = Replication::new();
    rep.received.insert(7, Received::new(ObjectId::from_bits(0), 2, pose(0.0), spark_net::HOST, false));
    let deliver = |rep: &mut Replication, sequence, tick, mask, data: &[u8]| {
        let mut chunk = state_header(STATE_TAG, tick, sequence);
        chunk.extend(7u16.to_le_bytes());
        chunk.extend(2u32.to_le_bytes());
        chunk.push(mask);
        chunk.extend(data);
        finish_state(&mut chunk, 1);
        client_states(&lua, rep, &chunk).unwrap();
    };
    let position = |x: i32| [x, 0, 0].into_iter().flat_map(i32::to_le_bytes).collect::<Vec<_>>();
    let rotation = |q: Quat| q.to_array().into_iter().flat_map(|v| ((v * 32767.0).round() as i16).to_le_bytes()).collect::<Vec<_>>();
    let turned = Quat::from_rotation_y(1.0);

    deliver(&mut rep, 1, 10.0, POS, &position(1000));
    // Sequence 2 (position only) is lost; the rotation-only delta of sequence 3 still applies on its own.
    deliver(&mut rep, 3, 12.0, ROT, &rotation(turned));
    assert_eq!(rep.received[&7].last.pos.x, 1.0, "the lost position is not invented");
    assert!(rep.received[&7].last.rot.dot(turned).abs() > 0.999);
    // The periodic full refresh supplies everything again.
    let mut full = position(3000);
    full.extend(rotation(turned));
    full.extend(1.0_f32.to_le_bytes().repeat(3));
    deliver(&mut rep, 4, 13.0, POS | ROT | SCALE, &full);
    let r = &rep.received[&7];
    assert_eq!(r.last.pos.x, 3.0);
    assert_eq!(r.history.back().unwrap().1.pos.x, 3.0);

    // A chunk whose second entry is malformed changes nothing, even though the first one is valid.
    let before = (r.last.pos, r.history.len(), r.freshness.pos);
    let mut chunk = state_header(STATE_TAG, 14.0, 5);
    chunk.extend(7u16.to_le_bytes());
    chunk.extend(2u32.to_le_bytes());
    chunk.push(POS);
    chunk.extend(position(9000));
    chunk.extend(7u16.to_le_bytes());
    chunk.extend(2u32.to_le_bytes());
    chunk.push(ALL + 1);
    finish_state(&mut chunk, 2);
    client_states(&lua, &mut rep, &chunk).unwrap();
    let r = &rep.received[&7];
    assert_eq!((r.last.pos, r.history.len(), r.freshness.pos), before);
}

#[test]
fn fragmented_states_converge_over_conditioned_udp() {
    use spark_net::udp::{SERVER, Udp};

    let link = spark_net::LinkConditioner {
        latency: Duration::from_millis(20),
        jitter: Duration::from_millis(20),
        loss: 0.06,
        duplicate: 0.1,
        seed: 351,
    };
    let socket = Udp::host("127.0.0.1:0", 2).unwrap().with_conditioner(link);
    let addr = socket.local_addr().unwrap();
    let cfg = spark_net::HostConfig { port: 0, max_players: 2, public: false, game: "replication".into(), password: None };
    let mut host = spark_net::Net::host_on(Box::new(socket), cfg, addr.port()).unwrap();
    let socket = Udp::connect(&addr.to_string()).unwrap().with_conditioner(spark_net::LinkConditioner { seed: 352, ..link });
    let mut client = spark_net::Net::join_on(Box::new(socket), SERVER, "replication", None, addr.port(), None);
    let lua_with_world = || {
        let lua = Lua::new();
        lua.set_app_data(Shared(Default::default()));
        lua
    };
    let (host_lua, client_lua) = (lua_with_world(), lua_with_world());
    let (mut sent, mut received) = (Replication::new(), Replication::new());
    sent.bandwidth = 64.0 * 1024.0;
    let ids = (0..100).map(|_| with(&host_lua, |w| Ok(w.spawn_empty())).unwrap()).collect::<Vec<_>>();
    for (index, &id) in ids.iter().enumerate() {
        let sync = if index < 2 { vec!["name".into()] } else { Vec::new() };
        let opts = Options { sync, owner: spark_net::HOST, validate: None, always: false };
        replicate(&host_lua, &mut sent, &mut host, &Obj(id), opts).unwrap();
    }
    let start = std::time::Instant::now();
    let wanted = ["a".repeat(8500), "b".repeat(8500)];
    let mut moving_since = None;
    loop {
        with(&host_lua, |w| {
            w.time.unscaled_elapsed = start.elapsed().as_secs_f64();
            Ok(())
        })
        .unwrap();
        host.set_tick((start.elapsed().as_secs_f64() * 60.0) as u64, 60.0);
        host.poll();
        host_frame(&host_lua, &mut sent, &mut host).unwrap();
        for event in client.poll() {
            match event {
                spark_net::Event::Message { name, data, .. } => {
                    client_message(&client_lua, &mut received, &name, &data, client.id()).unwrap();
                }
                spark_net::Event::Raw { bytes, channel, .. } => {
                    assert_eq!(channel, spark_net::Channel::Unreliable);
                    client_states(&client_lua, &mut received, &bytes).unwrap();
                }
                _ => {}
            }
        }
        if received.len() == 100 {
            let elapsed = moving_since.get_or_insert_with(std::time::Instant::now).elapsed();
            let moving = elapsed < Duration::from_secs(1);
            let offset = if moving { elapsed.as_secs_f32() } else { 1.0 };
            with(&host_lua, |w| {
                for (index, &id) in ids.iter().enumerate() {
                    w.scene[id].transform.position.x = index as f32 + offset;
                    if index < wanted.len() {
                        w.scene[id].name.clone_from(&wanted[index]);
                    }
                }
                Ok(())
            })
            .unwrap();
            let names_arrived = with(&client_lua, |w| Ok(wanted.iter().all(|name| w.scene.find(name).is_some()))).unwrap();
            let all_arrived = (0..100).all(|index| {
                received.received.get(&(index as u16)).is_some_and(|object| (object.last.pos.x - (index as f32 + 1.0)).abs() < 0.01)
            });
            if !moving && names_arrived && all_arrived {
                break;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(12), "replicas did not converge");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// In Duel a delayed pre-respawn move used to put the guest back at frame 3,
/// and a stale acknowledgement then smoothed the owner away from the host.
#[test]
fn respawn_rejects_both_directions_of_old_input_but_next_move_is_accepted() {
    let lab = spark_net::NetLab::new(spark_net::LinkConditioner::default());
    lab.pause_clock();
    let mut host =
        lab.host(spark_net::HostConfig { port: 7777, max_players: 1, public: false, game: "duel".into(), password: None }).unwrap();
    let mut player = lab.join("7777", "duel", None).unwrap();
    player.poll();
    assert_eq!(host.poll(), [spark_net::Event::Join(2)]);
    player.poll();

    let lua = Lua::new();
    lua.set_app_data(Shared(Default::default()));
    crate::net::install(&lua, &lua.globals()).unwrap();
    let origin = with(&lua, |w| Ok(w.spawn_empty())).unwrap();
    let copy = with(&lua, |w| Ok(w.spawn_empty())).unwrap();
    let mut rep = Replication::new();
    let opts = Options { sync: Vec::new(), owner: 2, validate: None, always: false };
    replicate(&lua, &mut rep, &mut host, &Obj(origin), opts).unwrap();
    host_frame(&lua, &mut rep, &mut host).unwrap();
    player.poll();
    let index = rep.sent[0].index;
    let initial = rep.sent[0].incarnation;
    let mut owner = Received::new(copy, initial, pose(0.0), 2, true);
    owner.sent = 17;
    predict(&mut owner.pending, 17, pose(2.0));
    rep.received.insert(index, owner);
    let send = |rep: &mut Replication, host: &mut spark_net::Net, epoch, sequence, x| {
        let mut bytes = state_header(OWNED_TAG, 42.0, sequence);
        encode_entry_header(&mut bytes, index, epoch, POS | ROT);
        encode_transform(&mut bytes, POS | ROT, mm(pose(x).pos), quat16(Quat::IDENTITY), Vec3::ONE);
        finish_state(&mut bytes, 1);
        host_owned(&lua, rep, host, 2, &bytes).unwrap();
    };
    for x in [3.0, 5.0] {
        with(&lua, |w| {
            w.scene[origin].transform.position = pose(x).pos;
            Ok(())
        })
        .unwrap();
        correct(&lua, &mut rep, &mut host, origin).unwrap();
    }
    send(&mut rep, &mut host, initial, 17, 2.0);
    assert_eq!(with(&lua, |w| Ok(w.scene[origin].transform.position)).unwrap(), pose(5.0).pos);
    assert!(rep.sent[0].last_owned_sequence.is_none());
    for event in player.poll() {
        if let spark_net::Event::Raw { bytes, .. } = event {
            client_states(&lua, &mut rep, &bytes).unwrap();
        }
    }
    let fresh = rep.sent[0].owner_epoch;
    assert_ne!(fresh, initial);
    assert_eq!(rep.received[&index].owner_epoch, fresh);
    assert_eq!(rep.received[&index].incarnation, initial);
    client_states(&lua, &mut rep, &ack_chunk(42.0, &[(index, initial, mm(pose(2.0).pos), Quat::IDENTITY, 17)])).unwrap();
    let owner = &rep.received[&index];
    assert!(owner.last_ack.is_none() && owner.pending.is_empty() && owner.shift == Vec3::ZERO);
    assert_eq!(with(&lua, |w| Ok(w.scene[copy].transform.position)).unwrap(), pose(5.0).pos);
    send(&mut rep, &mut host, fresh, 18, 5.25);
    assert_eq!(rep.sent[0].last_owned_sequence, Some(18));
    assert_eq!(with(&lua, |w| Ok(w.scene[origin].transform.position)).unwrap(), pose(5.25).pos);
}

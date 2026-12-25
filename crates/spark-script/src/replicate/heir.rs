//! The session goes on without its host ([`spark_net::Event::Migrate`]): what a client received becomes what it sends.

use mlua::Lua;
use spark_core::glam::Vec3;

use super::*;

/// This client is the host now: it goes on with every object it received. `me` was its player number.
pub(crate) fn take_over(lua: &Lua, rep: &mut Replication, me: u32, rate: f64) -> LuaResult<()> {
    rep.follow_origin(lua)?;
    let nodes: HashMap<u16, NodeId> = rep.numbers.drain().map(|(node, index)| (index, node)).collect();
    let mut received: Vec<(u16, Received)> = rep.received.drain().collect();
    // In the order the old host made them, so parents come before children (until its numbers wrap).
    received.sort_by_key(|(_, r)| r.incarnation);
    rep.sent.clear();
    rep.clients.clear();
    rep.last_send = None;
    for (index, r) in received {
        let Some(node) = nodes.get(&index).cloned() else { continue };
        if !with(lua, |w| Ok(w.scene.contains(r.oid)))? {
            continue;
        }
        let speed = speed_of(&r, rate);
        with(lua, |w| {
            if !r.owned
                && let Some(o) = w.scene.get_mut(r.oid)
            {
                // Here it was shown a little in the past.
                (o.transform.position, o.transform.rotation, o.transform.scale) = (r.last.pos, r.last.rot, r.last.scale);
            }
            for &(oid, kind) in &r.bodies {
                let Some(body) = w.scene.get_mut(oid).and_then(|o| o.body.as_mut()) else { continue };
                // The game may have changed it meanwhile.
                if body.kind == spark_core::physics::BodyKind::Kinematic {
                    body.kind = kind;
                    if oid == r.oid && kind == spark_core::physics::BodyKind::Dynamic {
                        body.velocity = speed;
                    }
                }
            }
            Ok(())
        })?;
        rep.next_index = rep.next_index.max(index.wrapping_add(1));
        // Newer than anything the old host may have given out since.
        rep.next_incarnation = rep.next_incarnation.max(r.incarnation.max(r.owner_epoch).wrapping_add(1 << 16));
        rep.sent.push(Sent {
            node,
            oid: r.oid,
            index,
            incarnation: r.incarnation,
            owner_epoch: r.incarnation,
            last_owned_sequence: None,
            sync: r.sync,
            owner: if r.owner == me { spark_net::HOST } else { r.owner },
            validate: None,
            always: r.always,
            pos: [i32::MIN; 3],
            rot: [0; 4],
            scale: Vec3::NAN,
            fields: Vec::new(),
            past: VecDeque::new(),
            inherited: true,
            failed: false,
        });
    }
    Ok(())
}

/// Another player is the host now: what it does not send again is gone ([`SPAWNED`]).
pub(crate) fn expect_host(rep: &mut Replication) {
    for r in rep.received.values_mut() {
        r.stale = true;
    }
}

/// Metres per second between the last two poses.
fn speed_of(r: &Received, rate: f64) -> Vec3 {
    let mut newest = r.history.iter().rev();
    let (Some((t1, b)), Some((t0, a))) = (newest.next(), newest.next()) else { return Vec3::ZERO };
    let seconds = (t1 - t0) / rate.max(1.0);
    // Two far apart ones say that it stood still in between.
    if seconds <= 1e-3 || seconds > 0.5 { Vec3::ZERO } else { (b.pos - a.pos) / seconds as f32 }
}

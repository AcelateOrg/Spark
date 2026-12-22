//! Queries in the past: puts some objects where they were a moment ago, lets the caller look (rays, overlaps), and puts
//! them back. The simulation does not notice: bodies keep their place, speed and contacts, only the shapes that queries
//! see move.

use crate::{ObjectId, Transform, World};

/// What [`restore`] needs. Losing it leaves the objects in the past.
#[must_use]
pub struct Rewound {
    /// The object, where it was before, and where it was put.
    objects: Vec<(ObjectId, Transform, Transform)>,
    bodies: Vec<ObjectId>,
}

/// Places each object at its transform (relative to its parent), with everything under it.
pub fn rewind(world: &mut World, places: &[(ObjectId, Transform)]) -> Result<Rewound, String> {
    if world.physics.is_rewound() {
        return Err("the world is in the past already".into());
    }
    crate::physics::sync(world)?;
    crate::physics2d::sync(world)?;
    let mut out = Rewound { objects: Vec::with_capacity(places.len()), bodies: Vec::new() };
    for &(id, place) in places {
        let Some(o) = world.scene.get_mut(id) else { continue };
        out.objects.push((id, o.transform, place));
        o.transform = place;
        let mut open = vec![id];
        while let Some(id) = open.pop() {
            if world.scene.get(id).is_some_and(|o| o.body.is_some() || o.body2d.is_some()) {
                out.bodies.push(id);
            }
            open.extend(world.scene.children(id));
        }
    }
    world.physics.show(&world.scene, &out.bodies);
    world.physics2d.show(&world.scene, &out.bodies);
    Ok(out)
}

/// Puts everything back. What the caller moved on purpose meanwhile keeps that move.
pub fn restore(world: &mut World, past: Rewound) {
    for (id, before, shown) in past.objects.into_iter().rev() {
        let Some(o) = world.scene.get_mut(id) else { continue };
        let now = o.transform;
        o.transform = before;
        if now.position != shown.position {
            o.transform.position += now.position - shown.position;
        }
        if now.rotation != shown.rotation {
            o.transform.rotation = now.rotation;
        }
        if now.scale != shown.scale {
            o.transform.scale = now.scale;
        }
    }
    world.physics.hide(&past.bodies);
    world.physics2d.hide(&past.bodies);
}

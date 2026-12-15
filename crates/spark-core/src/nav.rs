//! World-integrated navigation wrappers over [`spark_nav`].

use std::collections::HashMap;

use glam::{Quat, Vec3};

pub use spark_nav::mesh::{NavArea, NavLink, NavMesh};
pub use spark_nav::*;

use crate::physics::Shape;
use crate::scene::ObjectId;
use crate::world::World;

/// Makes the grid of a level as it is now (also of objects spawned in this very frame).
pub fn bake(world: &mut World, spec: &NavSpec) -> Result<NavGrid, String> {
    if !world.physics.has_backend() {
        return Err("nav: there is no physics".into());
    }
    crate::physics::sync(world).map_err(|e| format!("nav: {e}"))?;
    let physics = &world.physics;
    spark_nav::bake_with(
        spec,
        |origin, max_dist| {
            physics.raycast_with(origin, Vec3::NEG_Y, max_dist, &spec.query).map(|hit| (hit.point, hit.normal, hit.distance))
        },
        |radius, height, at| {
            let body = Shape::Capsule { radius, height };
            physics.overlap(body, at, Quat::IDENTITY, &spec.query).is_empty()
        },
    )
}

/// Bakes a polygon [`NavMesh`] from the world's static physics geometry.
pub fn bake_mesh(world: &mut World, spec: &NavSpec, areas: &[NavArea], links: &[NavLink]) -> Result<NavMesh, String> {
    let grid = bake(world, spec)?;
    let height = (spec.height - spec.step).max(spec.radius * 2.0);
    let shape = Shape::Capsule { radius: spec.radius, height };
    spark_nav::mesh::bake_mesh_with(&grid, spec, areas, links, |a, b| {
        let from = a.with_y(a.y.max(b.y) + height * 0.5 + 0.022);
        let delta = b.with_y(from.y) - from;
        world.physics.sweep(shape, from, Quat::IDENTITY, delta, delta.length(), &spec.query).is_none()
    })
}

fn refresh_carves(world: &mut World) {
    let wanted: Vec<(ObjectId, Vec3, Vec3)> = world
        .nav
        .obstacles
        .iter()
        .filter(|&(&id, o)| o.carve && world.scene.contains(id))
        .filter_map(|(&id, o)| {
            let bounds = world.scene.world_bounds(id);
            let pad = Vec3::splat(o.radius);
            let (min, max) = if bounds.is_empty() {
                let p = world.scene.world_position(id);
                (p - pad - Vec3::splat(0.5), p + pad + Vec3::splat(0.5))
            } else {
                (bounds.min - pad, bounds.max + pad)
            };
            (min.x < max.x && min.z < max.z && min.y < max.y).then_some((id, min, max))
        })
        .collect();
    if wanted == world.nav.carves {
        return;
    }
    let regions: Vec<(Vec3, Vec3)> = wanted.iter().map(|&(_, min, max)| (min, max)).collect();
    let span = union_span(carve_span(&regions), carve_span(&world.nav.carve_regions()));
    world.nav.carves = wanted;
    let grid_changed = world.nav.grid.apply_carves(&regions, span);
    let mesh_changed = world.nav.mesh.as_mut().is_some_and(|m| m.apply_carves(&regions, span));
    if grid_changed || mesh_changed {
        for agent in world.nav.agents.values_mut() {
            agent.replan = true;
        }
    }
}

/// Sends an object to a point. False: there is no way (the object stays where it is).
pub fn go(world: &mut World, id: ObjectId, target: Vec3, speed: f32, radius: f32, stop: f32, turn: bool) -> bool {
    go_on(world, id, target, speed, radius, stop, turn, world.nav.mode(), 0.5)
}

/// Like [`go`], with the avoidance priority (0 gives way, 1 keeps its line) and an explicit surface.
#[allow(clippy::too_many_arguments)]
pub fn go_on(
    world: &mut World,
    id: ObjectId,
    target: Vec3,
    speed: f32,
    radius: f32,
    stop: f32,
    turn: bool,
    mode: NavMode,
    priority: f32,
) -> bool {
    let Some(obj) = world.scene.get(id) else { return false };
    if mode == NavMode::Mesh && (obj.body2d.is_some() || obj.body.as_ref().is_some_and(|b| b.kind != crate::BodyKind::Kinematic)) {
        return false;
    }
    let from = feet(world, id);
    match world.nav.route(from, target, mode) {
        Some((path, steps)) => {
            let arrived = path.is_empty();
            world.nav.agents.insert(
                id,
                Agent {
                    speed,
                    radius,
                    stop,
                    turn,
                    priority: priority.clamp(0.0, 1.0),
                    mode,
                    path,
                    steps,
                    next: 0,
                    velocity: Vec3::ZERO,
                    target,
                    stuck: 0.0,
                    patience: 1.0,
                    replan: false,
                    arrived,
                },
            );
            true
        }
        None => {
            world.nav.agents.remove(&id);
            false
        }
    }
}

/// Where an object touches the ground: the bottom of its body or mesh.
fn feet(world: &World, id: ObjectId) -> Vec3 {
    let p = world.scene.world_position(id);
    let b = world.scene.world_bounds(id);
    let Some(o) = world.scene.get(id) else { return p };
    let scale = world.scene.world_parts(id).0.y.abs();
    let half = match o.body.as_ref().map(|b| b.shape) {
        Some(Shape::Capsule { height, .. } | Shape::Cylinder { height, .. }) => Some(height * 0.5 * scale),
        Some(Shape::Sphere { radius }) => Some(radius * scale),
        Some(Shape::Box { size }) => Some(size.y * 0.5 * scale),
        _ => None,
    };
    let y = half.map(|h| p.y - h).unwrap_or(if b.is_empty() { p.y } else { b.min.y });
    Vec3::new(p.x, y, p.z)
}

/// Another body that local avoidance sees: an agent, or a dynamic obstacle that does not carve.
#[derive(Clone, Copy)]
struct Body {
    at: Vec3,
    vel: Vec3,
    radius: f32,
}

/// Time until two discs touch when both keep their velocity, if that happens within `horizon`.
fn hit_time(here: Vec3, vel: Vec3, body: Body, room: f32, horizon: f32) -> Option<f32> {
    let rel = Vec3::new(body.at.x - here.x, 0.0, body.at.z - here.z);
    let rv = Vec3::new(body.vel.x - vel.x, 0.0, body.vel.z - vel.z);
    let c = rel.length_squared() - room * room;
    let a = rv.length_squared();
    if a < 1e-8 {
        return (c < 0.0).then_some(0.0);
    }
    if c < 0.0 {
        // Already touching: only a velocity that separates them is safe.
        return (rel.dot(rv) <= 0.0).then_some(0.0);
    }
    let b = rel.dot(rv);
    if b >= 0.0 {
        return None;
    }
    let disc = b * b - a * c;
    if disc < 0.0 {
        return None;
    }
    let t = (-b - disc.sqrt()) / a;
    (0.0..=horizon).contains(&t).then_some(t)
}

/// ORCA-lite: tries a fixed fan of headings and speeds and keeps the one closest to the wanted
/// velocity that is collision free for `horizon` seconds. Deterministic: a fixed order, no clock,
/// no random numbers.
fn choose_velocity(preferred: Vec3, here: Vec3, agents: &[Body], horizon: f32) -> Vec3 {
    let speed = preferred.length();
    if speed < 1e-6 {
        return Vec3::ZERO;
    }
    let base = preferred / speed;
    let mut best: Option<(f32, Vec3)> = None;
    let mut fallback: Option<(f32, Vec3)> = None;
    for &fraction in &AVOID_SPEEDS {
        for &angle in &AVOID_ANGLES {
            let (sin, cos) = angle.sin_cos();
            let dir = Vec3::new(base.x * cos - base.z * sin, 0.0, base.x * sin + base.z * cos);
            let velocity = dir * (speed * fraction);
            let mut free = true;
            let mut nearest = f32::INFINITY;
            for &body in agents {
                let room = body.radius;
                if (body.at.y - here.y).abs() > AVOID_FLOOR {
                    continue;
                }
                if let Some(t) = hit_time(here, velocity, body, room, horizon) {
                    free = false;
                    nearest = nearest.min(t);
                }
            }
            if free {
                let score = (velocity - preferred).length();
                if best.is_none_or(|b| score < b.0) {
                    best = Some((score, velocity));
                }
            } else if fallback.is_none_or(|f| nearest > f.0) {
                fallback = Some((nearest, velocity));
            }
        }
    }
    best.or(fallback).map_or(Vec3::ZERO, |b| b.1)
}

/// A failed replan is a pause, not an arrival. Keep the target so opening a door or restoring a
/// link can restart this agent, without searching for an impossible route on every fixed step.
fn replan(nav: &Nav, agent: &mut Agent, here: Vec3) {
    let route = nav.route(here, agent.target, agent.mode);
    agent.replan = false;
    agent.next = 0;
    agent.arrived = route.as_ref().is_some_and(|(path, _)| path.is_empty());
    (agent.path, agent.steps) = route.unwrap_or_default();
    if !agent.walking() {
        agent.velocity = Vec3::ZERO;
    }
}

/// Moves the agents by one fixed step.
pub fn update(world: &mut World, dt: f32) {
    if dt <= 0.0 {
        return;
    }
    world.nav.obstacles.retain(|id, _| world.scene.contains(*id));
    // Re-cut the tiles a moved carving obstacle covers before the agents look at their routes.
    refresh_carves(world);
    if world.nav.agents.is_empty() {
        return;
    }
    let mut agents = std::mem::take(&mut world.nav.agents);
    // Snapshot the pre-step state in ID order while pruning stale handles.
    let mut places = Vec::with_capacity(agents.len());
    let mut velocities = Vec::with_capacity(agents.len());
    agents.retain(|id, agent| {
        if !world.scene.contains(*id) {
            return false;
        }
        places.push((*id, feet(world, *id), agent.radius));
        velocities.push(agent.velocity);
        true
    });
    let near = Near::new(&places);
    let obstacles: Vec<(Vec3, f32)> = world
        .nav
        .obstacles
        .iter()
        .filter(|(_, o)| !o.carve)
        .filter_map(|(&id, o)| {
            if !world.scene.contains(id) {
                return None;
            }
            let b = world.scene.world_bounds(id);
            if b.is_empty() {
                let p = world.scene.world_position(id);
                return Some((p - Vec3::Y, o.radius.max(0.05)));
            }
            let c = (b.min + b.max) * 0.5;
            Some((Vec3::new(c.x, b.min.y, c.z), (b.max.x - b.min.x).max(b.max.z - b.min.z) * 0.5 + o.radius))
        })
        .collect();
    for (i, (id, a)) in agents.iter_mut().enumerate() {
        let here = places[i].1;
        if a.replan {
            replan(&world.nav, a, here);
        }
        if !a.walking() {
            continue;
        }
        while let Some(corner) = a.path.get(a.next) {
            let last = a.next + 1 == a.path.len();
            let d = Vec3::new(corner.x - here.x, 0.0, corner.z - here.z).length();
            let step = a.steps.get(a.next).copied().unwrap_or(Step::Walk);
            let next_step = a.steps.get(a.next + 1).copied().unwrap_or(Step::Walk);
            let exact = step.is_link() || next_step.is_link();
            if (exact && corner.distance(here) > 0.002)
                || (!exact && d > if last { a.stop.max(a.speed * dt) } else { (a.speed * dt).max(0.15) })
            {
                break;
            }
            if let Step::Link(Some(link)) = step {
                world.nav.push_traversal(*id, link);
            }
            a.next += 1;
        }
        let Some(corner) = a.path.get(a.next) else {
            a.arrived = true;
            a.velocity = Vec3::ZERO;
            continue;
        };
        a.arrived = false;
        let step = a.steps.get(a.next).copied().unwrap_or(Step::Walk);
        if step.is_link() {
            let moved = (*corner - here).clamp_length_max(a.speed * dt);
            world.scene.translate_world(*id, moved);
            a.velocity = Vec3::new(moved.x, 0.0, moved.z) / dt;
            a.stuck = 0.0;
            continue;
        }
        let to = Vec3::new(corner.x - here.x, 0.0, corner.z - here.z);
        let entering_link = a.steps.get(a.next + 1).is_some_and(|s| s.is_link());
        if entering_link && to.length_squared() < 0.000004 {
            // A heightfield clearance test or an authored anchor has already admitted this traversal.
            let moved = (*corner - here).clamp_length_max(a.speed * dt);
            world.scene.translate_world(*id, moved);
            a.velocity = Vec3::new(moved.x, 0.0, moved.z) / dt;
            continue;
        }
        // Local avoidance: the agents near this one and the dynamic obstacles that do not carve.
        let mut bodies: Vec<Body> = Vec::new();
        for j in near.around(here) {
            if j == i {
                continue;
            }
            let (_, p, r) = places[j];
            bodies.push(Body { at: p, vel: velocities[j], radius: a.radius + r });
        }
        for &(at, radius) in &obstacles {
            bodies.push(Body { at, vel: Vec3::ZERO, radius: a.radius + radius });
        }
        let horizon = AVOID_HORIZON * (1.0 - 0.5 * a.priority);
        let wish = if entering_link {
            to.clamp_length_max(a.speed * dt)
        } else {
            choose_velocity(to.normalize_or_zero() * a.speed, here, &bodies, horizon) * dt
        };
        let has_body = world.scene.get(*id).is_some_and(|o| o.body.is_some());
        let moved = if has_body {
            let (rot, pos) = (world.scene.rigid_rotation(*id), world.scene.world_position(*id));
            // Down a little too: the controller snaps to the ground.
            let m = world.physics.move_character(*id, pos, rot, wish + Vec3::Y * -0.1, dt);
            m.map_or(wish, |m| m.translation)
        } else {
            // Without a body the height comes from the path.
            let flat = to.length().max(1e-4);
            wish + Vec3::Y * (corner.y - here.y) * (wish.length() / flat).min(1.0)
        };
        world.scene.translate_world(*id, moved);
        a.velocity = Vec3::new(moved.x, 0.0, moved.z) / dt;
        if a.turn && wish.length_squared() > 1e-8 {
            // The way is in world space; the rotation of an object is in its parent's.
            let look = Quat::from_rotation_arc(Vec3::NEG_Z, wish.normalize());
            let parent = world.scene.get(*id).and_then(|o| o.parent()).map_or(Quat::IDENTITY, |p| world.scene.rigid_rotation(p));
            let local = (parent.inverse() * look).normalize();
            if let Some(o) = world.scene.get_mut(*id) {
                let k = (10.0 * dt).min(1.0);
                o.transform.rotation = o.transform.rotation.slerp(local, k).normalize();
            }
        }
        // Not getting anywhere: look for another way, less and less often while none helps (1, 2, 4, 8 s).
        if moved.length() < wish.length() * 0.2 {
            a.stuck += dt;
        } else {
            a.stuck = 0.0;
            a.patience = 1.0;
        }
        if a.stuck > a.patience {
            a.stuck = 0.0;
            a.patience = (a.patience * 2.0).min(8.0);
            replan(&world.nav, a, here);
        }
    }
    world.nav.agents = agents;
}

/// Agents near each other, found through a grid of buckets (not every agent against every other one).
struct Near {
    size: f32,
    buckets: HashMap<(i32, i32), Vec<usize>>,
}

impl Near {
    fn new(places: &[(ObjectId, Vec3, f32)]) -> Self {
        // A bucket is as wide as the largest pair of radii: every pair that touches is in neighbouring buckets.
        let size = places.iter().map(|p| p.2).fold(0.0f32, f32::max).max(0.05) * 2.0;
        let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, (_, p, _)) in places.iter().enumerate() {
            buckets.entry(Self::key(size, *p)).or_default().push(i);
        }
        Self { size, buckets }
    }

    fn key(size: f32, p: Vec3) -> (i32, i32) {
        ((p.x / size).floor() as i32, (p.z / size).floor() as i32)
    }

    /// Indices of the agents in the 3 x 3 buckets around `p`, in order.
    fn around(&self, p: Vec3) -> Vec<usize> {
        let (x, z) = Self::key(self.size, p);
        let mut out: Vec<usize> = (-1..=1)
            .flat_map(|dz: i32| (-1..=1).map(move |dx: i32| (x.saturating_add(dx), z.saturating_add(dz))))
            .filter_map(|k| self.buckets.get(&k))
            .flatten()
            .copied()
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

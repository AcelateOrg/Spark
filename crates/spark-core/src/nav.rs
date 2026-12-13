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

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid from a drawing: `#` is a wall, a digit a height (in half meters).
    fn grid(rows: &[&str]) -> NavGrid {
        let columns = rows
            .iter()
            .flat_map(|r| r.chars())
            .map(|c| if c == '#' { vec![] } else { vec![c.to_digit(10).unwrap_or(0) as f32 * 0.5] })
            .collect();
        NavGrid::from_columns(Vec3::ZERO, 1.0, 0.5, (rows[0].len(), rows.len()), columns)
    }

    fn p(x: f32, z: f32) -> Vec3 {
        Vec3::new(x, 0.0, z)
    }

    #[test]
    fn around_a_wall_and_straight_where_possible() {
        let g = grid(&["......", "####..", "......"]);
        let path = g.path(p(0.5, 0.5), p(0.5, 2.5)).unwrap();
        assert!(path.iter().any(|c| c.x > 4.0), "around the end of the wall: {path:?}");
        assert_eq!(*path.last().unwrap(), p(0.5, 2.5));
        assert_eq!(grid(&["......", "......"]).path(p(0.5, 0.5), p(5.2, 1.4)).unwrap(), [p(5.2, 1.4)], "one straight line");
        assert_eq!(grid(&["..#..", "..#.."]).path(p(0.5, 0.5), p(4.5, 0.5)), None);
        assert_eq!(NavGrid::default().path(p(0.0, 0.0), p(1.0, 0.0)), None);
    }

    #[test]
    fn steps_yes_cliffs_no_corners_not_cut() {
        assert!(grid(&["0123"]).path(p(0.5, 0.5), Vec3::new(3.5, 1.5, 0.5)).is_some());
        assert!(grid(&["0033"]).path(p(0.5, 0.5), Vec3::new(3.5, 1.5, 0.5)).is_none());
        let g = grid(&[".#", ".."]);
        assert!(g.next((0, 0, 0), (1, 1)).is_none() && g.next((0, 1, 0), (1, 0)).is_some());
        assert_eq!(g.nearest(p(1.6, 0.2), 2.0).map(|n| n.z > 0.0), Some(true));
        assert_eq!(g.nearest(p(90.0, 90.0), 2.0), None);
    }

    #[test]
    fn agents_walk_around_each_other_and_arrive() {
        let mut w = World::new();
        w.nav.grid = grid(&["..........", "..........", ".........."]);
        let a = w.spawn_empty();
        let b = w.spawn_empty();
        w.scene[a].transform.position = p(0.5, 1.5);
        w.scene[b].transform.position = p(9.5, 1.5);
        assert!(go(&mut w, a, p(9.5, 1.5), 2.0, 0.4, 0.1, true) && go(&mut w, b, p(0.5, 1.5), 2.0, 0.4, 0.1, true));
        let mut nearest = f32::MAX;
        for _ in 0..600 {
            update(&mut w, 1.0 / 60.0);
            nearest = nearest.min(w.scene.world_position(a).distance(w.scene.world_position(b)));
        }
        assert!(w.nav.agent(a).unwrap().arrived() && w.nav.agent(b).unwrap().arrived());
        assert!(w.scene.world_position(a).distance(p(9.5, 1.5)) < 0.3);
        assert!(nearest > 0.3, "they passed each other, {nearest}");
        assert!(!go(&mut w, a, p(50.0, 50.0), 2.0, 0.4, 0.1, true) && w.nav.agent(a).is_none());
        w.destroy_object(b);
        update(&mut w, 0.1);
        assert!(w.nav.agent(b).is_none());
    }

    #[test]
    fn an_unreachable_target_is_refused_without_searching_the_level() {
        // 400 x 400 places split by a wall: every search from the left to the right half would visit 80,000 places.
        let row = format!("{}#{}", ".".repeat(200), ".".repeat(199));
        let rows: Vec<&str> = (0..400).map(|_| row.as_str()).collect();
        let g = grid(&rows);
        assert!(g.path(p(0.5, 0.5), p(399.5, 399.5)).is_none());
        let t = std::time::Instant::now();
        for i in 0..200 {
            assert!(g.path(p(0.5, i as f32 + 0.5), p(399.5, 399.5)).is_none());
        }
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "200 refusals took {:?}", t.elapsed());
        // A one-way diagonal does not split an island.
        let corner = grid(&[".#", ".."]);
        assert!(corner.path(p(1.5, 1.5), p(0.5, 0.5)).is_some() && corner.path(p(0.5, 0.5), p(1.5, 1.5)).is_some());
    }

    #[test]
    fn a_walker_with_a_turned_parent_faces_where_it_goes() {
        let mut w = World::new();
        w.nav.grid = grid(&["..........", ".........."]);
        let parent = w.spawn_empty();
        w.scene[parent].transform.rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let a = w.spawn_empty();
        w.scene.set_parent(a, Some(parent)).unwrap();
        let at = w.scene.world_position(a);
        w.scene.translate_world(a, p(0.5, 0.5) - at);
        assert!(go(&mut w, a, p(9.5, 0.5), 2.0, 0.3, 0.1, true));
        for _ in 0..60 {
            update(&mut w, 1.0 / 60.0);
        }
        // Forward (-Z of the object) in the world is +X, the way it walks.
        let forward = w.scene.world_parts(a).1 * Vec3::NEG_Z;
        assert!(forward.x > 0.95, "{forward}");
    }

    #[test]
    fn crossing_agents_keep_their_distance_and_arrive() {
        let mut w = World::new();
        w.nav.grid = grid(&[".........", ".........", ".........", ".........", ".........", ".........", "........."]);
        let a = w.spawn_empty();
        let b = w.spawn_empty();
        w.scene[a].transform.position = p(0.5, 3.5);
        w.scene[b].transform.position = p(4.5, 0.5);
        assert!(go(&mut w, a, p(8.5, 3.5), 2.0, 0.4, 0.1, true) && go(&mut w, b, p(4.5, 6.5), 2.0, 0.4, 0.1, true));
        let mut nearest = f32::MAX;
        for _ in 0..600 {
            update(&mut w, 1.0 / 60.0);
            nearest = nearest.min(w.scene.world_position(a).distance(w.scene.world_position(b)));
        }
        assert!(w.nav.agent(a).unwrap().arrived() && w.nav.agent(b).unwrap().arrived());
        assert!(nearest > 0.7, "the discs overlapped: {nearest}");
    }

    #[test]
    fn a_carved_place_is_cut_and_restored() {
        let mut g = grid(&[".......", ".......", "......."]);
        let span = (Vec3::new(2.0, -2.0, -1.0), Vec3::new(5.0, 2.0, 3.0));
        // x = 3, z = 0 and 1: the straight walk along z = 0.5 has to go around it.
        assert!(g.apply_carves(&[(Vec3::new(3.0, -1.0, 0.0), Vec3::new(4.0, 1.0, 2.0))], span));
        assert_eq!(g.len(), 21 - 2);
        let path = g.path(p(0.5, 0.5), p(6.5, 0.5)).unwrap();
        assert!(path.iter().all(|c| !(c.x > 2.5 && c.x < 3.5 && c.z < 2.0)), "the path still crosses the carve: {path:?}");
        assert!(g.apply_carves(&[], span));
        assert_eq!(g.len(), 21);
        assert_eq!(g.path(p(0.5, 0.5), p(6.5, 0.5)).unwrap(), [p(6.5, 0.5)]);
        assert!(!g.apply_carves(&[], span), "nothing left to restore");
    }

    #[test]
    fn a_closed_door_pauses_walkers_without_reporting_arrival_and_reopens() {
        for mode in [NavMode::Grid, NavMode::Mesh] {
            let mut w = World::new();
            let g = grid(&[".........."]);
            match mode {
                NavMode::Grid => w.nav.set_grid(g),
                NavMode::Mesh => w.nav.set_mesh(NavMesh::from_grid(&g, &[], &[], |_, _| true).unwrap()),
            }
            let walker = w.spawn_empty();
            w.scene[walker].transform.position = p(0.5, 0.5);
            let goal = p(9.5, 0.5);
            assert!(go(&mut w, walker, goal, 3.0, 0.2, 0.1, false));
            update(&mut w, 0.1);
            let before = w.scene.world_position(walker);
            let door = w.spawn_empty();
            w.scene[door].transform.position = p(4.5, 0.5);
            w.nav.obstacle(door, Obstacle { carve: true, radius: 0.1 });
            for _ in 0..5 {
                update(&mut w, 0.1);
                let agent = w.nav.agent(walker).unwrap();
                assert!(!agent.arrived() && !agent.walking(), "{mode:?}: {agent:?}");
                assert_eq!(agent.velocity, Vec3::ZERO);
                assert_eq!(w.scene.world_position(walker), before);
            }
            assert!(w.nav.remove_obstacle(door));
            for _ in 0..50 {
                update(&mut w, 0.1);
            }
            let agent = w.nav.agent(walker).unwrap();
            assert!(agent.arrived() && !agent.walking(), "{mode:?}: {agent:?}");
            assert!(w.scene.world_position(walker).distance(goal) <= 0.31);
        }
    }

    #[test]
    fn unlink_invalidates_a_planned_crossing_and_a_new_link_resumes_it() {
        let mut w = World::new();
        w.nav.set_grid(grid(&["....###...."]));
        let bridge = NavLink { from: p(3.5, 0.5), to: p(7.5, 0.5), bidirectional: true, cost: 1.0 };
        let old = w.nav.add_link(bridge).unwrap();
        let walker = w.spawn_empty();
        let start = p(0.5, 0.5);
        w.scene[walker].transform.position = start;
        assert!(go(&mut w, walker, p(10.5, 0.5), 2.5, 0.2, 0.1, false));
        assert!(w.nav.remove_link(old));
        for _ in 0..100 {
            update(&mut w, 0.05);
        }
        assert_eq!(w.scene.world_position(walker), start);
        assert!(w.nav.take_traversals().is_empty());
        let new = w.nav.add_link(bridge).unwrap();
        for _ in 0..100 {
            update(&mut w, 0.05);
        }
        assert!(w.nav.agent(walker).unwrap().arrived());
        assert_eq!(w.nav.take_traversals(), [Traversal { agent: walker, link: new }]);
    }

    #[test]
    fn a_runtime_link_joins_two_islands_and_reports_the_traversal() {
        let mut w = World::new();
        w.nav.grid = grid(&["....#....."]);
        assert!(w.nav.grid.path(p(0.5, 0.5), p(6.5, 0.5)).is_none());
        let link = w.nav.add_link(NavLink { from: p(3.5, 0.5), to: p(5.5, 0.5), bidirectional: true, cost: 1.0 }).unwrap();
        let a = w.spawn_empty();
        w.scene[a].transform.position = p(0.5, 0.5);
        assert!(go(&mut w, a, p(6.5, 0.5), 2.0, 0.3, 0.1, true));
        assert!(w.nav.agent(a).unwrap().steps().contains(&Step::Link(Some(link))));
        for _ in 0..200 {
            update(&mut w, 1.0 / 60.0);
        }
        let events = w.nav.take_traversals();
        assert!(events.iter().any(|e| e.agent == a && e.link == link), "{events:?}");
        assert!(w.nav.agent(a).unwrap().arrived());
        assert!(w.scene.world_position(a).distance(p(6.5, 0.5)) < 0.2);
        assert!(w.nav.remove_link(link));
        assert!(w.nav.grid.path_with_links(p(0.5, 0.5), p(6.5, 0.5), &[]).is_none());
    }

    #[test]
    fn a_painted_area_changes_the_route_and_its_price() {
        let mut g = grid(&[".......", ".......", "......."]);
        assert_eq!(g.path(p(0.5, 1.5), p(6.5, 1.5)).unwrap(), [p(6.5, 1.5)]);
        g.paint(NavArea { name: "mud".into(), min: Vec3::new(1.0, 0.0, 1.0), max: Vec3::new(6.0, 1.0, 2.0), cost: 50.0 });
        let path = g.path(p(0.5, 1.5), p(6.5, 1.5)).unwrap();
        assert!(path.iter().any(|c| c.z < 1.0 || c.z >= 2.0), "the path stayed in the mud: {path:?}");
        assert_eq!(g.cost(Vec3::new(2.5, 0.0, 1.5)), 50.0);
        assert!(g.price("mud", 0.5));
        assert_eq!(g.cost(Vec3::new(2.5, 0.0, 1.5)), 0.5);
        assert!(!g.price("lava", 2.0));
    }

    #[test]
    fn marks_and_prices_apply_to_the_grid_surface() {
        let mut w = World::new();
        w.nav.grid = grid(&[".....", ".....", "....."]);
        assert!(w.nav.mark("mud", Vec3::new(1.0, -1.0, 0.0), Vec3::new(4.0, 1.0, 3.0)));
        assert_eq!(w.nav.grid.cost(p(2.5, 0.5)), 1.0);
        assert!(w.nav.price("mud", 20.0));
        assert_eq!(w.nav.grid.cost(p(2.5, 0.5)), 20.0);
        assert!(!w.nav.price("lava", 2.0));
    }
}

#[cfg(test)]
mod mesh_tests {
    pub(super) mod inner {
        use super::super::*;

        fn p(x: f32, z: f32) -> Vec3 {
            Vec3::new(x, 0.0, z)
        }

        fn grid(rows: &[&str]) -> NavGrid {
            let columns = rows
                .iter()
                .flat_map(|r| r.bytes())
                .map(|c| match c {
                    b'#' => vec![],
                    b'=' => vec![0.0, 3.0],
                    _ => vec![0.0],
                })
                .collect();
            NavGrid::from_columns(Vec3::ZERO, 1.0, 0.4, (rows[0].len(), rows.len()), columns)
        }

        #[test]
        fn coplanar_rectangles_funnel_around_a_cutout_in_both_directions() {
            let g = grid(&["......", "####..", "......"]);
            let m = NavMesh::from_grid(&g, &[], &[], |_, _| true).unwrap();
            assert_eq!(m.polygons().len(), 3);
            let (a, b) = (p(0.4, 0.5), p(0.6, 2.5));
            for (a, b) in [(a, b), (b, a)] {
                let path = m.path(a, b).unwrap();
                assert_eq!(path.len(), 3, "{path:?}");
                assert_eq!(path[2], b);
                for (from, to) in std::iter::once(a).chain(path.iter().copied()).zip(path.iter().copied()) {
                    for j in 0..=100 {
                        let at = from.lerp(to, j as f32 / 100.0);
                        assert_eq!(m.nearest(at, 0.001), Some(at), "off the surface at {at:?} for {path:?}");
                    }
                }
            }
            assert_eq!(m.path(p(4.5, 0.25), p(5.1, 2.5)).unwrap(), [p(5.1, 2.5)]);
        }

        #[test]
        fn do_not_merge_through_a_thin_wall_or_between_decks() {
            let g = grid(&["===="]);
            let m = NavMesh::from_grid(&g, &[], &[], |a, b| !(a.x < 2.0 && b.x > 2.0 && a.y < 1.0)).unwrap();
            assert_eq!(m.polygons().len(), 3);
            assert!(m.path(p(0.2, 0.5), p(3.5, 0.5)).is_none());
            assert!(m.path(p(0.2, 0.5), p(0.2, 0.5).with_y(3.0)).is_none());
            assert_eq!(m.path(p(0.2, 0.5).with_y(3.0), p(3.5, 0.5).with_y(3.0)).unwrap().len(), 1);
        }

        #[test]
        fn high_cost_area_changes_route_and_a_one_way_link_is_walkable() {
            let g = grid(&[".......", ".......", "......."]);
            let paint = NavArea { name: "mud".into(), min: p(2.0, 1.0), max: p(5.0, 2.0), cost: 40.0 };
            let m = NavMesh::from_grid(&g, &[paint], &[], |_, _| true).unwrap();
            assert_eq!(m.polygons().iter().filter(|&&p| m.area_name(p) == "mud").count(), 1);
            let path = m.path(p(1.0, 1.5), p(6.0, 1.5)).unwrap();
            assert!(path.iter().any(|p| p.z <= 1.0 || p.z >= 2.0), "{path:?}");

            let g = grid(&["..###.."]);
            let (a, b) = (p(1.5, 0.5), p(5.5, 0.5));
            let m = NavMesh::from_grid(&g, &[], &[NavLink { from: a, to: b, bidirectional: false, cost: 1.0 }], |_, _| true).unwrap();
            assert_eq!(m.path(a, b).unwrap(), [a, b]);
            assert!(m.path(b, a).is_none());
            let mut w = World::new();
            w.nav.set_grid(g);
            w.nav.set_mesh(m);
            assert!(w.nav.path(a, b, super::super::NavMode::Grid).is_none());
            let id = w.spawn_empty();
            w.scene[id].transform.position = p(0.6, 0.5);
            assert!(super::super::go(&mut w, id, p(6.4, 0.5), 2.0, 0.2, 0.02, false));
            for _ in 0..240 {
                super::super::update(&mut w, 1.0 / 60.0);
            }
            assert!(w.nav.agent(id).unwrap().arrived());
            assert!(w.scene.world_position(id).distance(p(6.4, 0.5)) < 0.05);
        }

        #[test]
        fn a_carved_link_endpoint_disables_the_link_not_the_carve() {
            let g = grid(&["..###.."]);
            let (a, b) = (p(1.5, 0.5), p(5.5, 0.5));
            let link = NavLink { from: a, to: b, bidirectional: false, cost: 1.0 };
            let bad = NavLink { from: p(-4.0, 0.5), ..link };
            assert!(NavMesh::from_grid(&g, &[], &[bad], |_, _| true).is_err(), "initial bake still validates links");
            let mut mesh = NavMesh::from_grid(&g, &[], &[link], |_, _| true).unwrap();
            assert!(mesh.path(a, b).is_some());
            let span = (Vec3::new(0.0, -1.0, 0.0), Vec3::new(2.0, 1.0, 1.0));
            assert!(mesh.apply_carves(&[span], span));
            assert_eq!(mesh.polygons().len(), 1);
            assert_eq!(mesh.nearest(a, 0.01), None);
            assert!(mesh.path(a, b).is_none());
            assert!(mesh.apply_carves(&[], span));
            assert_eq!(mesh.path(a, b).unwrap(), [a, b]);
            assert!(mesh.path(b, a).is_none());
        }

        #[test]
        fn carving_a_tile_cuts_the_mesh_and_restoring_it_brings_the_route_back() {
            let g = grid(&[".....", ".....", "....."]);
            let mut m = NavMesh::from_grid(&g, &[], &[], |_, _| true).unwrap();
            assert!(m.path(p(0.5, 0.5), p(4.5, 0.5)).is_some());
            let span = (Vec3::new(1.0, -2.0, -1.0), Vec3::new(4.0, 2.0, 4.0));
            assert!(m.apply_carves(&[(Vec3::new(2.0, -1.0, -1.0), Vec3::new(3.0, 1.0, 4.0))], span));
            assert!(m.path(p(0.5, 0.5), p(4.5, 0.5)).is_none(), "the carved column still connects the sides");
            assert!(m.apply_carves(&[], span));
            assert!(m.path(p(0.5, 0.5), p(4.5, 0.5)).is_some());
        }

        #[test]
        fn painting_after_a_bake_changes_the_route() {
            let g = grid(&[".......", ".......", "......."]);
            let mut m = NavMesh::from_grid(&g, &[], &[], |_, _| true).unwrap();
            assert_eq!(m.path(p(0.5, 1.5), p(6.5, 1.5)).unwrap(), [p(6.5, 1.5)]);
            m.paint(NavArea { name: "mud".into(), min: p(1.0, 1.0), max: p(6.0, 2.0), cost: 50.0 });
            let path = m.path(p(0.5, 1.5), p(6.5, 1.5)).unwrap();
            assert!(path.iter().any(|c| c.z <= 1.0 || c.z >= 2.0), "the path stayed in the mud: {path:?}");
            assert!(m.price("mud", 0.5));
            assert!(!m.price("lava", 2.0));
        }
    }
}

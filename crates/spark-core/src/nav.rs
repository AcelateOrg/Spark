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
    let mut grid = NavGrid::unbaked(spec, MAX_CELLS)?;
    let all: Vec<usize> = (0..grid.tile_count().0).collect();
    for (t, tile) in bake_tiles(world, &grid, spec, &all) {
        grid.put_tile(t, tile);
    }
    connect(&grid, &all);
    if grid.is_empty() {
        return Err(NO_FLOOR.into());
    }
    Ok(grid)
}

/// Bakes tiles of `grid` on every core. The physics world has to be in step with the scene.
fn bake_tiles(world: &World, grid: &NavGrid, spec: &NavSpec, tiles: &[usize]) -> Vec<(usize, Tile)> {
    let (physics, sets, scene, terrains) = (&world.physics, &world.instances, &world.scene, &world.terrains);
    let blocks = &world.blocks;
    crate::tasks::map(tiles, 1, |&t| {
        let ([x0, z0], [x1, z1]) = grid.tile_rect(t);
        // Trunks of far plants have no bodies yet, but nobody should plan a way through them.
        let pad = Vec3::new(spec.radius, 0.0, spec.radius);
        let trunks =
            crate::instances::trunks(sets, scene, terrains, Vec3::new(x0, spec.min.y, z0) - pad, Vec3::new(x1, spec.max.y, z1) + pad);
        let tile = spark_nav::bake_tile(
            grid,
            spec,
            t,
            |origin, max_dist| {
                let hit = physics.raycast_with(origin, Vec3::NEG_Y, max_dist, &spec.query)?;
                crate::blocks::build::walkable(blocks, scene, hit.object, hit.point).then_some((hit.point, hit.normal, hit.distance))
            },
            |radius, height, at| {
                trunks.iter().all(|&(p, r, h)| {
                    let apart = Vec3::new(p.x - at.x, 0.0, p.z - at.z).length() >= r + radius;
                    apart || at.y - height * 0.5 >= p.y + h || at.y + height * 0.5 <= p.y
                }) && physics.overlap(Shape::Capsule { radius, height }, at, Quat::IDENTITY, &spec.query).is_empty()
            },
        );
        (t, tile)
    })
}

/// Starts baking a large area tile by tile, the tiles near the camera and the agents first. `speed` is the number of
/// tiles per fixed step; `wait` bakes everything now. Returns the number of tiles.
pub fn bake_world(world: &mut World, spec: &NavSpec, speed: usize, wait: bool) -> Result<usize, String> {
    if !world.physics.has_backend() {
        return Err("nav: there is no physics".into());
    }
    let grid = NavGrid::unbaked(spec, MAX_WORLD_CELLS)?;
    let count = grid.tile_count().0;
    world.nav.set_grid(grid);
    let ground = world.terrains.iter().map(|(id, t)| (id.0, t.stamp())).collect();
    world.nav.baking = Some(Baking { spec: spec.clone(), speed: speed.max(1), waiting: (0..count).collect(), ground });
    if wait {
        crate::physics::sync(world).map_err(|e| format!("nav: {e}"))?;
        while !world.nav.baking.as_ref().is_none_or(|b| b.waiting.is_empty()) {
            bake_more(world, 256);
        }
        if world.nav.grid.is_empty() {
            return Err(NO_FLOOR.into());
        }
    }
    Ok(count)
}

/// Does something for the main surface and for every one with a name.
fn everywhere(world: &mut World, mut act: impl FnMut(&mut World)) {
    for sheet in 0..world.nav.sheets() {
        world.nav.swap(sheet);
        act(world);
        world.nav.swap(sheet);
    }
}

/// Has the tiles that touch a box baked again: something was built or torn down there. Returns their number.
pub fn refresh(world: &mut World, min: Vec3, max: Vec3) -> usize {
    let mut tiles = 0;
    everywhere(world, |w| tiles += refresh_tiles(w, min, max));
    tiles
}

fn refresh_tiles(world: &mut World, min: Vec3, max: Vec3) -> usize {
    let tiles = world.nav.grid.tiles_in([min.x, min.z], [max.x, max.z]);
    let Some(baking) = &mut world.nav.baking else { return 0 };
    baking.waiting.extend(&tiles);
    tiles.len()
}

/// Share of the tiles that are baked, 0..1.
pub fn ready(world: &World) -> f32 {
    match &world.nav.baking {
        Some(b) => 1.0 - b.waiting.len() as f32 / world.nav.grid.tile_count().0.max(1) as f32,
        None if world.nav.grid.is_empty() && world.nav.mesh.is_none() => 0.0,
        None => 1.0,
    }
}

/// Notices sculpted terrain and bakes the tiles whose turn it is.
fn keep_baking(world: &mut World) {
    if world.nav.baking.is_none() {
        return;
    }
    let mut changed = Vec::new();
    for (id, terrain) in world.terrains.iter() {
        let known = world.nav.baking.as_ref().and_then(|b| b.ground.get(&id.0).copied());
        if known == Some(terrain.stamp()) {
            continue;
        }
        let half = terrain.size() * 0.5;
        let (min, max) = known.and_then(|s| terrain.changes_since(s)).unwrap_or((-half, half));
        let place = terrain.object().map_or(crate::Mat4::IDENTITY, |o| world.scene.world_matrix(o));
        let corners =
            [(min.x, min.y), (max.x, min.y), (min.x, max.y), (max.x, max.y)].map(|(x, z)| place.transform_point3(Vec3::new(x, 0.0, z)));
        let (lo, hi) = corners.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
        changed.push((id.0, terrain.stamp(), lo, hi));
    }
    for (id, stamp, min, max) in changed {
        refresh_tiles(world, min, max);
        if let Some(b) = &mut world.nav.baking {
            b.ground.insert(id, stamp);
        }
    }
    let count = world.nav.baking.as_ref().map_or(0, |b| if b.waiting.is_empty() { 0 } else { b.speed });
    if count > 0 {
        bake_more(world, count);
    }
}

/// Works out on every core how the changed tiles hang together, so that the next search need not.
fn connect(grid: &NavGrid, tiles: &[usize]) {
    crate::tasks::map(tiles, 1, |&t| grid.label_tile(t));
    // A new tile also changes the steps out of the tiles around it.
    let around: std::collections::BTreeSet<usize> = tiles
        .iter()
        .flat_map(|&t| {
            let ([x0, z0], [x1, z1]) = grid.tile_rect(t);
            grid.tiles_in([x0 - 0.01, z0 - 0.01], [x1 + 0.01, z1 + 0.01])
        })
        .collect();
    crate::tasks::map(&Vec::from_iter(around), 1, |&t| grid.link_tile(t));
}

fn bake_more(world: &mut World, count: usize) {
    let Some(mut baking) = world.nav.baking.take() else { return };
    let grid = &world.nav.grid;
    let mut eyes = vec![world.scene.camera.position];
    eyes.extend(world.nav.agents.keys().take(64).map(|&id| world.scene.world_position(id)));
    let far = |t: usize| {
        let ([x0, z0], [x1, z1]) = grid.tile_rect(t);
        eyes.iter().map(|e| (e.x - e.x.clamp(x0, x1)).hypot(e.z - e.z.clamp(z0, z1))).fold(f32::INFINITY, f32::min)
    };
    let mut next: Vec<(f32, usize)> = baking.waiting.iter().map(|&t| (far(t), t)).collect();
    let count = count.min(next.len());
    if count < next.len() {
        next.select_nth_unstable_by(count, |a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    }
    let next: Vec<usize> = next[..count].iter().map(|n| n.1).collect();
    let made = bake_tiles(world, grid, &baking.spec, &next);
    let regions = world.nav.carve_regions();
    for (t, tile) in made {
        baking.waiting.remove(&t);
        world.nav.grid.put_tile(t, tile);
        let ([x0, z0], [x1, z1]) = world.nav.grid.tile_rect(t);
        world.nav.grid.apply_carves(&regions, (Vec3::new(x0, 0.0, z0), Vec3::new(x1, 0.0, z1)));
    }
    connect(&world.nav.grid, &next);
    let last = baking.waiting.is_empty();
    world.nav.baking = Some(baking);
    for agent in world.nav.agents.values_mut() {
        // The numbers of places in the rest of a way may be old, and one without a way may have one now.
        if agent.rest.is_some() || (last && !agent.arrived() && !agent.walking()) {
            agent.replan = true;
        }
    }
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
    let before = std::mem::replace(&mut world.nav.carves, wanted);
    // Only around what moved: two obstacles may stand at opposite ends of the world.
    let mut changed = false;
    everywhere(world, |world| {
        let nav = &mut world.nav;
        let regions = nav.carve_regions();
        let span = union_span(carve_span(&regions), carve_span(&nav.grown(before.iter())));
        let now = &nav.carves;
        let moved = before.iter().filter(|o| !now.contains(o)).chain(now.iter().filter(|o| !before.contains(o)));
        for part in nav.grown(moved) {
            changed |= nav.grid.apply_carves(&regions, part);
        }
        changed |= nav.mesh.as_mut().is_some_and(|m| m.apply_carves(&regions, span));
    });
    if changed {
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
    if mode.is_mesh() && (obj.body2d.is_some() || obj.body.as_ref().is_some_and(|b| b.kind != crate::BodyKind::Kinematic)) {
        return false;
    }
    let from = feet(world, id);
    match world.nav.plan(from, target, mode) {
        Some(Route { path, steps, rest }) => {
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
                    rest,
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
    let route = nav.plan(here, agent.target, agent.mode);
    agent.replan = false;
    agent.next = 0;
    agent.arrived = route.as_ref().is_some_and(|r| r.path.is_empty() && r.rest.is_none());
    Route { path: agent.path, steps: agent.steps, rest: agent.rest } = route.unwrap_or_default();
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
    everywhere(world, keep_baking);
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
        // Walk out the next part of a long way before the last corner of this one is reached.
        while a.next + 1 >= a.path.len()
            && let Some(rest) = a.rest.take()
        {
            let Some(more) = world.nav.extend(&rest, a.target, a.mode) else {
                replan(&world.nav, a, here);
                break;
            };
            a.path.drain(..a.next);
            a.steps.drain(..a.next);
            a.next = 0;
            a.path.extend(more.path);
            a.steps.extend(more.steps);
            a.rest = more.rest;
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

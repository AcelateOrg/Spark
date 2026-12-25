//! Bones that follow bones and objects, bones that swing, and cuts between clips that keep the speed of the body.

use glam::{Affine3A, Mat4, Quat, Vec3};

use super::{NOT_A_MODEL, NodePose, attach, turn};
use crate::scene::{ObjectId, Scene};
use crate::world::World;
use spark_anim::animation::Instance;
use spark_anim::bones::{BoneConstraint, BoneRule, BoundConstraint, Inertia, MAX_SPRING_BONES, SpringBones, SpringChain};
use spark_anim::bones::{SpringJoint, SpringPose, check, twist};
use spark_import::model::ModelData;

/// Place of a node in the rest pose, relative to the model.
fn rest(model: &ModelData, node: usize) -> Affine3A {
    let mut at = Some(node);
    let mut place = Affine3A::IDENTITY;
    for _ in 0..model.nodes.len() {
        let Some(n) = at.map(|i| &model.nodes[i]) else { break };
        place = Affine3A::from_scale_rotation_translation(n.scale, n.rotation, n.translation) * place;
        at = n.parent;
    }
    place
}

fn find(model: &ModelData, name: &str) -> Result<usize, String> {
    model.nodes.iter().position(|n| n.name == name).ok_or_else(|| format!("the model has no bone '{name}'"))
}

/// Replaces the swinging bones of an instance. A chain that was there goes on from where it is.
pub fn set_springs(world: &mut World, root: ObjectId, springs: &[SpringBones]) -> Result<(), String> {
    check(springs, &[])?;
    attach(world, root);
    let inst = world.animator.instances.get_mut(&root).ok_or(NOT_A_MODEL)?;
    let model = world.assets.model(inst.model).ok_or("the model was unloaded")?;
    let mut chains = Vec::with_capacity(springs.len());
    // One without a bone yet does nothing.
    for spec in springs.iter().filter(|s| !s.bone.is_empty()) {
        let mut joints = Vec::new();
        let mut stack = vec![find(model, &spec.bone)?];
        while let Some(node) = stack.pop() {
            let n = &model.nodes[node];
            // The last bone is as long as the one before it.
            let tail = n.children.first().map_or(n.rotation.inverse() * n.translation, |&c| model.nodes[c].translation);
            let old = inst.springs.iter().flat_map(|c| &c.joints).find(|j| j.node == node);
            let (state, head) = old.map_or((None, Vec3::ZERO), |j| (j.state, j.head));
            joints.push(SpringJoint { node, tail, state, head });
            stack.extend(n.children.iter().rev());
            if joints.len() > MAX_SPRING_BONES {
                return Err(format!("the springs of '{}' have more than {MAX_SPRING_BONES} bones", spec.bone));
            }
        }
        let balls = spec
            .balls
            .iter()
            .filter(|b| !b.bone.is_empty())
            .map(|b| Ok((find(model, &b.bone)?, b.offset, b.radius)))
            .collect::<Result<_, String>>()?;
        chains.push(SpringChain { joints, balls, spec: spec.clone() });
    }
    // Bones that no longer swing go back to where the clips have them.
    let freed: Vec<usize> = inst.springs.iter().flat_map(|c| c.joints.iter().map(|j| j.node)).collect();
    inst.restore_nodes.extend(freed);
    inst.springs = chains;
    inst.skinned_once = false;
    Ok(())
}

/// Replaces the constraints of an instance. They work in the order of the list.
pub fn set_constraints(world: &mut World, root: ObjectId, constraints: &[BoneConstraint]) -> Result<(), String> {
    check(&[], constraints)?;
    attach(world, root);
    let inst = world.animator.instances.get(&root).ok_or(NOT_A_MODEL)?;
    let model = world.assets.model(inst.model).ok_or("the model was unloaded")?;
    let mut bound = Vec::with_capacity(constraints.len());
    for c in constraints.iter().filter(|c| !c.bone.is_empty() && !c.source.is_empty()) {
        let node = find(model, &c.bone)?;
        let own = rest(model, node);
        let (source, offset) = match find(model, &c.source) {
            Ok(bone) => (inst.nodes[bone], rest(model, bone).inverse() * own),
            Err(_) => {
                let id =
                    world.scene.find(&c.source).ok_or_else(|| format!("'{}' is neither a bone of the model nor an object", c.source))?;
                let frame = world.scene.world_matrix(id).inverse() * world.scene.world_matrix(root);
                (id, Affine3A::from_mat4(frame) * own)
            }
        };
        bound.push(BoundConstraint { spec: c.clone(), node, source, offset });
    }
    if let Some(inst) = world.animator.instances.get_mut(&root) {
        let freed: Vec<usize> = inst.constraints.iter().map(|c| c.node).collect();
        inst.restore_nodes.extend(freed);
        inst.constraints = bound;
        inst.skinned_once = false;
    }
    Ok(())
}

/// Moves a bone to a place in the world.
fn put(scene: &mut Scene, id: ObjectId, place: Mat4) {
    let parent = scene.get(id).and_then(|o| o.parent()).map_or(Mat4::IDENTITY, |p| scene.world_matrix(p));
    let (scale, rotation, position) = (parent.inverse() * place).to_scale_rotation_translation();
    if !(scale.is_finite() && rotation.is_finite() && position.is_finite()) {
        return;
    }
    if let Some(t) = scene.transform_mut(id) {
        (t.position, t.rotation, t.scale) = (position, rotation.normalize(), scale);
    }
}

pub(super) fn constrain(world: &mut World, root: ObjectId, nodes: &[ObjectId]) {
    let Some(inst) = world.animator.instances.get_mut(&root).filter(|i| !i.constraints.is_empty()) else { return };
    let constraints = std::mem::take(&mut inst.constraints);
    for c in &constraints {
        let (id, weight) = (nodes[c.node], c.spec.weight);
        if weight <= 0.0 || !world.scene.contains(id) || !world.scene.contains(c.source) {
            continue;
        }
        let mut source = world.scene.world_matrix(c.source);
        if c.spec.keep_offset {
            source *= Mat4::from(c.offset);
        }
        let own = world.scene.world_matrix(id);
        let (scale, rotation, position) = own.to_scale_rotation_translation();
        let (to_scale, to_rotation, to_position) = source.to_scale_rotation_translation();
        let mixed = |place: bool, turn: bool, size: bool| {
            Mat4::from_scale_rotation_translation(
                if size { scale.lerp(to_scale, weight) } else { scale },
                if turn { rotation.slerp(to_rotation, weight) } else { rotation },
                if place { position.lerp(to_position, weight) } else { position },
            )
        };
        match c.spec.rule {
            BoneRule::Copy => put(&mut world.scene, id, mixed(true, true, false)),
            BoneRule::CopyPosition => put(&mut world.scene, id, mixed(true, false, false)),
            BoneRule::CopyRotation => put(&mut world.scene, id, mixed(false, true, false)),
            BoneRule::CopyScale => put(&mut world.scene, id, mixed(false, false, true)),
            BoneRule::Aim { axis, limit } => {
                let q = super::solve_look_at(position, own.transform_vector3(axis), to_position, limit, weight);
                turn(world, id, q);
            }
            BoneRule::Twist { axis } => {
                // What the clips turned the source by, away from its rest pose.
                let bind = |world: &World| {
                    let inst = world.animator.instances.get(&root)?;
                    let node = nodes.iter().position(|&n| n == c.source)?;
                    Some(world.assets.model(inst.model)?.nodes[node].rotation)
                };
                let now = world.scene.get(c.source).map_or(Quat::IDENTITY, |o| o.transform.rotation);
                let turned = bind(world).unwrap_or(Quat::IDENTITY).inverse() * now;
                let part = Quat::IDENTITY.slerp(twist(turned, axis.normalize_or(Vec3::Y)), weight);
                if let Some(t) = world.scene.transform_mut(id) {
                    t.rotation = (t.rotation * part).normalize();
                }
            }
        }
    }
    if let Some(inst) = world.animator.instances.get_mut(&root) {
        inst.constraints = constraints;
    }
}

pub(super) fn swing(world: &mut World, root: ObjectId, nodes: &[ObjectId], dt: f32) {
    let Some(inst) = world.animator.instances.get_mut(&root).filter(|i| !i.springs.is_empty()) else { return };
    let mut chains = std::mem::take(&mut inst.springs);
    for chain in &mut chains {
        let place = |&(node, offset, radius): &(usize, Vec3, f32)| {
            let m = world.scene.world_matrix(nodes[node]);
            (m.transform_point3(offset), radius * m.x_axis.truncate().length())
        };
        let balls: Vec<(Vec3, f32)> = chain.balls.iter().map(place).collect();
        for joint in &mut chain.joints {
            let id = nodes[joint.node];
            if !world.scene.contains(id) {
                continue;
            }
            let m = world.scene.world_matrix(id);
            let pose = SpringPose { head: m.w_axis.truncate(), rest: m.transform_point3(joint.tail) };
            let q = joint.swing(&chain.spec, &pose, &balls, dt);
            if q != Quat::IDENTITY {
                turn(world, id, q);
            }
        }
    }
    if let Some(inst) = world.animator.instances.get_mut(&root) {
        inst.springs = chains;
    }
}

/// Moves the ends of the springs with the origin of the world.
pub(crate) fn shift(world: &mut World, by: Vec3) {
    for joint in world.animator.instances.values_mut().flat_map(|i| &mut i.springs).flat_map(|c| &mut c.joints) {
        joint.head += by;
        if let Some((at, _)) = &mut joint.state {
            *at += by;
        }
    }
}

/// Remembers the pose on screen and its speeds before the clips change.
pub(super) fn keep_motion(scene: &Scene, inst: &mut Instance, duration: f32) {
    if !(duration > 0.0 && duration.is_finite()) || !inst.skinned_once {
        return;
    }
    let dt = inst.pose_dt;
    let bone = |(i, &id): (usize, &ObjectId)| {
        let t = scene.get(id).map(|o| &o.transform)?;
        let (mut v, mut w) = (Vec3::ZERO, Vec3::ZERO);
        if let Some(&(p, q, _)) = inst.previous_pose.get(&i).filter(|_| dt > 0.0) {
            v = (t.position - p) / dt;
            let turned = t.rotation * q.inverse();
            w = (if turned.w < 0.0 { -turned } else { turned }).to_scaled_axis() / dt;
        }
        Some((t.position, t.rotation, v, w))
    };
    let from = inst.nodes.iter().enumerate().map(|n| bone(n).unwrap_or_default()).collect();
    inst.inertia = Some(Inertia { from, offsets: Vec::new(), elapsed: 0.0, duration });
}

/// Adds what is left of the old pose to a new one. `None` when nothing is left.
pub(super) fn flow(scene: &Scene, nodes: &[ObjectId], mut inertia: Inertia, pose: &mut [Option<NodePose>], dt: f32) -> Option<Inertia> {
    inertia.elapsed += dt;
    let current = |i: usize, pose: &[Option<NodePose>]| {
        pose[i].or_else(|| scene.get(nodes[i]).map(|o| (o.transform.position, o.transform.rotation, o.transform.scale)))
    };
    if inertia.offsets.is_empty() {
        let new = (0..nodes.len()).map(|i| current(i, pose).map_or((Vec3::ZERO, Quat::IDENTITY), |p| (p.0, p.1)));
        inertia.settle(new);
    }
    for (i, slot) in pose.iter_mut().enumerate() {
        // A bone the new clip does not move flows back to the rest pose, which `sample_pose` gives it.
        if let Some(p) = slot {
            (p.0, p.1) = inertia.apply(i, (p.0, p.1));
        }
    }
    (inertia.elapsed < inertia.duration).then_some(inertia)
}

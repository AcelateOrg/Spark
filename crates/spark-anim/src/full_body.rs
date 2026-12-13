//! Shared-chain IK. Resolve a tree once; solve rotations of the current pose, never bone lengths.
//! Every joint minimizes the combined error of its descendants, so the last hand cannot overwrite the first.

use std::collections::BTreeMap;

use glam::{Quat, Vec3};
use spark_import::model::ModelData;

pub const MAX_TARGETS: usize = 16;
const MAX_BONES: usize = 128;
pub const MAX_ITERATIONS: usize = 24;

#[derive(Clone, Copy, Debug)]
pub struct BodyTarget {
    pub bone: usize,
    pub target: Vec3,
    pub weight: f32,
}

#[derive(Clone, Debug)]
pub struct FullBodyIk {
    pub root: usize,
    pub targets: Vec<BodyTarget>,
    /// Maximum translation of the skeleton root (world units), not the game object.
    pub max_shift: f32,
    /// Maximum angular departure of each joint from this frame's input pose, in radians.
    pub limit: f32,
    pub iterations: usize,
}

impl Default for FullBodyIk {
    fn default() -> Self {
        Self { root: 0, targets: Vec::new(), max_shift: 0.0, limit: std::f32::consts::PI, iterations: 12 }
    }
}

#[derive(Clone, Debug)]
struct Joint {
    bone: usize,
    parent: Option<usize>,
    /// Which goals would move if we rotated this bone.
    tips: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct BodyRig {
    joints: Vec<Joint>,
    targets: Vec<BodyTarget>,
    max_shift: f32,
    limit: f32,
    iterations: usize,
}

/// Turns relative to the input pose's world axes. Apply children before parents, then the root offset.
pub struct BodyPose {
    pub turns: Vec<Quat>,
    pub offset: Vec3,
}

impl BodyRig {
    pub fn build(model: &ModelData, mut spec: FullBodyIk) -> Result<Self, String> {
        if spec.root >= model.nodes.len() || !(1..=MAX_TARGETS).contains(&spec.targets.len()) {
            return Err(format!("expected a root and 1..{MAX_TARGETS} targets"));
        }
        if !(1..=MAX_ITERATIONS).contains(&spec.iterations)
            || !(0.0..=std::f32::consts::PI).contains(&spec.limit)
            || !(spec.max_shift.is_finite() && spec.max_shift >= 0.0)
        {
            return Err(format!("expected iterations in 1..{MAX_ITERATIONS}, limit in 0..pi, and nonnegative max_shift"));
        }
        spec.targets.sort_by_key(|target| target.bone);
        let mut joints = Vec::<Joint>::new();
        let mut indexes = BTreeMap::new();
        let mut last = None;
        for (i, target) in spec.targets.iter_mut().enumerate() {
            if target.bone == spec.root || last == Some(target.bone) || !target.target.is_finite() || !(0.0..=1.0).contains(&target.weight)
            {
                return Err("expected distinct descendant bones, finite targets and weights in 0..1".into());
            }
            last = Some(target.bone);
            let mut path = vec![target.bone];
            let mut bone = target.bone;
            while bone != spec.root {
                bone = model.nodes.get(bone).and_then(|n| n.parent).ok_or("target is not a descendant of the IK root")?;
                if path.len() >= MAX_BONES {
                    return Err("full body IK chain is too long or cyclic".into());
                }
                path.push(bone);
            }
            let mut parent = None;
            for bone in path.into_iter().rev() {
                let index = *indexes.entry(bone).or_insert_with(|| {
                    joints.push(Joint { bone, parent, tips: Vec::new() });
                    joints.len() - 1
                });
                if joints.len() > MAX_BONES {
                    return Err(format!("full body IK can use at most {MAX_BONES} bones"));
                }
                if bone != target.bone && target.weight > 0.0 {
                    joints[index].tips.push(i);
                }
                parent = Some(index);
            }
            target.bone = indexes[&target.bone];
        }
        Ok(Self { joints, targets: spec.targets, max_shift: spec.max_shift, limit: spec.limit, iterations: spec.iterations })
    }

    pub fn bones(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.joints.iter().map(|j| j.bone)
    }

    pub fn driven(&self) -> impl Iterator<Item = usize> + '_ {
        self.joints.iter().filter(|j| !j.tips.is_empty()).map(|j| j.bone)
    }

    /// The input is the world position of each bone in `bones()` order after clips, layers and limb IK.
    pub fn solve(&self, input: &[Vec3]) -> Option<BodyPose> {
        if input.len() != self.joints.len() || input.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let total: f32 = self.targets.iter().map(|t| t.weight).sum();
        if total <= 0.0 {
            return None;
        }
        let goals: Vec<_> = self.targets.iter().map(|t| input[t.bone].lerp(t.target, t.weight)).collect();
        let mut turns = vec![Quat::IDENTITY; input.len()];
        let mut cumulative = turns.clone();
        let mut points = input.to_vec();
        let mut tips: Vec<_> = self.targets.iter().map(|t| input[t.bone]).collect();
        let mut offset = Vec3::ZERO;
        let mut best = BodyPose { turns: turns.clone(), offset };
        let error =
            |tips: &[Vec3]| self.targets.iter().enumerate().map(|(i, t)| t.weight * tips[i].distance_squared(goals[i])).sum::<f32>();
        let mut best_error = error(&tips);
        for pass in 0..self.iterations {
            if best_error < 1e-8 * total {
                break;
            }
            // Forward kinematics from the original bones, not from already rotated lengths.
            for (i, joint) in self.joints.iter().enumerate() {
                if let Some(p) = joint.parent {
                    points[i] = points[p] + cumulative[p] * (input[i] - input[p]);
                    cumulative[i] = (cumulative[p] * turns[i]).normalize();
                } else {
                    points[i] = input[i] + offset;
                    cumulative[i] = turns[i];
                }
            }
            for (tip, t) in tips.iter_mut().zip(&self.targets) {
                *tip = points[t.bone];
            }
            // Reverse sweep: the next pivot is always an ancestor or in an unaffected branch.
            for (i, joint) in self.joints.iter().enumerate().rev() {
                if joint.tips.is_empty() || self.limit == 0.0 {
                    continue;
                }
                let pivot = points[i];
                let mut cross = Vec3::ZERO;
                for &k in &joint.tips {
                    cross += (tips[k] - pivot).cross(goals[k] - pivot) * self.targets[k].weight;
                }
                let rotation = if let Some(axis) = cross.try_normalize() {
                    let mut cosine = 0.0;
                    for &k in &joint.tips {
                        let (u, v) = (tips[k] - pivot, goals[k] - pivot);
                        cosine += (u.dot(v) - u.dot(axis) * v.dot(axis)) * self.targets[k].weight;
                    }
                    Quat::from_axis_angle(axis, cross.length().atan2(cosine).min(1.0))
                } else if joint.tips.len() == 1 {
                    let k = joint.tips[0];
                    let (u, v) = (tips[k] - pivot, goals[k] - pivot);
                    let Some(dir) = u.try_normalize() else { continue };
                    if u.dot(v) < 0.0 {
                        Quat::from_axis_angle(dir.any_orthonormal_vector(), 1.0)
                    } else if pass == 0 && joint.parent.is_some() && v.length() + 1e-4 < u.length() {
                        // Give a fully extended limb a deterministic bend toward an inward target.
                        Quat::from_axis_angle(dir.any_orthonormal_vector(), 0.15)
                    } else {
                        continue;
                    }
                } else if let Some(axis) = self.half_turn_axis(joint, pivot, &tips, &goals) {
                    // At exactly 180 degrees the cross products vanish even for a reachable
                    // rotation. Take one bounded step, then resume the usual reverse sweep.
                    Quat::from_axis_angle(axis, 1.0)
                } else {
                    continue;
                };
                let parent = joint.parent.map_or(Quat::IDENTITY, |p| cumulative[p]);
                let candidate = (parent.inverse() * rotation * parent * turns[i]).normalize();
                if !candidate.is_finite() {
                    continue;
                }
                let (axis, angle) = (if candidate.w < 0.0 { -candidate } else { candidate }).to_axis_angle();
                let next = if angle > self.limit { Quat::from_axis_angle(axis, self.limit) } else { candidate };
                let applied = parent * next * turns[i].inverse() * parent.inverse();
                turns[i] = next;
                for &k in &joint.tips {
                    tips[k] = pivot + applied * (tips[k] - pivot);
                }
            }
            if self.max_shift > 0.0 {
                let mut correction = Vec3::ZERO;
                for (i, target) in self.targets.iter().enumerate() {
                    correction += (goals[i] - tips[i]) * target.weight;
                }
                let next = (offset + correction / total).clamp_length_max(self.max_shift);
                for tip in &mut tips {
                    *tip += next - offset;
                }
                offset = next;
            }
            let score = error(&tips);
            if score < best_error {
                best_error = score;
                best.turns.clone_from(&turns);
                best.offset = offset;
            }
        }
        Some(best)
    }

    /// For a half turn, each tip's displacement is perpendicular to the rotation axis.
    /// Two independent displacements therefore determine it. A fixed tip (or the
    /// midpoint of a moving one) gives the axis when all displacements are parallel.
    fn half_turn_axis(&self, joint: &Joint, pivot: Vec3, tips: &[Vec3], goals: &[Vec3]) -> Option<Vec3> {
        let first = joint.tips.iter().find_map(|&k| (tips[k] - goals[k]).try_normalize())?;
        let normal = joint.tips.iter().find_map(|&k| first.cross(tips[k] - goals[k]).try_normalize());
        let fixed = joint.tips.iter().find_map(|&k| (tips[k] + goals[k] - 2.0 * pivot).try_normalize());
        for axis in [normal, fixed, Some(first.any_orthonormal_vector())].into_iter().flatten() {
            // With zero total torque, a turn only improves the pose if the projected
            // vectors point against one another. Do not disturb a stationary optimum.
            let gain: f32 = joint
                .tips
                .iter()
                .map(|&k| {
                    let (u, v) = (tips[k] - pivot, goals[k] - pivot);
                    (u.dot(axis) * v.dot(axis) - u.dot(v)) * self.targets[k].weight
                })
                .sum();
            if gain > 0.0 {
                return Some(axis);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opposite_targets_share_one_half_turn_instead_of_stalling_at_zero_torque() {
        // The two direct children of the demo rig's root (foot.L and spine).
        let bones = [Vec3::ZERO, Vec3::X * 0.2, Vec3::Y];
        let rig = BodyRig {
            joints: vec![
                Joint { bone: 0, parent: None, tips: vec![0, 1] },
                Joint { bone: 1, parent: Some(0), tips: vec![] },
                Joint { bone: 2, parent: Some(0), tips: vec![] },
            ],
            targets: vec![BodyTarget { bone: 1, target: -bones[1], weight: 1.0 }, BodyTarget { bone: 2, target: -bones[2], weight: 1.0 }],
            max_shift: 0.0,
            limit: std::f32::consts::PI,
            iterations: 12,
        };
        let pose = rig.solve(&bones).unwrap();
        assert_eq!(pose.offset, Vec3::ZERO);
        for &tip in &bones[1..] {
            assert!((pose.turns[0] * tip).distance(-tip) < 0.001);
        }
    }
}

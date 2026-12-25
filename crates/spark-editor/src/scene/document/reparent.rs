//! Moving a group is one document command. A drag preview must predict the
//! same answer as the committed edit, without editing the document itself.

use engine::{Command, EulerRot, Mat4, NodeId, Quat};
use spark_reflect::Value;
use std::collections::HashSet;

use super::{PrefabRole, SceneDocument};
use crate::i18n::{t, tf};

/// Check the basis before asking glam for a quaternion. Inverting a rotated,
/// non-uniform scale can create a shear: a finite decomposition isn't proof
/// that the editable position, rotation and scale can reproduce the matrix.
fn local_fields(parent: Mat4, inverse: Mat4, world: Mat4) -> Result<[Value; 3], &'static str> {
    let local = inverse * world;
    let singular = "hierarchy.move_singular";
    let shear = "hierarchy.move_shear";
    if !local.is_finite() || !local.determinant().is_normal() {
        return Err(singular);
    }
    let unit = |v: engine::Vec3| v.try_normalize().ok_or(singular);
    let x = unit(local.x_axis.truncate())?;
    let y = unit(local.y_axis.truncate())?;
    let z = unit(local.z_axis.truncate())?;
    if x.dot(y).abs().max(y.dot(z).abs()).max(x.dot(z).abs()) > 1e-5 {
        return Err(shear);
    }
    let (scale, rotation, position) = local.to_scale_rotation_translation();
    if !scale.is_finite() || !rotation.is_finite() || !rotation.length_squared().is_normal() {
        return Err(singular);
    }
    // Validate the actual Y-X-Z degree fields, including file precision,
    // rather than comparing to an unpersistable intermediate quaternion.
    let (yaw, pitch, roll) = rotation.normalize().to_euler(EulerRot::YXZ);
    let angles = [pitch, yaw, roll].map(|a| engine::doc::round_degrees(a.to_degrees()));
    let [x, y, z] = angles.map(f32::to_radians);
    let rebuilt = parent * Mat4::from_scale_rotation_translation(scale, Quat::from_euler(EulerRot::YXZ, y, x, z), position);
    if !rebuilt.is_finite()
        || !rebuilt.to_cols_array().into_iter().zip(world.to_cols_array()).all(|(a, b)| (a - b).abs() <= 1e-4 + 8. * f32::EPSILON * b.abs())
    {
        return Err(shear);
    }
    Ok([Value::Vec3(position.to_array()), Value::Vec3(angles), Value::Vec3(scale.to_array())])
}

impl SceneDocument {
    /// The inspector can repair local scale, but a world-space drag needs a
    /// reliable inverse before any member of the selection is changed.
    pub(in crate::scene) fn checked_parent_inverse(&self, id: &NodeId, matrix: Mat4) -> Result<Mat4, String> {
        let singular = || tf("hierarchy.move_singular", &[("name", &self.display_name(id))]);
        if !matrix.is_finite() || !matrix.determinant().is_normal() {
            return Err(singular());
        }
        let inverse = matrix.inverse();
        if !inverse.is_finite() {
            return Err(singular());
        }
        Ok(inverse)
    }

    /// Move the top-level nodes as one undoable unit, preserving world pose.
    /// The requested sibling index excludes the entire group being moved.
    pub fn reparent(&mut self, ids: &[NodeId], parent: Option<&NodeId>, index: Option<usize>) -> Result<(), String> {
        let commands = self.plan_move(ids, parent, index)?;
        if !commands.is_empty() {
            self.apply(Command::Batch(commands))?;
        }
        Ok(())
    }

    pub(in crate::scene) fn move_error(&self, ids: &[NodeId], parent: Option<&NodeId>) -> Option<String> {
        self.plan_move(ids, parent, None).err()
    }

    pub(super) fn plan_move(&self, ids: &[NodeId], parent: Option<&NodeId>, index: Option<usize>) -> Result<Vec<Command>, String> {
        if ids.iter().any(|id| self.object(id).is_none()) {
            return Err(t("hierarchy.selection_changed").into());
        }
        let tops = self.top_level(ids);
        let moving: HashSet<_> = tops.iter().collect();
        if moving.len() != tops.len() {
            return Err(t("hierarchy.selection_changed").into());
        }
        // A node of a prefab may move inside its instance; outside of it a scene file cannot name it.
        let inside = |id: &&NodeId| match (self.prefab_role(id), parent.and_then(|p| self.prefab_role(p).map(|role| (p, role)))) {
            (Some(PrefabRole::Member(root)), Some((p, PrefabRole::Root(_)))) => root == *p,
            (Some(PrefabRole::Member(root)), Some((_, PrefabRole::Member(other)))) => root == other,
            _ => false,
        };
        if let Some(e) = tops.iter().filter(|id| !inside(id)).find_map(|id| self.member_error(id, "move")) {
            return Err(e);
        }
        let mut ancestor = parent.cloned();
        while let Some(p) = ancestor {
            if moving.contains(&p) {
                return Err(t("hierarchy.move_cycle").into());
            }
            ancestor = self.parent(&p);
        }
        let matrix = match parent {
            Some(p) => self.world.scene.world_matrix(self.object(p).ok_or(t("hierarchy.selection_changed"))?),
            None => Mat4::IDENTITY,
        };
        // Commands execute sequentially, so selected siblings still waiting
        // before the insertion point must count until their own turn.
        let mut insertion = index.map(|at| {
            let siblings = parent.map_or_else(|| self.roots(), |id| self.children(id));
            let mut retained = 0;
            let mut waiting = HashSet::new();
            for id in siblings {
                if moving.contains(&id) {
                    waiting.insert(id);
                } else if retained == at {
                    break;
                } else {
                    retained += 1;
                }
            }
            (retained, waiting)
        });
        let mut commands = Vec::new();
        let mut inverse = None;
        for (n, id) in tops.iter().enumerate() {
            let same = self.parent(id).as_ref() == parent;
            if same && insertion.is_none() {
                continue;
            }
            let at = insertion.as_mut().map(|(retained, waiting)| {
                waiting.remove(id);
                *retained + n + waiting.len()
            });
            commands.push(Command::Reparent { node: id.clone(), parent: parent.cloned(), index: at });
            if same {
                continue;
            }
            let inverse = match inverse {
                Some(known) => known,
                None => *inverse.insert(self.checked_parent_inverse(id, matrix)?),
            };
            let world = self.world.scene.world_matrix(self.object(id).ok_or(t("hierarchy.selection_changed"))?);
            let fields = local_fields(matrix, inverse, world).map_err(|why| tf(why, &[("name", &self.display_name(id))]))?;
            for (path, value) in ["transform.position", "transform.rotation", "transform.scale"].into_iter().zip(fields) {
                commands.push(Command::SetProperty { node: id.clone(), path: path.into(), value });
            }
        }
        Ok(commands)
    }
}

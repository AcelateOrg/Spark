//! Ray picking against rendered meshes (no physics colliders needed).

use crate::scene::ObjectId;
use crate::world::World;
use glam::Vec3;

/// Result of [`World::pick`].
#[derive(Clone, Copy, Debug)]
pub struct PickHit {
    pub object: ObjectId,
    pub point: Vec3,
    /// World-space surface normal facing the ray origin.
    pub normal: Vec3,
    pub distance: f32,
}

fn ray_box(o: Vec3, inv_d: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let t1 = (min - o) * inv_d;
    let t2 = (max - o) * inv_d;
    let tmin = t1.min(t2).max_element();
    let tmax = t1.max(t2).min_element();
    if tmax >= tmin.max(0.0) && tmax.is_finite() { Some(tmin.max(0.0)) } else { None }
}

/// Two-sided Möller–Trumbore. Returns `t` along the (unnormalized) ray.
fn ray_tri(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t >= 0.0).then_some(t)
}

impl World {
    fn under(&self, id: ObjectId, root: ObjectId) -> bool {
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(c) = cur {
            if c == root {
                return true;
            }
            cur = self.scene.get(c).and_then(|o| o.parent);
            depth += 1;
            if depth > self.scene.capacity() {
                break;
            }
        }
        false
    }

    // Keep scene.objects() strict: player helpers, a script-created terrain and even an unrelated
    // transient child of a terrain owner are not authored surfaces. Only follow registered chunks.
    fn terrain_pick_parts(&self) -> impl Iterator<Item = (ObjectId, ObjectId, &crate::scene::Object)> {
        self.terrains
            .iter()
            .filter_map(move |(id, terrain)| {
                let root = terrain.object()?;
                let helper = self.scene.get(root)?;
                let owner = helper.parent()?;
                let authored = self.scene.get(owner)?;
                (helper.is_transient()
                    && helper.terrain() == Some(id)
                    && !authored.is_transient()
                    && authored.terrain_spec.is_some()
                    && self.terrain_for_object(owner) == Some(id))
                .then_some((id, terrain, root, owner))
            })
            .flat_map(move |(id, terrain, root, owner)| {
                terrain.chunk_objects().filter_map(move |part| {
                    let o = self.scene.get(part)?;
                    (o.is_transient() && o.parent() == Some(root) && o.terrain() == Some(id)).then_some((part, owner, o))
                })
            })
    }

    /// Casts a ray against visible meshes. An authored terrain hit identifies its owner, never a chunk.
    /// `ignore` skips that object and all its children (e.g. the player's own model).
    pub fn pick(&self, origin: Vec3, dir: Vec3, max: f32, ignore: Option<ObjectId>) -> Option<PickHit> {
        self.pick_from_view(origin, origin, dir, max, ignore)
    }

    /// Like [`Self::pick`], but select terrain LOD from the rendering camera's world-space position
    /// `eye`, not the ray's near-plane `origin`. These differ for screen rays, especially orthographic
    /// views. Hit distance and the `max` limit are still measured from `origin`.
    pub fn pick_from_view(&self, eye: Vec3, origin: Vec3, dir: Vec3, max: f32, ignore: Option<ObjectId>) -> Option<PickHit> {
        let d = dir.normalize_or_zero();
        if d == Vec3::ZERO || max.is_nan() || max <= 0.0 {
            return None;
        }
        let inv_d = d.recip();
        let mut cands = Vec::new();
        // World matrices + visibility of everything in one O(n) pass.
        let (mut mats, mut vis) = (Vec::new(), Vec::new());
        self.scene.compute_world_transforms(1.0, &mut mats, &mut vis);
        let nodes = self.scene.objects().map(|(id, o)| (id, id, o));
        for (id, owner, o) in nodes.chain(self.terrain_pick_parts()) {
            if o.mesh.is_none() || !vis[id.index() as usize] {
                continue;
            }
            if let Some(ig) = ignore
                && self.under(id, ig)
            {
                continue;
            }
            let b = o.local_bounds().transform(&mats[id.index() as usize]);
            if b.is_empty() {
                continue;
            }
            // Pad flat boxes (planes) slightly so the slab test stays robust.
            let pad = Vec3::splat(1e-4);
            if let Some(t) = ray_box(origin, inv_d, b.min - pad, b.max + pad)
                && t <= max
            {
                cands.push((t, id, owner));
            }
        }
        cands.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut best: Option<PickHit> = None;
        for (tbox, id, owner) in cands {
            let limit = best.map_or(max, |h| h.distance);
            if tbox > limit {
                break;
            }
            let o = &self.scene[id];
            let m = mats[id.index() as usize];
            // Match the rendered chunk's transformed bounds centre, not the terrain pivot. Preserve
            // ordinary mesh and GPU-skin picking exactly as before.
            let selected = if owner != id {
                let center = m.transform_point3(o.local_bounds().center());
                o.mesh_at(center.distance(eye))
                    .filter(|&mesh| self.assets.mesh(mesh).is_some_and(|m| !m.indices.is_empty() && !m.vertices.is_empty()))
                    .or(o.mesh)
            } else {
                o.mesh
            };
            let Some(mesh_id) = selected else { continue };
            let Some(mesh) = self.assets.mesh(mesh_id) else { continue };
            let gpu_skin = self.animator.gpu_job(id).filter(|job| job.mesh == mesh_id).and_then(|job| {
                let prim = self.assets.model(job.model)?.meshes.get(job.mesh_index)?.get(job.primitive)?;
                Some((job, self.assets.mesh(prim.mesh)?, prim.skin.as_ref()?))
            });
            if m.determinant().abs() < 1e-12 {
                continue;
            }
            let inv = m.inverse();
            let lo = inv.transform_point3(origin);
            let ld = inv.transform_vector3(d);
            let mut local_best: Option<(f32, Vec3)> = None;
            let pos = |i: u32| {
                if let Some((job, source, skin)) = gpu_skin {
                    let vertex = source.vertices.get(i as usize)?;
                    let joints = skin.joints.get(i as usize)?;
                    let weights = skin.weights.get(i as usize)?;
                    let point = Vec3::from(vertex.position);
                    let mut out = Vec3::ZERO;
                    for k in 0..4 {
                        if weights[k] > 0.0 {
                            out += job.joints.get(joints[k] as usize).copied().unwrap_or(glam::Mat4::IDENTITY).transform_point3(point)
                                * weights[k];
                        }
                    }
                    Some(out)
                } else {
                    mesh.vertices.get(i as usize).map(|v| Vec3::from(v.position))
                }
            };
            for tri in mesh.indices.as_chunks::<3>().0 {
                let (Some(a), Some(b), Some(c)) = (pos(tri[0]), pos(tri[1]), pos(tri[2])) else { continue };
                if let Some(t) = ray_tri(lo, ld, a, b, c) {
                    let lim = local_best.map_or(limit, |x| x.0);
                    if t < lim {
                        local_best = Some((t, (b - a).cross(c - a)));
                    }
                }
            }
            if let Some((t, n)) = local_best {
                let mut n = inv.transpose().transform_vector3(n).normalize_or_zero();
                if n.dot(d) > 0.0 {
                    n = -n;
                }
                best = Some(PickHit { object: owner, point: origin + d * t, normal: n, distance: t });
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::MeshData;

    #[test]
    fn pick_cubes() {
        let mut w = World::new();
        let cube = w.assets.add_mesh(MeshData::cube(1.0));
        let near = w.spawn(cube, Default::default());
        w.scene.get_mut(near).unwrap().transform.position = Vec3::new(0.0, 0.0, -5.0);
        let far = w.spawn(cube, Default::default());
        {
            let o = w.scene.get_mut(far).unwrap();
            o.transform.position = Vec3::new(0.0, 0.0, -10.0);
            o.transform.scale = Vec3::splat(3.0);
        }

        let h = w.pick(Vec3::ZERO, Vec3::NEG_Z, 100.0, None).unwrap();
        assert_eq!(h.object, near);
        assert!((h.distance - 4.5).abs() < 1e-3, "{}", h.distance);
        assert!((h.normal - Vec3::Z).length() < 1e-3);

        let h = w.pick(Vec3::ZERO, Vec3::NEG_Z, 100.0, Some(near)).unwrap();
        assert_eq!(h.object, far);
        assert!((h.distance - 8.5).abs() < 1e-3, "{}", h.distance);

        assert!(w.pick(Vec3::ZERO, Vec3::NEG_Z, 4.0, None).is_none());
        assert!(w.pick(Vec3::ZERO, Vec3::X, 100.0, None).is_none());
        w.scene.get_mut(near).unwrap().visible = false;
        assert_eq!(w.pick(Vec3::ZERO, Vec3::NEG_Z, 100.0, None).unwrap().object, far);
    }
}

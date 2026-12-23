//! Meshes as a few convex pieces. Cutting one takes a while, so the pieces are kept for as long as the program runs.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

use rapier3d::parry::transformation::vhacd::{VHACD, VHACDParameters};
use rapier3d::prelude::{ColliderBuilder, Pose, SharedShape, Vector};
use spark_core::{Object, Vec3, World};

use crate::rv;

/// Meshes whose pieces are kept.
const KEPT: usize = 512;
/// Voxels along the longest side: enough for the legs of a chair.
const RESOLUTION: u32 = 64;

type Pieces = Arc<Vec<Vec<Vector>>>;
static CUT: Mutex<Option<HashMap<u64, Pieces>>> = Mutex::new(None);

pub(super) fn collider(world: &World, o: &Object, pieces: u32, scale: Vec3) -> Option<ColliderBuilder> {
    let id = o.mesh?;
    // The mesh of a solid is the part with one of its materials: the body has them all.
    let (points, indices): (Vec<Vec3>, Vec<u32>) = match world.solids.body_of(id).filter(|_| o.solid.is_some()) {
        Some(body) => (body.points.clone(), body.triangles.iter().flatten().copied().collect()),
        None => {
            let mesh = world.assets.mesh(id)?;
            (mesh.vertices.iter().map(|v| Vec3::from_array(v.position)).collect(), mesh.indices.to_vec())
        }
    };
    let pieces = pieces.clamp(1, 64);
    if pieces == 1 || indices.len() < 12 {
        return None;
    }
    let mut key = DefaultHasher::new();
    pieces.hash(&mut key);
    indices.hash(&mut key);
    points.iter().for_each(|p| p.to_array().map(f32::to_bits).hash(&mut key));
    let key = key.finish();
    let known = CUT.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().get(&key).cloned();
    let hulls = known.unwrap_or_else(|| {
        let points: Vec<Vector> = points.iter().map(|&p| rv(p)).collect();
        let hulls = Arc::new(cut(points, &indices, pieces));
        let mut all = CUT.lock().unwrap_or_else(PoisonError::into_inner);
        let all = all.get_or_insert_default();
        if all.len() >= KEPT {
            all.clear();
        }
        all.insert(key, hulls.clone());
        hulls
    });
    let scaled = |hull: &Vec<Vector>| hull.iter().map(|&p| p * rv(scale)).collect::<Vec<_>>();
    let parts: Vec<_> = hulls.iter().filter_map(|h| SharedShape::convex_hull(&scaled(h))).map(|s| (Pose::identity(), s)).collect();
    (!parts.is_empty()).then(|| ColliderBuilder::compound(parts))
}

fn cut(points: Vec<Vector>, indices: &[u32], pieces: u32) -> Vec<Vec<Vector>> {
    let triangles: Vec<[u32; 3]> = indices.as_chunks::<3>().0.to_vec();
    // The cutter doubles the pieces, so it stops at the power of two below.
    let params = VHACDParameters { max_convex_hulls: pieces, resolution: RESOLUTION, ..Default::default() };
    let parts = VHACD::decompose(&params, &points, &triangles, true);
    parts.compute_exact_convex_hulls(&points, &triangles).into_iter().map(|(points, _)| points).collect()
}

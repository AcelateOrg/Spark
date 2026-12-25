//! Projected decals on the GPU (see `spark_core::decal`).
//!
//! The decals sit behind the lamp faces in the frame's record buffer (group 0 binding 21, `spark_records` in
//! `sky.wgsl`) and their pictures in the shared image array ([`crate::images`]). The cluster grid lists which decals
//! reach each part of the view, so a pixel tests only the few boxes near it, however many the world holds.

use bytemuck::{Pod, Zeroable};
use spark_core::decal::MAX_DECALS;
use spark_core::zones::MAX_FOG_ZONES;
use spark_core::{Vec3, World};

use crate::images::ImageLayers;

/// Matches `spark_decal` in spark-core/src/shaders/surface.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct DecalRecord {
    /// World to box (the unit box -0.5..0.5): the three rows of the affine matrix.
    box_from_world: [[f32; 4]; 3],
    /// Linear color times alpha coverage.
    color: [f32; 4],
    /// xyz = the facing direction, w = image layer (-1 = no image).
    normal: [f32; 4],
    /// Render layers, then 0.
    layers: [f32; 4],
}

pub(crate) const DECAL_BYTES: u64 = (MAX_DECALS * std::mem::size_of::<DecalRecord>()) as u64;

/// Matches the reads of `local_fog` in spark-core/src/shaders/sky.wgsl. The fog zones follow the decals.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct FogRecord {
    unit_from_world: [[f32; 4]; 3],
    /// Linear color, density per metre.
    color: [f32; 4],
    /// Ellipsoid, softness, falloff over the half height, 0.
    shape: [f32; 4],
}

pub(crate) const FOG_BYTES: u64 = (MAX_FOG_ZONES * std::mem::size_of::<FogRecord>()) as u64;

/// The fog zones closest to `eye`, farthest first: the shader lays them over each other in this order.
pub(crate) fn fog_records(world: &World, eye: Vec3) -> Vec<FogRecord> {
    let mut zones: Vec<_> = world.fog_zones.iter().filter(|z| z.density > 0.0).map(|z| (z.distance(eye), z)).collect();
    zones.sort_by(|a, b| a.0.total_cmp(&b.0));
    zones.truncate(MAX_FOG_ZONES);
    zones.reverse();
    zones
        .into_iter()
        .map(|(_, z)| {
            let rows = spark_core::Mat4::from(z.unit_from_world()).transpose();
            let c = z.color.to_linear();
            FogRecord {
                unit_from_world: [rows.x_axis.to_array(), rows.y_axis.to_array(), rows.z_axis.to_array()],
                color: [c[0], c[1], c[2], z.density],
                shape: [if z.round { 1.0 } else { 0.0 }, z.softness.clamp(0.0, 1.0), z.falloff.max(0.0) * z.size.y.abs() * 0.5, 0.0],
            }
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Decals {
    pub(crate) records: Vec<DecalRecord>,
    /// Bounding sphere of each record, for the cluster grid.
    pub(crate) spheres: Vec<(Vec3, f32)>,
    built: Option<u64>,
}

impl Decals {
    /// Brings the records up to date. `true` when they changed and must be uploaded.
    pub(crate) fn sync(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &mut ImageLayers,
        stale_images: bool,
        world: &World,
    ) -> bool {
        let decals = &world.decals;
        if self.built == Some(decals.version()) && !stale_images {
            // Keep the pictures in use alive in the shared array.
            for t in decals.iter().filter_map(|d| d.texture) {
                images.layer(device, queue, &world.assets, t);
            }
            return false;
        }
        self.built = Some(decals.version());
        self.records.clear();
        self.spheres.clear();
        for d in decals.iter() {
            let layer = d.texture.and_then(|t| images.layer(device, queue, &world.assets, t));
            let n = d.normal.try_normalize().unwrap_or(Vec3::Y);
            let rows = d.box_from_world().transpose();
            self.records.push(DecalRecord {
                box_from_world: [rows.x_axis.to_array(), rows.y_axis.to_array(), rows.z_axis.to_array()],
                color: d.color.to_linear(),
                normal: [n.x, n.y, n.z, layer.map_or(-1.0, |l| l as f32)],
                layers: [d.layers as f32, 0.0, 0.0, 0.0],
            });
            self.spheres.push((d.position, d.size.length() * 0.5));
        }
        true
    }
}

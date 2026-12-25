//! Flat mirrors (`Material::mirror`): the scene drawn once more from behind the surface, exact where screen-space
//! reflections and probes can only guess.
//!
//! The pictures are drawn before the one of the camera that looks into them, for the mirrors the last frame saw; every
//! camera has pictures of its own. The camera is reflected in the plane
//! of the surface; its right-hand side stays right-handed, so the picture comes out swapped left to right and nothing
//! about winding or culling changes. The near plane is laid into the mirror: what is behind it does not appear.

use spark_core::{Camera, Mat3, Mat4, ObjectId, Quat, Vec3, Vec4, World};

/// Group-0 binding of the pictures in the mirrors.
pub(crate) const MIRRORS_BINDING: u32 = 24;
/// The most pictures in one frame.
pub(crate) const MAX_MIRRORS: u32 = 4;
/// A mesh counts as flat when it is this much thinner than wide.
const FLAT: f32 = 0.2;

/// A plane of the frame and the surfaces that lie in it.
pub(crate) struct Plane {
    pub(crate) normal: Vec3,
    pub(crate) point: Vec3,
    /// How large it is on the screen, roughly.
    weight: f32,
}

pub(crate) struct Mirrors {
    dummy: wgpu::TextureView,
    texture: Option<(wgpu::Texture, wgpu::TextureView)>,
    /// Every mirror of the scene as the last main picture found them (`None` = look for them).
    pub(crate) known: Option<Vec<ObjectId>>,
    /// Objects of this frame: which picture they show and the axis of their mesh they face along.
    slots: Vec<(ObjectId, u32, u32)>,
    pub(crate) planes: Vec<Plane>,
}

impl Mirrors {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let (_, dummy) = pictures(device, format, (1, 1), 1);
        Self { dummy, texture: None, known: None, slots: Vec::new(), planes: Vec::new() }
    }

    pub(crate) fn view(&self) -> &wgpu::TextureView {
        self.texture.as_ref().map_or(&self.dummy, |t| &t.1)
    }

    pub(crate) fn texture(&self) -> Option<&wgpu::Texture> {
        self.texture.as_ref().map(|t| &t.0)
    }

    /// The picture `object` shows, and the axis of its mesh.
    pub(crate) fn slot(&self, object: ObjectId) -> Option<(u32, u32)> {
        self.slots.iter().find(|s| s.0 == object).map(|s| (s.1, s.2))
    }

    /// Finds the planes of this frame: the largest `most` of those `view_proj` sees.
    pub(crate) fn plan(&mut self, world: &World, camera: &Camera, view_proj: Mat4, most: u32) {
        self.slots.clear();
        self.planes.clear();
        if most == 0 {
            return;
        }
        let known = self
            .known
            .get_or_insert_with(|| world.scene.iter().filter(|(_, o)| o.material.mirror && o.mesh.is_some()).map(|(id, _)| id).collect());
        for &id in known.iter() {
            let Some(o) = world.scene.get(id).filter(|o| o.material.mirror && o.material.layers & camera.layers != 0) else { continue };
            if !world.scene.is_visible(id) {
                continue;
            }
            let bounds = o.local_bounds();
            if bounds.is_empty() {
                continue;
            }
            let model = world.scene.render_matrix(id, world.time.alpha());
            if crate::culling::outside_frustum(&(view_proj * model), &bounds) {
                continue;
            }
            let axes = [model.x_axis, model.y_axis, model.z_axis].map(|a| a.truncate());
            let half = (bounds.max - bounds.min) * 0.5;
            let sizes: [f32; 3] = std::array::from_fn(|i| half[i] * axes[i].length());
            let axis = (0..3).min_by(|&a, &b| sizes[a].total_cmp(&sizes[b])).unwrap_or(1);
            let others = (0..3).filter(|&i| i != axis).map(|i| sizes[i]).fold(f32::MAX, f32::min);
            if sizes[axis] > others * FLAT {
                continue;
            }
            let Some(mut normal) = axes[(axis + 1) % 3].cross(axes[(axis + 2) % 3]).try_normalize() else { continue };
            let center = model.transform_point3((bounds.min + bounds.max) * 0.5);
            let eye = if camera.ortho.is_some() { -camera.forward() } else { camera.position - center };
            if eye.dot(normal) < 0.0 {
                normal = -normal;
            }
            // Water moves up and down around its level, the middle of its bounds.
            let point = if o.material.transmission > 0.0 { center } else { center + normal * sizes[axis] };
            if camera.ortho.is_none() && (camera.position - point).dot(normal) <= 1e-4 {
                continue;
            }
            let weight = sizes.iter().fold(0.0f32, |a, b| a.max(*b)) / camera.position.distance(center).max(0.1);
            // Tiles of one floor share a picture.
            let same = |p: &Plane| p.normal.dot(normal) > 0.99995 && (point - p.point).dot(normal).abs() < 0.01;
            let plane = self.planes.iter().position(same).unwrap_or_else(|| {
                self.planes.push(Plane { normal, point, weight: 0.0 });
                self.planes.len() - 1
            });
            self.planes[plane].weight += weight;
            self.slots.push((id, plane as u32, axis as u32));
        }
        // Keep the largest; the others show probes and the sky.
        let mut order: Vec<usize> = (0..self.planes.len()).collect();
        order.sort_by(|&a, &b| self.planes[b].weight.total_cmp(&self.planes[a].weight));
        order.truncate(most.min(MAX_MIRRORS) as usize);
        order.sort_unstable();
        self.slots.retain_mut(|s| {
            let kept = order.iter().position(|&p| p as u32 == s.1);
            s.1 = kept.unwrap_or(0) as u32;
            kept.is_some()
        });
        let mut at = 0;
        self.planes.retain(|_| {
            at += 1;
            order.contains(&(at - 1))
        });
    }

    /// Makes room for this frame's pictures. True when the images are new ones.
    pub(crate) fn reserve(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, size: (u32, u32)) -> bool {
        let layers = self.planes.len() as u32;
        if layers == 0 {
            return self.texture.take().is_some();
        }
        let fits = |t: &wgpu::Texture| t.width() == size.0 && t.height() == size.1 && t.depth_or_array_layers() >= layers;
        if self.texture.as_ref().is_some_and(|t| fits(&t.0)) {
            return false;
        }
        self.texture = None;
        self.texture = Some(pictures(device, format, size, layers));
        true
    }
}

fn pictures(device: &wgpu::Device, format: wgpu::TextureFormat, size: (u32, u32), layers: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark mirrors"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: layers },
        mip_level_count: crate::mips::mip_levels(size.0, size.1).min(6),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view =
        texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
    (texture, view)
}

/// `camera` seen in the mirror.
pub(crate) fn reflected(camera: &Camera, plane: &Plane) -> Camera {
    let flip = |v: Vec3| v - plane.normal * (2.0 * v.dot(plane.normal));
    let (forward, up) = (flip(camera.forward()), flip(camera.up()));
    let rotation = Quat::from_mat3(&Mat3::from_cols(forward.cross(up), up, -forward)).normalize();
    Camera { position: plane.point + flip(camera.position - plane.point), rotation, ..*camera }
}

/// `proj` with its near plane laid into `plane` (world space, the positive side is kept).
pub(crate) fn clipped(proj: Mat4, view: Mat4, plane: &Plane) -> Mat4 {
    let world = plane.normal.extend(-plane.normal.dot(plane.point));
    let c = view.inverse().transpose() * world;
    let w = proj.row(3);
    // Depth is reversed: z = w on the near plane and 0 at the far end. z = w - k * (distance to the mirror), with the
    // largest k that keeps every corner of the far plane inside.
    let back = proj.inverse();
    let mut k = f32::MAX;
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let corner = back * Vec4::new(x, y, 0.0, 1.0);
        let corner = corner / corner.w;
        let away = c.dot(corner);
        if away > 1e-6 {
            k = k.min(w.dot(corner) / away);
        }
    }
    if k == f32::MAX {
        return proj;
    }
    let mut rows = proj.transpose();
    rows.z_axis = w - c * k;
    rows.transpose()
}

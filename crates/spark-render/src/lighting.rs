//! Light collection and shadow maps: sun cascade-less map, point / spot shadow cubes.

use spark_core::{Light, Mat4, ObjectId, Vec3, Vec4};

use crate::consts::*;
use crate::culling::*;
use crate::limits::MAX_CAPTURE_LIGHTS;
use crate::renderer::*;
use crate::resources::*;
use crate::uniforms::*;
/// The lights a frame sends to the shader, closest first, and what the budget left out.
pub(crate) struct SelectedLights {
    /// Kept lights, packed for the `lights` storage buffer (group 0, binding 6).
    pub(crate) lights: Vec<LightUniform>,
    /// Visible lights excluded by the budget (not by distance).
    pub(crate) dropped: usize,
    /// Kept lights that asked for shadows (`ShadowRequest::light` = their index in `lights`).
    pub(crate) shadows: Vec<ShadowRequest>,
}

/// Visibility here is inherited from the scene tree, not culled to any one camera.
fn active_lights<'a>(
    scene: &'a spark_core::Scene,
    mats: &'a [Mat4],
    vis: &'a [bool],
) -> impl Iterator<Item = (ObjectId, Light, &'a Mat4, Vec3)> {
    scene.iter().filter_map(move |(id, obj)| {
        let light = obj.light?;
        let i = id.index() as usize;
        if light.intensity <= 0.0 || !vis[i] {
            return None;
        }
        let m = &mats[i];
        Some((id, light, m, m.transform_point3(Vec3::ZERO)))
    })
}

/// Both views use the same world-space cone and linear intensity. Only the main view assigns shadow slots later.
fn light_uniform(light: Light, m: &Mat4, pos: Vec3) -> LightUniform {
    let dir = m.transform_vector3(Vec3::NEG_Z).normalize_or(Vec3::NEG_Z);
    let c = light.color.to_linear();
    let li = light.intensity;
    let (spot, outer, inner) = match light.kind {
        spark_core::LightKind::Point => (0.0, -2.0, -1.0),
        spark_core::LightKind::Spot { angle, softness } => {
            let half = angle * 0.5;
            (1.0, half.cos(), (half * (1.0 - softness.clamp(0.0, 1.0))).cos())
        }
    };
    LightUniform {
        position: pos.extend(light.range).to_array(),
        color: [c[0] * li, c[1] * li, c[2] * li, spot],
        direction: dir.extend(outer).to_array(),
        params: [inner, 0.0, 0.0, 0.0],
    }
}

/// Lights that can touch the view (sphere vs frustum), closest first, packed for the shader.
/// Always sorted, ties broken by object index, so the chosen set does not flicker between frames.
/// Keeps at most [`MAX_LIGHTS`]; the rest are counted in [`SelectedLights::dropped`] and do not ask for shadow maps.
pub(crate) fn collect_lights(scene: &spark_core::Scene, mats: &[Mat4], vis: &[bool], planes: &[Vec4; 6]) -> SelectedLights {
    let cam = scene.camera.position;
    let mut found: Vec<(f32, spark_core::ObjectId, LightUniform, bool)> = Vec::new();
    for (id, light, m, pos) in active_lights(scene, mats, vis) {
        if sphere_outside(planes, pos, light.range) {
            continue;
        }
        let u = light_uniform(light, m, pos);
        found.push(((pos.distance(cam) - light.range).max(0.0), id, u, light.shadows));
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.index().cmp(&b.1.index())));
    let dropped = found.len().saturating_sub(MAX_LIGHTS);
    found.truncate(MAX_LIGHTS);
    let mut lights = Vec::with_capacity(found.len());
    let mut shadows = Vec::new();
    for (i, (distance, id, u, cast)) in found.into_iter().enumerate() {
        if cast {
            let p = u.position;
            shadows.push(ShadowRequest { distance, id, position: Vec3::new(p[0], p[1], p[2]), range: p[3], light: i });
        }
        lights.push(u);
    }
    SelectedLights { lights, dropped, shadows }
}

/// Keep the nearest influence volumes, then the nearest lamps within them. Break ties by object index.
/// The six 90-degree frusta form a cube, not a sphere: don't discard lamps near its corners.
pub(crate) fn collect_probe_lights(
    scene: &spark_core::Scene,
    mats: &[Mat4],
    vis: &[bool],
    origin: Vec3,
    out: &mut [LightUniform; MAX_CAPTURE_LIGHTS],
) -> usize {
    let mut ranks = [(0.0, 0.0, 0); MAX_CAPTURE_LIGHTS];
    let mut count = 0;
    for (id, light, m, pos) in active_lights(scene, mats, vis) {
        let delta = pos - origin;
        if delta.abs().max_element() > crate::probes::CAPTURE_FAR + light.range {
            continue;
        }
        let distance = delta.length();
        let rank = ((distance - light.range).max(0.0), distance, id.index());
        let at = ranks[..count].partition_point(|key| *key < rank);
        if at == MAX_CAPTURE_LIGHTS {
            continue;
        }
        count = (count + 1).min(MAX_CAPTURE_LIGHTS);
        ranks.copy_within(at..count - 1, at + 1);
        out.copy_within(at..count - 1, at + 1);
        ranks[at] = rank;
        out[at] = light_uniform(light, m, pos);
    }
    count
}

/// Gives the closest shadow requests a slot (a light keeps the slot it had) and picks which cubes to render:
/// every slot whose light is new, moved or changed range, plus `updates` of the others round robin (0 = all).
/// Returns (slot, position, range) of the cubes to render; writes the slot into each light's `params.y`.
/// `requests[*].light` must index `lights` (as produced by [`collect_lights`]).
pub(crate) fn assign_light_shadows(
    slots: &mut [Option<LightSlot>; MAX_SHADOWED],
    cursor: &mut usize,
    mut requests: Vec<ShadowRequest>,
    max: usize,
    updates: usize,
    lights: &mut [LightUniform],
) -> Vec<(usize, Vec3, f32)> {
    requests.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(a.id.index().cmp(&b.id.index())));
    let max = max.min(MAX_SHADOWED);
    requests.truncate(max);
    for (i, slot) in slots.iter_mut().enumerate() {
        if i >= max || slot.is_some_and(|s| !requests.iter().any(|r| r.id == s.id)) {
            *slot = None;
        }
    }
    for r in &requests {
        let i = match slots.iter().position(|s| s.is_some_and(|s| s.id == r.id)) {
            Some(i) => i,
            None => {
                let Some(free) = slots[..max].iter().position(Option::is_none) else { continue };
                free
            }
        };
        let fresh = slots[i].is_some_and(|s| s.fresh && s.position.distance_squared(r.position) < 1e-6 && (s.range - r.range).abs() < 1e-4);
        slots[i] = Some(LightSlot { id: r.id, position: r.position, range: r.range, fresh });
        lights[r.light].params[1] = (i + 1) as f32;
    }
    let mut render: Vec<usize> = (0..MAX_SHADOWED).filter(|&i| slots[i].is_some_and(|s| !s.fresh)).collect();
    let stale: Vec<usize> = (0..MAX_SHADOWED).filter(|&i| slots[i].is_some_and(|s| s.fresh)).collect();
    if updates == 0 {
        render.extend(stale);
    } else if !stale.is_empty() {
        for k in 0..updates.min(stale.len()) {
            render.push(stale[(*cursor + k) % stale.len()]);
        }
        *cursor = (*cursor + updates) % stale.len();
    }
    render
        .into_iter()
        .filter_map(|i| {
            let s = slots[i].as_mut()?;
            s.fresh = true;
            Some((i, s.position, s.range))
        })
        .collect()
}

pub(crate) fn light_shadow_map(device: &wgpu::Device, size: u32, layers: u32) -> LightShadowMap {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark light shadow map"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SHADOW_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view =
        texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
    let layers = (0..layers)
        .map(|l| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: l,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    LightShadowMap { size, _texture: texture, view, layers }
}

/// Faces of a shadow cube (bit = face index of `light_face_view_proj`) that a sphere at `d` from the light, radius `r`,
/// can touch. A face's 90 degree frustum is bounded by the planes `axis = +-other axis`; a sphere is out when it lies
/// fully behind one of them, i.e. its signed distance `(axis - |other|) / sqrt(2)` is below `-r`.
pub(crate) fn cube_face_mask(d: Vec3, r: f32) -> u8 {
    let slack = -r * std::f32::consts::SQRT_2;
    let a = d.abs();
    let reach = |axis: f32, o1: f32, o2: f32| axis - o1 >= slack && axis - o2 >= slack;
    let mut mask = 0;
    for (i, (axis, o1, o2)) in
        [(d.x, a.y, a.z), (-d.x, a.y, a.z), (d.y, a.x, a.z), (-d.y, a.x, a.z), (d.z, a.x, a.y), (-d.z, a.x, a.y)].into_iter().enumerate()
    {
        if reach(axis, o1, o2) {
            mask |= 1 << i;
        }
    }
    mask
}

/// View-projection of one face of a light's shadow cube (+X, -X, +Y, -Y, +Z, -Z), depth 0 (near) .. 1 (far).
pub(crate) fn light_face_view_proj(position: Vec3, range: f32, face: usize) -> Mat4 {
    const FACES: [(Vec3, Vec3); 6] = [
        (Vec3::X, Vec3::NEG_Y),
        (Vec3::NEG_X, Vec3::NEG_Y),
        (Vec3::Y, Vec3::Z),
        (Vec3::NEG_Y, Vec3::NEG_Z),
        (Vec3::Z, Vec3::NEG_Y),
        (Vec3::NEG_Z, Vec3::NEG_Y),
    ];
    let (dir, up) = FACES[face];
    let proj = spark_core::glam::camera::rh::proj::directx::perspective(
        std::f32::consts::FRAC_PI_2,
        1.0,
        LIGHT_SHADOW_NEAR,
        range.max(LIGHT_SHADOW_NEAR * 4.0),
    );
    proj * spark_core::glam::camera::rh::view::look_to_mat4(position, dir, up)
}

pub(crate) fn shadow_map(device: &wgpu::Device, size: u32, cascades: u32) -> ShadowMap {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark shadow map"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: cascades },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SHADOW_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view =
        texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
    let layers = (0..cascades)
        .map(|l| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: l,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    ShadowMap { size, view, layers, _texture: texture }
}

/// The cascades of the sun shadow map: (world -> clip, view depth where it ends, texel size in meters), near to far.
pub(crate) fn sun_cascades(
    cam: &spark_core::Camera,
    aspect: f32,
    sun_dir: Vec3,
    distance: f32,
    size: u32,
    count: usize,
) -> Vec<(Mat4, f32, f32)> {
    let distance = distance.max(1.0);
    if count <= 1 {
        return vec![(sun_view_proj(cam, sun_dir, distance, size), f32::MAX, distance / size.max(1) as f32)];
    }
    let near = cam.near.clamp(0.05, distance * 0.5);
    let mut start = near;
    (0..count)
        .map(|i| {
            // Between equal and logarithmic slices: equal ones waste the near map, logarithmic ones the far map.
            let t = (i + 1) as f32 / count as f32;
            let end = 0.35 * (near + (distance - near) * t) + 0.65 * near * (distance / near).powf(t);
            let (vp, texel) = cascade_view_proj(cam, aspect, sun_dir, start, end, size);
            start = end;
            (vp, end, texel)
        })
        .collect()
}

/// Orthographic sun view around one slice of the camera frustum. Fitted to a sphere and snapped to texels: turning and
/// moving the camera does not make shadow edges crawl.
fn cascade_view_proj(cam: &spark_core::Camera, aspect: f32, sun_dir: Vec3, near: f32, far: f32, size: u32) -> (Mat4, f32) {
    // Half height of the frustum at a depth.
    let half = |d: f32| match cam.ortho {
        Some(h) => h * 0.5,
        None => (cam.fov.clamp(1.0, 179.0).to_radians() * 0.5).tan() * d,
    };
    let corner = |d: f32| half(d) * (1.0 + aspect * aspect).sqrt();
    // The center of the smallest sphere around both ends lies on the axis; past the far end it stays there.
    let (a, b) = (corner(near), corner(far));
    let mid = ((b * b - a * a) / (2.0 * (far - near).max(1e-3)) + (near + far) * 0.5).clamp(near, far);
    let r = ((far - mid).hypot(b)).max((mid - near).hypot(a));
    let r = (r * 16.0).ceil() / 16.0;
    let center = cam.position + cam.forward() * mid;
    let dir = sun_dir.normalize_or(Vec3::NEG_Y);
    let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    let view = spark_core::glam::camera::rh::view::look_to_mat4(Vec3::ZERO, dir, up);
    let c = view.transform_point3(center);
    let texel = 2.0 * r / size.max(1) as f32;
    let (cx, cy) = ((c.x / texel).floor() * texel, (c.y / texel).floor() * texel);
    let proj = spark_core::glam::camera::rh::proj::directx::orthographic(cx - r, cx + r, cy - r, cy + r, -c.z - r - 100.0, -c.z + r);
    (proj * view, texel)
}

/// Orthographic sun view around the camera, snapped to shadow texels so edges don't shimmer.
pub(crate) fn sun_view_proj(cam: &spark_core::Camera, sun_dir: Vec3, distance: f32, size: u32) -> Mat4 {
    let dir = sun_dir.normalize_or(Vec3::NEG_Y);
    let r = distance.max(1.0) * 0.5;
    let center = cam.position + cam.forward() * r;
    let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    let view = spark_core::glam::camera::rh::view::look_to_mat4(Vec3::ZERO, dir, up);
    let c = view.transform_point3(center);
    let texel = 2.0 * r / size.max(1) as f32;
    let (cx, cy) = ((c.x / texel).floor() * texel, (c.y / texel).floor() * texel);
    // Casters up to 100 m towards the sun (tall buildings, mountains) still cast into the box.
    let proj = spark_core::glam::camera::rh::proj::directx::orthographic(cx - r, cx + r, cy - r, cy + r, -c.z - r - 100.0, -c.z + r);
    proj * view
}

impl Renderer {
    /// The sun shadow map: one depth-only pass per cascade.
    pub(crate) fn draw_sun_shadows(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        shadows: bool,
        shadow_batches: &[Batch3],
        cascade_batches: &[(usize, usize)],
        nearest: bool,
    ) {
        // Sun shadow passes, one per cascade.
        for (cascade, &(start, end)) in cascade_batches.iter().enumerate() {
            let Some(map) = self.shadow.as_ref().filter(|_| shadows) else { break };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &map.layers[cascade],
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.shadow_bind_group, &[(cascade as u64 * self.light_shadow_stride) as u32]);
            self.draw_shadow_batches(&mut pass, shadow_batches[start..end].iter(), nearest);
        }
    }

    /// Both sun cascades and local-light faces consume the same sorted caster keys. Bind
    /// only the extra base map a cutout needs, including the white fallback for vertex alpha.
    fn draw_shadow_batches<'a>(&self, pass: &mut wgpu::RenderPass<'_>, batches: impl Iterator<Item = &'a Batch3>, nearest: bool) {
        let mut last_mask = None;
        let mut last_texture = None;
        pass.set_bind_group(1, &self.object_bind_group, &[]);
        for b in batches {
            let Some(mesh) = self.meshes[b.mesh].as_ref() else { continue };
            let mask = b.variant == SHADOW_MASK;
            if last_mask != Some(mask) {
                pass.set_pipeline(if mask { &self.masked_shadow_pipeline } else { &self.light_shadow_pipeline });
                last_mask = Some(mask);
                last_texture = None;
            }
            if mask && last_texture != Some(b.texture) {
                let texture = b.texture.map(|id| &self.textures[id]).unwrap_or(&self.white);
                let group = if nearest { &texture.nearest } else { &texture.linear };
                pass.set_bind_group(2, group, &[]);
                last_texture = Some(b.texture);
            }
            pass.set_vertex_buffer(0, self.batch_vertices(b));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            self.draw_batch(pass, b, mesh.index_count);
        }
    }

    /// One shadow batch: indirect when the GPU cull pass encoded this frame's arguments, direct otherwise.
    fn draw_batch(&self, pass: &mut wgpu::RenderPass<'_>, b: &Batch3, index_count: u32) {
        if self.gpu_cull.active() {
            pass.draw_indexed_indirect(self.gpu_cull.args(), u64::from(b.arg) * INDIRECT_ARGS_BYTES);
        } else {
            pass.draw_indexed(0..index_count, 0, b.first..b.first + b.count);
        }
    }

    /// The point / spot light shadow cubes: six depth passes per light, each drawing that light's casters.
    pub(crate) fn draw_light_shadows(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        light_render: &[(usize, Vec3, f32)],
        light_batches: &[Batch3],
        light_owner: &[usize],
        light_faces: &[u8],
        nearest: bool,
    ) {
        if let Some(map) = self.light_shadow.as_ref() {
            for (k, &(slot, _, _)) in light_render.iter().enumerate() {
                for face in 0..6 {
                    let layer = slot * 6 + face;
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("spark light shadow"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &map.layers[layer],
                            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_bind_group(0, &self.light_shadow_bind_group, &[(layer as u64 * self.light_shadow_stride) as u32]);
                    let bit = 1u8 << face;
                    let casters = light_batches
                        .iter()
                        .zip(light_owner.iter().zip(light_faces))
                        .filter_map(|(batch, (&owner, &faces))| (owner == k && faces & bit != 0).then_some(batch));
                    self.draw_shadow_batches(&mut pass, casters, nearest);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::{Color, Object};

    /// A "frustum" that contains every light in these tests: all six planes pushed far out.
    fn open_planes() -> [Vec4; 6] {
        [
            Vec4::new(1.0, 0.0, 0.0, 1e6),
            Vec4::new(-1.0, 0.0, 0.0, 1e6),
            Vec4::new(0.0, 1.0, 0.0, 1e6),
            Vec4::new(0.0, -1.0, 0.0, 1e6),
            Vec4::new(0.0, 0.0, 1.0, 1e6),
            Vec4::new(0.0, 0.0, -1.0, 1e6),
        ]
    }

    /// `n` point lights along +X, light `i` at distance `i + 1` from the camera at the origin.
    fn light_line(n: usize) -> (spark_core::Scene, Vec<Mat4>) {
        let mut scene = spark_core::Scene::default();
        scene.camera.position = Vec3::ZERO;
        let mut mats = Vec::with_capacity(n);
        for i in 0..n {
            let mut object = Object::empty();
            object.light = Some(spark_core::Light::point(Color::WHITE, 1.0, 10.0));
            scene.add(object);
            mats.push(Mat4::from_translation(Vec3::new(i as f32 + 1.0, 0.0, 0.0)));
        }
        (scene, mats)
    }

    /// The caster is outside the camera but between the receiver and the selected light.
    /// The controls prove that the shadow pass ran: the centre darkens only with solid coverage.
    #[test]
    fn alpha_cutouts_reach_offscreen_sun_and_cube_shadow_maps() {
        use spark_core::{ImageData, Material, MeshData, World};
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(64, 64) else { return };
        let mut world = World::default();
        world.scene.ambient = Color::BLACK;
        world.scene.background = Color::BLACK;
        world.scene.camera.position = Vec3::new(0.0, 0.0, 5.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(1.0);
        world.render.shadows = true;
        world.render.shadow_distance = 12.0;
        world.render.shadow_size = 512;
        world.render.shadow_cascades = 1;
        world.render.light_shadows = 1;
        world.render.light_shadow_size = 256;
        world.render.msaa = 1;
        world.render.postfx.dither = false;

        let cube = world.add_mesh(MeshData::cube(1.0));
        let receiver = world.spawn(cube, Material::default());
        world.scene[receiver].transform.scale = Vec3::new(3.0, 3.0, 0.1);
        world.scene[receiver].transform.position.z = -0.05;
        world.scene[receiver].material.cast_shadow = false;
        let delta = Vec3::new(-1.5, 0.0, 2.0);
        let caster = world.spawn(cube, Material::default());
        world.scene[caster].transform.position = delta;
        let clear = world.assets.add_texture(ImageData::new(1, 1, vec![255, 255, 255, 0]));
        let mut transparent = MeshData::cube(1.0);
        for v in &mut transparent.vertices {
            v.color[3] = 0.0;
        }
        let painted = world.add_mesh(transparent);
        let lamp = world.spawn_empty();
        world.scene[lamp].transform.position = delta * 2.0;
        world.scene.sun.direction = (-delta).normalize();
        let sample = |renderer: &mut Renderer, world: &World| renderer.screenshot(world).unwrap().pixel(32, 32)[0];
        for point in [false, true] {
            world.scene.sun.intensity = if point { 0.0 } else { 1.0 };
            world.scene[lamp].light = point.then(|| Light { shadows: true, ..Light::point(Color::WHITE, 1.0, 20.0) });
            world.scene[caster].mesh = Some(cube);
            world.scene[caster].material = Material::default();
            let solid = sample(&mut renderer, &world);
            world.scene[caster].material.cast_shadow = false;
            let lit = sample(&mut renderer, &world);
            assert!(lit > solid.saturating_add(32), "missing reference shadow point={point} {lit} vs {solid}");
            world.scene[caster].material.cast_shadow = true;
            world.scene[caster].material.texture = Some(clear);
            let cut = sample(&mut renderer, &world);
            assert!(cut.abs_diff(lit) <= 3, "texture cutout point={point} {cut} vs {lit}");
            world.scene[caster].material.texture = None;
            world.scene[caster].mesh = Some(painted);
            let vertex = sample(&mut renderer, &world);
            assert!(vertex.abs_diff(lit) <= 3, "vertex cutout point={point} {vertex} vs {lit}");
            world.scene[caster].material.alpha_cutoff = 0.0;
            assert!(sample(&mut renderer, &world).abs_diff(solid) <= 3, "zero cutoff must remain solid");
        }
    }

    #[test]
    fn a_wall_blocks_lamp_scattering_and_a_foreground_surface_ends_the_ray() {
        use spark_core::{Fog, Material, MeshData, Sky, World};
        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(32, 32) else { return };
        renderer.set_occlusion(false);
        let mut world = World::new();
        world.scene.camera.position = Vec3::ZERO;
        world.scene.camera.look_at(Vec3::NEG_Z);
        world.scene.sky = Some(Sky::gradient(Color::BLACK, Color::BLACK));
        world.scene.fog = Some(Fog { color: Color::BLACK, near: 0.0, far: 10.0 });
        world.scene.sun.intensity = 0.0;
        world.render.volumetric_light = 1.0;
        world.render.light_shadows = 1;
        world.render.light_shadow_size = 128;
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        let lamp = world.spawn_empty();
        world.scene[lamp].transform.position = Vec3::new(2.0, 0.0, -5.0);
        world.scene[lamp].light = Some(Light { shadows: true, ..Light::point(Color::WHITE, 30.0, 4.0) });
        let cube = world.add_mesh(MeshData::cube(1.0));
        let wall = world.spawn(cube, Material::unlit(Color::BLACK));
        // The side wall blocks the path from the lamp to the central fog, never the camera ray.
        world.scene[wall].transform.position = Vec3::new(1.0, 0.0, -5.0);
        world.scene[wall].transform.scale = Vec3::new(0.1, 6.0, 10.0);
        world.scene[wall].material.cast_shadow = true;
        let sample = |renderer: &mut Renderer, world: &World| renderer.screenshot(world).unwrap().pixel(16, 16)[0];
        let shaded = sample(&mut renderer, &world);
        world.scene[wall].material.cast_shadow = false;
        world.time.frame += 1;
        let lit = sample(&mut renderer, &world);
        assert!(lit > shaded.saturating_add(32), "lamp should illuminate the fog only when visible: {lit} vs {shaded}");
        world.scene[wall].transform.position = Vec3::new(0.0, 0.0, -0.75);
        world.scene[wall].transform.scale = Vec3::new(2.0, 2.0, 0.1);
        world.render.light_shadows = 0;
        world.time.frame += 1;
        assert!(sample(&mut renderer, &world) < 3, "a lamp beyond its range glowed through the foreground");
    }

    #[test]
    fn lights_over_the_budget_are_reported_as_dropped() {
        let (scene, mats) = light_line(300);
        let selected = collect_lights(&scene, &mats, &[true; 300], &open_planes());
        assert_eq!(selected.lights.len(), MAX_LIGHTS);
        assert_eq!(selected.dropped, 300 - MAX_LIGHTS);
        assert_eq!(MAX_LIGHTS, 256, "the granted light budget");
        // Closest first, so the kept lights are the nearest 256 (positions 1..=256 on the line).
        assert_eq!(selected.lights.first().expect("kept lights").position[0], 1.0);
        assert_eq!(selected.lights.last().expect("kept lights").position[0], MAX_LIGHTS as f32);
    }

    #[test]
    fn a_frame_under_the_budget_drops_nothing() {
        let (scene, mats) = light_line(10);
        let selected = collect_lights(&scene, &mats, &[true; 10], &open_planes());
        assert_eq!(selected.lights.len(), 10);
        assert_eq!(selected.dropped, 0);

        // A light that is culled (invisible / outside the view) is not "dropped": it never reaches the budget.
        let mut vis = [true; 10];
        vis[3] = false;
        let selected = collect_lights(&scene, &mats, &vis, &open_planes());
        assert_eq!(selected.lights.len(), 9);
        assert_eq!(selected.dropped, 0);
    }
}

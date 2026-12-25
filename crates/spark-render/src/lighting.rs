//! Light collection and shadow maps: sun cascade-less map, the lamp shadow atlas (see [`crate::lamp_shadows`]).

use spark_core::{Light, LightKind, Mat4, ObjectId, TextureId, Vec3, Vec4};

use crate::consts::*;
use crate::culling::*;
use crate::lamp_shadows::{LampRender, LampRequest, LampShape};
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
    /// Kept lights that asked for shadows (`LampRequest::light` = their index in `lights`).
    pub(crate) shadows: Vec<LampRequest>,
    /// Kept lights with pictures: index in `lights`, cookie, profile.
    pub(crate) pictures: Vec<(usize, Option<TextureId>, Option<TextureId>)>,
}

/// Radius of the sphere a light can reach. The range of a rectangle counts from its edge.
fn reach(light: &Light) -> f32 {
    match light.kind {
        LightKind::Rect { width, height } => light.range + width.hypot(height) * 0.5,
        _ => light.range,
    }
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
    let right = m.transform_vector3(Vec3::X);
    let right = (right - dir * right.dot(dir)).try_normalize().unwrap_or_else(|| dir.any_orthonormal_vector());
    let c = light.color.to_linear();
    let li = light.intensity;
    let (kind, outer, inner, half) = match light.kind {
        LightKind::Point => (0.0, -2.0, -1.0, [0.0; 2]),
        LightKind::Spot { angle, softness } => {
            let half = angle * 0.5;
            (1.0, half.cos(), (half * (1.0 - softness.clamp(0.0, 1.0))).cos(), [0.0; 2])
        }
        // Lights the half space in front of it.
        LightKind::Rect { width, height } => (2.0, 0.0, 1.0, [width * 0.5, height * 0.5]),
    };
    LightUniform {
        position: pos.extend(reach(&light)).to_array(),
        color: [c[0] * li, c[1] * li, c[2] * li, kind],
        direction: dir.extend(outer).to_array(),
        params: [inner, 0.0, 0.0, f32::from(u8::from(light.baked))],
        right: right.extend(half[0]).to_array(),
        extra: [light.layers, 0, 0, half[1].to_bits()],
    }
}

/// Lights that can touch the view (sphere vs frustum), closest first, packed for the shader.
/// Always sorted, ties broken by object index, so the chosen set does not flicker between frames.
/// Keeps at most [`MAX_LIGHTS`]; the rest are counted in [`SelectedLights::dropped`] and do not ask for shadow maps.
pub(crate) fn collect_lights(scene: &spark_core::Scene, cam: Vec3, mats: &[Mat4], vis: &[bool], planes: &[Vec4; 6]) -> SelectedLights {
    let mut found: Vec<(f32, ObjectId, LightUniform, Light)> = Vec::new();
    for (id, light, m, pos) in active_lights(scene, mats, vis) {
        let reach = reach(&light);
        if sphere_outside(planes, pos, reach) {
            continue;
        }
        let u = light_uniform(light, m, pos);
        found.push(((pos.distance(cam) - reach).max(0.0), id, u, light));
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.index().cmp(&b.1.index())));
    let dropped = found.len().saturating_sub(MAX_LIGHTS);
    found.truncate(MAX_LIGHTS);
    let mut lights = Vec::with_capacity(found.len());
    let mut shadows = Vec::new();
    let mut pictures = Vec::new();
    for (i, (distance, id, u, light)) in found.into_iter().enumerate() {
        if light.shadows {
            let (position, direction) = (Vec3::from_slice(&u.position), Vec3::from_slice(&u.direction));
            let cone = match light.kind {
                LightKind::Spot { angle, .. } => Some((direction, Vec3::from_slice(&u.right).cross(direction), angle)),
                _ => None,
            };
            let shape = LampShape { position, range: u.position[3], cone, layers: light.layers };
            shadows.push(LampRequest { id, light: i, distance, shape });
        }
        if light.cookie.is_some() || light.profile.is_some() {
            pictures.push((i, light.cookie, light.profile));
        }
        lights.push(u);
    }
    SelectedLights { lights, dropped, shadows, pictures }
}

/// Lamps for places a ray finds, seen by the camera or not, nearest first. `params.y` = 1 when they cast shadows.
pub(crate) fn nearest_lights(
    scene: &spark_core::Scene,
    cam: Vec3,
    (mats, vis): (&[Mat4], &[bool]),
    distance: f32,
    most: usize,
) -> Vec<LightUniform> {
    let mut found: Vec<(f32, u32, LightUniform)> = active_lights(scene, mats, vis)
        .map(|(id, light, m, pos)| {
            let mut u = light_uniform(light, m, pos);
            u.params[1] = f32::from(u8::from(light.shadows));
            ((pos.distance(cam) - reach(&light)).max(0.0), id.index(), u)
        })
        .filter(|l| l.0 < distance)
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    found.truncate(most);
    found.into_iter().map(|l| l.2).collect()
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
        if delta.abs().max_element() > crate::probes::CAPTURE_FAR + reach(&light) {
            continue;
        }
        let distance = delta.length();
        let rank = ((distance - reach(&light)).max(0.0), distance, id.index());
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
        sets: &crate::instancing::SetBatches,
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
            let copies = sets.cascades.get(cascade).map_or(&[][..], |&(start, end)| &sets.sun[start..end]);
            pass.set_bind_group(0, &self.shadow_bind_group, &[(cascade as u64 * self.light_shadow_stride) as u32]);
            self.draw_shadow_batches(&mut pass, shadow_batches[start..end].iter().chain(copies), nearest);
            self.draw_virtual_cascade(&mut pass, cascade, nearest);
            // Last: hair has a group 0 of its own.
            self.draw_hair_sun(&mut pass, cascade);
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
        if self.gpu_cull.active() && !b.direct {
            pass.draw_indexed_indirect(self.gpu_cull.args(), u64::from(b.arg) * INDIRECT_ARGS_BYTES);
        } else {
            pass.draw_indexed(0..index_count, 0, b.first..b.first + b.count);
        }
    }

    /// The lamp shadow tiles that changed: one pass per atlas page, each tile cleared and drawn on its own.
    pub(crate) fn draw_light_shadows(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        tiles: &[LampTile],
        light_batches: &[Batch3],
        light_owner: &[usize],
        light_faces: &[u8],
        nearest: bool,
    ) {
        for page in tiles.chunk_by(|a, b| a.page == b.page) {
            let Some(view) = self.lamp_shadows.page_view(page[0].page) else { continue };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark lamp shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            for tile in page {
                let [x, y, side] = tile.area;
                pass.set_viewport(x as f32, y as f32, side as f32, side as f32, 0.0, 1.0);
                pass.set_scissor_rect(x, y, side, side);
                pass.set_pipeline(&self.tile_clear_pipeline);
                pass.draw(0..3, 0..1);
                pass.set_bind_group(0, &self.light_shadow_bind_group, &[(tile.view as u64 * self.light_shadow_stride) as u32]);
                let bit = 1u8 << tile.face;
                let casters = light_batches
                    .iter()
                    .zip(light_owner.iter().zip(light_faces))
                    .filter_map(|(batch, (&owner, &faces))| (owner == tile.owner && faces & bit != 0).then_some(batch));
                self.draw_shadow_batches(&mut pass, casters, nearest);
                self.draw_virtual_lamp(&mut pass, tile, nearest);
                // Last: hair has a group 0 of its own.
                self.draw_hair_lamp(&mut pass, tile.view);
            }
        }
    }

    /// The tiles to draw for this frame's plan, page by page, and their matrices in the dynamic-offset buffer.
    pub(crate) fn lamp_tiles(&self, plan: &[LampRender]) -> Vec<LampTile> {
        let mut views = Vec::new();
        let mut tiles = Vec::new();
        for (owner, r) in plan.iter().enumerate() {
            for face in (0..6).filter(|f| r.faces & (1 << f) != 0) {
                let (page, area, view_proj) = self.lamp_shadows.target(r.lamp, face);
                tiles.push(LampTile { page, area, owner, face, view: tiles.len() });
                views.resize(views.len() + self.light_shadow_stride as usize, 0u8);
                let at = views.len() - self.light_shadow_stride as usize;
                views[at..at + 64].copy_from_slice(bytemuck::bytes_of(&view_proj.to_cols_array_2d()));
            }
        }
        if !views.is_empty() {
            self.queue.write_buffer(&self.light_shadow_buffer, 0, &views);
        }
        tiles.sort_by_key(|t| (t.page, t.view));
        tiles
    }
}

/// One shadow tile to draw.
pub(crate) struct LampTile {
    page: usize,
    /// Corner and side in the page, pixels.
    area: [u32; 3],
    /// Index into the frame's plan.
    pub(crate) owner: usize,
    pub(crate) face: usize,
    /// Place of its matrix in the dynamic-offset buffer.
    pub(crate) view: usize,
}

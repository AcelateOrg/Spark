use glam::{Mat4, Quat, Vec2, Vec3};
use spark_reflect::Reflect;

use crate::math::look_rotation;
use crate::reflect::GREATER_THAN_ZERO;

/// Perspective (or orthographic) camera. Looks along its local -Z axis.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Camera {
    /// World position.
    #[reflect(unit = "m", lua = "position")]
    pub position: Vec3,
    /// World rotation, reflected as Euler angles in degrees (pitch, yaw, roll; Y-X-Z order).
    #[reflect(unit = "deg", lua = "rotation")]
    pub rotation: Quat,
    /// Vertical field of view in degrees (1 to 179).
    #[reflect(range = 1.0..=179.0, unit = "deg", lua = "fov")]
    pub fov: f32,
    /// Near clip plane distance; must stay smaller than `far` (checked by the scripting API, not by this range).
    #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m", lua = "near")]
    pub near: f32,
    /// Far clip plane distance; must stay greater than `near` (checked by the scripting API, not by this range).
    #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m", lua = "far")]
    pub far: f32,
    /// `Some(height)` = orthographic camera showing `height` meters vertically (2.5D, strategy,
    /// editors); `fov` is then ignored.
    #[reflect(range = 0.001..=f32::MAX, clamp, unit = "m", lua = "ortho")]
    pub ortho: Option<f32>,
    /// Render layers the camera draws, one bit each: objects on none of them are left out (they still cast shadows).
    #[reflect(lua = "layers")]
    pub layers: u32,
}

/// The `camera` component of an object (ADR 0005, section 5): a camera that sits at the object's place. Position and
/// rotation are the object's (world) transform, so the component only holds the lens. The scene's one render camera
/// ([`crate::Scene::camera`], the Luau `camera` global) follows the **active** camera node; see
/// [`crate::Scene::active_camera_node`].
///
/// ```
/// use spark_core::camera::{Camera, CameraNode};
///
/// let node = CameraNode { fov: 90.0, ..CameraNode::default() };
/// let mut cam = Camera::default();
/// node.apply_to(&mut cam);
/// assert_eq!(cam.fov, 90.0);
/// assert_eq!(CameraNode::of(&cam), CameraNode { active: true, ..node });
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct CameraNode {
    /// Vertical field of view in degrees (1 to 179).
    #[reflect(range = 1.0..=179.0, unit = "deg")]
    pub fov: f32,
    /// Near clip plane distance; must stay smaller than `far`.
    #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m")]
    pub near: f32,
    /// Far clip plane distance; must stay greater than `near`.
    #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m")]
    pub far: f32,
    /// `Some(height)` = orthographic camera showing `height` meters vertically; `fov` is then ignored.
    #[reflect(range = 0.001..=f32::MAX, clamp, unit = "m")]
    pub ortho: Option<f32>,
    /// Render layers the camera draws, one bit each.
    pub layers: u32,
    /// Whether this camera can be the one the scene renders with. The first active camera node (in the order the
    /// camera components were added) is used; turn it off to hand over to the next one.
    pub active: bool,
}

impl Default for CameraNode {
    /// The lens of [`Camera::default`], active.
    fn default() -> Self {
        Self::of(&Camera::default())
    }
}

impl CameraNode {
    /// The lens of a camera (active).
    pub fn of(cam: &Camera) -> Self {
        Self { fov: cam.fov, near: cam.near, far: cam.far, ortho: cam.ortho, layers: cam.layers, active: true }
    }

    /// Copies the lens into a camera (position and rotation are not touched).
    pub fn apply_to(&self, cam: &mut Camera) {
        cam.fov = self.fov;
        cam.near = self.near;
        cam.far = self.far;
        cam.ortho = self.ortho;
        cam.layers = self.layers;
    }
}

impl Default for Camera {
    fn default() -> Self {
        let mut cam = Self {
            position: Vec3::new(0.0, 3.0, 8.0),
            rotation: Quat::IDENTITY,
            fov: 60.0,
            near: 0.1,
            far: 500.0,
            ortho: None,
            layers: crate::material::ALL_LAYERS,
        };
        cam.look_at(Vec3::ZERO);
        cam
    }
}

impl Camera {
    pub fn look_at(&mut self, target: Vec3) {
        if target != self.position {
            self.rotation = look_rotation(target - self.position);
        }
    }

    pub fn forward(&self) -> Vec3 {
        self.rotation * Vec3::NEG_Z
    }

    pub fn right(&self) -> Vec3 {
        self.rotation * Vec3::X
    }

    pub fn up(&self) -> Vec3 {
        self.rotation * Vec3::Y
    }

    pub fn view(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.rotation, self.position).inverse()
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        // Right-handed view space, WebGPU/DirectX clip space (Z 0..1, Y up).
        let aspect = aspect.max(0.001);
        if let Some(h) = self.ortho {
            let (hh, hw) = (h.max(0.001) * 0.5, h.max(0.001) * 0.5 * aspect);
            return glam::camera::rh::proj::directx::orthographic(-hw, hw, -hh, hh, self.near, self.far);
        }
        glam::camera::rh::proj::directx::perspective(self.fov.clamp(1.0, 179.0).to_radians(), aspect, self.near.max(0.0001), self.far)
    }

    /// The projection the renderer draws with: reversed depth (near plane = 1, far plane = 0) for
    /// a float depth buffer - far more precision in the distance than `projection` (no z-fighting).
    pub fn render_projection(&self, aspect: f32) -> Mat4 {
        let aspect = aspect.max(0.001);
        let (n, f) = (self.near.max(0.0001), self.far.max(self.near.max(0.0001) + 0.001));
        if let Some(h) = self.ortho {
            let (hh, hw) = (h.max(0.001) * 0.5, h.max(0.001) * 0.5 * aspect);
            return Mat4::from_cols(
                glam::Vec4::new(1.0 / hw, 0.0, 0.0, 0.0),
                glam::Vec4::new(0.0, 1.0 / hh, 0.0, 0.0),
                glam::Vec4::new(0.0, 0.0, 1.0 / (f - n), 0.0),
                glam::Vec4::new(0.0, 0.0, f / (f - n), 1.0),
            );
        }
        let s = 1.0 / (self.fov.clamp(1.0, 179.0).to_radians() * 0.5).tan();
        Mat4::from_cols(
            glam::Vec4::new(s / aspect, 0.0, 0.0, 0.0),
            glam::Vec4::new(0.0, s, 0.0, 0.0),
            glam::Vec4::new(0.0, 0.0, n / (f - n), -1.0),
            glam::Vec4::new(0.0, 0.0, f * n / (f - n), 0.0),
        )
    }

    /// World point -> screen pixel (`screen` = output size, (0,0) = top-left) and depth 0..1.
    /// `None` when the point is behind the camera.
    pub fn world_to_screen(&self, point: Vec3, screen: Vec2) -> Option<(Vec2, f32)> {
        let clip = self.projection(screen.x / screen.y.max(1.0)) * self.view() * point.extend(1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some((Vec2::new((ndc.x * 0.5 + 0.5) * screen.x, (0.5 - ndc.y * 0.5) * screen.y), ndc.z))
    }

    /// Screen pixel -> world ray `(origin, direction)` (mouse picking, aiming).
    pub fn screen_to_ray(&self, pixel: Vec2, screen: Vec2) -> (Vec3, Vec3) {
        let ndc = Vec2::new(pixel.x / screen.x.max(1.0) * 2.0 - 1.0, 1.0 - pixel.y / screen.y.max(1.0) * 2.0);
        let inv = (self.projection(screen.x / screen.y.max(1.0)) * self.view()).inverse();
        let near = inv.project_point3(ndc.extend(0.0));
        let far = inv.project_point3(ndc.extend(1.0));
        (near, (far - near).normalize_or(self.forward()))
    }
}

//! More cameras than the main one: a picture of the scene in a texture (a security monitor, a mirror, a map, a character
//! in the inventory) or over a part of the screen (split screen, a rear-view mirror).

use glam::{Quat, Vec2, Vec3};

use crate::camera::Camera;
use crate::scene::{ObjectId, Scene};
use crate::{Color, TextureId};

/// A part of the screen: left, top, width and height as shares of it.
pub type ScreenRect = [f32; 4];

/// The whole screen.
pub const FULL_SCREEN: ScreenRect = [0.0, 0.0, 1.0, 1.0];

/// Where a camera draws to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewTarget {
    /// A texture made by [`crate::Assets::add_render_target`].
    Texture(TextureId),
    /// A part of the screen, over the main camera's picture.
    Screen(ScreenRect),
}

/// One more camera.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraView {
    /// Pose and lens. With [`Self::object`] the pose is relative to that object.
    pub camera: Camera,
    /// The camera moves with this object.
    pub object: Option<ObjectId>,
    pub target: ViewTarget,
    pub enabled: bool,
    /// Draw every n-th frame only: a far monitor does not need 60 pictures per second.
    pub every: u32,
    /// Run the game's post effects on this picture too. A texture seen in the scene gets them there.
    pub effects: bool,
    /// Color behind the scene instead of the sky (`None` = the sky). Transparent leaves the background of a texture empty.
    pub background: Option<Color>,
    /// Flat mirrors show what this camera sees in them. Every mirror draws the scene once more.
    pub mirrors: bool,
    /// Views over the screen are drawn from the lowest to the highest.
    pub order: f32,
}

impl Default for CameraView {
    fn default() -> Self {
        Self {
            camera: Camera { position: Vec3::ZERO, rotation: Quat::IDENTITY, ..Camera::default() },
            object: None,
            target: ViewTarget::Screen(FULL_SCREEN),
            enabled: true,
            every: 1,
            effects: false,
            background: None,
            mirrors: true,
            order: 0.0,
        }
    }
}

impl CameraView {
    /// The camera in the world; `None` when its object is gone. `alpha` as in [`Scene::render_matrix`].
    pub fn world_camera(&self, scene: &Scene, alpha: f32) -> Option<Camera> {
        let Some(id) = self.object else { return Some(self.camera) };
        scene.get(id)?;
        let place = scene.render_matrix(id, alpha);
        let rotation = Quat::from_mat3(&glam::Mat3::from_cols(
            place.x_axis.truncate().normalize_or(Vec3::X),
            place.y_axis.truncate().normalize_or(Vec3::Y),
            place.z_axis.truncate().normalize_or(Vec3::Z),
        ));
        let position = place.w_axis.truncate() + rotation * self.camera.position;
        Some(Camera { position, rotation: (rotation * self.camera.rotation).normalize(), ..self.camera })
    }
}

/// Pixels of a part of a `width` x `height` screen: left, top, width, height, at least one pixel inside the screen.
/// Neighbouring parts share their border exactly.
pub fn pixels(rect: ScreenRect, width: u32, height: u32) -> [u32; 4] {
    let span = |start: f32, size: f32, full: u32| {
        let at = |v: f32| (v.clamp(0.0, 1.0) * full as f32).round() as u32;
        let first = at(start).min(full.saturating_sub(1));
        (first, at(start + size).max(first + 1) - first)
    };
    let ((x, w), (y, h)) = (span(rect[0], rect[2], width), span(rect[1], rect[3], height));
    [x, y, w, h]
}

/// A screen pixel relative to a part of the screen, and the size of that part.
pub fn local(rect: Option<ScreenRect>, pixel: Vec2, screen: (u32, u32)) -> (Vec2, Vec2) {
    let [x, y, w, h] = pixels(rect.unwrap_or(FULL_SCREEN), screen.0, screen.1);
    (pixel - Vec2::new(x as f32, y as f32), Vec2::new(w as f32, h as f32))
}

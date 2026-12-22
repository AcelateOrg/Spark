//! Text standing in the scene: a name above a head, a sign, damage numbers.
//!
//! A label is an ordinary object: a flat mesh of the size of the text with a picture of it. Moving, parenting, hiding and
//! destroying it work as for any other object; its picture and mesh go when the object does.

use std::collections::HashMap;

use crate::material::{Billboard, BlendMode, Material};
use crate::mesh::MeshData;
use crate::scene::ObjectId;
use crate::{Color, FontId, MeshId, TextureId, World};

/// How a label looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelStyle {
    /// Height of a line (m).
    pub size: f32,
    pub color: Color,
    pub font: FontId,
    /// Lines longer than this wrap (m).
    pub width: Option<f32>,
    /// 0 = lines start at the left, 0.5 = centered, 1 = end at the right.
    pub align: f32,
    pub line_height: f32,
    /// Dark (or any) rim around the letters, as a share of the line height, so the text reads on any background.
    pub rim: f32,
    pub rim_color: Color,
    /// Pixels per line of the picture: more is sharper up close.
    pub pixels: u16,
}

impl Default for LabelStyle {
    fn default() -> Self {
        Self {
            size: 0.3,
            color: Color::WHITE,
            font: FontId::DEFAULT,
            width: None,
            align: 0.5,
            line_height: 1.0,
            rim: 0.0,
            rim_color: Color::BLACK,
            pixels: 64,
        }
    }
}

#[derive(Clone, Debug)]
struct Label {
    text: String,
    style: LabelStyle,
    mesh: MeshId,
    texture: TextureId,
}

/// The labels of a world.
#[derive(Clone, Debug, Default)]
pub struct Labels {
    list: HashMap<ObjectId, Label>,
}

impl Labels {
    pub fn clear(&mut self) {
        self.list.clear();
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Text and style of a label object.
    pub fn get(&self, id: ObjectId) -> Option<(&str, LabelStyle)> {
        self.list.get(&id).map(|l| (l.text.as_str(), l.style))
    }
}

/// Adds a label to the scene, facing the camera from every side.
pub fn spawn(world: &mut World, text: &str, style: LabelStyle) -> ObjectId {
    let (mesh, image) = build(world, text, &style);
    let mesh = world.add_mesh(mesh);
    let texture = world.assets.add_texture(image);
    let material = Material {
        texture: Some(texture),
        unlit: true,
        blend: BlendMode::Alpha,
        double_sided: true,
        cast_shadow: false,
        billboard: Billboard::Full,
        ..Material::default()
    };
    let id = world.spawn(mesh, material);
    world.labels.list.insert(id, Label { text: text.to_string(), style, mesh, texture });
    id
}

/// Changes the text or the look of a label. `false` when the object is not one.
pub fn set(world: &mut World, id: ObjectId, text: &str, style: LabelStyle) -> bool {
    let Some(label) = world.labels.list.get(&id) else { return false };
    if label.text == text && label.style == style {
        return true;
    }
    let (mesh, texture) = (label.mesh, label.texture);
    let (data, image) = build(world, text, &style);
    world.assets.update_texture(texture, image);
    world.assets.update_mesh_vertices(mesh, data.vertices);
    if let Some(o) = world.scene.get_mut(id) {
        o.local_bounds = world.assets.mesh_bounds(mesh);
    }
    world.labels.list.insert(id, Label { text: text.to_string(), style, mesh, texture });
    true
}

/// Frees the pictures and meshes of labels whose object is gone.
pub(crate) fn update(world: &mut World) {
    if world.labels.is_empty() {
        return;
    }
    let scene = &world.scene;
    let assets = &mut world.assets;
    world.labels.list.retain(|id, label| {
        let alive = scene.contains(*id);
        if !alive {
            assets.free_mesh(label.mesh);
            assets.free_texture(label.texture);
        }
        alive
    });
}

fn build(world: &mut World, text: &str, style: &LabelStyle) -> (MeshData, crate::ImageData) {
    let px = style.pixels.clamp(8, 256);
    let scale = style.size.max(0.001) / f32::from(px);
    let spec = crate::text::TextImage {
        font: style.font,
        px,
        width: style.width.map(|w| w / scale),
        align: style.align.clamp(0.0, 1.0),
        line_height: style.line_height.max(0.1),
        color: style.color,
        rim: (style.rim.clamp(0.0, 0.25) * f32::from(px)).round() as u32,
        rim_color: style.rim_color,
    };
    let image = world.canvas.fonts.image(text, &spec);
    (MeshData::quad(image.width as f32 * scale, image.height as f32 * scale), image)
}

//! Layer weights on the CPU: reading what covers a spot and painting it.

use super::{Terrain, TerrainId, smoothstep};
use crate::assets::ImageData;
use crate::{Vec2, World};

impl Terrain {
    /// Share of each layer at a terrain-local point, as the surface shader blends them. The shares add up to 1.
    pub fn layer_weights(&self, x: f32, z: f32) -> [f32; 4] {
        let count = self.layers.len();
        if count <= 1 {
            return [1.0, 0.0, 0.0, 0.0];
        }
        let mut w = [0.0f32; 4];
        if let Some(splat) = &self.splat {
            let at = |v: f32, size: f32, side: u32| (((v / size + 0.5).clamp(0.0, 1.0) * side as f32) as u32).min(side - 1);
            let texel = splat.pixel(at(x, self.size.x, splat.width), at(z, self.size.y, splat.height));
            for (w, v) in w.iter_mut().zip(texel).take(count) {
                *w = f32::from(v) / 255.0;
            }
        } else {
            let slope = 1.0 - self.normal(x, z).y.abs();
            let (y, max) = (self.height(x, z), self.max_height.max(0.001));
            w[1] = 0.95 * smoothstep(0.20, 0.45, slope);
            if count > 2 {
                w[2] = smoothstep(0.55, 0.80, (y / max).clamp(0.0, 1.0));
            }
            if count > 3 {
                w[3] = 1.0 - smoothstep(-0.15 * max, 0.0, y);
            }
            w[0] = 1.0 - w[1].max(w[2]).max(w[3]);
        }
        let sum: f32 = w.iter().sum();
        if sum > 1e-4 { w.map(|v| v / sum) } else { [1.0, 0.0, 0.0, 0.0] }
    }

    /// The painted weights, when there are any (R, G, B, A = layers 0..3).
    pub fn splat(&self) -> Option<&ImageData> {
        self.splat.as_ref()
    }

    /// The weights the slope and height rules give, as an image to paint on.
    pub fn bake_weights(&self) -> ImageData {
        let side = self.resolution.next_power_of_two().clamp(256, 2048) as u32;
        let at = |i: u32, size: f32| ((i as f32 + 0.5) / side as f32 - 0.5) * size;
        let mut pixels = vec![0u8; (side * side * 4) as usize];
        crate::tasks::for_each_chunk(&mut pixels, side as usize * 4, |first, row| {
            let z = at((first / (side as usize * 4)) as u32, self.size.y);
            for (x, texel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *texel = self.layer_weights(at(x as u32, self.size.x), z).map(|v| (v * 255.0).round() as u8);
            }
        });
        ImageData { width: side, height: side, pixels }
    }
}

impl World {
    /// Brushes `layer` onto the terrain around a terrain-local point. `strength` 1 covers the middle of the brush in one
    /// touch; the rest fades towards `radius`. A terrain that followed the slope and height rules keeps what they gave.
    pub fn paint_terrain(&mut self, id: TerrainId, x: f32, z: f32, radius: f32, layer: usize, strength: f32) -> Result<(), String> {
        if ![x, z, radius, strength].iter().all(|v| v.is_finite()) || radius <= 0.0 {
            return Err(format!(
                "terrain paint needs a finite place and strength and a positive radius, got ({x}, {z}), {radius}, {strength}"
            ));
        }
        let Some(terrain) = self.terrains.get_mut(id) else {
            return Err("terrain was destroyed (the world was reset?)".into());
        };
        if layer >= terrain.layers.len() {
            return Err(format!("terrain has {} layer(s), there is no layer {}", terrain.layers.len(), layer + 1));
        }
        let size = terrain.size;
        let mut splat = terrain.splat.take().unwrap_or_else(|| terrain.bake_weights());
        let texel = size / Vec2::new(splat.width as f32, splat.height as f32);
        let span = |v: f32, size: f32, texel: f32, side: u32| {
            let at = |v: f32| ((v + size * 0.5) / texel).clamp(0.0, side as f32 - 1.0) as u32;
            at(v - radius)..=at(v + radius)
        };
        for py in span(z, size.y, texel.y, splat.height) {
            for px in span(x, size.x, texel.x, splat.width) {
                let at = Vec2::new(px as f32 + 0.5, py as f32 + 0.5) * texel - size * 0.5;
                // A brush narrower than a texel still paints the one under it.
                let d = (at.distance(Vec2::new(x, z)) - texel.max_element() * 0.5).max(0.0) / radius;
                let cover = strength.clamp(0.0, 1.0) * smoothstep(0.0, 1.0, (1.0 - d) * 2.0);
                if cover <= 0.0 {
                    continue;
                }
                let i = ((py * splat.width + px) * 4) as usize;
                for k in 0..4 {
                    let target = if k == layer { 255.0 } else { 0.0 };
                    let old = f32::from(splat.pixels[i + k]);
                    let new = old + (target - old) * cover;
                    // Round away from the old value, or a weak brush would never finish.
                    splat.pixels[i + k] = if target > old { new.ceil() } else { new.floor() } as u8;
                }
            }
        }
        let cell = super::cell_size(terrain.size, terrain.resolution);
        let last = (terrain.resolution - 1) as f32;
        let sample = |v: f32, size: f32, cell: f32| ((v + size * 0.5) / cell).clamp(0.0, last) as usize;
        let rect = [-radius, radius].map(|r| (sample(x + r, size.x, cell.x), sample(z + r, size.y, cell.y)));
        terrain.note_paint(rect[0], rect[1]);
        self.show_splat(id, splat);
        Ok(())
    }

    /// Replaces the painted weights (R, G, B, A = layers 1 to 4). Undo of a painting tool.
    pub fn set_terrain_splat(&mut self, id: TerrainId, splat: ImageData) -> Result<(), String> {
        splat.validate()?;
        let Some(terrain) = self.terrains.get_mut(id) else {
            return Err("terrain was destroyed (the world was reset?)".into());
        };
        let last = terrain.resolution - 1;
        terrain.note_paint((0, 0), (last, last));
        self.show_splat(id, splat);
        Ok(())
    }

    fn show_splat(&mut self, id: TerrainId, splat: ImageData) {
        let Some(terrain) = self.terrains.get_mut(id) else { return };
        let texture = terrain.splat_texture;
        terrain.splat = Some(splat.clone());
        match texture {
            Some(t) => self.assets.update_texture(t, splat),
            None => {
                let t = self.assets.add_texture(splat);
                let Some(terrain) = self.terrains.get_mut(id) else { return };
                terrain.splat_texture = Some(t);
                for piece in terrain.chunk_objects().collect::<Vec<_>>() {
                    if let Some(o) = self.scene.get_mut(piece) {
                        o.material.orm_map = Some(t);
                    }
                }
            }
        }
    }
}

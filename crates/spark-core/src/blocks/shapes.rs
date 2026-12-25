//! The built-in pieces: they fill their cell and need no model.

use super::PieceShape;
use crate::{MeshData, Vec3, Vertex};

/// Steps of the `stairs`.
const STEPS: u8 = 4;
/// Thickness of a `wall` and a `floor` as a share of the cell.
const THIN: f32 = 0.1;

/// Flat faces of a body in a cell that goes from 0 to 1 along every axis.
#[derive(Default)]
struct Faces {
    mesh: MeshData,
}

impl Faces {
    /// Adds a flat polygon. The order of its corners does not matter much: it looks along `out`.
    fn face(&mut self, points: &[Vec3], out: Vec3) {
        let normal = (points[1] - points[0]).cross(points[2] - points[0]).normalize_or(Vec3::Y);
        let flipped = normal.dot(out) < 0.0;
        let normal = if flipped { -normal } else { normal };
        let n = normal.abs();
        let base = self.mesh.vertices.len() as u32;
        for p in points {
            // The picture covers the side of one cell.
            let uv = if n.y >= n.x.max(n.z) - 1e-4 {
                [p.x, p.z]
            } else if n.x > n.z {
                [if normal.x > 0.0 { 1.0 - p.z } else { p.z }, 1.0 - p.y]
            } else {
                [if normal.z > 0.0 { p.x } else { 1.0 - p.x }, 1.0 - p.y]
            };
            self.mesh.vertices.push(Vertex::new(*p, normal, uv));
        }
        for i in 1..points.len() as u32 - 1 {
            let (b, c) = if flipped { (base + i + 1, base + i) } else { (base + i, base + i + 1) };
            self.mesh.indices.extend([base, b, c]);
        }
    }

    fn block(&mut self, a: Vec3, b: Vec3) {
        let p = |x: bool, y: bool, z: bool| Vec3::new(if x { b.x } else { a.x }, if y { b.y } else { a.y }, if z { b.z } else { a.z });
        let (o, i) = (false, true);
        self.face(&[p(o, i, o), p(o, i, i), p(i, i, i), p(i, i, o)], Vec3::Y);
        self.face(&[p(o, o, o), p(i, o, o), p(i, o, i), p(o, o, i)], Vec3::NEG_Y);
        self.face(&[p(i, o, o), p(i, i, o), p(i, i, i), p(i, o, i)], Vec3::X);
        self.face(&[p(o, o, o), p(o, o, i), p(o, i, i), p(o, i, o)], Vec3::NEG_X);
        self.face(&[p(o, o, i), p(i, o, i), p(i, i, i), p(o, i, i)], Vec3::Z);
        self.face(&[p(o, o, o), p(o, i, o), p(i, i, o), p(i, o, o)], Vec3::NEG_Z);
    }

    fn bottom(&mut self) {
        self.face(&[v(0, 0, 0), v(1, 0, 0), v(1, 0, 1), v(0, 0, 1)], Vec3::NEG_Y);
    }
}

fn v(x: u8, y: u8, z: u8) -> Vec3 {
    Vec3::new(f32::from(x), f32::from(y), f32::from(z))
}

/// The mesh of a shape between the corners (0, 0, 0) and (1, 1, 1). Slopes and stairs rise towards -Z.
pub(super) fn mesh(shape: PieceShape) -> MeshData {
    let mut f = Faces::default();
    let up = Vec3::Y;
    match shape {
        PieceShape::None => {}
        PieceShape::Box => f.block(Vec3::ZERO, Vec3::ONE),
        PieceShape::Slab => f.block(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0)),
        PieceShape::Floor => f.block(Vec3::ZERO, Vec3::new(1.0, THIN, 1.0)),
        PieceShape::Wall => f.block(Vec3::ZERO, Vec3::new(1.0, 1.0, THIN)),
        PieceShape::Ramp => {
            f.bottom();
            f.face(&[v(0, 1, 0), v(0, 0, 1), v(1, 0, 1), v(1, 1, 0)], up);
            f.face(&[v(0, 0, 0), v(0, 1, 0), v(1, 1, 0), v(1, 0, 0)], Vec3::NEG_Z);
            f.face(&[v(0, 0, 0), v(0, 0, 1), v(0, 1, 0)], Vec3::NEG_X);
            f.face(&[v(1, 0, 0), v(1, 1, 0), v(1, 0, 1)], Vec3::X);
        }
        PieceShape::Corner => {
            f.bottom();
            f.face(&[v(0, 1, 0), v(0, 0, 1), v(1, 0, 1)], up);
            f.face(&[v(0, 1, 0), v(1, 0, 1), v(1, 0, 0)], up);
            f.face(&[v(0, 0, 0), v(0, 1, 0), v(1, 0, 0)], Vec3::NEG_Z);
            f.face(&[v(0, 0, 0), v(0, 0, 1), v(0, 1, 0)], Vec3::NEG_X);
        }
        PieceShape::InnerCorner => {
            f.bottom();
            f.face(&[v(0, 1, 0), v(1, 0, 1), v(1, 1, 0)], up);
            f.face(&[v(0, 1, 0), v(0, 1, 1), v(1, 0, 1)], up);
            f.face(&[v(0, 0, 0), v(0, 1, 0), v(1, 1, 0), v(1, 0, 0)], Vec3::NEG_Z);
            f.face(&[v(0, 0, 0), v(0, 0, 1), v(0, 1, 1), v(0, 1, 0)], Vec3::NEG_X);
            f.face(&[v(1, 0, 0), v(1, 1, 0), v(1, 0, 1)], Vec3::X);
            f.face(&[v(0, 0, 1), v(1, 0, 1), v(0, 1, 1)], Vec3::Z);
        }
        PieceShape::Stairs => {
            f.bottom();
            f.face(&[v(0, 0, 0), v(0, 1, 0), v(1, 1, 0), v(1, 0, 0)], Vec3::NEG_Z);
            for i in 0..STEPS {
                let part = |n: u8| f32::from(n) / f32::from(STEPS);
                let (near, far, low, high) = (1.0 - part(i), 1.0 - part(i + 1), part(i), part(i + 1));
                let p = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
                f.face(&[p(0.0, high, far), p(0.0, high, near), p(1.0, high, near), p(1.0, high, far)], up);
                f.face(&[p(0.0, low, near), p(1.0, low, near), p(1.0, high, near), p(0.0, high, near)], Vec3::Z);
                for (x, out) in [(0.0, Vec3::NEG_X), (1.0, Vec3::X)] {
                    f.face(&[p(x, 0.0, far), p(x, 0.0, near), p(x, high, near), p(x, high, far)], out);
                }
            }
        }
        PieceShape::Pillar => {
            let round = MeshData::cylinder(0.5, 1.0, 20);
            return round.transformed(&crate::Mat4::from_translation(Vec3::splat(0.5)));
        }
    }
    f.mesh.shape = crate::ShapeHint::Custom;
    f.mesh
}

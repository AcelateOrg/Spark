//! Shapes a solid starts from. They stand on y = 0 with their middle at the origin; stairs and slopes rise towards -Z.

use super::shape::{Face, MAX_CORNERS, SolidShape};
use crate::{Vec2, Vec3};

fn of(points: Vec<Vec3>, faces: &[&[u32]]) -> SolidShape {
    SolidShape { points, faces: faces.iter().map(|f| Face::new(f.to_vec())).collect() }
}

fn sound(size: Vec3) -> Result<Vec3, String> {
    let size = size.abs();
    if size.is_finite() && size.min_element() > 1e-4 { Ok(size) } else { Err(format!("a solid cannot have the size {size}")) }
}

impl SolidShape {
    pub fn cuboid(size: Vec3) -> Result<Self, String> {
        let s = sound(size)?;
        let (x, z) = (s.x / 2.0, s.z / 2.0);
        Self::prism(&[Vec2::new(-x, z), Vec2::new(x, z), Vec2::new(x, -z), Vec2::new(-x, -z)], s.y)
    }

    /// An outline on the ground (x and z) pulled up. It may have dents; its direction does not matter.
    pub fn prism(outline: &[Vec2], height: f32) -> Result<Self, String> {
        let mut line: Vec<Vec2> = Vec::with_capacity(outline.len());
        for p in outline {
            if !p.is_finite() {
                return Err("a point of the outline is not a number".into());
            }
            if line.last().is_none_or(|l| l.distance(*p) > 1e-4) {
                line.push(*p);
            }
        }
        while line.len() > 1 && line[0].distance(line[line.len() - 1]) <= 1e-4 {
            line.pop();
        }
        let n = line.len();
        if !(3..=MAX_CORNERS).contains(&n) {
            return Err(format!("an outline has 3 to {MAX_CORNERS} different points, this one has {n}"));
        }
        if !height.is_finite() || height.abs() < 1e-4 {
            return Err("the height is zero".into());
        }
        let area: f32 = (0..n).map(|i| line[i].perp_dot(line[(i + 1) % n])).sum();
        if area.abs() < 1e-6 {
            return Err("the outline has no area".into());
        }
        // Seen from above, x to the right and z down, a counter-clockwise line has a negative area.
        if area > 0.0 {
            line.reverse();
        }
        let crossing = |i: usize, j: usize| {
            let (a, b, c, e) = (line[i], line[(i + 1) % n], line[j], line[(j + 1) % n]);
            let side = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp_dot(r - p);
            side(a, b, c) * side(a, b, e) < 0.0 && side(c, e, a) * side(c, e, b) < 0.0
        };
        if (0..n).any(|i| (i + 2..n).any(|j| (j + 1) % n != i && crossing(i, j))) {
            return Err("the outline crosses itself".into());
        }
        let (low, high) = (height.min(0.0), height.max(0.0));
        let at = |y: f32| line.iter().map(move |p| Vec3::new(p.x, y, p.y));
        let points = at(low).chain(at(high)).collect();
        let count = n as u32;
        let mut faces = vec![Face::new((count..2 * count).collect()), Face::new((0..count).rev().collect())];
        faces.extend((0..count).map(|i| {
            let j = (i + 1) % count;
            Face::new(vec![i, j, count + j, count + i])
        }));
        Ok(Self { points, faces })
    }

    fn ring(size: Vec3, sides: u32) -> Vec<Vec2> {
        // Turned by half a side, so that a cylinder with four sides is a box.
        let angle = |i: u32| (i as f32 + 0.5) / sides as f32 * std::f32::consts::TAU;
        let reach = if sides.is_multiple_of(2) { 1.0 / (0.5 / sides as f32 * std::f32::consts::TAU).cos() } else { 1.0 };
        let reach = if sides == 4 { reach } else { 1.0 };
        (0..sides).map(|i| Vec2::from_angle(-angle(i)) * Vec2::new(size.x, size.z) * 0.5 * reach).collect()
    }

    /// `sides` sides around the vertical axis.
    pub fn cylinder(size: Vec3, sides: u32) -> Result<Self, String> {
        let size = sound(size)?;
        Self::prism(&Self::ring(size, sides.clamp(3, MAX_CORNERS as u32)), size.y)
    }

    pub fn cone(size: Vec3, sides: u32) -> Result<Self, String> {
        let size = sound(size)?;
        let ring = Self::ring(size, sides.clamp(3, MAX_CORNERS as u32));
        let n = ring.len() as u32;
        let points = ring.iter().map(|p| Vec3::new(p.x, 0.0, p.y)).chain([Vec3::Y * size.y]).collect();
        let mut faces = vec![Face::new((0..n).rev().collect())];
        faces.extend((0..n).map(|i| Face::new(vec![i, (i + 1) % n, n])));
        Ok(Self { points, faces })
    }

    pub fn sphere(size: Vec3, sides: u32) -> Result<Self, String> {
        let size = sound(size)?;
        let around = sides.clamp(4, 64);
        let rows = (around / 2).max(2);
        let mut points = vec![Vec3::ZERO];
        for r in 1..rows {
            let (sin, cos) = (r as f32 / rows as f32 * std::f32::consts::PI).sin_cos();
            points.extend(Self::ring(size, around).iter().map(|p| Vec3::new(p.x * sin, (1.0 - cos) * size.y * 0.5, p.y * sin)));
        }
        points.push(Vec3::Y * size.y);
        let at = |r: u32, i: u32| 1 + (r - 1) * around + i % around;
        let top = points.len() as u32 - 1;
        let mut faces = Vec::new();
        for i in 0..around {
            faces.push(Face::new(vec![0, at(1, i + 1), at(1, i)]));
            faces.extend((1..rows - 1).map(|r| Face::new(vec![at(r, i), at(r, i + 1), at(r + 1, i + 1), at(r + 1, i)])));
            faces.push(Face::new(vec![at(rows - 1, i), at(rows - 1, i + 1), top]));
        }
        Ok(Self { points, faces })
    }

    /// A slope that rises towards -Z.
    pub fn wedge(size: Vec3) -> Result<Self, String> {
        let s = sound(size)?;
        let (x, z) = (s.x / 2.0, s.z / 2.0);
        let points = vec![
            Vec3::new(-x, 0.0, z),
            Vec3::new(x, 0.0, z),
            Vec3::new(x, 0.0, -z),
            Vec3::new(-x, 0.0, -z),
            Vec3::new(x, s.y, -z),
            Vec3::new(-x, s.y, -z),
        ];
        Ok(of(points, &[&[0, 1, 4, 5], &[3, 2, 1, 0], &[2, 3, 5, 4], &[1, 2, 4], &[3, 0, 5]]))
    }

    /// Stairs that rise towards -Z.
    pub fn stairs(size: Vec3, steps: u32) -> Result<Self, String> {
        let s = sound(size)?;
        let steps = steps.clamp(1, 100);
        let (rise, run) = (s.y / steps as f32, s.z / steps as f32);
        // The side view, seen from +X: z to the left is the front.
        let mut side = vec![Vec2::new(s.z / 2.0, 0.0), Vec2::new(-s.z / 2.0, 0.0), Vec2::new(-s.z / 2.0, s.y)];
        for i in (0..steps).rev() {
            let z = s.z / 2.0 - i as f32 * run;
            if i + 1 < steps {
                side.push(Vec2::new(z - run, (i + 1) as f32 * rise));
            }
            side.push(Vec2::new(z, (i + 1) as f32 * rise));
        }
        let n = side.len() as u32;
        let at = |x: f32| side.iter().map(move |p| Vec3::new(x, p.y, p.x));
        let points = at(s.x / 2.0).chain(at(-s.x / 2.0)).collect();
        let mut faces = vec![Face::new((0..n).collect()), Face::new((n..2 * n).rev().collect())];
        faces.extend((0..n).map(|i| {
            let j = (i + 1) % n;
            Face::new(vec![j, i, n + i, n + j])
        }));
        Ok(Self { points, faces })
    }

    /// A bow over an opening. `wall` is how thick it is.
    pub fn arch(size: Vec3, wall: f32, sides: u32) -> Result<Self, String> {
        let s = sound(size)?;
        let sides = sides.clamp(2, 64);
        let wall = wall.abs().min(s.x * 0.49).min(s.y * 0.98);
        let bow = |wide: f32, high: f32| {
            (0..=sides).map(move |i| {
                let (sin, cos) = (i as f32 / sides as f32 * std::f32::consts::PI).sin_cos();
                Vec2::new(cos * wide, sin * high)
            })
        };
        let (z, n) = (s.z / 2.0, sides + 1);
        let line: Vec<Vec2> = bow(s.x / 2.0, s.y).chain(bow(s.x / 2.0 - wall, s.y - wall)).collect();
        let at = |z: f32| line.iter().map(move |p| Vec3::new(p.x, p.y, z));
        let points = at(z).chain(at(-z)).collect();
        let back = 2 * n;
        let mut faces = Vec::new();
        for i in 0..sides {
            let (a, b, c, e) = (i, i + 1, n + i + 1, n + i);
            faces.push(vec![a, b, c, e]);
            faces.push(vec![back + e, back + c, back + b, back + a]);
            faces.push(vec![b, a, back + a, back + b]);
            faces.push(vec![e, c, back + c, back + e]);
        }
        faces.push(vec![0, n, back + n, back]);
        faces.push(vec![n + sides, sides, back + sides, back + n + sides]);
        Ok(Self { points, faces: faces.into_iter().map(Face::new).collect() })
    }
}

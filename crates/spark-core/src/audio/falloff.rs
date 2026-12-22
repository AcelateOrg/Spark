//! How a 3D sound gets quieter with the distance.

use std::sync::Arc;

use spark_reflect::ReflectEnum;

/// Shape of the way from full volume to silence.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Falloff {
    /// Fast at first, then slowly to nothing.
    #[default]
    Smooth,
    Linear,
    /// As in the open air: half as loud at every doubling of the distance beyond `near`.
    Inverse,
    /// The same everywhere within the range.
    Flat,
    /// `[share of the way from near to range, volume]`, sorted.
    Curve(Arc<[[f32; 2]]>),
}

/// The shapes that have a name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum FalloffShape {
    /// Fast at first, then slowly to nothing.
    #[default]
    #[reflect(name = "smooth")]
    Smooth,
    #[reflect(name = "linear")]
    Linear,
    /// Half as loud at every doubling of the distance beyond `near`.
    #[reflect(name = "inverse")]
    Inverse,
    /// The same everywhere within the range.
    #[reflect(name = "flat")]
    Flat,
}

impl From<FalloffShape> for Falloff {
    fn from(shape: FalloffShape) -> Self {
        match shape {
            FalloffShape::Smooth => Self::Smooth,
            FalloffShape::Linear => Self::Linear,
            FalloffShape::Inverse => Self::Inverse,
            FalloffShape::Flat => Self::Flat,
        }
    }
}

/// Where a 3D sound is heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Reach {
    /// Silent from here on (m).
    pub range: f32,
    /// Full volume up to here (m).
    pub near: f32,
    pub falloff: Falloff,
}

impl Default for Reach {
    fn default() -> Self {
        Self { range: 20.0, near: 0.0, falloff: Falloff::Smooth }
    }
}

/// Share of the range over which an inverse falloff ends in silence.
const INVERSE_END: f32 = 0.2;

impl Falloff {
    /// A curve through points; `None` when there are too few, or they are not numbers.
    pub fn curve(mut points: Vec<[f32; 2]>) -> Option<Self> {
        if !(2..=64).contains(&points.len()) || !points.iter().flatten().all(|v| v.is_finite() && *v >= 0.0) {
            return None;
        }
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        Some(Self::Curve(points.into()))
    }
}

impl Reach {
    pub fn new(range: f32) -> Self {
        Self { range: range.max(0.01), ..Self::default() }
    }

    /// Share of the volume that is left at a distance.
    pub fn gain(&self, distance: f32) -> f32 {
        let near = self.near.clamp(0.0, self.range);
        let t = ((distance - near) / (self.range - near).max(1e-4)).clamp(0.0, 1.0);
        match &self.falloff {
            _ if t >= 1.0 => 0.0,
            Falloff::Smooth => (1.0 - t) * (1.0 - t),
            Falloff::Linear => 1.0 - t,
            Falloff::Flat => 1.0,
            Falloff::Inverse => {
                let near = near.max(1.0);
                near / distance.max(near) * ((1.0 - t) / INVERSE_END).min(1.0)
            }
            Falloff::Curve(points) => {
                let i = points.partition_point(|p| p[0] <= t);
                match (i.checked_sub(1).map(|i| points[i]), points.get(i)) {
                    (Some(a), Some(b)) => a[1] + (b[1] - a[1]) * (t - a[0]) / (b[0] - a[0]).max(1e-6),
                    (Some(a), None) => a[1],
                    (None, b) => b.map_or(0.0, |b| b[1]),
                }
            }
        }
    }
}

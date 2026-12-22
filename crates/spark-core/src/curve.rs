//! Curves and gradients as data: a number or a color that depends on time, life or distance.

use spark_reflect::{FieldType, Reflect, ReflectError, ReflectField, Value};

use crate::color::Color;

/// How a curve goes from one key to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum Ease {
    /// Rounded, without going past the keys.
    #[default]
    #[reflect(name = "smooth")]
    Smooth,
    #[reflect(name = "linear")]
    Linear,
    /// Keeps the value of the last key.
    #[reflect(name = "step")]
    Step,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveKey {
    pub time: f32,
    pub value: f32,
    /// Slopes on the way in and out, in value per unit of time. Without them a smooth curve finds its own.
    pub slopes: Option<[f32; 2]>,
}

/// A number over time. Before the first key and after the last one it keeps their values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curve {
    keys: Vec<CurveKey>,
    pub ease: Ease,
}

impl Curve {
    /// Keys are sorted by time; of two at one time the later one counts from there on.
    pub fn new(mut keys: Vec<CurveKey>, ease: Ease) -> Self {
        keys.retain(|k| k.time.is_finite() && k.value.is_finite());
        keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        Self { keys, ease }
    }

    pub fn from_points(points: &[[f32; 2]], ease: Ease) -> Self {
        Self::new(points.iter().map(|&[time, value]| CurveKey { time, value, slopes: None }).collect(), ease)
    }

    pub fn keys(&self) -> &[CurveKey] {
        &self.keys
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Time of the first and the last key.
    pub fn span(&self) -> (f32, f32) {
        (self.keys.first().map_or(0.0, |k| k.time), self.keys.last().map_or(0.0, |k| k.time))
    }

    /// The value at a time; 0 for a curve without keys.
    pub fn at(&self, time: f32) -> f32 {
        let next = self.keys.partition_point(|k| k.time <= time);
        let Some(a) = next.checked_sub(1).map(|i| self.keys[i]) else { return self.keys.first().map_or(0.0, |k| k.value) };
        let Some(&b) = self.keys.get(next) else { return a.value };
        let width = b.time - a.time;
        let t = (time - a.time) / width;
        match self.ease {
            Ease::Step => a.value,
            Ease::Linear if a.slopes.is_none() && b.slopes.is_none() => a.value + (b.value - a.value) * t,
            _ => {
                let (out, into) = (self.slope(next - 1, true) * width, self.slope(next, false) * width);
                let (t2, t3) = (t * t, t * t * t);
                a.value * (2.0 * t3 - 3.0 * t2 + 1.0) + out * (t3 - 2.0 * t2 + t) + b.value * (3.0 * t2 - 2.0 * t3) + into * (t3 - t2)
            }
        }
    }

    /// Slope at a key: its own, or one that keeps the curve between its neighbours (Fritsch and Butland).
    fn slope(&self, i: usize, out: bool) -> f32 {
        if let Some(slopes) = self.keys[i].slopes {
            return slopes[usize::from(out)];
        }
        let run = |i: usize| (self.keys[i + 1].value - self.keys[i].value) / (self.keys[i + 1].time - self.keys[i].time);
        if self.ease == Ease::Linear {
            return if out { run(i) } else { run(i - 1) };
        }
        if i == 0 || i + 1 == self.keys.len() || self.keys[i].time == self.keys[i - 1].time || self.keys[i].time == self.keys[i + 1].time {
            return 0.0;
        }
        let (a, b) = (run(i - 1), run(i));
        if a * b <= 0.0 { 0.0 } else { 2.0 * a * b / (a + b) }
    }

    /// `n` values spread evenly over 0..1.
    pub fn bake(&self, n: usize) -> Vec<f32> {
        (0..n).map(|i| self.at(i as f32 / (n.max(2) - 1) as f32)).collect()
    }

    fn points(&self) -> Vec<[f32; 2]> {
        self.keys.iter().map(|k| [k.time, k.value]).collect()
    }
}

/// In a component a curve is the list of its points, `[[0, 0.2], [0.5, 1], [1, 0]]`, and always smooth.
impl ReflectField for Curve {
    const FIELD_TYPE: FieldType = <Vec<[f32; 2]>>::FIELD_TYPE;
    fn to_val(&self) -> Value {
        self.points().to_val()
    }
    fn from_val(v: &Value) -> Result<Self, ReflectError> {
        Ok(Self::from_points(&Vec::from_val(v)?, Ease::Smooth))
    }
}

/// A color at a place of a gradient.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct ColorStop {
    /// Where on the gradient, 0 to 1.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub at: f32,
    pub color: Color,
}

impl Default for ColorStop {
    fn default() -> Self {
        Self { at: 0.0, color: Color::WHITE }
    }
}

/// Color of a gradient at a place. The stops are in order; `None` without any.
pub fn gradient(stops: &[ColorStop], at: f32) -> Option<Color> {
    let next = stops.partition_point(|s| s.at <= at);
    let Some(a) = next.checked_sub(1).map(|i| stops[i]) else { return stops.first().map(|s| s.color) };
    let Some(b) = stops.get(next) else { return Some(a.color) };
    Some(a.color.lerp(b.color, (at - a.at) / (b.at - a.at)))
}

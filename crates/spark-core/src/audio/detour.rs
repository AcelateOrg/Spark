//! The way of a sound around a wall. Every frame a few rays look for a point that both sides see, or for a pair of points
//! that see each other: the shortest way found so far is kept and pulled tighter.

use glam::Vec3;

use crate::physics::Physics;
use crate::scene::ObjectId;

/// Points remembered on each side.
const POINTS: usize = 8;
/// New rays from each side in a frame.
const TRIES: u32 = 2;
/// Points of the other side a new one is tried with.
const PAIRS: usize = 3;
/// Frames without a shorter way until the search slows down.
const SETTLED: u32 = 90;
/// Away from the wall a ray hit, in metres.
const OFF_WALL: f32 = 0.3;
/// The way may be this much longer than the straight one (and always some metres).
const LONGEST: f32 = 4.0;
const SPARE: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Way {
    /// Where the listener hears it from.
    pub direction: Vec3,
    /// Metres along the way.
    pub length: f32,
    /// How far it turns in all, in radians.
    turn: f32,
}

impl Way {
    /// What is left after the corners: `least` once it has turned all the way back.
    pub fn open(&self, least: f32) -> f32 {
        let share = (self.turn / std::f32::consts::PI).clamp(0.0, 1.0);
        1.0 - (1.0 - least) * share
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Detour {
    /// Seen by the listener, and by the source.
    near: Vec<Vec3>,
    far: Vec<Vec3>,
    /// The corners of the best way, one or two.
    best: Vec<Vec3>,
    step: u32,
    /// Frames since the way got clearly shorter.
    idle: u32,
}

impl Detour {
    pub fn forget(&mut self) {
        if self.step > 0 {
            *self = Self::default();
        }
    }

    pub fn find(&mut self, physics: &Physics, from: Vec3, to: Vec3, ignore: Option<ObjectId>) -> Option<Way> {
        let straight = from.distance(to);
        let reach = straight * LONGEST + SPARE;
        let sees = |a: Vec3, b: Vec3| {
            let d = a.distance(b);
            d < 0.02 || physics.raycast(a, b - a, d - 0.01, ignore).is_none()
        };
        let holds = |way: &[Vec3]| {
            let mut last = from;
            way.iter().copied().chain([to]).all(|p| sees(std::mem::replace(&mut last, p), p))
        };
        let length = |way: &[Vec3]| {
            let mut last = from;
            way.iter().copied().chain([to]).map(|p| std::mem::replace(&mut last, p).distance(p)).sum::<f32>()
        };
        if !self.best.is_empty() && !holds(&self.best) {
            self.best.clear();
            self.idle = 0;
        }
        let mut best = if self.best.is_empty() { reach } else { length(&self.best) };
        self.step = self.step.wrapping_add(1);
        self.idle = self.idle.saturating_add(1);
        // Nothing new for a while: only a look now and then.
        if self.idle < SETTLED || self.step.is_multiple_of(4) {
            let mut ways: Vec<Vec<Vec3>> = Vec::with_capacity(24);
            for i in 0..TRIES {
                let n = self.step.wrapping_mul(TRIES).wrapping_add(i);
                let mut fresh = [Vec3::ZERO; 2];
                for (k, (side, origin, toward)) in [(&mut self.near, from, to), (&mut self.far, to, from)].into_iter().enumerate() {
                    let p = probe(physics, origin, toward - origin, n, straight.max(2.0), ignore);
                    if side.len() < POINTS {
                        side.push(p)
                    } else {
                        side[n as usize % POINTS] = p
                    }
                    fresh[k] = p;
                }
                let [a, b] = fresh;
                ways.extend([vec![a], vec![b]]);
                for k in 0..PAIRS {
                    let other = (n as usize + k * 3 + 1) % self.near.len();
                    ways.extend([vec![a, self.far[other]], vec![self.near[other], b]]);
                }
            }
            // The best one pulled tight: a corner nearer to the line of its neighbours, somewhere close by, or left out.
            if !self.best.is_empty() {
                let n = self.step;
                let k = n as usize % self.best.len();
                let mut near = |change: &dyn Fn(Vec3) -> Vec3| {
                    let mut way = self.best.clone();
                    way[k] = change(way[k]);
                    ways.push(way);
                };
                let before = if k == 0 { from } else { self.best[k - 1] };
                let after = self.best.get(k + 1).copied().unwrap_or(to);
                let line = after - before;
                let by = [0.5, 0.2, 0.05][n as usize / 2 % 3];
                near(&|p| {
                    let t = ((p - before).dot(line) / line.length_squared().max(1e-6)).clamp(0.0, 1.0);
                    p.lerp(before + line * t, by)
                });
                for i in 0..2 {
                    let size = straight * [0.1, 0.03, 0.01][(n / 2 + i) as usize % 3];
                    near(&|p| p + scatter(n * 2 + i) * size);
                }
                if self.best.len() == 2 {
                    ways.push(vec![self.best[k]]);
                }
            }
            for way in ways {
                let l = length(&way);
                if l < best - 1e-3 && holds(&way) {
                    if l < best * 0.99 {
                        self.idle = 0;
                    }
                    best = l;
                    self.best = way;
                }
            }
        }
        if self.best.is_empty() {
            return None;
        }
        let mut turn = 0.0;
        let mut last = from;
        let mut heading: Option<Vec3> = None;
        for p in self.best.iter().copied().chain([to]) {
            let Some(next) = (p - last).try_normalize() else { continue };
            turn += heading.map_or(0.0, |h| h.angle_between(next));
            heading = Some(next);
            last = p;
        }
        Some(Way { direction: (self.best[0] - from).try_normalize()?, length: best, turn })
    }
}

/// A point in the open from `origin`, spread around the way to `axis`; the first ones look forward.
fn probe(physics: &Physics, origin: Vec3, axis: Vec3, n: u32, range: f32, ignore: Option<ObjectId>) -> Vec3 {
    let axis = axis.try_normalize().unwrap_or(Vec3::X);
    let (u, v) = axis.any_orthonormal_pair();
    // Even over the sphere in any number of steps.
    let share = |x: f64| (f64::from(n) * x).fract() as f32;
    let up = 1.0 - 1.9 * share(0.618_033_988_75);
    let around = std::f32::consts::TAU * share(0.754_877_666_2);
    let side = (1.0 - up * up).max(0.0).sqrt();
    let mut direction = axis * up + (u * around.cos() + v * around.sin()) * side;
    if !n.is_multiple_of(4) {
        // Most ways lead along the floor.
        direction.y *= 0.15;
        direction = direction.try_normalize().unwrap_or(axis);
    }
    let far = range * (0.35 + share(0.569_840_290_998));
    let clear = physics.raycast(origin, direction, far, ignore).map_or(far, |hit| (hit.distance - OFF_WALL).max(0.0));
    origin + direction * clear
}

/// A direction, every time another one.
fn scatter(n: u32) -> Vec3 {
    let share = |x: f64| (f64::from(n) * x).fract() as f32 * 2.0 - 1.0;
    Vec3::new(share(0.819_172_513_396), share(0.671_043_606_703), share(0.549_700_477_901))
}

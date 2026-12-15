//! Orbit Lanterns. Run from the repository root with `cargo run -p hello`.
use spark::prelude::*;
use spark::{Align, TextParams};
use std::f32::consts::TAU;

const LANTERNS: usize = 5;
const LAP_SECONDS: f32 = 5.0;
const CATCH_RADIUS: f32 = 0.21; // Relative to the orbit radius, not the window size.
const SKY: Color = Color::hex(0x101329);
const MINT: Color = Color::hex(0x73f6cc);
const GOLD: Color = Color::hex(0xffc15c);

// Zero turns is 12 o'clock. Screen Y grows down, so positive turns go clockwise.
fn orbit(turns: f32) -> Vec2 {
    Vec2::from_angle(TAU * (turns - 0.25))
}

#[derive(Default)]
struct Lanterns {
    turns: f32,
    lit: usize,
    taps: usize,
    miss_time: f32,
    pulse: f32,
}

impl Lanterns {
    fn in_ring(&self) -> bool {
        let target = orbit((self.lit + 1) as f32 / LANTERNS as f32);
        orbit(self.turns).distance(target) <= CATCH_RADIUS
    }
}

impl Game for Lanterns {
    fn start(&mut self, world: &mut World) {
        world.scene.background = SKY;
    }

    fn update(&mut self, world: &mut World, dt: f32) {
        if world.input.pressed(Key::Escape) {
            world.quit();
        }
        if world.input.pressed(Key::R) {
            *self = Self::default();
            return;
        }
        self.pulse = (self.pulse - dt * 2.0).max(0.0);
        if self.lit == LANTERNS {
            return;
        }

        self.turns = (self.turns + dt / LAP_SECONDS).fract();
        self.miss_time = (self.miss_time - dt).max(0.0);
        // A held key fires only once. Compare points, not angles: the last target spans the end of a lap.
        if world.input.pressed(Key::Space) || world.input.mouse_pressed(MouseButton::Left) {
            self.taps += 1;
            if self.in_ring() {
                self.lit += 1;
                self.pulse = 1.0;
                self.miss_time = 0.0;
            } else {
                self.miss_time = 0.45;
            }
        }
    }

    fn draw(&mut self, world: &mut World) {
        let c = &mut world.canvas;
        let size = c.size();
        let center = size * 0.5;
        let radius = (size.x * 0.37).min(size.y * 0.27);
        let point = |turns| center + orbit(turns) * radius;
        let track = Color::hex(0x47547d);
        let won = self.lit == LANTERNS;

        // Fixed coordinates keep the night sky still when a new round starts.
        for i in 1..=72 {
            let at = size * vec2((i * 43 % 83) as f32 / 83.0, (i * i * 31 % 107) as f32 / 107.0);
            c.circle(at, if i % 6 == 0 { 2.0 } else { 1.0 }, track);
        }
        c.circle(center, radius * 1.24, Color::hex(0x1a2040));
        c.circle(center, radius * 0.83, Color::hex(0x141933));
        for tick in 0..60 {
            let direction = orbit(tick as f32 / 60.0);
            let length = if tick % 3 == 0 { 0.06 } else { 0.025 };
            c.line(center + direction * radius * (1.0 - length), center + direction * radius, 2.0, track);
        }
        c.circle_line(center, radius, 2.0, track);
        for i in 1..=LANTERNS {
            let at = point(i as f32 / LANTERNS as f32);
            let ink = if i <= self.lit { GOLD } else { track };
            if i <= self.lit {
                c.circle(at, radius * 0.17, GOLD.with_alpha(0.12));
                c.circle(at, radius * 0.12, GOLD.with_alpha(0.28));
                if i == self.lit && self.pulse > 0.0 {
                    c.circle_line(at, radius * (0.32 - 0.22 * self.pulse), 3.0, GOLD.with_alpha(self.pulse));
                }
            } else if i == self.lit + 1 {
                let ready = self.in_ring();
                if ready {
                    c.circle(at, radius * CATCH_RADIUS, MINT.with_alpha(0.22));
                }
                c.circle_line(at, radius * CATCH_RADIUS, if ready { 6.0 } else { 3.0 }, MINT);
            }
            // A lit lantern has a solid core. The empty ones are hollow even in grayscale.
            c.line(at, at + vec2(0.0, 0.14 * radius), 3.0, ink);
            c.rect(at - vec2(0.0, 0.081 * radius), vec2(0.093, 0.026) * radius, ink, Align::CENTER);
            c.circle(at + vec2(0.0, 0.14 * radius), 0.018 * radius, ink);
            c.circle(at, radius * 0.084, ink);
            c.circle(at, radius * 0.057, if i <= self.lit { Color::WHITE } else { SKY });
        }
        if !won {
            for i in (0..10).rev() {
                let t = i as f32 / 10.0;
                c.circle(point(self.turns - 0.085 * t), radius * 0.055 * (1.0 - t), MINT.with_alpha(1.0 - t));
            }
            c.circle(point(self.turns), radius * 0.032, Color::WHITE);
        }

        let mut label = |text: &str, y, size, color| {
            c.text(text, vec2(center.x, y), &TextParams { size, color, align: Align::CENTER, ..Default::default() });
        };
        let scale = (size.x / 550.0).min(1.0);
        label("ORBIT LANTERNS", size.y * 0.09, 32.0 * scale, GOLD);
        label(&format!("{} / {LANTERNS}", self.lit), center.y - 12.0 * scale, 42.0 * scale, Color::WHITE);
        let unit = if self.taps == 1 { "tap" } else { "taps" };
        label(&format!("{} {unit}", self.taps), center.y + 32.0 * scale, 19.0 * scale, MINT);
        let hint = if won && self.taps == LANTERNS {
            "Perfect orbit!  All five are lit."
        } else if won {
            "All lit!  Try to win in five taps."
        } else if self.miss_time > 0.0 {
            "Miss!  Catch it on the next pass."
        } else {
            "Space or click when the comet is inside the ring."
        };
        label(hint, size.y * 0.89, 21.0 * scale, Color::WHITE);
        label("R   restart        Esc   quit", size.y * 0.95, 17.0 * scale, MINT);
    }
}

fn main() {
    App::new("Orbit Lanterns").run(Lanterns::default());
}

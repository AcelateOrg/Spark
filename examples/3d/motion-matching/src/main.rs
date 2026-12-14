//! Snowprint: visit each gold seed, then guide the hare home.
mod hare;

use spark::prelude::*;
use spark::{Align, TextParams, animation};

const ROUTE: [(f32, f32); 5] = [(-3.2, -2.2), (3.4, -2.4), (3.0, 2.1), (-3.5, 2.2), (0.0, 0.0)];
const GOLD: Color = Color::hex(0xffac20);
const MINT: Color = Color::hex(0x157578);
const INK: Color = Color::hex(0x191f3b);

#[derive(Default)]
struct Snowprint {
    hare: Option<ObjectId>,
    seeds: Vec<ObjectId>,
    visited: usize,
    tracks: Vec<ObjectId>,
    cursor: usize,
    last_print: Vec3,
    moving: bool,
}

fn piece(world: &mut World, mesh: MeshId, name: &str, xyz: Vec3, size: Vec3, color: Color) -> ObjectId {
    let part = world.spawn(mesh, Material::color(color));
    let obj = &mut world.scene[part];
    obj.name = name.into();
    obj.transform.position = xyz;
    obj.transform.scale = size;
    part
}

impl Snowprint {
    fn destination(&self) -> Option<Vec3> {
        ROUTE.get(self.visited).map(|&(x, z)| vec3(x, 0.0, z))
    }

    fn highlight(&self, world: &mut World) {
        for (i, &id) in self.seeds.iter().enumerate() {
            let seed = &mut world.scene[id];
            let active = i == self.visited;
            seed.material = Material::unlit(if active {
                GOLD
            } else if i < self.visited {
                MINT
            } else {
                INK
            });
            seed.transform.scale = if active { vec3(0.66, 0.87, 0.66) } else { vec3(0.5, 0.08, 0.5) };
            seed.transform.position.y = seed.transform.scale.y * 0.5;
        }
    }

    // Recycle a fixed set of prints. A stationary character never consumes a slot.
    fn footprints(&mut self, world: &mut World, pos: Vec3, rotation: Quat) {
        if pos.distance(self.last_print) < 0.62 {
            return;
        }
        self.last_print = pos;
        for side in [-0.16, 0.16] {
            let mark = &mut world.scene[self.tracks[self.cursor]];
            mark.visible = true;
            mark.transform.position = pos + rotation * vec3(side, 0.015, 0.16);
            mark.transform.rotation = rotation;
            self.cursor = (self.cursor + 1) % self.tracks.len();
        }
    }
}

impl Game for Snowprint {
    fn start(&mut self, world: &mut World) {
        world.scene.background = INK;
        world.scene.sun.direction = vec3(0.3, -1.0, -0.35).normalize();
        world.scene.camera.position = vec3(0.0, 12.0, 9.0);
        world.scene.camera.look_at(Vec3::ZERO);

        let tile = world.add_mesh(MeshData::cube(1.0));
        let ball = world.add_mesh(MeshData::sphere(0.5, 16));
        piece(world, tile, "snow", vec3(0.0, -0.26, 0.0), vec3(11.0, 0.52, 8.0), Color::hex(0xd2edff));
        for x in [-5.0, 5.0] {
            for z in [-3.35, -1.6, 1.2, 3.2] {
                piece(world, ball, "fir", vec3(x, 0.49, z), vec3(0.87, 1.5, 0.87), Color::hex(0x17516a));
                piece(world, ball, "snowcap", vec3(x, 1.03, z), vec3(0.66, 0.75, 0.66), Color::WHITE);
            }
        }
        for (i, (x, z)) in ROUTE.into_iter().enumerate() {
            let id = piece(world, ball, &format!("seed {}", i + 1), vec3(x, 0.0, z), Vec3::ONE, INK);
            self.seeds.push(id);
        }
        self.highlight(world);
        for _ in 0..36 {
            let id = piece(world, ball, "print", Vec3::ZERO, vec3(0.12, 0.025, 0.24), Color::hex(0x698dad));
            world.scene[id].visible = false;
            self.tracks.push(id);
        }
        self.hare = Some(hare::spawn(world, ball));
    }

    fn update(&mut self, world: &mut World, _dt: f32) {
        if world.input.pressed(Key::Escape) {
            world.quit();
        }
        if world.input.pressed(Key::R) {
            world.reset();
            *self = Self::default();
            self.start(world);
            return;
        }
        let Some(id) = self.hare else { return };
        let pos = world.scene.world_position(id);
        let mut velocity = Vec3::ZERO;
        if let Some(goal) = self.destination() {
            let key = |k| if world.input.down(k) { 1.0 } else { 0.0 };
            let mut wish = vec3(key(Key::D) - key(Key::A), 0.0, key(Key::S) - key(Key::W));
            let assist = wish == Vec3::ZERO && world.input.down(Key::Space);
            if assist {
                wish = goal - pos;
            }
            // Leave room for a final stride before the edge of the snow.
            if pos.x.abs() > 4.0 && pos.x * wish.x > 0.0 {
                wish.x = 0.0;
            }
            if pos.z.abs() > 3.0 && pos.z * wish.z > 0.0 {
                wish.z = 0.0;
            }
            if let Some(dir) = wish.try_normalize() {
                world.scene[id].transform.rotation = Quat::from_rotation_y((-dir.x).atan2(-dir.z));
                let fast = if assist { wish.length() > 1.7 } else { world.input.down(Key::LShift) };
                velocity = dir * if fast { hare::BOUND } else { hare::HOP };
            }
        }
        // We request a path, not a named clip. Root motion alone advances the hare.
        self.moving = velocity != Vec3::ZERO;
        animation::set_motion_target(world, id, velocity, velocity.try_normalize()).expect("motion database");
    }

    fn late_update(&mut self, world: &mut World, _dt: f32) {
        let Some(id) = self.hare else { return };
        // Apply the matched displacement once, after animation. A fading stride
        // must not push the hare past the finish or move it after key release.
        if self.moving {
            let from = world.scene.world_position(id);
            let step = animation::root_motion_delta(world, id);
            let limit = vec3(4.2, 0.0, 3.2);
            let to = (from + step).clamp(-limit, limit);
            world.scene.translate_world(id, to - from);
        }
        let pos = world.scene.world_position(id);
        let rotation = world.scene[id].transform.rotation;
        self.footprints(world, pos, rotation);
        if self.destination().is_some_and(|p| p.distance(pos) < 0.72) {
            self.visited += 1;
            self.highlight(world);
        }
        let screen = world.canvas.size();
        world.scene.camera.ortho = Some((11.8 * screen.y / screen.x.max(1.0)).max(10.0));
    }

    fn draw(&mut self, world: &mut World) {
        let Some(id) = self.hare else { return };
        let gait = animation::current(world, id).unwrap_or_default();
        let count = format!("SNOWPRINT     {} / {}      {}", self.visited, ROUTE.len(), gait);
        let hint = if self.destination().is_none() {
            "Home safe!    R   run again"
        } else {
            "WASD   steer      Left Shift   bound      Space   follow gold      R   reset"
        };
        let size = world.canvas.size();
        let scale = (size.x / 800.0).min(1.0);
        let mut label = TextParams { align: Align::CENTER, size: 28.0 * scale, ..Default::default() };
        world.canvas.text(&count, vec2(size.x * 0.5, 40.0), &label);
        label.size = 21.0 * scale;
        world.canvas.text(hint, vec2(size.x * 0.5, size.y - 36.0), &label);
    }
}

fn main() {
    App::new("Snowprint").run(Snowprint::default());
}

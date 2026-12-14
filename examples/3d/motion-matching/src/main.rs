//! Motion matching on a box-built character. Run: `cargo run -p motion-matching`
//! Headless check: `cargo run -p motion-matching -- --headless --frames 120`
//!
//! The rig is built in code (no asset file) so the example shows the whole pipeline: clips with root motion become a
//! pose database, and the desired trajectory from WASD is searched against it every search interval.

use spark::TextParams;
use spark::animation;
use spark::model::{Channel, Clip, Interpolation, ModelData, ModelNode, Primitive, Property};
use spark::motion::MotionMatchingSpec;
use spark::prelude::*;

/// Target speed of the character (m/s): the clips decide the actual root motion speed.
const MOVE_SPEED: f32 = 2.0;
/// Seconds to turn the object toward the requested facing; the lag is what makes a turn clip match.
const TURN_RATE: f32 = 2.6;
/// Camera height above the character and distance behind it.
const CAMERA_HEIGHT: f32 = 3.0;
const CAMERA_DISTANCE: f32 = 6.5;

#[derive(Default)]
struct MotionMatching {
    hero: Option<ObjectId>,
}

impl Game for MotionMatching {
    fn start(&mut self, world: &mut World) {
        world.scene.background = Color::SKY;
        world.scene.sun.direction = vec3(-0.4, -1.0, -0.3).normalize();
        world.scene.sun.intensity = 1.2;

        let ground_mesh = world.add_mesh(MeshData::plane(40.0, 40.0));
        spawn(world, ground_mesh, Color::hex(0x556b55), vec3(0.0, 0.0, 0.0), "ground");

        let cube = world.add_mesh(MeshData::cube(1.0));
        let model = world.assets.add_model(rig(cube));
        let hero = animation::spawn_model(world, model, None).expect("the procedural rig spawns");
        world.scene[hero].name = "Hero".into();

        animation::set_motion_matching(
            world,
            hero,
            Some(MotionMatchingSpec {
                clips: vec!["walk_forward".into(), "turn_left".into(), "turn_right".into(), "stop".into()],
                features: vec!["leg.L".into(), "leg.R".into(), "pelvis".into()],
                trajectory: vec![0.35, 0.7, 1.0],
                ..Default::default()
            }),
        )
        .expect("the clips and bones exist");
        // The clips carry root motion: let it move the object, and steer only the facing from input.
        animation::set_root_motion(world, hero, Some(0), true).expect("the root node exists");
        self.hero = Some(hero);
    }

    fn fixed_update(&mut self, world: &mut World, dt: f32) {
        let Some(hero) = self.hero else { return };
        let mut direction = Vec3::ZERO;
        if world.input.down(Key::W) {
            direction.z -= 1.0;
        }
        if world.input.down(Key::S) {
            direction.z += 1.0;
        }
        if world.input.down(Key::A) {
            direction.x -= 1.0;
        }
        if world.input.down(Key::D) {
            direction.x += 1.0;
        }
        let velocity = direction.normalize_or_zero() * MOVE_SPEED;
        let facing = velocity.try_normalize();
        if let Some(facing) = facing {
            let current = world.scene[hero].transform.rotation * Vec3::NEG_Z;
            let angle = current.cross(facing).y.atan2(current.dot(facing));
            let step = angle.clamp(-TURN_RATE * dt, TURN_RATE * dt);
            world.scene[hero].rotate_y(step);
        }
        let _ = animation::set_motion_target(world, hero, velocity, facing);
    }

    fn late_update(&mut self, world: &mut World, _dt: f32) {
        let Some(hero) = self.hero else { return };
        let position = world.scene.world_position(hero);
        let behind = world.scene[hero].transform.rotation * Vec3::new(0.0, 0.0, 1.0);
        world.scene.camera.position = position + Vec3::Y * CAMERA_HEIGHT + behind * CAMERA_DISTANCE;
        world.scene.camera.look_at(position + Vec3::Y);
    }

    fn draw(&mut self, world: &mut World) {
        let Some(hero) = self.hero else { return };
        let clip = animation::current(world, hero).unwrap_or_else(|| "?".into());
        let text = TextParams { size: 20.0, ..Default::default() };
        world.canvas.text(&format!("motion matching: {clip}"), vec2(16.0, 16.0), &text);
        world.canvas.text("WASD steer   (root motion moves the feet)", vec2(16.0, 44.0), &TextParams { size: 16.0, ..text });
    }
}

/// Spawns a mesh object and returns its id.
fn spawn(world: &mut World, mesh: MeshId, color: Color, position: Vec3, name: &str) -> ObjectId {
    let id = world.spawn(mesh, Material::color(color));
    world.scene[id].transform.position = position;
    world.scene[id].name = name.into();
    id
}

/// A box character built in code: pelvis, torso, head and two legs on hip pivots. No skinning is needed because every
/// part is its own node, so the node transforms alone show the pose.
#[allow(clippy::field_reassign_with_default)] // `ModelData` keeps its dependencies private, so a struct literal is not possible here.
fn rig(cube: MeshId) -> ModelData {
    let meshes = [0x4a90e0, 0x3a6fb0, 0xe0b04a, 0x304a6c]
        .into_iter()
        .map(|color| {
            vec![Primitive {
                mesh: cube,
                material: Material::color(Color::hex(color)),
                skin: None,
                morph_targets: Vec::new(),
                lod: Vec::new(),
            }]
        })
        .collect();

    let mut nodes = vec![
        node("root", None, Vec3::ZERO, Vec3::ONE, None),
        node("pelvis", Some(0), vec3(0.0, 1.0, 0.0), vec3(0.55, 0.35, 0.35), Some(0)),
        node("torso", Some(1), vec3(0.0, 0.35, 0.0), vec3(0.7, 0.55, 0.4), Some(1)),
        node("head", Some(2), vec3(0.0, 0.5, 0.0), Vec3::splat(0.38), Some(2)),
        node("hip.L", Some(1), vec3(0.18, -0.12, 0.0), Vec3::ONE, None),
        node("leg.L", Some(4), vec3(0.0, -0.33, 0.0), vec3(0.16, 0.66, 0.16), Some(3)),
        node("hip.R", Some(1), vec3(-0.18, -0.12, 0.0), Vec3::ONE, None),
        node("leg.R", Some(6), vec3(0.0, -0.33, 0.0), vec3(0.16, 0.66, 0.16), Some(3)),
    ];
    nodes[0].children.push(1);
    nodes[1].children.extend([2, 4, 6]);
    nodes[2].children.push(3);
    nodes[4].children.push(5);
    nodes[6].children.push(7);

    let mut model = ModelData::default();
    model.name = "walker".into();
    model.nodes = nodes;
    model.roots = vec![0];
    model.meshes = meshes;
    model.bounds = Aabb::new(vec3(-0.5, 0.0, -0.4), vec3(0.5, 2.2, 0.4));
    model.clips = vec![
        locomotion("walk_forward", vec3(0.0, 0.0, -1.6), 0.0),
        locomotion("turn_left", vec3(0.0, 0.0, -0.9), 1.4),
        locomotion("turn_right", vec3(0.0, 0.0, -0.9), -1.4),
        stop(),
    ];
    model
}

fn node(name: &str, parent: Option<usize>, translation: Vec3, scale: Vec3, mesh: Option<usize>) -> ModelNode {
    ModelNode {
        name: name.into(),
        parent,
        children: Vec::new(),
        translation,
        rotation: Quat::IDENTITY,
        scale,
        mesh,
        skin: None,
        morph_weights: Vec::new(),
    }
}

/// A one-second clip that moves the root and swings the legs; `yaw` turns the path into a curve.
fn locomotion(name: &str, root_move: Vec3, yaw: f32) -> Clip {
    let duration = 1.0;
    let swing = |phase: f32| -> Channel {
        Channel {
            node: if phase > 0.0 { 4 } else { 6 },
            property: Property::Rotation,
            interpolation: Interpolation::Linear,
            times: vec![0.0, 0.25, 0.5, 0.75, 1.0],
            values: [0.0, 0.5, 0.0, -0.5, 0.0].into_iter().map(|a| Quat::from_rotation_x(a * phase).into()).collect(),
        }
    };
    Clip {
        name: name.into(),
        duration,
        channels: vec![
            translation(0, vec![0.0, duration], vec![Vec3::ZERO, root_move]),
            rotation(0, vec![0.0, duration], vec![Quat::IDENTITY, Quat::from_rotation_y(yaw)]),
            swing(1.0),
            swing(-1.0),
        ],
        morph_channels: Vec::new(),
    }
}

fn stop() -> Clip {
    Clip {
        name: "stop".into(),
        duration: 1.0,
        channels: vec![translation(1, vec![0.0, 0.5, 1.0], vec![vec3(0.0, 1.0, 0.0), vec3(0.0, 0.99, 0.0), vec3(0.0, 1.0, 0.0)])],
        morph_channels: Vec::new(),
    }
}

fn translation(node: usize, times: Vec<f32>, values: Vec<Vec3>) -> Channel {
    Channel {
        node,
        property: Property::Translation,
        interpolation: Interpolation::Linear,
        times,
        values: values.into_iter().map(|v| v.extend(0.0)).collect(),
    }
}

fn rotation(node: usize, times: Vec<f32>, values: Vec<Quat>) -> Channel {
    Channel {
        node,
        property: Property::Rotation,
        interpolation: Interpolation::Linear,
        times,
        values: values.into_iter().map(Quat::into).collect(),
    }
}

fn main() {
    App::new("Spark - Motion matching").run(MotionMatching::default());
}

//! One ellipsoid mesh, three paints and a small joint tree. No imported assets.
use spark::model::{Channel, Clip, Interpolation, ModelData, ModelNode, Primitive, Property};
use spark::prelude::*;
use spark::{animation, motion::MotionMatchingSpec};

pub const HOP: f32 = 2.2;
pub const BOUND: f32 = 4.4;

fn node(model: &mut ModelData, parent: Option<usize>, name: &str, position: Vec3, size: Vec3, paint: Option<usize>) -> usize {
    let index = model.nodes.len();
    model.nodes.push(ModelNode {
        name: name.into(),
        parent,
        children: Vec::new(),
        translation: position,
        rotation: Quat::IDENTITY,
        scale: size,
        mesh: paint,
        skin: None,
        morph_weights: Vec::new(),
    });
    if let Some(p) = parent {
        model.nodes[p].children.push(index);
    } else {
        model.roots.push(index);
    }
    index
}

// Local -Z is forward. The root travels exactly speed * period meters per loop;
// a separate joint lifts the whole animal without lifting the controller.
fn gait(name: &str, speed: f32, period: f32, lift: f32) -> Clip {
    let channel = |node: usize, offsets: [Vec3; 5]| Channel {
        node,
        property: Property::Translation,
        interpolation: Interpolation::Linear,
        times: vec![0.0, period * 0.25, period * 0.5, period * 0.75, period],
        values: offsets.map(|v| v.extend(0.0)).to_vec(),
    };
    let travel = [0.0, 0.25, 0.5, 0.75, 1.0].map(|t| Vec3::NEG_Z * (t * speed * period));
    let bounce = [0.0, 0.48, 1.0, 0.48, 0.0].map(|t| Vec3::Y * (0.32 + t * lift));
    let paws = [0.0, 0.4, 1.0, 0.25, 0.0].map(|t| vec3(0.0, -0.22, 0.06 + t * lift));
    Clip {
        name: name.into(),
        duration: period,
        channels: vec![channel(0, travel), channel(1, bounce), channel(2, paws)],
        morph_channels: vec![],
    }
}

pub fn spawn(world: &mut World, ball: MeshId) -> ObjectId {
    let mut model = ModelData::default();
    for color in [0xffe6c6, 0xd2523a, 0x20243d] {
        model.meshes.push(vec![Primitive {
            mesh: ball,
            material: Material::color(Color::hex(color)),
            skin: None,
            morph_targets: vec![],
            lod: vec![],
        }]);
    }
    model.name = "Hare".into();
    model.bounds = Aabb::new(vec3(-0.3, 0.0, -0.66), vec3(0.3, 1.18, 0.56));

    // The first three joints are the three animated tracks above. Mesh parts
    // are leaves, so their nonuniform scale never distorts another joint.
    let root = node(&mut model, None, "root", Vec3::ZERO, Vec3::ONE, None);
    let body = Some(node(&mut model, Some(root), "body", Vec3::Y * 0.32, Vec3::ONE, None));
    let feet = Some(node(&mut model, body, "feet", vec3(0.0, -0.22, 0.06), Vec3::ONE, None));
    node(&mut model, body, "coat", Vec3::ZERO, vec3(0.53, 0.5, 0.78), Some(0));
    node(&mut model, body, "scarf", vec3(0.0, 0.1, -0.24), vec3(0.58, 0.18, 0.44), Some(1));
    node(&mut model, body, "head", vec3(0.0, 0.24, -0.37), Vec3::splat(0.5), Some(0));
    node(&mut model, body, "tail", vec3(0.0, 0.06, 0.41), Vec3::splat(0.27), Some(0));
    for (side, x) in [("left", -1.0), ("right", 1.0)] {
        let ear = node(&mut model, body, &format!("{side} ear"), vec3(x * 0.11, 0.57, -0.31), vec3(0.13, 0.54, 0.14), Some(0));
        model.nodes[ear].rotation = Quat::from_rotation_z(-0.24 * x);
        node(&mut model, body, &format!("{side} eye"), vec3(x * 0.14, 0.3, -0.57), Vec3::splat(0.075), Some(2));
        node(&mut model, feet, &format!("{side} paw"), vec3(x * 0.17, 0.0, 0.0), vec3(0.19, 0.2, 0.45), Some(0));
    }
    model.clips = vec![gait("sniff", 0.0, 1.2, 0.025), gait("hop", HOP, 0.49, 0.14), gait("bound", BOUND, 0.43, 0.3)];
    let spec = MotionMatchingSpec {
        clips: model.clips.iter().map(|clip| clip.name.clone()).collect(),
        features: vec!["body".into(), "feet".into()],
        // End-of-clip paths are clamped while playback loops. Leave some
        // travel after the last sampled stride so it cannot impersonate idle.
        sample: 0.25,
        trajectory: vec![0.1, 0.2, 0.4],
        ..Default::default()
    };
    let id = world.assets.add_model(model);
    let hare = animation::spawn_model(world, id, None).expect("hare rig");
    animation::set_motion_matching(world, hare, Some(spec)).expect("registered gaits and feature joints");
    animation::set_root_motion(world, hare, Some(root), false).expect("root joint");
    hare
}

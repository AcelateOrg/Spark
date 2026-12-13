use spark_core::physics::CharacterConfig;
use spark_core::{
    Body, BodyKind, Game, Joint, JointKind, JointMotor, Material, MeshData, ObjectId, Quat, QueryOptions, Shape, Vec3, World, run_frame,
};
use spark_physics::RapierBackend;

struct Nothing;
impl Game for Nothing {}

fn setup() -> World {
    let mut world = World::new();
    world.physics_mut().set_backend(Box::new(RapierBackend::new()));
    let plane = world.add_mesh(MeshData::plane(20.0, 20.0));
    let ground = world.spawn(plane, Material::default());
    world.scene[ground].body = Some(Body::fixed());
    world
}

fn run(world: &mut World, seconds: f32) -> usize {
    let mut events = 0;
    let frames = (seconds * 60.0) as usize;
    for _ in 0..frames {
        run_frame(&mut Nothing, world, 1.0 / 60.0);
        events += world.physics().events.len();
    }
    events
}

#[test]
fn box_falls_and_lands_on_plane() {
    let mut world = setup();
    let cube = world.add_mesh(MeshData::cube(1.0));
    let id = world.spawn(cube, Material::default());
    world.scene[id].transform.position = Vec3::new(0.0, 5.0, 0.0);
    world.scene[id].body = Some(Body::dynamic());

    let events = run(&mut world, 3.0);
    let y = world.scene[id].transform.position.y;
    assert!((y - 0.5).abs() < 0.05, "cube rests on the plane, y = {y}");
    assert!(events >= 1, "landing produced a collision event");
    let v = world.scene[id].body.as_ref().unwrap().velocity;
    assert!(v.length() < 0.1, "cube is at rest, v = {v}");

    let hit = world.physics().raycast(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y, 100.0, None).expect("hit");
    assert_eq!(hit.object, id);
    assert!((hit.point.y - 1.0).abs() < 0.05, "top of the cube, {:?}", hit.point);
    let hit = world.physics().raycast(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y, 100.0, Some(id)).expect("hit");
    assert!(hit.point.y.abs() < 0.01, "ignore skips the cube, {:?}", hit.point);
}

#[test]
fn teleport_velocity_impulse_and_destroy() {
    let mut world = setup();
    let ball = world.add_mesh(MeshData::sphere(0.5, 12));
    let id = world.spawn(ball, Material::default());
    world.scene[id].transform.position = Vec3::new(0.0, 0.5, 0.0);
    world.scene[id].body = Some(Body { gravity_scale: 0.0, ..Body::dynamic() });
    run(&mut world, 0.1);

    world.scene[id].transform.position = Vec3::new(3.0, 4.0, 0.0);
    run(&mut world, 1.0 / 60.0);
    assert!(world.scene[id].transform.position.distance(Vec3::new(3.0, 4.0, 0.0)) < 0.01, "teleported");

    world.scene[id].body.as_mut().unwrap().velocity = Vec3::new(2.0, 0.0, 0.0);
    run(&mut world, 1.0);
    let x = world.scene[id].transform.position.x;
    assert!((x - 5.0).abs() < 0.1, "moved 2 m in 1 s, x = {x}");

    world.scene[id].body.as_mut().unwrap().velocity = Vec3::ZERO;
    run(&mut world, 1.0 / 60.0);
    world.scene[id].body.as_mut().unwrap().impulse = Vec3::new(0.0, 0.0, 1.0);
    run(&mut world, 1.0 / 60.0);
    assert!(world.scene[id].body.as_ref().unwrap().velocity.z > 0.1, "impulse applied");

    world.destroy_object(id);
    run(&mut world, 1.0 / 60.0);
    assert!(world.physics().raycast(Vec3::new(3.0, 10.0, 0.0), Vec3::NEG_Y, 7.0, None).is_none());
}

#[test]
fn collider_edits_use_the_new_mass_for_queries_and_same_step_impulses() {
    let mut world = setup();
    let id = ball_at(&mut world, Vec3::Y * 4.0, Body { mass: Some(2.0), gravity_scale: 0.0, ..Body::dynamic() });
    spark_core::physics::sync(&mut world).unwrap();
    world.scene[id].body.as_mut().unwrap().mass = Some(4.0);
    spark_core::physics::sync(&mut world).unwrap();
    assert!((world.physics().body_mass(id).unwrap() - 4.0).abs() < 1e-4);

    // A material edit must not change the mass used by this step's impulse.
    let body = world.scene[id].body.as_mut().unwrap();
    body.friction = 0.25;
    body.impulse = Vec3::X * 8.0;
    spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
    assert!((world.scene[id].body.as_ref().unwrap().velocity.x - 2.0).abs() < 1e-4);
}

#[test]
fn sensor_reports_overlap() {
    let mut world = setup();
    let cube = world.add_mesh(MeshData::cube(1.0));
    let zone = world.spawn(cube, Material::default());
    world.scene[zone].transform.position = Vec3::new(0.0, 2.0, 0.0);
    world.scene[zone].transform.scale = Vec3::splat(2.0);
    world.scene[zone].body = Some(Body { sensor: true, ..Body::fixed() });
    let id = world.spawn(cube, Material::default());
    world.scene[id].transform.position = Vec3::new(0.0, 6.0, 0.0);
    world.scene[id].body = Some(Body::dynamic());

    let mut entered = false;
    let mut left = false;
    for _ in 0..180 {
        run_frame(&mut Nothing, &mut world, 1.0 / 60.0);
        for c in &world.physics().events {
            if c.sensor && (c.a == zone || c.b == zone) {
                if c.started { entered = true } else { left = true }
            }
        }
    }
    assert!(entered && left, "fell through the sensor: entered={entered} left={left}");
    assert!((world.scene[id].transform.position.y - 0.5).abs() < 0.05);
}

fn ball_at(world: &mut World, at: Vec3, body: Body) -> ObjectId {
    let mesh = world.add_mesh(MeshData::sphere(0.5, 12));
    let id = world.spawn(mesh, Material::default());
    world.scene[id].transform.position = at;
    world.scene[id].body = Some(body);
    id
}

fn only(layer: &str) -> QueryOptions {
    QueryOptions { layers: vec![layer.into()], ..Default::default() }
}

#[test]
fn layers_decide_what_collides() {
    let mut world = setup();
    world.physics_mut().set_layers_collide("ghost", "default", false);
    let ghost = ball_at(&mut world, Vec3::new(0.0, 2.0, 0.0), Body { layer: "ghost".into(), ..Body::dynamic() });
    let solid = ball_at(&mut world, Vec3::new(3.0, 2.0, 0.0), Body::dynamic());
    run(&mut world, 1.5);
    assert!(world.scene[ghost].transform.position.y < -1.0, "falls through the ground");
    assert!((world.scene[solid].transform.position.y - 0.5).abs() < 0.05, "lands");

    // Turned back on while it lies on the ground: a sleeping body notices.
    run(&mut world, 3.0);
    world.physics_mut().set_layers_collide("default", "default", false);
    run(&mut world, 1.0);
    assert!(world.scene[solid].transform.position.y < -1.0, "the ground is gone for it");
}

#[test]
fn queries_see_layers_sensors_and_everything_on_the_way() {
    let mut world = setup();
    let near = ball_at(&mut world, Vec3::new(0.0, 5.0, 0.0), Body { layer: "a".into(), ..Body::fixed() });
    let far = ball_at(&mut world, Vec3::new(0.0, 3.0, 0.0), Body { layer: "b".into(), ..Body::fixed() });
    let sensor = ball_at(&mut world, Vec3::new(0.0, 7.0, 0.0), Body { sensor: true, ..Body::fixed() });
    run(&mut world, 1.0 / 60.0);
    let (from, down) = (Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y);
    let p = world.physics();
    assert_eq!(p.raycast_with(from, down, 100.0, &QueryOptions::default()).unwrap().object, near);
    assert_eq!(p.raycast_with(from, down, 100.0, &only("b")).unwrap().object, far);
    assert!(p.raycast_with(from, down, 100.0, &only("nobody")).is_none());
    let with_sensors = QueryOptions { sensors: true, ..Default::default() };
    assert_eq!(p.raycast_with(from, down, 100.0, &with_sensors).unwrap().object, sensor);
    let all: Vec<ObjectId> = p.raycast_all(from, down, 100.0, &QueryOptions::default()).iter().map(|h| h.object).collect();
    assert_eq!(all[..2], [near, far]);
    assert_eq!(all.len(), 3, "and the ground");

    let sphere = Shape::Sphere { radius: 0.6 };
    assert_eq!(p.overlap(sphere, Vec3::new(0.0, 4.0, 0.0), Quat::IDENTITY, &QueryOptions::default()), [near, far]);
    assert_eq!(p.overlap(sphere, Vec3::new(0.0, 4.0, 0.0), Quat::IDENTITY, &only("a")), [near]);
    assert!(p.overlap(sphere, Vec3::new(9.0, 4.0, 0.0), Quat::IDENTITY, &QueryOptions::default()).is_empty());

    let hit = p.sweep(Shape::Sphere { radius: 0.25 }, from, Quat::IDENTITY, down, 100.0, &QueryOptions::default()).expect("hit");
    assert_eq!(hit.object, near);
    assert!((hit.distance - 4.25).abs() < 0.02, "{hit:?}");
    assert!(hit.point.distance(Vec3::new(0.0, 5.5, 0.0)) < 0.02 && hit.normal.y > 0.99, "{hit:?}");
    // A thick sweep beside a thin ray.
    let side = Vec3::new(0.6, 10.0, 0.0);
    assert_ne!(p.raycast(side, down, 100.0, None).unwrap().object, near);
    let thick = p.sweep(Shape::Sphere { radius: 0.25 }, side, Quat::IDENTITY, down, 100.0, &QueryOptions::default());
    assert_eq!(thick.unwrap().object, near);
}

#[test]
fn multibody_falls_back_when_the_child_is_no_longer_dynamic() {
    let mut world = setup();
    // Alternate switched and untouched pairs in object order. A joint on either
    // side of a batch of replacements must stay attached to the right two bodies.
    let pairs: Vec<_> = (0..24)
        .map(|i| {
            let origin = Vec3::X * (i as f32 * 4.0);
            let a = ball_at(&mut world, origin + Vec3::Y * 5.0, Body::dynamic());
            let b = ball_at(&mut world, origin + Vec3::Y * 7.0, Body::dynamic());
            let mut joint = Joint::at(&world, a, b, JointKind::Ball, origin + Vec3::Y * 6.0, Vec3::Y).unwrap();
            joint.multibody = true;
            (a, b, world.physics_mut().add_joint(joint))
        })
        .collect();
    for kind in [BodyKind::Dynamic, BodyKind::Static, BodyKind::Kinematic, BodyKind::Dynamic] {
        for &(_, b, _) in pairs.iter().step_by(2) {
            world.scene[b].body.as_mut().unwrap().kind = kind;
        }
        run(&mut world, 0.1);
        for &(a, b, id) in &pairs {
            let joint = world.physics().joint(id).expect("live pair");
            assert_eq!((joint.a, joint.b), (a, b));
            let distance = world.scene.world_position(a).distance(world.scene.world_position(b));
            assert!((distance - 2.0).abs() < 0.05, "{kind:?}: {distance}");
        }
    }
}

#[test]
fn long_loaded_chain_winches_and_releases_its_bodies_far_from_the_origin() {
    use spark_core::rope::{self, RopeEnd, RopeOptions};
    let mut world = setup();
    let hook = Vec3::new(4096.0, 18.0, -8192.0);
    let load = ball_at(&mut world, hook - Vec3::Y * 10.5, Body { mass: Some(50.0), ..Body::dynamic() });
    let options = RopeOptions { segments: 40, density: 0.5, ..RopeOptions::default() };
    let id = rope::spawn(&mut world, RopeEnd::Point(hook), RopeEnd::Object(load), &options).unwrap();
    run(&mut world, 0.1);
    assert!((world.scene.world_position(load).y - 7.5).abs() < 0.06);
    rope::set_length(&mut world, id, 8.0).unwrap();
    run(&mut world, 0.1);
    assert!((world.scene.world_position(load).y - 9.5).abs() < 0.06);
    let chain = world.physics().rope(id).unwrap();
    assert!(chain.tension.is_finite() && chain.tension > 400.0);
    let segments = chain.segments().to_vec();
    for &segment in &segments {
        let body = world.scene[segment].body.as_ref().unwrap();
        assert!(matches!(body.shape, Shape::Capsule { height, .. } if (height - 0.2).abs() < 1e-5));
        assert!((world.physics().body_mass(segment).unwrap() - 0.1).abs() < 1e-4);
    }
    assert!(rope::remove(&mut world, id));
    run(&mut world, 1.0 / 60.0);
    assert!(world.physics().joints().next().is_none());
    assert!(segments.iter().all(|&id| !world.scene.contains(id) && world.physics().body_mass(id).is_none()));
    assert!(world.scene[load].body.as_ref().unwrap().velocity.y < 0.0);
}

#[test]
fn compliant_cables_stretch_under_load_and_recover_with_similar_strain_at_two_resolutions() {
    use spark_core::rope::{self, RopeEnd, RopeOptions};
    let mut world = setup();
    let mut loads = Vec::new();
    for (x, segments) in [(-2.0, 4), (2.0, 8)] {
        let hook = Vec3::new(x, 8.5, 0.0);
        let load = ball_at(&mut world, hook - Vec3::Y * 4.5, Body { mass: Some(5.0), ..Body::dynamic() });
        let options = RopeOptions { segments, stiffness: 0.0, ..RopeOptions::default() };
        let cable = rope::spawn(&mut world, RopeEnd::Point(hook), RopeEnd::Object(load), &options).unwrap();
        loads.push((load, cable));
    }
    run(&mut world, 1.0);
    let mut extensions = Vec::new();
    for &(load, cable) in &loads {
        let extension = 4.0 - world.scene.world_position(load).y;
        assert!((0.2..0.75).contains(&extension), "spring extension: {extension}");
        assert!((world.physics().rope(cable).unwrap().length - 4.0).abs() < 1e-4);
        extensions.push(extension);
        world.scene[load].body.as_mut().unwrap().gravity_scale = 0.0;
    }
    assert!((extensions[0] - extensions[1]).abs() < 0.08, "segment count changed the material: {extensions:?}");
    run(&mut world, 1.0);
    for (load, cable) in loads {
        let displacement = (4.0 - world.scene.world_position(load).y).abs();
        assert!(displacement < 0.15, "unloaded length did not recover: {displacement}");
        rope::cut(&mut world, cable, 2).unwrap();
        assert_eq!(world.physics().rope(cable).unwrap().segments().len(), 2);
    }
    run(&mut world, 0.1);
    assert_eq!(world.physics().joints().count(), 4);
}

#[test]
fn offset_chassis_wheels_and_downforce_follow_the_mass_centre() {
    use spark_core::vehicle::{Drivetrain, Vehicle, VehicleTuning, Wheel};
    let mut world = setup();
    world.physics_mut().gravity = Vec3::ZERO;
    let offset = Vec3::X * 0.5;
    let chassis = || Body {
        mass: Some(1200.0),
        colliders: vec![spark_core::ColliderPart {
            position: offset,
            shape: Shape::Box { size: Vec3::new(1.8, 0.4, 3.0) },
            ..Default::default()
        }],
        ..Body::dynamic()
    };
    let car = || Vehicle::new(vec![Wheel { position: offset, ..Wheel::default() }], VehicleTuning::default());

    // Both wheel models: a contact directly below the yaw axis has no tangential speed.
    let grounded = [world.spawn_empty(), world.spawn_empty()];
    for (i, id) in grounded.into_iter().enumerate() {
        let object = &mut world.scene[id];
        object.transform.position = Vec3::new(i as f32 * 4.0, 0.55, 0.0);
        object.body = Some(Body { angular_velocity: Vec3::Y * 2.0, ..chassis() });
        object.vehicle = Some(if i == 0 { car() } else { car().with_drivetrain(Drivetrain::default()) });
    }

    // In the air only 800 N of aero load should act on the body, without a roll moment.
    let airborne = world.spawn_empty();
    world.scene[airborne].transform.position = Vec3::Y * 10.0;
    world.scene[airborne].body = Some(Body { velocity: Vec3::NEG_Z * 20.0, ..chassis() });
    world.scene[airborne].vehicle = Some(car().with_drivetrain(Drivetrain { downforce: 2.0, ..Drivetrain::default() }));
    spark_core::physics::sync(&mut world).unwrap();
    let dt = 1.0 / 60.0;
    spark_core::physics::step(&mut world, dt).unwrap();

    for (i, id) in grounded.into_iter().enumerate() {
        let wheel = world.scene[id].vehicle.as_ref().unwrap().state[0];
        assert!(wheel.contact && (wheel.point.x - (i as f32 * 4.0 + offset.x)).abs() < 1e-4, "{wheel:?}");
        assert!(wheel.angular_velocity.abs() < 1e-4 && wheel.slip_ratio.abs() < 1e-4, "{wheel:?}");
    }
    let body = world.scene[airborne].body.as_ref().unwrap();
    assert!((body.velocity.y + 800.0 * dt / 1200.0).abs() < 1e-5);
    assert!(body.angular_velocity.length() < 1e-5, "aero rolled the chassis: {:?}", body.angular_velocity);
}

#[test]
fn drivetrain_brakes_only_the_selected_wheels_until_the_handbrake_is_set() {
    use spark_core::vehicle::{Drivetrain, Vehicle, VehicleTuning, Wheel};
    let mut world = setup();
    // In the air only the brake torques act on these free-spinning wheels.
    let chassis = ball_at(&mut world, Vec3::Y * 10.0, Body::dynamic());
    let wheels = vec![
        Wheel { position: Vec3::NEG_Z, brake: true, ..Wheel::default() },
        Wheel { position: Vec3::Z, brake: false, ..Wheel::default() },
    ];
    let mut vehicle = Vehicle::new(wheels, VehicleTuning::default()).with_drivetrain(Drivetrain::default());
    vehicle.wheel_velocity.fill(30.0);
    vehicle.input.brake = 1.0;
    world.scene[chassis].vehicle = Some(vehicle);
    run(&mut world, 1.0 / 60.0);
    let car = world.scene[chassis].vehicle.as_mut().unwrap();
    assert!(car.wheel_velocity[0] < 30.0);
    assert_eq!(car.wheel_velocity[1], 30.0);
    car.input.handbrake = true;
    run(&mut world, 1.0 / 60.0);
    let car = world.scene[chassis].vehicle.as_ref().unwrap();
    assert_eq!(car.wheel_velocity[1], 0.0);
    assert!(car.drivetrain.is_some());
}

#[test]
fn joints_hold_limit_and_drive() {
    let mut world = setup();
    let free = || Body { gravity_scale: 0.0, ..Body::dynamic() };
    // A rope: the ball hangs at its length.
    let hook = ball_at(&mut world, Vec3::new(0.0, 10.0, 0.0), Body::fixed());
    let weight = ball_at(&mut world, Vec3::new(0.0, 8.5, 0.0), Body::dynamic());
    let mut rope = Joint::at(&world, hook, weight, JointKind::Rope { length: 3.0 }, Vec3::ZERO, Vec3::Y).unwrap();
    rope.frame_a.0 = Vec3::ZERO;
    rope.frame_b.0 = Vec3::ZERO;
    let rope = world.physics_mut().add_joint(rope);
    // A slider with a limit, pushed by its motor.
    let base = ball_at(&mut world, Vec3::new(5.0, 4.0, 0.0), Body::fixed());
    let cart = ball_at(&mut world, Vec3::new(5.0, 6.0, 0.0), free());
    let mut slider =
        Joint::at(&world, base, cart, JointKind::Slider { limits: Some([-1.0, 1.5]) }, Vec3::new(5.0, 6.0, 0.0), Vec3::X).unwrap();
    slider.motor = Some(JointMotor { speed: 2.0, force: 1000.0 });
    let slider = world.physics_mut().add_joint(slider);
    // A hinge with a motor.
    let post = ball_at(&mut world, Vec3::new(-5.0, 4.0, 0.0), Body::fixed());
    let wheel = ball_at(&mut world, Vec3::new(-5.0, 6.0, 0.0), free());
    let mut hinge = Joint::at(&world, post, wheel, JointKind::Hinge { limits: None }, Vec3::new(-5.0, 6.0, 0.0), Vec3::Z).unwrap();
    hinge.motor = Some(JointMotor { speed: 3.0, force: 1000.0 });
    world.physics_mut().add_joint(hinge);
    // Glued: follows its partner.
    let a = ball_at(&mut world, Vec3::new(0.0, 4.0, 8.0), free());
    let b = ball_at(&mut world, Vec3::new(1.5, 4.0, 8.0), free());
    world.scene[a].body.as_mut().unwrap().velocity = Vec3::new(0.0, 0.0, 1.0);
    let glue = Joint::at(&world, a, b, JointKind::Fixed, Vec3::new(0.0, 4.0, 8.0), Vec3::Y).unwrap();
    world.physics_mut().add_joint(glue);
    run(&mut world, 3.0);

    let y = world.scene[weight].transform.position.y;
    assert!((y - 7.0).abs() < 0.15, "hangs 3 m below, y = {y}");
    let at = world.scene[cart].transform.position;
    assert!((at.x - 6.5).abs() < 0.1 && (at.y - 6.0).abs() < 0.1, "stopped by its limit: {at}");
    let spin = world.scene[wheel].body.as_ref().unwrap().angular_velocity;
    assert!((spin.z - 3.0).abs() < 0.2, "turns: {spin}");
    let gap = world.scene[a].transform.position.distance(world.scene[b].transform.position);
    assert!((gap - 1.5).abs() < 0.05, "glued, {gap}");

    // The motor turns around, the joint goes away with one of its objects.
    world.physics_mut().joint_mut(slider).unwrap().motor = Some(JointMotor { speed: -2.0, force: 1000.0 });
    run(&mut world, 3.0);
    assert!((world.scene[cart].transform.position.x - 4.0).abs() < 0.1, "{}", world.scene[cart].transform.position);
    assert!(world.physics_mut().remove_joint(rope) && !world.physics_mut().remove_joint(rope));
    run(&mut world, 2.0);
    assert!(world.scene[weight].transform.position.y < 1.0, "fell");
    world.destroy_object(cart);
    run(&mut world, 1.0 / 60.0);
    assert!(world.physics().joint(slider).is_none());

    assert!(Joint::at(&world, a, a, JointKind::Ball, Vec3::ZERO, Vec3::Y).is_err());
    world.scene[b].body = None;
    assert!(Joint::at(&world, a, b, JointKind::Ball, Vec3::ZERO, Vec3::Y).is_err());
    run(&mut world, 0.1);
    world.physics_mut().clear();
    assert_eq!(world.physics().joints().count(), 0);
}

#[test]
fn each_joint_type_holds_its_exact_constraint() {
    let mut world = setup();
    let free = || Body { gravity_scale: 0.0, ..Body::dynamic() };

    // A hinge turns but its two bodies stay at the anchor.
    let post = ball_at(&mut world, Vec3::new(0.0, 4.0, 0.0), Body::fixed());
    let wheel = ball_at(&mut world, Vec3::new(0.0, 4.0, 0.0), free());
    let hinge = Joint::at(&world, post, wheel, JointKind::Hinge { limits: None }, Vec3::new(0.0, 4.0, 0.0), Vec3::Z).unwrap();
    world.physics_mut().add_joint(hinge);
    world.scene[wheel].body.as_mut().unwrap().angular_velocity = Vec3::new(0.0, 0.0, 4.0);

    // A slider only translates along its axis, even with velocity across it.
    let rail = ball_at(&mut world, Vec3::new(5.0, 4.0, 0.0), Body::fixed());
    let cart = ball_at(&mut world, Vec3::new(5.0, 4.0, 0.0), free());
    let slider = Joint::at(&world, rail, cart, JointKind::Slider { limits: None }, Vec3::new(5.0, 4.0, 0.0), Vec3::X).unwrap();
    world.physics_mut().add_joint(slider);
    world.scene[cart].body.as_mut().unwrap().velocity = Vec3::new(1.0, 2.0, 2.0);

    // A ball turns freely around a fixed point.
    let ball_post = ball_at(&mut world, Vec3::new(10.0, 4.0, 0.0), Body::fixed());
    let ball = ball_at(&mut world, Vec3::new(10.0, 4.0, 0.0), free());
    let ball_joint = Joint::at(&world, ball_post, ball, JointKind::Ball, Vec3::new(10.0, 4.0, 0.0), Vec3::Y).unwrap();
    world.physics_mut().add_joint(ball_joint);
    world.scene[ball].body.as_mut().unwrap().angular_velocity = Vec3::new(4.0, 0.0, 0.0);

    // Fixed keeps both the distance and the relative rotation.
    let glued = ball_at(&mut world, Vec3::new(15.0, 4.0, 0.0), Body::fixed());
    let follower = ball_at(&mut world, Vec3::new(16.0, 4.0, 0.0), free());
    let glue = Joint::at(&world, glued, follower, JointKind::Fixed, Vec3::new(16.0, 4.0, 0.0), Vec3::Y).unwrap();
    world.physics_mut().add_joint(glue);
    world.scene[follower].body.as_mut().unwrap().velocity = Vec3::new(0.0, 0.0, 3.0);
    world.scene[follower].body.as_mut().unwrap().angular_velocity = Vec3::new(0.0, 3.0, 0.0);

    // A rope stops the fall at its length.
    let hook = ball_at(&mut world, Vec3::new(20.0, 10.0, 0.0), Body::fixed());
    let weight = ball_at(&mut world, Vec3::new(20.0, 8.0, 0.0), Body::dynamic());
    let mut rope = Joint::at(&world, hook, weight, JointKind::Rope { length: 3.0 }, Vec3::ZERO, Vec3::Y).unwrap();
    rope.frame_a.0 = Vec3::ZERO;
    rope.frame_b.0 = Vec3::ZERO;
    world.physics_mut().add_joint(rope);

    // A spring pulls the anchors toward its rest length.
    let spring_post = ball_at(&mut world, Vec3::new(25.0, 10.0, 0.0), Body::fixed());
    let spring_weight = ball_at(&mut world, Vec3::new(25.0, 6.0, 0.0), free());
    let mut spring = Joint::at(
        &world,
        spring_post,
        spring_weight,
        JointKind::Spring { length: 1.0, stiffness: 300.0, damping: 20.0 },
        Vec3::ZERO,
        Vec3::Y,
    )
    .unwrap();
    spring.frame_a.0 = Vec3::ZERO;
    spring.frame_b.0 = Vec3::ZERO;
    world.physics_mut().add_joint(spring);

    run(&mut world, 2.0);

    let hinge_at = world.scene[wheel].transform.position;
    assert!(hinge_at.distance(Vec3::new(0.0, 4.0, 0.0)) < 0.05, "a hinge does not translate: {hinge_at}");
    assert!(
        world.scene[wheel].transform.rotation.dot(Quat::IDENTITY).abs() < 0.9,
        "and it does turn: {}",
        world.scene[wheel].transform.rotation
    );

    let cart_at = world.scene[cart].transform.position;
    assert!((cart_at.y - 4.0).abs() < 0.1 && cart_at.z.abs() < 0.1, "a slider locks the other axes: {cart_at}");
    assert!(cart_at.x > 5.5, "and moves freely along its axis: {cart_at}");

    let ball_at_pos = world.scene[ball].transform.position;
    assert!(ball_at_pos.distance(Vec3::new(10.0, 4.0, 0.0)) < 0.05, "a ball does not translate: {ball_at_pos}");
    assert!(
        world.scene[ball].transform.rotation.dot(Quat::IDENTITY).abs() < 0.9,
        "and it does turn: {}",
        world.scene[ball].transform.rotation
    );

    let follower_at = world.scene[follower].transform.position;
    assert!((follower_at.distance(Vec3::new(15.0, 4.0, 0.0)) - 1.0).abs() < 0.05, "fixed keeps the distance: {follower_at}");
    assert!(
        world.scene[follower].transform.rotation.dot(Quat::IDENTITY).abs() > 0.95,
        "and the rotation: {}",
        world.scene[follower].transform.rotation
    );

    let rope_distance = world.scene[weight].transform.position.distance(Vec3::new(20.0, 10.0, 0.0));
    assert!((rope_distance - 3.0).abs() < 0.1, "a rope stops the fall at its length: {rope_distance}");

    let spring_distance = world.scene[spring_weight].transform.position.distance(Vec3::new(25.0, 10.0, 0.0));
    assert!((spring_distance - 1.0).abs() < 0.3, "a spring pulls to its rest length: {spring_distance}");
}

#[test]
fn ccd_stops_fast_bodies_and_widens_the_sweep_to_moving_walls() {
    fn ccd_world(wall: BodyKind, ccd: bool) -> (World, ObjectId) {
        let mut world = setup();
        let cube = world.add_mesh(MeshData::cube(1.0));
        let wall_id = world.spawn(cube, Material::default());
        world.scene[wall_id].transform.scale = Vec3::new(0.02, 4.0, 4.0);
        world.scene[wall_id].transform.position = Vec3::new(0.0, 2.0, 0.0);
        world.scene[wall_id].body = Some(Body { kind: wall, ..Body::fixed() });
        let bullet_mesh = world.add_mesh(MeshData::sphere(0.05, 12));
        let bullet = world.spawn(bullet_mesh, Material::default());
        world.scene[bullet].transform.position = Vec3::new(-4.0, 2.0, 0.0);
        world.scene[bullet].body = Some(Body {
            shape: Shape::Sphere { radius: 0.05 },
            ccd,
            velocity: Vec3::new(200.0, 0.0, 0.0),
            gravity_scale: 0.0,
            ..Body::dynamic()
        });
        (world, bullet)
    }

    // Fast dynamic bodies sweep fixed colliders even without the flag.
    let (mut world, bullet) = ccd_world(BodyKind::Static, false);
    run(&mut world, 0.2);
    let x = world.scene[bullet].transform.position.x;
    assert!(x < 0.5, "a thin static wall stops the bullet: x = {x}");

    // A moving wall is only swept when the body asks for CCD.
    let (mut world, bullet) = ccd_world(BodyKind::Kinematic, false);
    run(&mut world, 0.2);
    let x = world.scene[bullet].transform.position.x;
    assert!(x > 5.0, "without ccd the bullet passes the moving wall: x = {x}");
    let (mut world, bullet) = ccd_world(BodyKind::Kinematic, true);
    run(&mut world, 0.2);
    let x = world.scene[bullet].transform.position.x;
    assert!(x < 0.5, "ccd stops it at the moving wall: x = {x}");
}

fn character_at(world: &mut World, at: Vec3) -> ObjectId {
    let id = world.spawn_empty();
    world.scene[id].transform.position = at;
    world.scene[id].body = Some(Body { kind: BodyKind::Kinematic, shape: Shape::Capsule { radius: 0.4, height: 1.8 }, ..Body::dynamic() });
    id
}

#[test]
fn a_character_climbs_a_step_a_ramp_and_snaps_to_the_ground() {
    let mut world = setup();
    let options = CharacterConfig { step_height: 0.35, snap: 0.25, ..Default::default() };
    // A 0.3 m step and a 19 degree ramp, both with their bottom at y = 0.
    let cube = world.add_mesh(MeshData::cube(1.0));
    let step = world.spawn(cube, Material::default());
    world.scene[step].transform.scale = Vec3::new(2.0, 0.3, 2.0);
    world.scene[step].transform.position = Vec3::new(2.0, 0.15, 0.0);
    world.scene[step].body = Some(Body::fixed());
    let corner = |x: f32, y: f32, z: f32| spark_core::Vertex { position: [x, y, z], ..Default::default() };
    let ramp_mesh = world.add_mesh(MeshData::new(
        vec![corner(11.0, 0.0, -1.0), corner(11.0, 0.0, 1.0), corner(15.0, 1.4, 1.0), corner(15.0, 1.4, -1.0)],
        vec![0, 1, 2, 0, 2, 3],
    ));
    let ramp = world.spawn(ramp_mesh, Material::default());
    world.scene[ramp].body = Some(Body::fixed());

    let hero = character_at(&mut world, Vec3::new(0.0, 0.9, 0.0));
    let ramp_hero = character_at(&mut world, Vec3::new(8.0, 0.9, 0.0));
    spark_core::physics::sync(&mut world).unwrap();

    // A game moves the controller a little every frame; drive it that way, not with one huge step.
    let mut pos = Vec3::new(0.0, 0.9, 0.0);
    let mut on_step = None;
    for _ in 0..20 {
        let m =
            world.physics().move_character_configured(hero, pos, Quat::IDENTITY, Vec3::new(0.1, 0.0, 0.0), 1.0 / 60.0, &options).unwrap();
        pos += m.translation;
        on_step = Some((m, pos));
    }
    let (step_move, end) = on_step.unwrap();
    assert!(end.y > 1.1 && step_move.grounded, "a 0.3 m step is climbed and stood on: {end:?} {step_move:?}");

    let mut pos = Vec3::new(8.0, 0.9, 0.0);
    let mut ramp_end = None;
    for _ in 0..30 {
        let m = world
            .physics()
            .move_character_configured(ramp_hero, pos, Quat::IDENTITY, Vec3::new(0.15, 0.0, 0.0), 1.0 / 60.0, &options)
            .unwrap();
        pos += m.translation;
        ramp_end = Some(pos);
    }
    let top = ramp_end.unwrap();
    assert!(top.y > 1.2, "a ramp below the slope limit is climbed: {top:?}");

    // Walking off a 0.1 m ledge: snap pulls the character down, 0 leaves it in the air.
    let ledge = world.spawn(cube, Material::default());
    world.scene[ledge].transform.scale = Vec3::new(2.0, 0.1, 2.0);
    world.scene[ledge].transform.position = Vec3::new(-6.0, 0.05, 0.0);
    world.scene[ledge].body = Some(Body::fixed());
    let off_a_ledge = character_at(&mut world, Vec3::new(-6.0, 1.0, 0.0));
    spark_core::physics::sync(&mut world).unwrap();
    let from = Vec3::new(-6.0, 1.0, 0.0);
    let walk = Vec3::new(0.1, 0.0, 0.0);
    let mut pos = from;
    let mut snap = None;
    for _ in 0..20 {
        let m = world.physics().move_character_configured(off_a_ledge, pos, Quat::IDENTITY, walk, 1.0 / 60.0, &options).unwrap();
        pos += m.translation;
        snap = Some(m);
    }
    let snap = snap.unwrap();
    let mut pos2 = from;
    let no_snap = CharacterConfig { snap: 0.0, ..options };
    let mut loose = None;
    for _ in 0..20 {
        let m = world.physics().move_character_configured(off_a_ledge, pos2, Quat::IDENTITY, walk, 1.0 / 60.0, &no_snap).unwrap();
        pos2 += m.translation;
        loose = Some(m);
    }
    let loose = loose.unwrap();
    // The 0.1 m drop happens on the one frame that leaves the ledge, so compare the heights it ended at.
    assert!(snap.grounded && (pos.y - 0.9).abs() < 0.05, "snap keeps it on the ground: end {pos:?} {snap:?}");
    assert!(!loose.grounded && (pos2.y - 1.0).abs() < 0.03, "without snap it stays above the ground: end {pos2:?} {loose:?}");
}

#[test]
fn a_character_does_not_climb_a_slope_past_its_limit() {
    let mut world = setup();
    let corner = |x: f32, y: f32, z: f32| spark_core::Vertex { position: [x, y, z], ..Default::default() };
    let steep = world.add_mesh(MeshData::new(
        vec![corner(0.0, 0.0, -1.0), corner(0.0, 0.0, 1.0), corner(2.0, 3.46, 1.0), corner(2.0, 3.46, -1.0)],
        vec![0, 1, 2, 0, 2, 3],
    ));
    let slope = world.spawn(steep, Material::default());
    world.scene[slope].body = Some(Body::fixed());
    let hero = character_at(&mut world, Vec3::new(-1.5, 0.9, 0.0));
    spark_core::physics::sync(&mut world).unwrap();
    let at = Vec3::new(-1.5, 0.9, 0.0);
    let blocked = CharacterConfig { max_slope: 50f32.to_radians(), slide_slope: 40f32.to_radians(), ..Default::default() };
    let stop = world.physics().move_character_configured(hero, at, Quat::IDENTITY, Vec3::new(3.0, 0.0, 0.0), 1.0, &blocked).unwrap();
    assert!(stop.translation.y < 0.5, "a 60 degree slope is past the 50 degree limit: {stop:?}");
    let allowed = CharacterConfig { max_slope: 75f32.to_radians(), slide_slope: 65f32.to_radians(), ..Default::default() };
    let climb = world.physics().move_character_configured(hero, at, Quat::IDENTITY, Vec3::new(3.0, 0.0, 0.0), 1.0, &allowed).unwrap();
    assert!(
        climb.translation.y > 0.2 && climb.translation.y > stop.translation.y + 0.2,
        "the same slope is climbed with a 75 degree limit: blocked {stop:?}, allowed {climb:?}"
    );
}

#[test]
fn a_mirrored_mesh_collides_where_it_is_drawn() {
    let mut world = World::new();
    world.physics_mut().set_backend(Box::new(RapierBackend::new()));
    // A floor on the +X side only, seen from above.
    let corner = |x: f32, z: f32| spark_core::Vertex { position: [x, 0.0, z], ..Default::default() };
    let mesh = MeshData::new(vec![corner(1.0, -2.0), corner(1.0, 2.0), corner(5.0, 2.0), corner(5.0, -2.0)], vec![0, 1, 2, 0, 2, 3]);
    let mesh = world.add_mesh(mesh);
    let id = world.spawn(mesh, Material::default());
    world.scene[id].transform.scale.x = -1.0;
    world.scene[id].body = Some(Body::fixed());
    run(&mut world, 1.0 / 60.0);
    let down = |x: f32| world.physics().raycast(Vec3::new(x, 5.0, 0.0), Vec3::NEG_Y, 100.0, None);
    assert!(down(-3.0).is_some() && down(3.0).is_none());
}

/// Every budget is this many times the value measured on the gate machine, so scheduler noise or a loaded
/// machine cannot fail a run that has not actually regressed.
const BUDGET_HEADROOM: f64 = 2.0;

/// Complete scenarios to measure; the best (lowest) per phase is recorded, because a single pass on a machine
/// that is also running a build can be more than twice as slow as a quiet one.
const BUDGET_RUNS: usize = 3;

/// Asserted measurement of 10k dynamic bodies: `cargo test -p spark-physics --release --test physics -- --ignored --nocapture ten_thousand_bodies`.
#[test]
#[ignore = "release-only budget test: --release --ignored --nocapture ten_thousand_bodies"]
fn ten_thousand_bodies() {
    if cfg!(debug_assertions) {
        // A debug build is an order of magnitude slower, so it says nothing about these budgets. The release gate
        // runs this test with --release; a debug run reports that it skipped instead of passing silently.
        println!("skipped in a debug build: these budgets are release-mode numbers, run with --release");
        return;
    }
    // Each scenario spawns its own 10k cubes, so the phase timings describe the same cold world every run.
    let labels = ["first frame", "settling", "resting", "asleep"];
    let frames = [1u32, 60, 300, 120];
    let mut best = [f64::INFINITY; 4];
    for run in 0..BUDGET_RUNS {
        let mut world = setup();
        let plane = world.add_mesh(MeshData::plane(200.0, 200.0));
        let ground = world.spawn(plane, Material::default());
        world.scene[ground].body = Some(Body::fixed());
        let cube = world.add_mesh(MeshData::cube(0.5));
        for i in 0..10_000u32 {
            let id = world.spawn(cube, Material::default());
            world.scene[id].transform.position = Vec3::new((i % 100) as f32 - 50.0, 0.3, (i / 100) as f32 - 50.0);
            world.scene[id].body = Some(Body::dynamic());
        }
        for (i, &count) in frames.iter().enumerate() {
            let start = std::time::Instant::now();
            for _ in 0..count {
                run_frame(&mut Nothing, &mut world, 1.0 / 60.0);
            }
            let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(count);
            println!("run {run} {}: {ms:.2} ms per frame", labels[i]);
            best[i] = best[i].min(ms);
        }
    }
    // Measured on an AMD Ryzen 5 5500 (12 threads, Windows 11, Rust 1.99.1) in release on 2026-12-08, best of
    // BUDGET_RUNS runs: first frame 23.90, settling 16.76, resting 4.97, asleep 4.69 ms per frame. Each budget is
    // 2x the measured value (budget 47.79 / 33.52 / 9.95 / 9.38). Later sessions on the same box measured
    // best-of-3 up to 34.74 / 20.42 / 6.06 / 5.60 (once at 100% CPU load), so the 2x is the noise band, not slack
    // for a regression: a debug build is far slower and is not what these numbers describe.
    for (i, measured) in [23.90, 16.76, 4.97, 4.69].into_iter().enumerate() {
        let (label, ms) = (labels[i], best[i]);
        let budget = measured * BUDGET_HEADROOM;
        assert!(
            ms <= budget,
            "{label}: {ms:.2} ms per frame is over the {budget:.2} ms budget (2x the {measured:.2} ms measured on the gate machine)"
        );
    }
    println!("best of {BUDGET_RUNS}: {best:?} ms per frame");
}

#[test]
fn a_body_scaled_to_nothing_stays_finite() {
    let mut world = setup();
    let cube = world.add_mesh(MeshData::cube(1.0));
    let id = world.spawn(cube, Material::default());
    world.scene[id].transform.position = Vec3::new(0.0, 2.0, 0.0);
    world.scene[id].body = Some(Body::dynamic());
    let parent = world.spawn_empty();
    let child = world.spawn(cube, Material::default());
    world.scene[child].transform.position = Vec3::new(3.0, 2.0, 0.0);
    world.scene[child].body = Some(Body::dynamic());
    world.scene.set_parent(child, Some(parent)).unwrap();
    let ball = ball_at(&mut world, Vec3::new(-3.0, 2.0, 0.0), Body { shape: Shape::Sphere { radius: 0.5 }, ..Body::dynamic() });
    // A hull and a triangle mesh are built from scaled points.
    let corner = |x: f32, y: f32, z: f32| spark_core::Vertex { position: [x, y, z], ..Default::default() };
    let points = vec![corner(0.0, 0.0, 0.0), corner(1.0, 0.0, 0.0), corner(0.0, 1.0, 0.0), corner(0.0, 0.0, 1.0)];
    let tetra = world.add_mesh(MeshData::new(points, vec![0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3]));
    let hull = world.spawn(tetra, Material::default());
    world.scene[hull].transform.position = Vec3::new(6.0, 2.0, 0.0);
    world.scene[hull].body = Some(Body::dynamic());
    let level = world.spawn(tetra, Material::default());
    world.scene[level].transform.position = Vec3::new(-6.0, 2.0, 0.0);
    world.scene[level].body = Some(Body::fixed());
    run(&mut world, 0.1);
    for scale in [Vec3::ZERO, Vec3::new(1.0, 0.0, 1.0)] {
        world.scene[id].transform.scale = scale;
        for o in [ball, hull, level] {
            world.scene[o].transform.scale = scale;
        }
        world.scene[parent].transform.scale = scale;
        run(&mut world, 0.5);
        for o in [id, child, ball, hull] {
            let t = world.scene[o].transform;
            assert!(t.position.is_finite() && t.rotation.is_finite(), "{scale}: {t:?}");
        }
    }
    // And it is still simulated: lifted up it falls, on its own and below its parent.
    for o in [id, child, ball, hull] {
        world.scene[o].transform.scale = Vec3::ONE;
    }
    world.scene[parent].transform.scale = Vec3::ONE;
    for o in [id, child, ball, hull] {
        world.scene[o].transform.position.y = 8.0;
        world.scene[o].body.as_mut().unwrap().velocity = Vec3::ZERO;
    }
    run(&mut world, 0.5);
    for o in [id, child, ball, hull] {
        let y = world.scene[o].transform.position.y;
        assert!(y < 7.5 && y > 5.0, "falls, y = {y}");
    }
}

#[test]
fn a_character_passes_what_its_layer_does_not_collide_with() {
    let mut world = setup();
    world.physics_mut().set_layers_collide("ghost", "default", false);
    let cube = world.add_mesh(MeshData::cube(1.0));
    let wall = world.spawn(cube, Material::default());
    world.scene[wall].transform.position = Vec3::new(2.0, 1.0, 0.0);
    world.scene[wall].body = Some(Body { layer: "ghost".into(), ..Body::fixed() });
    let hero = ball_at(&mut world, Vec3::new(0.0, 1.0, 0.0), Body { kind: spark_core::BodyKind::Kinematic, ..Body::dynamic() });
    run(&mut world, 1.0 / 60.0);
    let step =
        |w: &World| w.physics().move_character(hero, Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::new(3.0, 0.0, 0.0), 1.0).unwrap();
    assert!(step(&world).translation.x > 2.9);
    world.physics_mut().set_layers_collide("ghost", "default", true);
    run(&mut world, 1.0 / 60.0);
    assert!(step(&world).translation.x < 1.5, "and stops when they collide");
}

#[test]
fn baking_sees_the_present_and_changes_nothing() {
    use spark_core::nav::{NavSpec, bake};
    let spec = NavSpec { min: Vec3::new(-4.0, -1.0, -4.0), max: Vec3::new(4.0, 6.0, 4.0), ..Default::default() };
    let mut world = setup();
    let cube = world.add_mesh(MeshData::cube(1.0));
    let id = world.spawn(cube, Material::default());
    world.scene[id].transform.position = Vec3::new(0.0, 3.0, 0.0);
    world.scene[id].body = Some(Body { impulse: Vec3::new(2.0, 0.0, 0.0), ..Body::dynamic() });
    let block = world.spawn(cube, Material::default());
    world.scene[block].transform.scale = Vec3::new(4.0, 4.0, 4.0);
    world.scene[block].transform.position = Vec3::new(100.0, 2.0, 0.0);
    world.scene[block].body = Some(Body::fixed());
    let free = bake(&mut world, &spec).unwrap().len();
    assert!(free > 100, "before the first step: {free}");
    assert_eq!(world.scene[id].body.as_ref().unwrap().impulse.x, 2.0, "left for the step");
    assert_eq!(world.scene[id].transform.position, Vec3::new(0.0, 3.0, 0.0));
    assert!(world.physics().events.is_empty());

    // Moved and destroyed things count too; the block stands on the grid now.
    world.scene[block].transform.position.x = 0.0;
    let blocked = bake(&mut world, &spec).unwrap().len();
    assert!(blocked < free, "{blocked} of {free}");
    world.destroy_object(block);
    assert_eq!(bake(&mut world, &spec).unwrap().len(), free);

    // The simulation goes on as if nothing had been asked.
    run(&mut world, 3.0);
    let p = world.scene[id].transform.position;
    assert!((p.y - 0.5).abs() < 0.05 && p.x > 0.3, "pushed and landed: {p}");
}

#[test]
fn a_thirty_third_layer_fails_instead_of_aliasing_the_last_bit() {
    let mut world = setup();
    // `default` (the ground) is layer 1, so 32 more names would be 33.
    for i in 0..32 {
        let id = world.spawn_empty();
        world.scene[id].body = Some(Body { layer: format!("layer{i}"), ..Body::fixed() });
    }
    let error = spark_core::physics::sync(&mut world).unwrap_err();
    assert!(error.contains("32") && error.contains("collision"), "{error}");
}

use super::*;
use crate::preview::fixtures;
use std::fs;
use std::time::{Duration, Instant};

#[test]
fn saved_scene_uses_real_prefabs_visibility_and_overrides_without_running_scripts() {
    let root = fixtures::temp_dir("browser-geometries");
    let prefab = root.join("door.prefab");
    let scene = root.join("main.scene");
    fs::write(
        &prefab,
        r##"[prefab]
format_version = 2
[[node]]
id = "frame"
[node.script]
path = "not_loaded.luau"
[[node]]
id = "leaf"
parent = "frame"
[node.mesh]
primitive = "box"
size = [1, 2, 0.1]
[node.material]
color = "#ff0000"
"##,
    )
    .unwrap();
    let source = r##"[scene]
format_version = 2
[[node]]
id = "one"
prefab = "door.prefab"
[node.transform]
position = [-3, 0, 0]
[node.overrides]
"leaf/material.color" = "#00ff00"
[[node]]
id = "two"
prefab = "door.prefab"
[node.transform]
position = [3, 0, 0]
[[node]]
id = "hidden"
visible = false
[[node]]
id = "skip"
parent = "hidden"
[node.mesh]
primitive = "cube"
size = 100
"##;
    fs::write(&scene, source).unwrap();
    let one = decode(&root, &prefab).unwrap();
    assert!(matches!(one.details, Details::Geometry { meshes: 1, partial: false, .. }));
    let pair = decode(&root, &scene).unwrap();
    let Details::Geometry { meshes, colors, partial } = pair.details else { panic!("expected geometry") };
    assert_eq!(meshes, 2);
    assert!(!partial);
    assert!(colors.contains(&Color32::RED) && colors.contains(&Color32::GREEN));
    let painted = |x: usize, green: bool| {
        pair.image.pixels.iter().enumerate().any(|(i, c)| i % WIDTH / (WIDTH / 2) == x && if green { c.g() > c.r() } else { c.r() > c.g() })
    };
    assert!(painted(0, true) && painted(1, false), "parent transforms and the instance override must reach actual pixels");
    assert_eq!(fs::read_to_string(&scene).unwrap(), source);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2, "no generated project assets");
}

#[test]
fn texture_and_rig_thumbnails_are_bounded_and_do_not_follow_nonlocal_inputs() {
    let root = fixtures::temp_dir("browser-sources");
    let png = fixtures::png(&root, "map.png", 600, 200);
    let picture = decode(&root, &png).unwrap();
    assert!(matches!(picture.details, Details::Image(600, 200)));
    assert_eq!(picture.image.size, [WIDTH, WIDTH / 3], "thumbnail must not stretch a wide texture");
    let path = fixtures::rig_glb(&root);
    let bytes = fs::read(&path).unwrap();
    let rig = decode(&root, &path).unwrap();
    assert!(matches!(rig.details, Details::Geometry { meshes: 1, partial: false, .. }));
    assert!(rig.image.pixels.iter().filter(|c| c.a() > 0).count() > 150);
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert!(read_local(&root, &png, 2).is_none());
    assert!(read_local(&root, &root.join("nested/../map.png"), MIB).is_none());
    assert!(read_local(&root.parent().unwrap().join("elsewhere"), &png, MIB).is_none());
    let broken = root.join("broken.png");
    fs::write(&broken, b"invalid").unwrap();
    assert!(decode(&root, &broken).is_none());
    let foreign = root.join("unsafe.gltf");
    fs::write(&foreign, br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"../other.bin","byteLength":12}],"nodes":[]}"#).unwrap();
    assert!(decode(&root, &foreign).is_none());
}

#[test]
fn worker_deduplicates_visible_requests_and_discards_results_from_an_old_scan() {
    let root = fixtures::temp_dir("browser-stale");
    let path = fixtures::png(&root, "frame.png", 30, 10);
    let node = Node { name: "frame.png".into(), path: path.clone(), dir: false, dimmed: false, children: Vec::new() };
    let ctx = egui::Context::default();
    let mut cache = Thumbnails::default();
    cache.begin(&ctx, 1);
    for _ in 0..10_000 {
        cache.request(&ctx, &root, &node);
    }
    assert_eq!(cache.pending.len(), 1);
    let drain = |cache: &mut Thumbnails, version| {
        let start = Instant::now();
        while !cache.pending.is_empty() {
            cache.begin(&ctx, version);
            assert!(start.elapsed() < Duration::from_secs(5), "worker stalled");
            std::thread::yield_now();
        }
    };
    drain(&mut cache, 2);
    assert!(cache.entries.is_empty(), "stale texture made it to the new index");
    fixtures::png(&root, "frame.png", 12, 40);
    cache.request(&ctx, &root, &node);
    drain(&mut cache, 2);
    assert!(matches!(cache.get(&path).unwrap().details, Details::Image(12, 40)));
    cache.begin(&ctx, 3);
    assert!(cache.get(&path).is_none());
}

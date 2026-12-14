use super::super::{InspectorPanel, field_label, registry, theme, variant_caption};
use super::*;
use crate::i18n::{Lang, with_language};
use crate::scene::document::NewNode;
use engine::{BodyKind, ColliderPart, Shape, Shape2d, Vec2, Vec3};
use spark_reflect::{FieldFlags, ReflectField};
use std::path::Path;

#[test]
fn physics_captions_cover_both_schemas_without_renaming_variants() {
    for lang in Lang::ALL {
        with_language(lang, || {
            for (name, shape, part) in
                [("body", Shape::enum_info(), ColliderPart::type_info()), ("body2d", Shape2d::enum_info(), ColliderPart2d::type_info())]
            {
                for f in registry().component(name).unwrap().info().fields {
                    assert!(field_label(&format!("{name}.{}", f.name), false).is_some(), "{}", f.name);
                }
                for f in part.fields {
                    assert!(field_label(&format!("{name}.colliders.0.{}", f.name), false).is_some(), "{}", f.name);
                }
                for info in [shape, BodyKind::enum_info()] {
                    for v in info.variants {
                        let path = format!("{name}.shape");
                        assert_ne!(variant_caption(&path, v.name), v.name);
                        for f in v.fields {
                            assert!(field_label(&format!("{path}.{}", f.name), false).is_some(), "{}", f.name);
                        }
                    }
                }
            }
            let rectangle = if lang == Lang::Ru { "Прямоугольник" } else { "Rectangle" };
            assert_eq!(variant_caption("body2d.shape", "box"), rectangle);
            assert_eq!(variant_caption("body2d.colliders.0.shape", "box"), rectangle);
            assert_eq!(variant_caption("body.shape", "box"), t("physics_fields.box"));
            assert!(Shape2d::enum_info().variant(rectangle).is_none());
            assert!(Shape2d::enum_info().variant("box").is_some());
            for alias in ["box", "rectangle", "прямоугольник", "параллелепипед"] {
                assert!(query("body2d", alias));
            }
            assert!(!query("body", "прямоугольник"));
        });
    }
}

#[test]
fn both_inspectors_show_fields_and_keep_planar_parts_and_dormant_shape_intact() {
    let root = Path::new("memory");
    let path = Path::new("memory/colliders.scene");
    let mut source = SceneDocument::new_scene(root, path);
    let solid = source.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
    let flat = source.create(&NewNode::cube(), None, Vec3::X).unwrap();
    source.add_component(std::slice::from_ref(&solid), "body", None).unwrap();
    source.set_property(std::slice::from_ref(&solid), "body.shape", Shape::Box { size: Vec3::new(1., 2., 3.) }.to_value(), false).unwrap();
    let one = std::slice::from_ref(&flat);
    source.add_component(one, "body2d", None).unwrap();
    source.set_property(one, "body2d.shape", Shape2d::Box { size: Vec2::new(1.75, 2.25) }.to_value(), false).unwrap();
    let part = ColliderPart2d {
        shape: Shape2d::Capsule { radius: 0.25, height: 1.75 },
        position: Vec2::new(-1., 2.),
        rotation: std::f32::consts::FRAC_PI_4,
    };
    source.set_property(one, "body2d.colliders", vec![part].to_val(), false).unwrap();
    let snapshot = source.file_text().unwrap().0;
    for lang in Lang::ALL {
        with_language(lang, || {
            let mut doc = SceneDocument::from_text(root, path, &snapshot).unwrap();
            let before = doc.file_text().unwrap().0;
            let body = |doc: &SceneDocument| doc.world.scene[doc.object(&flat).unwrap()].body2d.clone().unwrap();
            let original = body(&doc);
            assert_eq!(original.colliders, [part]);
            assert_eq!(original.shape, Shape2d::Box { size: Vec2::new(1.75, 2.25) });
            for (name, id) in [("body", &solid), ("body2d", &flat)] {
                doc.select(id.clone());
                let mut panel = InspectorPanel::default();
                panel.prepare_scene(&doc);
                panel.filter = name.into();
                let ctx = egui::Context::default();
                theme::apply(&ctx, 1.5);
                let mut frame = |doc: &mut SceneDocument, events| {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560., 1280.))),
                        events,
                        ..Default::default()
                    };
                    let mut results = vec![];
                    let mut out = ctx.run_ui(input, |ui| panel.ui(ui, doc, &mut results));
                    out.textures_delta.clear();
                    assert!(results.is_empty(), "{results:?}");
                    out.shapes
                        .into_iter()
                        .filter_map(|s| {
                            let egui::Shape::Text(text) = s.shape else { return None };
                            let at = text.visual_bounding_rect().center();
                            (s.clip_rect.contains(at) && !text.galley.elided).then(|| (text.galley.text().to_owned(), at))
                        })
                        .collect::<Vec<_>>()
                };
                frame(&mut doc, vec![]);
                frame(&mut doc, vec![]);
                let shown = frame(&mut doc, vec![]);
                let pos = |text: &str, labels: &[(String, egui::Pos2)]| {
                    labels.iter().find(|(s, _)| s == text).unwrap_or_else(|| panic!("{lang:?} {name} missing {text}: {labels:?}")).1
                };
                for f in registry().component(name).unwrap().info().fields {
                    if !f.flags.contains(FieldFlags::HIDDEN) && !f.flags.contains(FieldFlags::TRANSIENT) {
                        pos(&theme::pretty(label(f.name).unwrap()), &shown);
                    }
                }
                if name == "body" {
                    pos(t("physics_fields.box"), &shown);
                    continue;
                }
                for text in [
                    t("physics_fields.inactive"),
                    t("physics_fields.planar_preview"),
                    t("physics_fields.radius"),
                    t("physics_fields.height"),
                    t("physics_fields.position"),
                    t("physics_fields.rotation"),
                ] {
                    pos(text, &shown);
                }
                let mut click = |doc: &mut SceneDocument, at| {
                    let button = |pressed| egui::Event::PointerButton {
                        pos: at,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Default::default(),
                    };
                    frame(doc, vec![egui::Event::PointerMoved(at), button(true)]);
                    frame(doc, vec![button(false)]);
                    frame(doc, vec![]);
                    frame(doc, vec![])
                };
                for text in [t("physics_fields.rectangle"), t("physics_fields.capsule")] {
                    click(&mut doc, pos(text, &shown));
                    assert!(!egui::Popup::is_any_open(&ctx));
                    assert_eq!(doc.file_text().unwrap().0, before);
                    assert!(!doc.is_dirty());
                }
                let options = click(&mut doc, pos(t("physics_fields.dynamic"), &shown));
                click(&mut doc, pos(t("physics_fields.kinematic"), &options));
                let mut expected = original.clone();
                expected.kind = BodyKind::Kinematic;
                assert_eq!(body(&doc), expected);
                let edited = doc.file_text().unwrap().0;
                assert!(edited.contains("kinematic") && edited.contains("box"));
                assert_eq!(body(&SceneDocument::from_text(root, path, &edited).unwrap()), expected);
                doc.undo().unwrap();
                assert_eq!(doc.file_text().unwrap().0, before);
            }
        });
    }
}

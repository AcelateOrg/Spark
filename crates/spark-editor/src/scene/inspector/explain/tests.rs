use super::*;
use crate::scene::document::NewNode;
use egui::{Event, Pos2};
use engine::Vec3;
use spark_reflect::Value;
use std::path::Path;

fn draft() -> SceneDocument {
    SceneDocument::new_scene(Path::new("memory"), Path::new("memory/check.scene"))
}

#[test]
fn own_flags_parent_flags_and_xy_motion_come_from_live_scene_values() {
    let mut doc = draft();
    let parent = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
    let id = doc.create(&NewNode::cube(), Some(&parent), Vec3::ZERO).unwrap();
    let one = std::slice::from_ref(&id);
    doc.set_property(one, "transform.scale", Value::Vec3([-1., 2., 3.]), false).unwrap();
    assert_eq!(appearance(&doc, &id)[0].message, t("inspect_why.flags"));
    assert_eq!(motion(&doc, &id).unwrap().message, t("inspect_why.no_body"));
    doc.set_property(&[parent.clone(), id.clone()], "visible", Value::Bool(false), false).unwrap();
    doc.set_property(std::slice::from_ref(&parent), "transform.scale", Value::Vec3([1., 0., 1.]), false).unwrap();
    doc.set_property(one, "transform.scale", Value::Vec3([0., -2., 0.]), false).unwrap();
    let notes = appearance(&doc, &id);
    assert_eq!(notes[0].message, t("inspect_why.hidden"));
    assert!(notes[1].message.contains("X, Z"));
    assert!(notes[3].message.contains("Y"));
    assert_eq!(
        notes.into_iter().filter_map(|n| n.link).collect::<Vec<_>>(),
        [Jump::Visibility, Jump::Field("transform", "scale"), Jump::Frame(parent.clone()), Jump::Frame(parent)]
    );
    doc.undo().unwrap();
    assert_eq!(appearance(&doc, &id).len(), 3);
    doc.add_component(one, "body2d", None).unwrap();
    doc.set_property(one, "body2d.kind", Value::unit("kinematic"), false).unwrap();
    let body = motion(&doc, &id).unwrap();
    assert!(body.message.contains(t("inspect_ui.name_body2d")));
    assert!(body.message.contains(t("inspect_why.kinematic")));
    assert_eq!(body.link, Some(Jump::Field("body2d", "kind")));
    doc.set_property(one, "body2d.kind", Value::unit("dynamic"), false).unwrap();
    doc.set_property(one, "body2d.gravity_scale", Value::Float(0.), false).unwrap();
    let body = motion(&doc, &id).unwrap();
    assert!(body.message.contains(t("inspect_why.no_gravity")));
    assert_eq!(body.link, Some(Jump::Field("body2d", "gravity_scale")));
    doc.undo().unwrap();
    assert!(motion(&doc, &id).unwrap().message.contains(t("inspect_why.dynamic")));
}

#[test]
fn checking_a_pinned_object_and_following_links_never_changes_the_scene() {
    let mut doc = draft();
    let root = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
    doc.rename(&root, "Rig").unwrap();
    doc.set_property(std::slice::from_ref(&root), "visible", Value::Bool(false), false).unwrap();
    let id = doc.create(&NewNode::cube(), Some(&root), Vec3::X).unwrap();
    let one = std::slice::from_ref(&id);
    doc.set_property(one, "transform.scale", Value::Vec3([1., 0., 1.]), false).unwrap();
    doc.add_component(one, "body", None).unwrap();
    doc.set_property(one, "body.kind", Value::unit("static"), false).unwrap();
    let other = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
    doc.select(other.clone());
    let before = doc.file_text().unwrap().0;
    let revision = doc.revision();
    let mut panel = InspectorPanel::default();
    panel.prepare_scene(&doc);
    panel.locked = Some(id.clone());
    let mut events = vec![];
    let ctx = egui::Context::default();
    theme::apply(&ctx, 1.5);
    let mut frame = |input| {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(350., 650.))),
            events: input,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| panel.ui(ui, &mut doc, &mut events));
        out.textures_delta.clear();
        out.shapes
            .into_iter()
            .filter_map(|s| {
                let egui::Shape::Text(text) = s.shape else { return None };
                let pos = text.visual_bounding_rect().center();
                s.clip_rect.contains(pos).then(|| (text.galley.text().to_owned(), pos))
            })
            .collect::<Vec<_>>()
    };
    let mut click = |what: &str| {
        frame(vec![]);
        let labels = frame(vec![]);
        let pos = labels.iter().find(|(s, _)| s == what).unwrap_or_else(|| panic!("missing {what}: {labels:?}")).1;
        let button = |pressed| Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
        frame(vec![Event::PointerMoved(pos), button(true)]);
        frame(vec![button(false)]);
        frame(vec![])
    };
    let shown = click(t("inspect_why.ask"));
    for expected in [t("inspect_why.zero_scale"), t("inspect_why.static"), t("inspect_why.scope")] {
        assert!(shown.iter().any(|(s, _)| s.contains(expected)), "missing {expected}: {shown:?}");
    }
    let hidden = tf("inspect_why.hidden_parent", &[("name", &"Rig")]);
    assert!(shown.iter().any(|(s, _)| s == &hidden));
    click(t("inspect_why.frame"));
    click(t("inspect_why.ask"));
    click(t("inspect_why.kind"));
    assert_eq!(events, [SceneEvent::Focus(root)]);
    assert_eq!(panel.filter, "body.kind");
    assert_eq!(panel.locked, Some(id));
    assert_eq!(doc.selection(), [other]);
    assert_eq!(doc.revision(), revision);
    assert_eq!(doc.file_text().unwrap().0, before);
}

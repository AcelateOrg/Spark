//! Drive hierarchy rows at fractional zoom, not just the document API.
use super::*;
use crate::{i18n::tf, scene::inspector::InspectorPanel};
use egui::{Event, FullOutput, PointerButton, RawInput};
use engine::{Game, Mat4, World, run_frame, script::ScriptGame};
use std::fs;

#[derive(Default)]
struct Tree {
    ctx: egui::Context,
    now: f64,
    panel: HierarchyPanel,
    events: Vec<SceneEvent>,
}

impl Tree {
    fn frame(&mut self, doc: &mut SceneDocument, events: Vec<Event>) -> FullOutput {
        self.now += 1. / 60.;
        let input = RawInput {
            time: Some(self.now),
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(350., 590.))),
            events,
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(input, |ui| self.panel.ui(ui, doc, &HashSet::new(), &mut self.events));
        out.textures_delta.clear();
        out
    }

    fn drag(&mut self, doc: &mut SceneDocument, from: &str, to: &str, reason: Option<&str>) {
        self.events.clear();
        self.frame(doc, vec![]);
        let frame = self.frame(doc, vec![]);
        let row = |name: &str| {
            frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => Some(t.visual_bounding_rect().center()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing row: {name}"))
        };
        let (a, b) = (row(from), row(to));
        let button = |pos, pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE };
        self.frame(doc, vec![Event::PointerMoved(a), button(a, true)]);
        self.frame(doc, vec![Event::PointerMoved(a + vec2(18., 0.))]);
        assert!(egui::DragAndDrop::payload::<NodeDrag>(&self.ctx).is_some());
        let first = self.frame(doc, vec![Event::PointerMoved(b)]);
        if let Some(message) = reason {
            assert_eq!(first.platform_output.cursor_icon, egui::CursorIcon::NotAllowed);
            // Simulate the configured hover delay, the popup sizing pass
            // and its fade. No real-time sleeps or pointer releases.
            let style = self.ctx.global_style();
            self.now += f64::from(style.interaction.tooltip_delay);
            self.frame(doc, vec![]);
            self.now += f64::from(style.animation_time);
            self.frame(doc, vec![]);
            let hover = self.frame(doc, vec![]);
            let labels: Vec<_> = hover
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(labels.contains(&message), "no explanation before release: {message}; {labels:?}");
        }
        self.frame(doc, vec![button(b, false)]);
        let expected = reason.map(|s| SceneEvent::Error(s.to_owned()));
        assert_eq!(self.events.as_slice(), expected.as_slice());
    }
}

#[test]
fn a_group_drop_preserves_world_pose_or_changes_nothing_in_editor_and_play() {
    let dir = std::env::temp_dir().join(format!(
        "spark-reparent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("level.scene");
    let script = dir.join("main.luau");
    fs::write(&script, r#"function start() scene.load("level.scene",{replace=true}) end"#).unwrap();
    fs::write(dir.join("game.toml"), "title=\"Group\"\nspark=\"1.0\"\n").unwrap();
    let mut doc = SceneDocument::new_scene(&dir, &path);
    let pivot = doc.create(&NewNode::Empty, None, Vec3::new(8., -3., 5.)).unwrap();
    doc.rename(&pivot, "Target").unwrap();
    let old_child = doc.create(&NewNode::Empty, Some(&pivot), Vec3::Z).unwrap();
    let a = doc.create(&NewNode::cube(), None, Vec3::new(2., 3., 4.)).unwrap();
    let child = doc.create(&NewNode::Empty, Some(&a), Vec3::X).unwrap();
    doc.rename(&child, "Socket").unwrap();
    let b = doc.create(&NewNode::sphere(), None, Vec3::new(11., 6., -2.)).unwrap();
    let group = vec![a.clone(), child.clone(), b.clone()];
    let matrix = |doc: &SceneDocument, id: &NodeId| doc.world.scene.world_matrix(doc.object(id).unwrap());
    doc.set_property(&[pivot.clone(), a.clone()], "transform.rotation", Value::Vec3([0., 37., 0.]), false).unwrap();
    doc.set_selection(group.clone());
    let mut tree = Tree::default();
    theme::apply(&tree.ctx, 1.5);
    tree.panel.set_open(pivot.clone(), 0, false);

    for (scale, reason) in [
        ([0., 1., 1.], tf("hierarchy.move_singular", &[("name", &"Cube")])),
        ([2., 1.5, 0.5], tf("hierarchy.move_shear", &[("name", &"Sphere")])),
    ] {
        doc.set_property(std::slice::from_ref(&pivot), "transform.scale", Value::Vec3(scale), false).unwrap();
        if scale[0] != 0. {
            assert!(doc.move_error(std::slice::from_ref(&a), Some(&pivot)).is_none());
        }
        doc.save().unwrap();
        let before = doc.file_text().unwrap().0;
        let revision = doc.revision();
        tree.drag(&mut doc, "Cube", "Target", Some(&reason));
        assert_eq!(doc.revision(), revision);
        assert_eq!(doc.selection(), group);
        assert_eq!(doc.children(&pivot), std::slice::from_ref(&old_child));
        assert!(!doc.is_dirty() && !tree.panel.is_open(&pivot, 0));
        assert_eq!(doc.file_text().unwrap().0, before);
    }

    doc.set_property(std::slice::from_ref(&pivot), "transform.scale", Value::Vec3([-2., 2., 2.]), false).unwrap();
    doc.save().unwrap();
    let before = doc.file_text().unwrap().0;
    let poses: Vec<_> = group.iter().map(|id| (id.clone(), doc.name(id), matrix(&doc, id))).collect();
    let verify = |doc: &SceneDocument| {
        assert_eq!(doc.parent(&a), Some(pivot.clone()));
        assert_eq!(doc.parent(&child), Some(a.clone()));
        assert_eq!(doc.parent(&b), Some(pivot.clone()));
        for (id, name, pose) in &poses {
            assert!(matrix(doc, id).abs_diff_eq(*pose, 1e-4), "{name} moved");
        }
    };
    tree.drag(&mut doc, "Cube", "Target", None);
    assert!(doc.is_dirty() && tree.panel.is_open(&pivot, 0));
    assert_eq!(doc.selection(), group);
    verify(&doc);
    let after = doc.file_text().unwrap().0;
    assert!(tree.panel.is_open(&a, 1), "the selected child must stay visible");
    tree.drag(&mut doc, "Target", "Socket", Some(t("hierarchy.move_cycle")));
    assert_eq!(doc.file_text().unwrap().0, after);
    doc.undo().unwrap();
    assert!(!doc.is_dirty());
    assert_eq!(doc.file_text().unwrap().0, before);
    assert_eq!(doc.selection(), group);
    doc.redo().unwrap();
    assert_eq!(doc.file_text().unwrap().0, after);
    doc.save().unwrap();
    let mut reopened = SceneDocument::open(&dir, &path).unwrap();
    verify(&reopened);

    reopened.select(a.clone());
    let mut inspector = InspectorPanel::default();
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(RawInput::default(), |ui| inspector.ui(ui, &mut reopened, &mut vec![]));
    output.textures_delta.clear();
    assert!(
        output.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(label) if label.galley.text().contains("2.000 · 3.000 · 4.000")))
    );
    let mut game = ScriptGame::new(script).network(false).hot_reload(false);
    let mut world = World::new();
    game.start(&mut world);
    run_frame(&mut game, &mut world, 1. / 60.);
    assert_eq!(game.error(), None);
    for (_, name, pose) in poses {
        let id = world.scene.objects().find(|(_, obj)| obj.name == name).unwrap().0;
        let actual: Mat4 = world.scene.world_matrix(id);
        assert!(actual.abs_diff_eq(pose, 1e-4), "{name} differs in Play");
    }
    drop(game);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reordering_a_block_accounts_for_siblings_not_yet_moved_even_under_a_flat_parent() {
    let mut doc = SceneDocument::new_scene(Path::new("game"), Path::new("game/level.scene"));
    let root = doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
    doc.set_property(std::slice::from_ref(&root), "transform.scale", Value::Vec3([1., 0., 1.]), false).unwrap();
    let children: Vec<_> = (0..5).map(|_| doc.create(&NewNode::cube(), Some(&root), Vec3::ZERO).unwrap()).collect();
    let drag = NodeDrag::new(&doc, children[..2].to_vec());
    doc.reparent(&children[..2], Some(&root), Some(2)).unwrap();
    let expected = [2, 3, 0, 1, 4].map(|i| children[i].clone());
    assert_eq!(doc.children(&root), expected);
    assert_eq!(drag.reason(&doc, Some(&root)).as_deref(), Some(t("hierarchy.selection_changed")));
    doc.undo().unwrap();
    assert_eq!(doc.children(&root), children);
    doc.redo().unwrap();
    assert_eq!(doc.children(&root), expected);
}

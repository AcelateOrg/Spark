use super::dialogs::{moved, name_taken, prefab_game_path, rename_plain, valid_file_name};
use super::palette::Group;
use super::viewer::{ShortcutScope, global_shortcuts, shortcut_fires};
use super::*;
use crate::app::AppAction;
use crate::i18n::t;
use eframe::egui::{self, Key, Modifiers};

#[test]
fn a_rename_that_only_changes_case_is_allowed() {
    let dir = std::env::temp_dir().join(format!("spark-rename-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("player.luau"), "").unwrap();
    std::fs::write(dir.join("enemy.luau"), "").unwrap();
    assert!(name_taken(&dir.join("player.luau"), &dir.join("enemy.luau")));
    assert!(!name_taken(&dir.join("player.luau"), &dir.join("boss.luau")));
    // On a case-insensitive file system it is the same file; elsewhere it does not exist.
    assert!(!name_taken(&dir.join("player.luau"), &dir.join("Player.luau")));
    rename_plain(&dir.join("player.luau"), &dir.join("Player.luau")).unwrap();
    let target = dir.join("level.scene");
    assert!(!name_taken(&dir.join("Player.luau"), &target));
    engine::file_tx::save(&target, None, b"scene made while the rename dialog was open").unwrap();
    assert!(rename_plain(&dir.join("Player.luau"), &target).is_err());
    assert_eq!(std::fs::read(target).unwrap(), b"scene made while the rename dialog was open");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn file_names() {
    assert!(valid_file_name("player.luau"));
    assert!(!valid_file_name("a/b"));
    assert!(!valid_file_name(".."));
    assert!(!valid_file_name(""));
    assert!(!valid_file_name(".SPARK-WRITE.GUARD"));
    #[cfg(windows)]
    assert!(!valid_file_name("level.scene.") && !valid_file_name("level.prefab "));
}

#[test]
fn moved_paths() {
    let (from, to) = (Path::new("/g/src"), Path::new("/g/scripts"));
    assert_eq!(moved(Path::new("/g/src/a.luau"), from, to), PathBuf::from("/g/scripts/a.luau"));
    assert_eq!(moved(from, from, to), to.to_path_buf());
    assert_eq!(moved(Path::new("/g/main.luau"), from, to), PathBuf::from("/g/main.luau"));
}

pub(super) fn workspace(name: &str) -> (PathBuf, Workspace, Settings, Toasts) {
    let root = std::env::temp_dir().join(format!("spark-editor-ws-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("scenes")).unwrap();
    std::fs::write(root.join("game.toml"), "title = \"T\"\nspark = \"1.0\"\n").unwrap();
    std::fs::write(root.join("main.luau"), "-- one\n").unwrap();
    std::fs::write(root.join("scenes/main.scene"), "[scene]\nformat_version = 2\n\n[[node]]\nid = \"a1\"\nname = \"A\"\n").unwrap();
    let project = spark_project::detect(&root).unwrap();
    let root = project.root.clone();
    let (mut settings, mut toasts) = (Settings::default(), Toasts::default());
    // Any existing file: a job must never be started with it in these tests.
    settings.spark_path = Some(root.join("main.luau"));
    let mut ws = Workspace::open(project, &settings, &mut toasts);
    ws.drafts = Drafts::at(Some(root.join("drafts-of-the-test")));
    (root, ws, settings, toasts)
}

/// Unsaved edits in the scene and in `main.luau`.
fn edit_both(ws: &mut Workspace, root: &Path) {
    ws.scene.as_mut().unwrap().create(&NewNode::cube(), None, engine::Vec3::ZERO).unwrap();
    ws.docs.get_mut(&root.join("main.luau")).unwrap().text = "-- two\n".into();
    assert!(ws.has_unsaved());
}

fn on_disk(root: &Path) -> (String, String) {
    (std::fs::read_to_string(root.join("scenes/main.scene")).unwrap(), std::fs::read_to_string(root.join("main.luau")).unwrap())
}

#[test]
fn save_in_a_clean_script_does_not_write_the_dirty_scene() {
    let (root, mut ws, mut settings, mut toasts) = workspace("focused-code-save");
    settings.check_on_save = false;
    let script = root.join("main.luau");
    let before = on_disk(&root);
    ws.scene.as_mut().unwrap().create(&NewNode::cube(), None, engine::Vec3::ZERO).unwrap();
    ws.handle(Action::OpenText(script.clone()), &mut settings, &mut toasts);
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(on_disk(&root), before);
    assert!(ws.scene.as_ref().unwrap().is_dirty());
    ws.docs.get_mut(&script).unwrap().text = "-- edited\n".into();
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(on_disk(&root), (before.0, "-- edited\n".to_owned()));
    assert!(ws.scene.as_ref().unwrap().is_dirty());

    // A click on a tab header focuses the script without focusing its TextEdit.
    let history = |ws: &mut Workspace, key| {
        let events = vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }];
        let mut actions = Vec::new();
        let mut out = egui::Context::default().run_ui(egui::RawInput { events, ..Default::default() }, |ui| ws.shortcuts(ui, &mut actions));
        out.textures_delta.clear();
        actions
    };
    assert!(history(&mut ws, Key::Z).is_empty());
    assert!(history(&mut ws, Key::Y).is_empty());
    ws.docs.get_mut(&script).unwrap().text = "-- still typing\n".into();
    let panel = ws.dock.find_tab(&Tab::Hierarchy).unwrap();
    ws.dock.set_focused_node_and_surface(panel.node_path());
    ws.scene_focus = true;
    assert!(matches!(history(&mut ws, Key::Z).as_slice(), [Action::SceneUndo]));
    assert!(matches!(history(&mut ws, Key::Y).as_slice(), [Action::SceneRedo]));
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert!(on_disk(&root).0.contains("Cube"));
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    ws.handle(Action::OpenText(script.clone()), &mut settings, &mut toasts);
    ws.handle(Action::OpenFile(root.join("scenes/main.scene")), &mut settings, &mut toasts);
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(on_disk(&root).1, "-- edited\n", "a clean scene must not flush the script");
    assert!(ws.docs.get(&script).unwrap().is_dirty());
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_save_all_writes_scene_and_code() {
    for action in [Action::SaveAll, Action::SaveAllAndCloseProject] {
        let (root, mut ws, mut settings, mut toasts) = workspace("saveall");
        edit_both(&mut ws, &root);
        let manifest = root.join("game.toml");
        ws.open_file(&manifest, None, &mut toasts);
        ws.docs.get_mut(&manifest).unwrap().text = "title = 'Switchyard'\nspark = '1.0'\n".into();
        let closes = matches!(action, Action::SaveAllAndCloseProject);
        let r = ws.handle(action, &mut settings, &mut toasts);
        assert_eq!(matches!(r, Some(AppAction::CloseProject)), closes);
        let (scene, code) = on_disk(&root);
        assert!(scene.contains("Cube") && code == "-- two\n", "{scene}{code}");
        assert_eq!(ws.project.title, "Switchyard");
        assert_eq!(ws.project.manifest.title.as_deref(), Some("Switchyard"));
        assert!(!ws.has_unsaved());
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The disk refuses the write: a folder stands where the file should go.
fn block(path: &Path) {
    std::fs::remove_file(path).unwrap();
    std::fs::create_dir_all(path.join("x")).unwrap();
}

fn unblock(path: &Path, text: &str) {
    std::fs::remove_dir_all(path).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(15));
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_failed_save_stops_close_run_check_and_build() {
    let (root, mut ws, mut settings, mut toasts) = workspace("failed");
    edit_both(&mut ws, &root);
    let code = root.join("main.luau");
    // `main.luau` is also the fake spark executable, so block a copy of the document instead.
    let other = root.join("other.luau");
    std::fs::write(&other, "a").unwrap();
    ws.open_file(&other, None, &mut toasts);
    ws.docs.get_mut(&other).unwrap().text = "b".into();
    block(&other);
    for action in [Action::Run, Action::Check, Action::Build, Action::SaveAllAndCloseProject, Action::SaveAndClose(other.clone())] {
        let what = format!("{action:?}");
        assert!(ws.handle(action, &mut settings, &mut toasts).is_none(), "{what}");
        if matches!(ws.dialog, Some(Dialog::Launch(_))) {
            let Some(Dialog::Launch(review)) = ws.dialog.take() else { unreachable!() };
            assert!(review.save);
            assert!(ws.handle(Action::ConfirmLaunch(review), &mut settings, &mut toasts).is_none(), "{what}");
        }
        assert!(!ws.game.is_running() && !ws.game.is_checking() && !ws.game.is_building(), "{what}");
        assert!(ws.docs.get(&other).is_some_and(|d| d.is_dirty()), "{what}");
    }
    // The other files were still written, and a retry works once the cause is gone.
    assert_eq!(std::fs::read_to_string(&code).unwrap(), "-- two\n");
    unblock(&other, "external change");
    // The file that came back is not the one that was read: asked about once, then written.
    ws.handle(Action::SaveAndClose(other.clone()), &mut settings, &mut toasts);
    let doc = ws.docs.get_mut(&other).expect("a conflict keeps the tab");
    assert!(doc.conflict);
    doc.keep_mine().unwrap();
    ws.handle(Action::SaveAndClose(other.clone()), &mut settings, &mut toasts);
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "b");
    assert!(ws.docs.get(&other).is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_scene_save_keeps_the_scene_open() {
    let (root, mut ws, mut settings, mut toasts) = workspace("switch");
    edit_both(&mut ws, &root);
    let path = root.join("scenes/main.scene");
    let second = root.join("scenes/two.scene");
    std::fs::write(&second, "[scene]\nformat_version = 2\n").unwrap();
    block(&path);
    ws.handle(Action::SaveAndOpenScene(second.clone()), &mut settings, &mut toasts);
    let doc = ws.scene.as_ref().unwrap();
    assert!(doc.path() == path && doc.is_dirty() && doc.can_undo());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unsaved_work_survives_a_crash() {
    let (root, mut ws, mut settings, mut toasts) = workspace("crash");
    edit_both(&mut ws, &root);
    ws.write_drafts();
    let (code, scene) = (root.join("main.luau"), root.join("scenes/main.scene"));
    let before = on_disk(&root);
    // The process dies: a new workspace finds the files untouched and the drafts next to them in the data folder.
    drop(ws); // Join the draft writer before another workspace reads its files.
    let drafts = || Drafts::at(Some(root.join("drafts-of-the-test")));
    let mut again = Workspace::open(spark_project::detect(&root).unwrap(), &settings, &mut toasts);
    again.drafts = drafts();
    again.docs.close(&code);
    again.open_file(&code, None, &mut toasts);
    again.open_scene(&scene, &mut toasts);
    assert_eq!(on_disk(&root), before);
    again.docs.get_mut(&code).unwrap().restore_draft(&again.drafts);
    assert_eq!(again.docs.get(&code).unwrap().text, "-- two\n");
    let Some(Dialog::SceneDraft { draft }) = &again.dialog else { panic!("the scene draft is offered") };
    assert!(!dismissable(again.dialog.as_ref().unwrap()), "the draft question cannot be closed without an answer");
    assert!(dismissable(&Dialog::SceneConflict));
    // The explicit startup scene takes precedence over main.scene, even for a byte-for-byte copy.
    let stale = draft.clone();
    let other = root.join("scenes/other.scene");
    std::fs::copy(&scene, &other).unwrap();
    again.open_startup_file(&other, &mut toasts);
    assert_eq!(again.scene.as_ref().unwrap().path(), other);
    assert!(again.dialog.is_none());
    again.handle(Action::RestoreSceneDraft(stale.clone()), &mut settings, &mut toasts);
    again.handle(Action::DiscardSceneDraft(stale), &mut settings, &mut toasts);
    assert!(!again.scene.as_ref().unwrap().is_dirty());
    again.open_file(&scene, None, &mut toasts);
    let Some(Dialog::SceneDraft { draft }) = &again.dialog else { panic!("only the original scene can retire its draft") };
    again.handle(Action::RestoreSceneDraft(draft.clone()), &mut settings, &mut toasts);
    assert!(again.scene.as_ref().unwrap().is_dirty() && again.scene.as_ref().unwrap().node_count() == 2);
    again.handle(Action::SaveScene, &mut settings, &mut toasts);
    assert!(on_disk(&root).0.contains("Cube"));
    assert!(drafts().read_scene(&scene, SceneDraftKind::Visual, None).is_none());
    assert!(drafts().read_scene(&code, SceneDraftKind::Text, None).is_some());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn thrown_away_scene_edits_leave_no_draft() {
    let (root, mut ws, mut settings, mut toasts) = workspace("discard");
    ws.drafts = Drafts::at(Some(root.join("drafts-of-the-test")));
    let scene = root.join("scenes/main.scene");
    let second = root.join("scenes/two.scene");
    std::fs::write(&second, "[scene]\nformat_version = 1\n").unwrap();
    // "Discard" while switching scenes.
    edit_both(&mut ws, &root);
    ws.write_drafts();
    assert!(ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).is_some());
    ws.handle(Action::ForceOpenScene(second.clone()), &mut settings, &mut toasts);
    assert!(ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).is_none(), "the discarded edits are not offered again");
    // "Reload from disk" in a conflict.
    ws.handle(Action::ForceOpenScene(scene.clone()), &mut settings, &mut toasts);
    edit_both(&mut ws, &root);
    ws.write_drafts();
    assert!(ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).is_some());
    ws.handle(Action::SceneReload, &mut settings, &mut toasts);
    assert!(ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).is_none() && !ws.scene.as_ref().unwrap().is_dirty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn failed_loads_keep_the_scene_history_and_draft_until_a_retry_succeeds() {
    let (root, mut ws, mut settings, mut toasts) = workspace("failed-load");
    let scene = root.join("scenes/main.scene");
    let other = root.join("scenes/broken.scene");
    edit_both(&mut ws, &root);
    ws.write_drafts();
    let original = std::fs::read(&scene).unwrap();
    let draft = ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).expect("unsaved edits have a draft");
    let state = ws.scene.as_ref().unwrap().history().state_id();
    std::fs::write(&other, "broken target").unwrap();
    ws.handle(Action::ForceOpenScene(other), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().path(), scene);
    assert_eq!(ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).unwrap().text, draft.text);

    std::fs::write(&scene, [0xff]).unwrap();
    ws.handle(Action::SaveScene, &mut settings, &mut toasts);
    assert!(matches!(ws.dialog, Some(Dialog::SceneConflict)));
    ws.handle(Action::SceneReload, &mut settings, &mut toasts);
    let doc = ws.scene.as_ref().unwrap();
    assert_eq!(doc.history().state_id(), state);
    assert!(doc.is_dirty() && doc.can_undo() && doc.conflict);
    assert_eq!(ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).unwrap().text, draft.text);
    assert_eq!(std::fs::read(&scene).unwrap(), [0xff]);

    std::fs::write(&scene, original).unwrap();
    ws.handle(Action::SceneReload, &mut settings, &mut toasts);
    assert!(ws.drafts.read_scene(&scene, SceneDraftKind::Visual, None).is_none() && !ws.scene.as_ref().unwrap().is_dirty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_watcher_batch_with_a_prefab_and_texture_keeps_both_history_branches() {
    let (root, mut ws, _, mut toasts) = workspace("prefab-and-texture");
    let level = root.join("scenes/main.scene");
    let prefab = root.join("p.prefab");
    let texture = root.join("wood.png");
    let p = "[prefab]\nformat_version = 2\n[[node]]\nid = 'root'\n[[node]]\nid = 'leaf'\nparent = 'root'\nname = 'Leaf'\n";
    std::fs::write(&prefab, p).unwrap();
    let image = engine::assets::ImageData::solid;
    image(engine::Color::RED).save_png(&texture).unwrap();
    std::fs::write(&level, "[scene]\nformat_version = 2\n[[node]]\nid = 'p'\nprefab = 'p.prefab'\n[[node]]\nid = 'box'\n[node.mesh]\nprimitive = 'box'\n[node.material]\ntexture = 'wood.png'\n").unwrap();
    ws.open_scene(&level, &mut toasts);
    let doc = ws.scene.as_mut().unwrap();
    let p_id = engine::NodeId::new("p").unwrap();
    let box_id = engine::NodeId::new("box").unwrap();
    let leaf = doc.children(&p_id)[0].clone();
    let old = doc.object(&leaf).unwrap();
    let untouched = doc.object(&box_id).unwrap();
    let tex = doc.world.scene[untouched].material.texture.unwrap();
    doc.rename(&box_id, "Saved box").unwrap();
    doc.save().unwrap();
    doc.rename(&leaf, "From redo").unwrap();
    doc.undo().unwrap();
    assert!(!doc.is_dirty());
    let blue = image(engine::Color::BLUE);
    blue.save_png(&texture).unwrap();
    std::fs::write(&prefab, p.replace("Leaf", "New prefab leaf")).unwrap();
    ws.scene_files_changed(&[level, prefab, texture].into(), &mut toasts);

    let doc = ws.scene.as_mut().unwrap();
    assert!(doc.can_undo() && doc.can_redo() && !doc.is_dirty());
    assert_eq!(doc.name(&leaf), "New prefab leaf");
    assert!(!doc.world.scene.contains(old));
    assert_eq!(doc.object(&box_id), Some(untouched));
    assert_eq!(doc.world.assets.texture(tex), Some(&blue));
    doc.redo().unwrap();
    assert_eq!(doc.name(&leaf), "From redo");
    doc.undo().unwrap();
    assert_eq!(doc.name(&leaf), "New prefab leaf");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn outside_edits_of_the_scene_are_followed_or_asked_about() {
    let (root, mut ws, mut settings, mut toasts) = workspace("outside");
    let path = root.join("scenes/main.scene");
    let outside = "[scene]\nformat_version = 2\n\n[[node]]\nid = \"b1\"\nname = \"Outside\"\n";
    // Clean: follows the disk.
    std::fs::write(&path, outside).unwrap();
    ws.scene_files_changed(&[path.clone()].into(), &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 1);
    assert!(ws.scene.as_ref().unwrap().object(&engine::NodeId::new("b1").unwrap()).is_some());
    // Two Spark writers start from the same bytes. No watcher event is needed to protect the winner.
    edit_both(&mut ws, &root);
    let id = engine::NodeId::new("b1").unwrap();
    let mut other_writer = SceneDocument::open(&root, &path).unwrap();
    assert_eq!(ws.scene.as_ref().unwrap().disk_revision(), other_writer.disk_revision());
    other_writer.rename(&id, "Agent").unwrap();
    other_writer.save().unwrap();
    let winning = std::fs::read(&path).unwrap();
    assert_eq!(winning, outside.replace("Outside", "Agent").as_bytes());
    ws.handle(Action::SaveScene, &mut settings, &mut toasts);
    assert_eq!(std::fs::read(&path).unwrap(), winning);
    let doc = ws.scene.as_mut().unwrap();
    assert!(doc.is_dirty() && doc.can_undo());
    let pending = doc.file_text().unwrap().0;
    let draft = ws
        .drafts
        .read_scene(&path, SceneDraftKind::Visual, doc.disk_revision())
        .expect("the losing edit has a draft without waiting for autosave");
    assert_eq!(draft.text, pending);
    assert!(matches!(ws.dialog, Some(Dialog::SceneConflict)));
    ws.handle(Action::SceneUndo, &mut settings, &mut toasts);
    ws.handle(Action::SceneRedo, &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_mut().unwrap().file_text().unwrap().0, pending);

    // Another successful writer cannot clear the losing editor's draft. A restart recovers it with its old base.
    let mut reopened = Workspace::open(spark_project::detect(&root).unwrap(), &settings, &mut toasts);
    reopened.drafts = Drafts::at(Some(root.join("drafts-of-the-test")));
    reopened.handle(Action::SaveScene, &mut settings, &mut toasts);
    assert_eq!(SceneDocument::open(&root, &path).unwrap().name(&id), "Agent");
    reopened.open_scene(&path, &mut toasts);
    let Some(Dialog::SceneDraft { draft }) = &reopened.dialog else { panic!("the losing draft is offered after reopening") };
    reopened.handle(Action::RestoreSceneDraft(draft.clone()), &mut settings, &mut toasts);
    reopened.handle(Action::SaveScene, &mut settings, &mut toasts);
    assert_eq!(std::fs::read(&path).unwrap(), winning);
    assert!(matches!(reopened.dialog, Some(Dialog::SceneConflict)));
    reopened.handle(Action::SceneKeepMine, &mut settings, &mut toasts);
    reopened.handle(Action::SaveScene, &mut settings, &mut toasts);
    assert_eq!(std::fs::read(&path).unwrap(), pending.as_bytes());
    assert!(!reopened.scene.as_ref().unwrap().is_dirty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn saving_luau_only_retires_the_draft_this_tab_restored() {
    let (root, mut ws, mut settings, mut toasts) = workspace("luau-draft-ownership");
    settings.check_on_save = false;
    let code = root.join("main.luau");
    ws.handle(Action::CloseDoc(code.clone()), &mut settings, &mut toasts);
    std::fs::write(&code, "-- disk\r\n").unwrap();
    ws.drafts.write_legacy(&code, "-- recovered\n");
    ws.open_file(&code, None, &mut toasts);
    assert!(ws.docs.get(&code).unwrap().import_source_pending());

    // Ctrl+S with the recovery question unanswered, then Ctrl+W and reopen.
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    ws.handle(Action::CloseActive, &mut settings, &mut toasts);
    assert!(ws.docs.get(&code).is_none());
    ws.open_file(&code, None, &mut toasts);
    let doc = ws.docs.get_mut(&code).unwrap();
    doc.restore_draft(&ws.drafts);
    assert_eq!(doc.text, "-- recovered\n");
    assert!(doc.conflict, "an older editor recorded no base revision");
    assert!(doc.save_with_recovery(&ws.drafts).is_err());
    assert_eq!(std::fs::read(&code).unwrap(), b"-- disk\r\n");
    doc.keep_mine().unwrap();
    doc.save_with_recovery(&ws.drafts).unwrap();
    assert_eq!(std::fs::read(&code).unwrap(), b"-- recovered\r\n");
    assert!(ws.drafts.read_scene(&code, SceneDraftKind::Text, None).is_none());

    // A second window keeps editing while the first has an unanswered banner.
    let peer_drafts = Drafts::at(Some(root.join("drafts-of-the-test")));
    let mut peer = documents::Document::load(&code).unwrap();
    peer.text = "-- peer v1\n".into();
    peer.write_draft(&peer_drafts, true).unwrap();
    doc.offer_draft(&ws.drafts);
    doc.text = "-- local\n".into();
    doc.write_draft(&ws.drafts, false).unwrap();
    doc.save_with_recovery(&ws.drafts).unwrap();
    assert_eq!(ws.drafts.read_scene(&code, SceneDraftKind::Text, None).unwrap().text, "-- peer v1\r\n");
    std::fs::write(&code, "-- external\r\n").unwrap();
    assert!(doc.on_disk_change());
    doc.restore_draft(&ws.drafts);
    assert_eq!(doc.text, "-- peer v1\n");
    assert!(doc.conflict && doc.save_with_recovery(&ws.drafts).is_err());
    assert_eq!(std::fs::read(&code).unwrap(), b"-- external\r\n");
    peer.text = "-- peer v2\n".into();
    // The peer missed the watcher event. Its stale Save must keep v2 in the peer's own slot.
    assert!(peer.save_with_recovery(&peer_drafts).is_err() && peer.conflict);
    assert_eq!(std::fs::read(&code).unwrap(), b"-- external\r\n");
    doc.keep_mine().unwrap();
    doc.save_with_recovery(&ws.drafts).unwrap();
    assert_eq!(std::fs::read(&code).unwrap(), b"-- peer v1\r\n");
    assert_eq!(ws.drafts.read_scene(&code, SceneDraftKind::Text, None).unwrap().text, "-- peer v2\r\n");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_rejected_text_scene_save_recovers_without_replacing_the_winner() {
    let (root, mut ws, mut settings, mut toasts) = workspace("text-conflict");
    let path = root.join("scenes/main.scene");
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, original.replace('\n', "\r\n")).unwrap();
    ws.handle(Action::OpenText(path.clone()), &mut settings, &mut toasts);
    let edited = original.replace("\"A\"", "\"Text edit\"");
    ws.docs.get_mut(&path).unwrap().text = edited.clone();

    let mut win = SceneDocument::open(&root, &path).unwrap();
    win.rename(&engine::NodeId::new("a1").unwrap(), "Winner").unwrap();
    win.save().unwrap();
    let winning = std::fs::read(&path).unwrap();
    assert!(!ws.save_all(&mut toasts));
    assert!(ws.docs.get(&path).unwrap().conflict);
    assert_eq!(std::fs::read(&path).unwrap(), winning);
    drop(ws);

    let mut again = Workspace::open(spark_project::detect(&root).unwrap(), &settings, &mut toasts);
    again.drafts = Drafts::at(Some(root.join("drafts-of-the-test")));
    again.handle(Action::OpenText(path.clone()), &mut settings, &mut toasts);
    let doc = again.docs.get_mut(&path).unwrap();
    doc.restore_draft(&again.drafts);
    assert_eq!(doc.text, edited);
    assert!(doc.is_dirty() && doc.conflict);
    assert!(!again.save(&path, &settings, &mut toasts));
    assert_eq!(std::fs::read(&path).unwrap(), winning);
    again.docs.get_mut(&path).unwrap().keep_mine().unwrap();
    assert!(again.save(&path, &settings, &mut toasts));
    assert_eq!(std::fs::read(&path).unwrap(), edited.replace('\n', "\r\n").as_bytes());
    assert!(again.drafts.read_scene(&path, SceneDraftKind::Text, None).is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn courier_previews_real_paths_and_only_adds_files_to_the_reviewed_project() {
    fn finish(ws: &mut Workspace, toasts: &mut Toasts) {
        let started = Instant::now();
        while ws.game.is_busy() {
            assert!(started.elapsed().as_secs() < 10, "the Courier worker did not finish");
            ws.poll(toasts);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    let (root, mut ws, mut settings, mut toasts) = workspace("courier");
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, 1.5);
    ws.handle(Action::OpenPalette(palette::Mode::Commands), &mut settings, &mut toasts);
    let entries = ws.palette_entries(&ctx);
    let command = entries.iter().find(|e| e.label == t("courier.menu")).unwrap().action.clone();
    ws.palette.close();
    ws.handle(command.clone(), &mut settings, &mut toasts);
    assert!(ws.game.write_blocker().is_some());
    ws.dialog = None; // Cancel before the preview comes back.
    finish(&mut ws, &mut toasts);
    assert!(ws.dialog.is_none() && !root.join("assets").exists());
    ws.handle(command.clone(), &mut settings, &mut toasts);
    finish(&mut ws, &mut toasts);
    let files = ["assets/starter/courier/parcel.png", "assets/starter/courier/pickup.wav", "assets/starter/courier/rig.glb"];
    let Some(Dialog::Courier { preview: Some(Ok(paths)) }) = &ws.dialog else { panic!("no Courier preview") };
    assert_eq!(paths.as_slice(), files);
    assert!(!root.join("assets").exists());

    // At 1366×768 / 150% all three portable paths and the explicit confirmation fit.
    let mut frame = |ws: &mut Workspace, events| {
        let mut actions = Vec::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1366.0, 768.0) / 1.5);
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |_| {
            ws.dialogs(&ctx, &mut settings, &mut actions);
        });
        out.textures_delta.clear();
        (out, actions)
    };
    let _ = frame(&mut ws, vec![]);
    let _ = frame(&mut ws, vec![]);
    let (out, actions) = frame(&mut ws, vec![]);
    assert!(actions.is_empty());
    let visible = |label: &str| {
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(text) if text.galley.text() == label && s.clip_rect.contains_rect(text.visual_bounding_rect()) => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    for path in files {
        assert!(visible(path).is_some(), "clipped: {path}");
    }
    let pos = visible(t("courier.add")).expect("confirmation fits");
    let press = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
    assert!(frame(&mut ws, vec![egui::Event::PointerMoved(pos), press(true)]).1.is_empty());
    let (_, mut actions) = frame(&mut ws, vec![press(false)]);
    assert_eq!(actions.len(), 1);
    let confirm = actions.pop().unwrap();

    // Even another workspace with its own open preview cannot consume the old click.
    let (other, mut second, mut prefs, mut notices) = workspace("courier-other");
    second.handle(command.clone(), &mut prefs, &mut notices);
    finish(&mut second, &mut notices);
    second.handle(confirm.clone(), &mut prefs, &mut notices);
    assert!(!second.game.is_busy() && !other.join("assets").exists());
    edit_both(&mut ws, &root);
    let before = on_disk(&root);
    ws.show_tab(Tab::Console);
    ws.handle(confirm, &mut settings, &mut toasts);
    assert!(ws.game.write_blocker().is_some());
    finish(&mut ws, &mut toasts);
    assert!(files.iter().all(|path| root.join(path).is_file()));
    assert_eq!(ws.explorer.selected, Some(root.join(files[0])));
    assert!(tab_visible(&ws.dock, &Tab::Explorer) && ws.has_unsaved());
    assert_eq!(on_disk(&root), before);

    // A folder created between preview and confirmation belongs to the other writer.
    let parcel = other.join(files[0]);
    std::fs::create_dir_all(parcel.parent().unwrap()).unwrap();
    std::fs::write(&parcel, b"mine").unwrap();
    second.handle(Action::ConfirmCourier(other.clone()), &mut prefs, &mut notices);
    finish(&mut second, &mut notices);
    assert_eq!(std::fs::read(&parcel).unwrap(), b"mine");
    assert!(!other.join(files[1]).exists() && !other.join(files[2]).exists());
    assert!(tab_visible(&second.dock, &Tab::Console) && second.console.counts().1 == 1);
    std::fs::remove_dir_all(&other).unwrap();
    second.handle(command, &mut prefs, &mut notices);
    finish(&mut second, &mut notices);
    assert!(matches!(second.dialog, Some(Dialog::Courier { preview: Some(Err(_)) })) && !other.exists());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn narrow_image_preview_pins_an_inferred_role_and_ctrl_s_only_saves_the_profile() {
    use engine::texture_import::Format;
    use spark_project::import_profile::{self, ImportProfile, TextureRole, TextureRule};

    let (root, mut ws, mut settings, mut toasts) = workspace("image-import");
    let profile = root.join(import_profile::FILE);
    let image = root.join("Wall_N.PNG");
    image::RgbaImage::new(8, 8).save(&image).unwrap();
    ws.handle(Action::OpenFile(image.clone()), &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Asset);
    assert_eq!(ws.visible_asset(), Some(image.as_path()));
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, 1.5);
    let frame = |ws: &mut Workspace, events| {
        let mut actions = Vec::new();
        let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 360.0));
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
            child.set_clip_rect(dock);
            ws.assets.ui(&mut child, &root, &image, &ws.docs, Err(t("scene.none_open")), &mut actions);
        });
        out.textures_delta.clear();
        let locate = |key| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(text)
                    if text.galley.text().contains(t(key)) && s.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect()) =>
                {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        for key in ["asset.role_normal", "asset.codec_auto", "asset.profile"] {
            assert!(locate(key).is_some(), "missing or clipped {key}");
        }
        (actions, locate("asset.inferred").expect("the inherited role can be pinned"))
    };
    let (actions, pos) = frame(&mut ws, vec![]);
    assert!(actions.is_empty() && !profile.exists() && ws.docs.get(&profile).is_none());
    let click = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
    assert!(frame(&mut ws, vec![egui::Event::PointerMoved(pos), click(true)]).0.is_empty());
    let (mut actions, _) = frame(&mut ws, vec![click(false)]);
    assert_eq!(actions.len(), 1);
    ws.handle(actions.pop().unwrap(), &mut settings, &mut toasts);
    let auto = TextureRule { role: TextureRole::Normal, codec: None };
    let doc = ws.docs.get(&profile).unwrap();
    assert!(doc.is_dirty() && !profile.exists());
    assert_eq!(ImportProfile::parse(&doc.text).unwrap().get("Wall_N.PNG"), Some(auto));
    assert!(matches!(ws.dock.find_active_focused(), Some((_, Tab::Asset(path))) if *path == image));
    let bc5 = TextureRule { codec: Some(Format::Bc5), ..auto };
    ws.handle(Action::TextureImport { image: image.clone(), expected: Some(auto), rule: Some(bc5) }, &mut settings, &mut toasts);
    assert!(!profile.exists());
    ws.docs.get_mut(&root.join("main.luau")).unwrap().text = "-- still typing".into();
    ws.handle(Action::Locate(image.clone()), &mut settings, &mut toasts);
    assert_eq!(ws.explorer.selected.as_deref(), Some(image.as_path()));
    let panel = ws.dock.find_tab(&Tab::Inspector).unwrap();
    ws.dock.set_focused_node_and_surface(panel.node_path());
    assert_eq!(ws.visible_asset(), Some(image.as_path()));
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(ImportProfile::load(&root).unwrap().get("Wall_N.PNG"), Some(bc5));
    assert_eq!(std::fs::read_to_string(root.join("main.luau")).unwrap(), "-- one\n");
    ws.handle(Action::TextureImport { image, expected: Some(bc5), rule: None }, &mut settings, &mut toasts);
    let doc = ws.docs.get(&profile).unwrap();
    assert!(ImportProfile::parse(&doc.text).unwrap().get("Wall_N.PNG").is_none());
    assert_eq!(ImportProfile::load(&root).unwrap().get("Wall_N.PNG"), Some(bc5));
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn inspector_refresh_targets_one_texture_and_never_uses_an_unreviewed_profile() {
    use spark_project::import_profile::{self, ImportProfile};

    let (root, mut ws, mut settings, mut toasts) = workspace("texture-refresh");
    let image = root.join("-set one").join("A & B.PNG");
    let profile = root.join(import_profile::FILE);
    std::fs::create_dir(image.parent().unwrap()).unwrap();
    image::RgbaImage::new(8, 8).save(&image).unwrap();
    ws.handle(Action::OpenFile(image.clone()), &mut settings, &mut toasts);
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, 1.5);
    let frame = |ws: &mut Workspace, events, blocked| {
        let dock = egui::Rect::from_min_size(egui::pos2(640.0, 0.0), egui::vec2(260.0, 148.0));
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(620.0, 280.0));
            let mut preview = ui.new_child(egui::UiBuilder::new().id_salt("preview").max_rect(rect));
            preview.set_clip_rect(rect);
            ws.assets.ui(&mut preview, &root, &image, &ws.docs, Err(t("scene.none_open")), &mut actions);
            let mut side = ui.new_child(egui::UiBuilder::new().id_salt("inspector").max_rect(dock));
            side.set_clip_rect(dock);
            ws.assets.inspect(&mut side, &root, &image, &ws.docs, blocked, &mut actions);
        });
        out.textures_delta.clear();
        let locate = |key| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(text)
                    if text.galley.text() == t(key) && s.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect()) =>
                {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        (actions, locate("asset.cache_refresh"), locate("asset.cache_auto"), locate("asset.cache_save"))
    };
    // Let the same asynchronous preview as the real dock finish decoding.
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    let pos = loop {
        let (_, button, auto, _) = frame(&mut ws, vec![], None);
        if let Some(pos) = button {
            assert!(auto.is_some(), "Auto must explain the effective default before the click");
            break pos;
        }
        assert!(Instant::now() < deadline, "cache button never became visible");
        std::thread::yield_now();
    };
    let click = |ws: &mut Workspace, blocked| {
        let button =
            |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
        // Register the new enabled state before egui hit-tests the next press.
        assert!(frame(ws, vec![], blocked).0.is_empty());
        assert!(frame(ws, vec![egui::Event::PointerMoved(pos), button(true)], blocked).0.is_empty());
        frame(ws, vec![button(false)], blocked)
    };
    assert!(click(&mut ws, Some(t("game.build_running"))).0.is_empty());
    let (mut actions, ..) = click(&mut ws, None);
    assert_eq!(actions.len(), 1);
    let Action::RefreshAsset { path: target, expected } = actions.pop().unwrap() else { panic!("expected a targeted import") };
    assert_eq!(target, image);
    let source = ws.prepare_asset_refresh(&target, expected, &mut toasts).unwrap();
    assert_eq!(source.args(), ["import", ".", "--asset", "./-set one/A & B.PNG"]);
    assert!(!profile.exists() && ws.docs.get(&profile).is_none());
    let model = root.join("scene.glb");
    std::fs::write(&model, b"model source").unwrap();
    assert!(assets::ImportSource::checked(&root, &model, expected).is_err());
    assert!(assets::import_path(&root, &root.join("../other.png")).is_none());

    // A queued click must still fail if a new draft or conflict appeared after drawing.
    ws.docs.open(&profile).unwrap().text.push_str("# typing\n");
    let (actions, _, _, save) = click(&mut ws, None);
    assert!(actions.is_empty() && save.is_some());
    assert_eq!(ws.prepare_asset_refresh(&target, expected, &mut toasts).unwrap_err(), t("asset.cache_save"));
    let doc = ws.docs.get_mut(&profile).unwrap();
    assert!(doc.text.contains("# typing") && !profile.exists());
    doc.text = "format_version = 1\n".into();
    doc.conflict = true;
    assert!(ws.prepare_asset_refresh(&target, expected, &mut toasts).is_err());
    ws.docs.close(&profile);
    let saved = "format_version = 1\n[textures]\n\"-set one/A & B.PNG\" = { role = \"color\", codec = \"bc7\" }\n";
    std::fs::write(&profile, saved).unwrap();
    assert!(ws.prepare_asset_refresh(&target, expected, &mut toasts).is_err());
    let pinned = ImportPin::Texture(Some(ImportProfile::load(&root).unwrap().get(source.key()).unwrap()));
    assert!(ws.prepare_asset_refresh(&target, pinned, &mut toasts).is_ok());
    ws.drafts.write_scene(&profile, SceneDraftKind::Text, "# another edit\nformat_version = 1\n", None, true).unwrap();
    assert!(ws.prepare_asset_refresh(&target, pinned, &mut toasts).is_err());
    assert!(ws.docs.get(&profile).unwrap().profile_blocker().is_some());
    assert_eq!(std::fs::read_to_string(&profile).unwrap(), saved);
    assert!(!ws.game.is_busy() && !root.join(engine::texture_import::DIRECTORY).exists());
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_model_clip_menu_adds_the_chosen_rig_in_two_clicks() {
    use egui::{Event, PointerButton, Pos2, Rect};
    for language in Lang::ALL {
        crate::i18n::with_language(language, || {
            let (root, mut ws, mut settings, mut toasts) = workspace("place-clip");
            settings.check_on_save = false;
            let model = crate::preview::fixtures::rig_glb(&root);
            let bytes = std::fs::read(&model).unwrap();
            let level = root.join("scenes/main.scene");
            let original = std::fs::read(&level).unwrap();
            ws.handle(Action::OpenFile(model.clone()), &mut settings, &mut toasts);

            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, 1.5);
            let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(620.0, 320.0));
            let frame = |ws: &mut Workspace, events| {
                let mut actions = Vec::new();
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                    let target = assets::clip_target(
                        ws.scene.as_ref(),
                        ws.viewport.play_active(),
                        &ws.game,
                        &ws.animation_preview,
                        &ws.material_preview,
                    );
                    ws.assets.ui(ui, &root, &model, &ws.docs, target, &mut actions);
                });
                out.textures_delta.clear();
                let labels = out
                    .shapes
                    .into_iter()
                    .filter_map(|s| {
                        let egui::Shape::Text(label) = s.shape else { return None };
                        let bounds = label.visual_bounding_rect();
                        s.clip_rect
                            .intersect(screen)
                            .expand(1.)
                            .contains_rect(bounds)
                            .then(|| (label.galley.text().to_owned(), bounds.center()))
                    })
                    .collect::<Vec<_>>();
                (actions, labels)
            };
            let click = |ws: &mut Workspace, pos| {
                let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                assert!(frame(ws, vec![Event::PointerMoved(pos), button(true)]).0.is_empty());
                frame(ws, vec![button(false)]).0
            };
            let request = |ws: &mut Workspace| {
                ws.assets.wait_for_model(&model, &ctx);
                frame(ws, vec![]);
                let labels = frame(ws, vec![]).1;
                let list = tf("asset.clips", &[("n", &3)]);
                let pos = labels.iter().find(|(s, _)| s.starts_with(&list)).unwrap_or_else(|| panic!("no clip menu: {labels:?}")).1;
                assert!(click(ws, pos).is_empty());
                frame(ws, vec![]);
                let labels = frame(ws, vec![]).1;
                let walk = labels.iter().find(|(s, _)| s.starts_with("walk (")).unwrap_or_else(|| panic!("no walk clip: {labels:?}")).1;
                let add = labels.iter().find(|(s, p)| s == t("asset.place_clip") && (p.y - walk.y).abs() < 5.0).unwrap().1;
                let mut actions = click(ws, add);
                assert_eq!(actions.len(), 1);
                let Action::PlaceClip(target) = actions.pop().unwrap() else { panic!("no placement") };
                target
            };
            let target = request(&mut ws);
            ws.viewport.play();
            assert_eq!(target.apply(&mut ws).unwrap_err(), t("asset.clip_play"));
            ws.viewport.stop();
            let scene = ws.scene.replace(SceneDocument::new_scene(&root, &root.join("model.prefab")));
            assert_eq!(target.apply(&mut ws).unwrap_err(), t("anim_track.scene_only"));
            ws.scene = scene;
            assert!(!ws.has_unsaved());
            ws.handle(Action::PlaceClip(target), &mut settings, &mut toasts);
            assert_eq!(ws.work_tab(), Some(&Tab::AnimationPreview));
            let doc = ws.scene.as_ref().unwrap();
            let id = doc.primary().unwrap().clone();
            assert_eq!(doc.roots().len(), 2);
            assert_eq!(doc.history().undo_steps().len(), 1);
            assert_eq!(std::fs::read(&level).unwrap(), original);
            ws.handle(Action::SceneUndo, &mut settings, &mut toasts);
            assert_eq!(ws.scene.as_ref().unwrap().node_count(), 1);
            ws.handle(Action::SceneRedo, &mut settings, &mut toasts);
            ws.handle(Action::SaveActive, &mut settings, &mut toasts);
            assert!(!ws.has_unsaved());
            let mut reopened = SceneDocument::open(&root, &level).unwrap();
            let actor = reopened.object(&id).unwrap();
            assert_eq!(reopened.world.scene[actor].animator.as_ref().unwrap().initial, "walk");
            engine::animation::update(&mut reopened.world, 0.1);
            assert!(engine::animation::is_playing(&reopened.world, actor, Some("walk")));
            assert_eq!(std::fs::read(&model).unwrap(), bytes);

            // A replacement on disk between drawing and dispatch must not place a stale rig.
            ws.handle(Action::OpenFile(model.clone()), &mut settings, &mut toasts);
            let stale = request(&mut ws);
            std::fs::rename(&model, root.join("moved.glb")).unwrap();
            assert!(stale.apply(&mut ws).is_err());
            assert!(!ws.has_unsaved());
            drop(ws);
            std::fs::remove_dir_all(&root).unwrap();
        });
    }
}

#[test]
fn model_lod_uses_the_reviewed_pin_and_refreshes_only_the_selected_preview() {
    use spark_project::import_profile::{self, ImportProfile, ModelRule};

    let (root, mut ws, mut settings, mut toasts) = workspace("model-import");
    let model = crate::preview::fixtures::rig_glb(&root);
    let source = std::fs::read(&model).unwrap();
    let config = root.join(import_profile::FILE);
    let initial = "# keep\nformat_version = 1\n[textures]\n'icon.png' = { role = 'color' }\n[models]\n'other.glb' = { lod = false }\n";
    std::fs::write(&config, initial).unwrap();
    std::fs::write(root.join("other.glb"), &source).unwrap();
    crate::preview::fixtures::png(&root, "icon.png", 4, 4);
    ws.handle(Action::OpenFile(model.clone()), &mut settings, &mut toasts);
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, 1.5);
    ws.assets.wait_for_model(&model, &ctx);
    let frame = |ws: &mut Workspace, events, find| {
        let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 148.0));
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            let mut side = ui.new_child(egui::UiBuilder::new().max_rect(dock));
            side.set_clip_rect(dock);
            ws.assets.inspect(&mut side, &root, &model, &ws.docs, None, &mut actions);
        });
        out.textures_delta.clear();
        let pos = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(text)
                if text.galley.text() == t(find) && s.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect()) =>
            {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        });
        (actions, pos)
    };
    let click = |ws: &mut Workspace, key| {
        // Register the new button state before egui hit-tests the next press.
        assert!(frame(ws, vec![], key).0.is_empty());
        let pos = frame(ws, vec![], key).1.unwrap_or_else(|| panic!("missing or clipped {key}"));
        let button =
            |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
        assert!(frame(ws, vec![egui::Event::PointerMoved(pos), button(true)], key).0.is_empty());
        frame(ws, vec![button(false)], key).0
    };
    let choose = |ws: &mut Workspace, key| {
        let mut actions = click(ws, key);
        assert_eq!(actions.len(), 1);
        actions.pop().unwrap()
    };
    let on = ModelRule { lod: true };
    let off = ModelRule { lod: false };
    assert!(frame(&mut ws, vec![], "asset.lod_default").1.is_some());
    assert!(frame(&mut ws, vec![], "asset.copy_luau").1.is_some(), "model details must not push the copy buttons below the fold");
    let pin = choose(&mut ws, "asset.lod_on");
    ws.handle(pin, &mut settings, &mut toasts);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), initial);
    assert!(click(&mut ws, "asset.cache_refresh").is_empty());
    assert!(frame(&mut ws, vec![], "asset.cache_save").1.is_some());
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(ImportProfile::load(&root).unwrap().model("rig.glb"), Some(on));

    assert!(frame(&mut ws, vec![], "asset.lod_with").1.is_some());
    let Action::RefreshAsset { path, expected } = choose(&mut ws, "asset.cache_refresh") else { panic!("expected a targeted import") };
    assert_eq!(path, model);
    assert_eq!(expected, ImportPin::Model(Some(on)));
    let job = ws.prepare_asset_refresh(&path, expected, &mut toasts).unwrap();
    assert_eq!(job.args(), ["import", ".", "--asset", "./rig.glb"]);
    let pin = choose(&mut ws, "asset.lod_off");
    ws.handle(pin, &mut settings, &mut toasts);
    assert_eq!(ws.prepare_asset_refresh(&path, expected, &mut toasts).unwrap_err(), t("asset.cache_save"));
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(ImportProfile::load(&root).unwrap().model("rig.glb"), Some(off));
    assert!(frame(&mut ws, vec![], "asset.lod_without").1.is_some());
    assert!(ws.prepare_asset_refresh(&path, expected, &mut toasts).is_err(), "stale refresh");

    let remove = choose(&mut ws, "asset.lod_auto");
    ws.handle(remove, &mut settings, &mut toasts);
    let buffer = ws.docs.get(&config).unwrap().text.clone();
    let edited = ImportProfile::parse(&buffer).unwrap();
    assert!(edited.model("rig.glb").is_none());
    assert!(buffer.contains("# keep") && edited.get("icon.png").is_some() && edited.model("other.glb") == Some(off));
    assert_eq!(ImportProfile::load(&root).unwrap().model("rig.glb"), Some(off));
    let external = format!("# another editor\n{initial}");
    std::fs::write(&config, &external).unwrap();
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    let doc = ws.docs.get(&config).unwrap();
    assert!(doc.conflict && doc.text == buffer);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), external);
    assert_eq!(std::fs::read(&model).unwrap(), source);
    assert!(!ws.game.is_busy() && !root.join(engine::texture_import::DIRECTORY).exists());
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn texture_import_merges_manual_toml_and_never_replaces_invalid_or_stale_edits() {
    use engine::texture_import::Format;
    use spark_project::import_profile::{self, ImportProfile, TextureRole, TextureRule};

    let (root, mut ws, mut settings, mut toasts) = workspace("image-import-manual");
    let path = root.join(import_profile::FILE);
    let image = root.join("door.png");
    image::RgbaImage::new(8, 8).save(&image).unwrap();
    let initial = "# original\r\nformat_version = 1\r\n";
    std::fs::write(&path, initial).unwrap();
    ws.handle(Action::OpenText(path.clone()), &mut settings, &mut toasts);
    let rule = TextureRule { role: TextureRole::Color, codec: Some(Format::Bc7) };
    let change = Action::TextureImport { image: image.clone(), expected: None, rule: Some(rule) };
    let invalid = "format_version = 1\n[textures\n";
    ws.docs.get_mut(&path).unwrap().text = invalid.into();
    ws.handle(change.clone(), &mut settings, &mut toasts);
    assert_eq!(ws.docs.get(&path).unwrap().text, invalid);

    let manual = "# manual edit\nformat_version = 1\nrequire_on_export = true\n";
    ws.docs.get_mut(&path).unwrap().text = manual.into();
    ws.handle(change.clone(), &mut settings, &mut toasts);
    let text = ws.docs.get(&path).unwrap().text.clone();
    assert!(text.contains("# manual edit") && ImportProfile::parse(&text).unwrap().require_on_export());
    assert_eq!(ImportProfile::parse(&text).unwrap().get("door.png"), Some(rule));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), initial);
    ws.handle(
        Action::TextureImport { image: image.clone(), expected: None, rule: Some(TextureRule { codec: None, ..rule }) },
        &mut settings,
        &mut toasts,
    );
    assert_eq!(ws.docs.get(&path).unwrap().text, text, "a queued event cannot replace a different rule");
    assert!(ws.save_all(&mut toasts));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text.replace('\n', "\r\n"));

    ws.docs.get_mut(&path).unwrap().text.push_str("# unfinished\n");
    let before = ws.docs.get(&path).unwrap().text.clone();
    std::fs::write(&path, "# outside edit\nformat_version = 1\n").unwrap();
    ws.handle(Action::TextureImport { image, expected: Some(rule), rule: None }, &mut settings, &mut toasts);
    let doc = ws.docs.get(&path).unwrap();
    assert!(doc.conflict && doc.text == before);
    assert!(!ws.save_all(&mut toasts));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "# outside edit\nformat_version = 1\n");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_missing_import_profile_respects_unresolved_recovery_and_a_concurrent_first_save() {
    use spark_project::import_profile::{self, TextureRole, TextureRule};

    let (root, mut ws, mut settings, mut toasts) = workspace("image-import-recovery");
    let path = root.join(import_profile::FILE);
    let image = root.join("wall.png");
    image::RgbaImage::new(8, 8).save(&image).unwrap();
    ws.handle(Action::TextureImport { image: image.clone(), expected: None, rule: None }, &mut settings, &mut toasts);
    assert!(ws.docs.get(&path).is_none() && !path.exists());
    let recovery = "format_version = 1\n# crash recovery\n";
    let other = Drafts::at(Some(root.join("drafts-of-the-test")));
    other.write_scene(&path, SceneDraftKind::Text, recovery, None, true).unwrap();
    let rule = TextureRule { role: TextureRole::Normal, codec: None };
    ws.handle(Action::TextureImport { image, expected: None, rule: Some(rule) }, &mut settings, &mut toasts);
    let doc = ws.docs.get_mut(&path).unwrap();
    assert!(!path.exists() && !doc.is_dirty() && doc.profile_blocker().is_some());
    doc.restore_draft(&ws.drafts);
    assert_eq!(doc.text, recovery);
    assert!(doc.is_dirty() && !doc.conflict);
    let winner = "# saved elsewhere\nformat_version = 1\n";
    std::fs::write(&path, winner).unwrap();
    assert!(!ws.save_all(&mut toasts));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), winner);
    assert_eq!(ws.drafts.read_scene(&path, SceneDraftKind::Text, None).unwrap().text, recovery);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn map_json_undo_uses_the_reloaded_file_and_keep_mine_rebases_save_all() {
    let (root, mut ws, mut settings, mut toasts) = workspace("map-json-history");
    let path = root.join("level.tmj");
    let old = r#"{"layers":[{"data":[1]}]}"#;
    let fresh = r#"{"layers":[{"data":[2]}]}"#;
    std::fs::write(&path, old).unwrap();
    ws.handle(Action::OpenText(path.clone()), &mut settings, &mut toasts);
    let ctx = egui::Context::default();
    let id = egui::Id::new(("code-editor", &path));
    let draw = |doc: &mut documents::Document, events| {
        let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            ui.memory_mut(|m| m.request_focus(id));
            documents::editor_ui(ui, doc, &root, &ws.drafts, 13.0);
        });
        out.textures_delta.clear();
    };
    let undo = || egui::Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
    let doc = ws.docs.get_mut(&path).unwrap();
    draw(doc, vec![]);
    // Undo immediately, before egui's automatic one-second checkpoint.
    doc.set_text_view(false);
    doc.text = fresh.into(); // The canvas writes its edited JSON back into this same buffer.
    doc.save().unwrap();
    assert!(doc.on_disk_change() && doc.is_tilemap());
    doc.set_text_view(true);
    draw(doc, vec![egui::Event::Text(" ".into())]);
    assert!(doc.is_dirty());
    draw(doc, vec![undo()]);
    assert_eq!(doc.text, fresh, "the old JSON must not undo a saved stroke");
    std::fs::write(&path, old).unwrap();
    assert!(doc.on_disk_change() && !doc.is_tilemap());
    draw(doc, vec![egui::Event::Text(" ".into())]);
    draw(doc, vec![undo()]);
    assert_eq!(doc.text, old, "the old JSON must not undo an external reload");
    draw(doc, vec![egui::Event::Text(" ".into())]);
    std::fs::write(&path, fresh).unwrap();
    assert!(doc.on_disk_change() && doc.conflict);
    doc.keep_mine().unwrap();
    draw(doc, vec![undo()]);
    assert_eq!(doc.text, old);
    assert!(doc.is_dirty(), "the disk now contains a different map");
    assert!(ws.save_all(&mut toasts));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn closing_a_preview_and_recovering_a_draft_protect_edits_in_the_same_file() {
    let (root, mut ws, mut settings, mut toasts) = workspace("preview-preserves-edits");
    let folder = root.join("models");
    let path = folder.join("tree.gltf");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(&path, "{}").unwrap();
    ws.drafts.write_legacy(&path, "recovery copy");
    ws.handle(Action::OpenText(path.clone()), &mut settings, &mut toasts);
    ws.docs.get_mut(&path).unwrap().text = "still typing".into();
    ws.handle(Action::OpenFile(path.clone()), &mut settings, &mut toasts);
    assert!(matches!(ws.dock.find_active_focused(), Some((_, Tab::Asset(p))) if *p == path));
    ws.handle(Action::CloseActive, &mut settings, &mut toasts);
    assert!(ws.dock.find_tab(&Tab::Asset(path.clone())).is_none());
    assert!(ws.visible_asset().is_none());
    assert!(ws.dock.find_tab(&Tab::Doc(path.clone())).is_some());

    let doc = ws.docs.get_mut(&path).unwrap();
    doc.restore_draft(&ws.drafts);
    assert_eq!(doc.text, "still typing");
    assert_eq!(ws.delete_blocker(&folder), Some(path.as_path()));
    assert!(ws.delete_blocker(&root.join("scenes")).is_none());
    let doc = ws.docs.get_mut(&path).unwrap();
    doc.text = "{}".into();
    doc.conflict = true;
    assert_eq!(ws.delete_blocker(&path), Some(path.as_path()));
    let doc = ws.docs.get_mut(&path).unwrap();
    doc.conflict = false;
    doc.restore_draft(&ws.drafts);
    assert_eq!(doc.text, "recovery copy", "a refused restore must not consume the draft");
    ws.scene.as_mut().unwrap().conflict = true;
    assert_eq!(ws.delete_blocker(&root.join("scenes")), Some(root.join("scenes/main.scene").as_path()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn file_commands_open_save_close_and_ask_before_losing_edits() {
    let (root, mut ws, mut settings, mut toasts) = workspace("file-family");
    let code = root.join("main.luau");
    ws.handle(Action::OpenFile(code.clone()), &mut settings, &mut toasts);
    assert_eq!(ws.active_doc.as_deref(), Some(code.as_path()));

    ws.docs.get_mut(&code).unwrap().text = "-- edited\n".into();
    ws.handle(Action::Save(code.clone()), &mut settings, &mut toasts);
    assert_eq!(std::fs::read_to_string(&code).unwrap(), "-- edited\n");
    assert!(!ws.docs.get(&code).unwrap().is_dirty());

    // A clean tab closes immediately; a dirty one asks, and "close without saving" leaves no draft.
    ws.handle(Action::CloseActive, &mut settings, &mut toasts);
    assert!(ws.docs.get(&code).is_none());
    ws.handle(Action::OpenFile(code.clone()), &mut settings, &mut toasts);
    ws.docs.get_mut(&code).unwrap().text = "-- unsaved\n".into();
    ws.handle(Action::CloseActive, &mut settings, &mut toasts);
    assert!(matches!(ws.dialog, Some(Dialog::CloseUnsaved { .. })), "a dirty tab asks first");
    ws.handle(Action::ForceClose(code.clone()), &mut settings, &mut toasts);
    assert!(ws.docs.get(&code).is_none());
    assert!(ws.drafts.read_scene(&code, SceneDraftKind::Text, None).is_none());

    // The dialogs behind the menu entries; the workspace owns the work, not the widgets.
    ws.handle(Action::NewFile(root.clone()), &mut settings, &mut toasts);
    assert!(matches!(ws.dialog, Some(Dialog::NewFile { .. })));
    ws.dialog = None;
    ws.handle(Action::NewFolder(root.clone()), &mut settings, &mut toasts);
    assert!(matches!(ws.dialog, Some(Dialog::NewFolder { .. })));
    ws.dialog = None;
    // A project file created by typing its extension must reopen, including a prefab's single root.
    let prefab = root.join("Новый дом.prefab");
    dialogs::create_entry(&root, &prefab, "Новый дом.prefab", true).unwrap();
    assert_eq!(SceneDocument::open(&root, &prefab).unwrap().node_count(), 1);
    ws.handle(Action::Rename(code.clone()), &mut settings, &mut toasts);
    assert!(matches!(ws.dialog, Some(Dialog::Rename { .. })));
    ws.dialog = None;
    let other = root.join("other.luau");
    std::fs::write(&other, "-- x\n").unwrap();
    ws.handle(Action::Delete(other), &mut settings, &mut toasts);
    assert!(matches!(ws.dialog, Some(Dialog::Delete { .. })));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn import_confirmation_preflights_the_whole_selection_and_never_fetches_model_siblings() {
    let (root, mut ws, mut settings, mut toasts) = workspace("asset-intake");
    let dst = root.join("assets");
    std::fs::create_dir_all(&dst).unwrap();
    let files = [root.join("мост.gltf"), root.join("water.gltf")];
    let embedded = br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"data:application/octet-stream;base64,AAAAAA==","byteLength":4}]}"#;
    std::fs::write(&files[0], embedded).unwrap();
    std::fs::write(&files[1], br#"{"asset":{"version":"2.0"},"images":[{"uri":"missing.png"}]}"#).unwrap();
    let drop = Action::ImportAssets { dir: dst.clone(), files: files.to_vec() };
    ws.handle(drop, &mut settings, &mut toasts);
    assert!(matches!(&ws.dialog, Some(Dialog::ImportAssets(batch)) if !batch.running()));
    ws.dialog = None;
    let first = dst.join("мост.gltf");
    assert!(!first.exists());
    let mut count = 0;
    assert!(intake::copy_files(&root, &dst, &files, &[], &mut count).is_err());
    assert!(!first.exists(), "an unsupported second file must not leave the first one behind");
    assert!(intake::copy_files(&root, &dst, &files[..1], std::slice::from_ref(&first), &mut count).is_err());
    assert_eq!(count, 0);
    intake::copy_files(&root, &dst, &files[..1], &[], &mut count).unwrap();
    assert_eq!(count, 1);
    std::fs::write(&files[0], br#"{"asset":{"version":"2.0"}}"#).unwrap();
    assert!(intake::copy_files(&root, &dst, &files[..1], &[], &mut count).is_err());
    assert_eq!(std::fs::read(first).unwrap(), embedded);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scene_commands_create_duplicate_delete_and_undo_through_actions() {
    let (root, mut ws, mut settings, mut toasts) = workspace("scene-family");
    assert!(ws.scene.is_some(), "the default scene is open");
    ws.handle(Action::SceneCreate(NewNode::cube()), &mut settings, &mut toasts);
    let cube = ws.scene.as_ref().unwrap().selection()[0].clone();
    assert_eq!(ws.scene.as_ref().unwrap().name(&cube), "Cube");
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 2);
    assert!(ws.scene.as_ref().unwrap().is_dirty());

    // Undo and redo go through the same command path the menu uses.
    ws.handle(Action::SceneUndo, &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 1);
    ws.handle(Action::SceneRedo, &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 2);
    ws.scene.as_mut().unwrap().select(cube.clone());

    ws.handle(Action::SceneDuplicate(ws.scene_selection().unwrap()), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 3);
    ws.handle(Action::SceneDelete(ws.scene_selection().unwrap()), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 2);

    ws.handle(Action::SaveScene, &mut settings, &mut toasts);
    assert!(!ws.scene.as_ref().unwrap().is_dirty());
    assert!(std::fs::read_to_string(root.join("scenes/main.scene")).unwrap().contains("Cube"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn palette_delete_identifies_its_scene_and_cannot_retarget_code_or_a_new_selection() {
    let (root, mut ws, mut settings, mut toasts) = workspace("named-delete");
    let ctx = egui::Context::default();
    ws.handle(Action::SceneCreate(NewNode::cube()), &mut settings, &mut toasts);
    let primary = ws.scene.as_ref().unwrap().primary().cloned().unwrap();
    let palette = |ws: &mut Workspace| {
        ws.palette.open(palette::Mode::Commands);
        let entries = ws.palette_entries(&ctx);
        ws.palette.close();
        entries
    };
    let entries = palette(&mut ws);
    let delete = entries.iter().find(|e| matches!(e.action, Action::SceneDelete(_))).unwrap();
    assert!(delete.label.contains("Cube") && delete.label.contains("main.scene"));
    ws.handle(Action::OpenText(root.join("main.luau")), &mut settings, &mut toasts);
    assert!(!palette(&mut ws).iter().any(|e| matches!(e.action, Action::SceneDelete(_) | Action::SceneDuplicate(_))));
    ws.handle(delete.action.clone(), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 2);
    ws.handle(Action::ShowTab(Tab::SceneView), &mut settings, &mut toasts);
    ws.handle(Action::SceneCreate(NewNode::Empty), &mut settings, &mut toasts);
    ws.handle(delete.action.clone(), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), 3);
    assert!(ws.scene.as_ref().unwrap().object(&primary).is_some());
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn view_and_project_commands_show_tabs_reset_layout_and_leave() {
    let (root, mut ws, mut settings, mut toasts) = workspace("view-family");
    let code = root.join("main.luau");
    ws.handle(Action::OpenFile(code.clone()), &mut settings, &mut toasts);
    for tab in [Tab::Console, Tab::Problems, Tab::Debug, Tab::Profiler, Tab::Scene, Tab::Hierarchy, Tab::Inspector] {
        ws.handle(Action::ShowTab(tab.clone()), &mut settings, &mut toasts);
        assert!(ws.dock.find_tab(&tab).is_some(), "{tab:?}");
    }

    // Folding must not close any tab. A request to reveal a file opens the drawer, even with no visible tab body.
    settings.touch_recent(&root, "T");
    ws.fit_dock(egui::vec2(910.7, 440.0)).unwrap();
    ws.handle(Action::ToggleDrawer, &mut settings, &mut toasts);
    ws.remember(&mut settings);
    assert!(settings.recent(&root).unwrap().layout.folded);
    ws.handle(Action::Locate(code.clone()), &mut settings, &mut toasts);
    assert!(tab_visible(&ws.dock, &Tab::Explorer));
    assert_eq!(ws.explorer.selected.as_deref(), Some(code.as_path()));
    // A reset keeps the documents that are open.
    ws.handle(Action::ResetLayout, &mut settings, &mut toasts);
    assert!(tab_visible(&ws.dock, &Tab::Doc(code.clone())));
    assert_eq!(ws.layout_preferences(), Default::default());
    assert!(ws.dock.iter_all_tabs().any(|(_, t)| matches!(t, Tab::Doc(p) if p == &code)));

    // Leaving with unsaved work asks first; discarding is an explicit answer.
    edit_both(&mut ws, &root);
    assert!(ws.handle(Action::CloseProject, &mut settings, &mut toasts).is_none());
    assert!(matches!(ws.dialog, Some(Dialog::CloseProject)));
    assert!(matches!(ws.handle(Action::DiscardAndCloseProject, &mut settings, &mut toasts), Some(AppAction::CloseProject)));
    assert!(matches!(ws.handle(Action::Quit, &mut settings, &mut toasts), Some(AppAction::Quit)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn named_layout_keeps_dirty_documents_and_play_target_when_the_screen_and_tab_count_change() {
    use layout_profiles::Form;
    let (root, mut ws, mut settings, mut toasts) = workspace("named-layout");
    let script = root.join("main.luau");
    let code = Tab::Doc(script.clone());
    let before = on_disk(&root);
    edit_both(&mut ws, &root);
    let at = ws.dock.find_tab(&code).unwrap();
    let editor = ws.dock.remove_tab(at).unwrap();
    let split = ws.dock.find_tab(&Tab::SceneView).unwrap().node;
    ws.dock.main_surface_mut().split_right(split, 0.84, vec![editor]);
    ws.dock.add_window(vec![Tab::Debug]);
    ws.show_tab(Tab::Profiler);
    ws.fold_drawer(true);
    ws.show_tab(code.clone());

    // Use the real name field and confirmation button in a short 150% sheet.
    ws.handle(Action::SaveLayoutAs, &mut settings, &mut toasts);
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, 1.5);
    let mut frame = |events| {
        let mut actions = Vec::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1366.0, 768.0) / 1.5);
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |_| {
            ws.dialogs(&ctx, &mut settings, &mut actions);
        });
        out.textures_delta.clear();
        let save = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(text)
                if text.galley.text() == t("dialog.save") && screen.intersect(s.clip_rect).contains_rect(text.visual_bounding_rect()) =>
            {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        });
        (save, actions)
    };
    frame(vec![]);
    frame(vec![]);
    frame(vec![egui::Event::Text("  Скрипты  ".into())]);
    let pos = frame(vec![]).0.expect("visible Save layout");
    let press = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
    frame(vec![egui::Event::PointerMoved(pos), press(true)]);
    let (_, actions) = frame(vec![press(false)]);
    assert!(matches!(actions.as_slice(), [Action::ConfirmLayout]));
    assert!(matches!(ws.handle(Action::ConfirmLayout, &mut settings, &mut toasts), Some(AppAction::SettingsChanged)));
    let snapshot = toml::to_string(&settings.layout_profiles).unwrap();
    assert!(
        !snapshot.contains("main.luau")
            && !snapshot.contains("main.scene")
            && !snapshot.contains("-- two")
            && !snapshot.contains("spark-editor-ws")
    );
    settings = toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
    ws.open_dialog(Dialog::Layouts(Form::Name { old: Some("Скрипты".into()), value: "Code".into(), focus: false }));
    ws.handle(Action::ConfirmLayout, &mut settings, &mut toasts);
    assert!(!settings.layout_profiles.contains_key("Скрипты") && settings.layout_profiles.contains_key("Code"));

    ws.handle(Action::ResetLayout, &mut settings, &mut toasts);
    let extra = root.join("game.toml");
    ws.open_file(&extra, None, &mut toasts);
    ws.show_tab(Tab::MaterialPreview);
    ws.show_tab(code.clone());
    ws.before_play = ws.editing_tab();
    ws.show_tab(Tab::Viewport);
    ws.handle(Action::ApplyLayout("Code".into()), &mut settings, &mut toasts);
    assert!(matches!(ws.drawer_state(), Some((Tab::Profiler, true))));
    assert!(!ws.dock.find_tab(&Tab::Debug).unwrap().surface.is_main());
    assert_eq!(ws.work_tab(), Some(&Tab::Viewport));
    assert_ne!(ws.dock.find_tab(&code).unwrap().node_path(), ws.dock.find_tab(&Tab::SceneView).unwrap().node_path());
    for tab in [code.clone(), Tab::Doc(extra), Tab::MaterialPreview] {
        assert_eq!(ws.dock.iter_all_tabs().filter(|(_, t)| **t == tab).count(), 1);
    }
    let fraction = |ws: &mut Workspace, size| {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        ws.layout_fit.as_mut().unwrap().resize(&mut ws.dock, rect, false);
        let egui_dock::Node::Horizontal(part) = &ws.dock.main_surface()[split] else { panic!("missing code split") };
        part.fraction
    };
    let full = egui::vec2(1920.0, 1000.0);
    let original = fraction(&mut ws, full);
    assert!(fraction(&mut ws, egui::vec2(910.7, 440.0)) < original);
    assert_eq!(fraction(&mut ws, full), original);
    ws.return_from_play();
    assert_eq!(ws.context_doc().as_ref(), Some(&script));

    settings.layout_profiles.insert("old".into(), toml::Value::Integer(0));
    ws.handle(Action::ApplyLayout("old".into()), &mut settings, &mut toasts);
    ws.open_dialog(Dialog::Layouts(Form::Delete("Code".into())));
    ws.handle(Action::ConfirmLayout, &mut settings, &mut toasts);
    assert!(!settings.layout_profiles.contains_key("Code"));
    assert_eq!(ws.context_doc().as_ref(), Some(&script));
    assert_eq!(ws.docs.get(&script).unwrap().text, "-- two\n");
    assert!(ws.scene.as_ref().unwrap().is_dirty() && ws.has_unsaved());
    assert_eq!(on_disk(&root), before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn default_layout_opens_authoring_and_keeps_runtime_tools_on_demand() {
    let dock = default_layout();
    for tab in [Tab::Debug, Tab::Profiler, Tab::Scene] {
        assert!(dock.find_tab(&tab).is_none(), "{tab:?} should open on demand");
    }
    for tab in [Tab::Explorer, Tab::Console, Tab::Problems, Tab::Viewport, Tab::Hierarchy, Tab::Inspector, Tab::SceneView] {
        assert!(dock.find_tab(&tab).is_some(), "{tab:?}");
    }
    assert!(tab_visible(&dock, &Tab::Explorer), "Asset Browser is the default active bottom tab");
    assert!(tab_visible(&dock, &Tab::Inspector), "Inspector is uncluttered and visible by default");
    assert!(tab_visible(&dock, &Tab::Hierarchy), "Hierarchy has its own leaf");
}

#[test]
fn assistant_dock_follows_scale_and_returns_to_the_exact_script_without_resizing_the_inspector() {
    let (root, mut ws, mut settings, mut toasts) = workspace("chat-host");
    let script = root.join("main.luau");
    ws.open_file(&script, None, &mut toasts);
    let doc = Tab::Doc(script.clone());
    ws.docs.get_mut(&script).unwrap().text = "-- мой черновик\n".into();
    ws.fold_drawer(true);
    let wide = egui::vec2(1440., 800.);
    let small = egui::vec2(1366., 690.) / 1.5;
    let original = ws.fit_dock(wide).unwrap();
    let prefs = ws.layout_preferences();
    ws.show_tab(Tab::Assistant);
    let split = ws.fit_dock(wide).unwrap();
    let width = (1. - split[1]) * wide.x;
    assert!((400.0..=481.0).contains(&width));
    assert_eq!(ws.assistant_document(), Some(false));
    ws.assistant.attach(crate::ai::panel::script_anchor(&root, &script, 9).unwrap());
    ws.fit_dock(small).unwrap();
    assert_eq!(ws.assistant_document(), Some(true));
    assert!(tab_visible(&ws.dock, &Tab::Assistant) && tab_visible(&ws.dock, &Tab::Inspector));
    ws.fit_dock(wide).unwrap();
    assert_eq!(ws.assistant_document(), Some(false));
    assert!(tab_visible(&ws.dock, &doc));
    // Expand deliberately, then dock again. Neither operation clones chat state.
    ws.handle(Action::ToggleAssistantHost, &mut settings, &mut toasts);
    assert_eq!(ws.fit_dock(wide), Some(original));
    assert_eq!(ws.assistant_document(), Some(true));
    ws.handle(Action::ToggleAssistantHost, &mut settings, &mut toasts);
    assert_eq!(ws.fit_dock(wide), Some(split));
    assert!(tab_visible(&ws.dock, &doc));
    assert_eq!(ws.docs.get(&script).unwrap().text, "-- мой черновик\n");
    assert_eq!(ws.assistant.attachment_paths().collect::<Vec<_>>(), ["main.luau"]);
    assert_eq!(ws.dock.iter_all_tabs().filter(|(_, t)| **t == Tab::Assistant).count(), 1);
    ws.show_tab(Tab::Inspector);
    assert_eq!(ws.fit_dock(wide), Some(original));
    assert_eq!(ws.layout_preferences(), prefs);
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn responsive_layout_keeps_full_height_properties_and_preserves_a_folded_drawer() {
    let (root, mut ws, _, _) = workspace("responsive-dock");
    let script = root.join("main.luau");
    ws.open_file(&script, None, &mut Toasts::default());
    ws.show_tab(Tab::Problems);
    let wide = egui::vec2(1920., 1000.);
    let small = egui::vec2(1366., 660.) / 1.5;
    let full = ws.fit_dock(wide).unwrap();
    let inspector = egui_dock::NodePath::MAIN_ROOT.right_node();
    let location = |ws: &Workspace, tab: &Tab| ws.dock.find_tab(tab).unwrap().node_path();
    assert_eq!(location(&ws, &Tab::Inspector), inspector);
    assert_ne!(location(&ws, &Tab::Hierarchy), location(&ws, &Tab::Explorer));
    ws.fold_drawer(true);
    let tight = ws.fit_dock(small).unwrap();
    assert_eq!(location(&ws, &Tab::Inspector), inspector);
    assert_eq!(location(&ws, &Tab::Hierarchy), location(&ws, &Tab::Explorer));
    assert!(matches!(ws.drawer_state(), Some((Tab::Problems, true))));
    assert!(small.x * (1. - tight[1]) >= 280.);
    ws.show_tab(Tab::Hierarchy);
    assert!(tab_visible(&ws.dock, &Tab::Hierarchy) && tab_visible(&ws.dock, &Tab::Inspector));
    ws.show_tab(Tab::Explorer);
    assert!(tab_visible(&ws.dock, &Tab::Explorer) && tab_visible(&ws.dock, &Tab::Inspector));
    assert_eq!(ws.fit_dock(wide), Some(full));
    assert_ne!(location(&ws, &Tab::Hierarchy), location(&ws, &Tab::Explorer));
    assert!(tab_visible(&ws.dock, &Tab::Doc(script)));
    assert_eq!(ws.dock.iter_all_tabs().filter(|(_, t)| **t == Tab::Hierarchy).count(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// The in-editor game pays for frame timing only while the Profiler tab is the one showing.
#[test]
fn the_profiler_times_the_game_only_while_its_tab_is_visible() {
    let (root, mut ws, mut settings, mut toasts) = workspace("profiler-tab");
    assert!(!tab_visible(&ws.dock, &Tab::Profiler), "behind the other tabs by default");
    ws.sync_profiler();
    assert!(!ws.profiler.wants_profiling(), "a closed panel turns timing off");

    ws.handle(Action::ShowTab(Tab::Profiler), &mut settings, &mut toasts);
    ws.sync_profiler();
    assert!(ws.profiler.wants_profiling(), "the open panel turns timing on");

    ws.handle(Action::ShowTab(Tab::Debug), &mut settings, &mut toasts);
    ws.sync_profiler();
    assert!(!ws.profiler.wants_profiling(), "hidden again: no clock reads");

    ws.handle(Action::ResetProfile, &mut settings, &mut toasts);
    assert!(ws.profiler.report().is_none());
    let _ = std::fs::remove_dir_all(&root);
}

/// The material, animation and particle previews are opt-in (keeping Inspector uncluttered) and dock next to it on demand.
#[test]
fn the_preview_panels_are_in_the_layout() {
    let (root, mut ws, mut settings, mut toasts) = workspace("preview-tabs");
    for tab in [Tab::MaterialPreview, Tab::AnimationPreview, Tab::ParticlePreview, Tab::Assistant] {
        assert!(ws.dock.find_tab(&tab).is_none(), "{tab:?} does not crowd Inspector by default");
    }

    for tab in [Tab::MaterialPreview, Tab::AnimationPreview] {
        ws.handle(Action::ShowTab(tab.clone()), &mut settings, &mut toasts);
        assert!(tab_visible(&ws.dock, &tab));
        assert_eq!(ws.dock.find_tab(&tab).unwrap().node_path(), ws.dock.find_tab(&Tab::SceneView).unwrap().node_path());
        assert_eq!(ws.editing_tab(), Some(tab.clone()));
        ws.before_play = ws.editing_tab();
        ws.show_tab(Tab::Viewport);
        ws.handle(Action::ResetLayout, &mut settings, &mut toasts);
        assert!(tab_visible(&ws.dock, &Tab::Viewport));
        ws.return_from_play();
        assert!(tab_visible(&ws.dock, &tab) && ws.scene_focus);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_play_keys_are_editor_wide_and_scene_undo_yields_to_text() {
    let keys = global_shortcuts();
    let action_for = |modifiers, key| keys.iter().find(|(s, _)| s.modifiers == modifiers && s.logical_key == key).map(|(_, a)| a);
    assert!(matches!(action_for(Modifiers::NONE, Key::F5), Some(a) if matches!(a, Action::TogglePlay)));
    assert!(matches!(action_for(Modifiers::COMMAND, Key::P), Some(a) if matches!(a, Action::TogglePlay)));
    assert!(matches!(action_for(Modifiers::COMMAND | Modifiers::SHIFT, Key::P), Some(a) if matches!(a, Action::TogglePause)));
    assert!(matches!(action_for(Modifiers::COMMAND, Key::F7), Some(Action::FirstFrame)));
    assert!(matches!(action_for(Modifiers::NONE, Key::F7), Some(a) if matches!(a, Action::Step)));
    // A text field keeps its own undo, but editor-wide keys still work.
    assert!(!shortcut_fires(ShortcutScope::Scene, false, false, true));
    assert!(shortcut_fires(ShortcutScope::Global, false, false, true));
    assert!(!shortcut_fires(ShortcutScope::Global, true, false, false), "a dialog owns the keyboard");
    assert!(!shortcut_fires(ShortcutScope::Global, false, true, false), "the running game owns the keyboard");
}

#[test]
fn play_external_and_check_review_the_same_scene_and_script_without_writing_on_cancel() {
    for default_save in [true, false] {
        let (root, mut ws, _, mut toasts) = workspace(if default_save { "launch-save" } else { "launch-disk" });
        let original = on_disk(&root);
        edit_both(&mut ws, &root);
        for action in [Action::TogglePlay, Action::Run, Action::Check, Action::ReloadViewport, Action::FirstFrame] {
            assert!(ws.review_launch(action, default_save).is_none());
            let Some(Dialog::Launch(review)) = ws.dialog.take() else { panic!("missing launch review") };
            assert_eq!(review.files, [root.join("main.luau"), root.join("scenes/main.scene")]);
            assert_eq!(review.save, default_save);
            assert_eq!(on_disk(&root), original, "review and cancellation must not save");
            let (_, save) = ws.review_launch(Action::ConfirmLaunch(review), !default_save).unwrap();
            assert_eq!(save, default_save, "use the choice just shown, not a later preference");
        }
        assert!(ws.prepare_play(default_save, &mut toasts));
        assert_eq!(ws.has_unsaved(), !default_save);
        let (scene, code) = on_disk(&root);
        if default_save {
            assert!(scene.contains("Cube"));
            assert_eq!(code, "-- two\n");
        } else {
            assert_eq!((scene, code), original);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn viewport_play_saves_the_dirty_scene_before_building() {
    let (root, mut ws, settings, mut toasts) = workspace("prepare-play");
    ws.scene.as_mut().unwrap().create(&NewNode::cube(), None, engine::Vec3::ZERO).unwrap();
    assert!(ws.scene.as_ref().unwrap().is_dirty());
    assert!(ws.prepare_play(settings.save_before_run, &mut toasts));
    assert!(!ws.scene.as_ref().unwrap().is_dirty());
    assert!(std::fs::read_to_string(root.join("scenes/main.scene")).unwrap().contains("Cube"));

    // A scene that cannot be written stops the play instead of building the old file.
    ws.scene.as_mut().unwrap().create(&NewNode::sphere(), None, engine::Vec3::ZERO).unwrap();
    block(&root.join("scenes/main.scene"));
    assert!(!ws.prepare_play(settings.save_before_run, &mut toasts));
    assert!(ws.scene.as_ref().unwrap().is_dirty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn prefab_paths_must_stay_inside_the_project() {
    let root = std::env::temp_dir().join(format!("spark-prefab-paths-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    assert_eq!(prefab_game_path(&root, "prefabs/door.prefab").unwrap(), "prefabs/door.prefab");
    assert_eq!(prefab_game_path(&root, "prefabs\\door.prefab").unwrap(), "prefabs/door.prefab");
    for bad in ["", "door.scene", "/door.prefab", "../door.prefab", "prefabs/../door.prefab", "prefabs/", ".prefab", "a//b.prefab"] {
        assert!(prefab_game_path(&root, bad).is_err(), "{bad}");
    }
    let exists = root.join("prefabs/door.prefab");
    std::fs::create_dir_all(exists.parent().unwrap()).unwrap();
    std::fs::write(&exists, "").unwrap();
    assert!(prefab_game_path(&root, "prefabs/door.prefab").is_err(), "an existing file is never replaced");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn make_prefab_asks_for_a_path_and_creates_an_undoable_file() {
    let (root, mut ws, mut settings, mut toasts) = workspace("make-prefab-flow");
    let cube = ws.scene.as_mut().unwrap().create(&NewNode::cube(), None, engine::Vec3::ZERO).unwrap();
    ws.handle(Action::MakePrefab(cube.clone()), &mut settings, &mut toasts);
    let Some(Dialog::MakePrefab { node, path, .. }) = &ws.dialog else { panic!("the path is asked for") };
    assert_eq!(node, &cube);
    let path = path.clone();
    assert!(path.ends_with(".prefab") && !root.join(&path).exists(), "{path}");
    ws.handle(Action::CreatePrefab(cube.clone(), path.clone()), &mut settings, &mut toasts);
    assert!(root.join(&path).is_file());
    assert!(ws.scene.as_ref().unwrap().is_dirty());
    // The step owns the file: undo deletes it, redo writes it back.
    ws.handle(Action::SceneUndo, &mut settings, &mut toasts);
    assert!(!root.join(&path).exists());
    ws.handle(Action::SceneRedo, &mut settings, &mut toasts);
    assert!(root.join(&path).is_file());
    let _ = std::fs::remove_dir_all(&root);
}

/// "Like in the editor": Ctrl+K finds a node by name and jumps to it; Ctrl+Shift+A inserts a prefab of the project
/// where the camera looks; both are single undo steps of the same scene history.
#[test]
fn the_palette_finds_commands_files_and_nodes_and_inserts_objects() {
    fn wait_index(ws: &mut Workspace, ctx: &egui::Context) {
        let started = std::time::Instant::now();
        while let (_, Some(status)) = ws.explorer.palette_index(ctx) {
            assert_eq!(status, t("explorer.indexing"));
            assert!(started.elapsed().as_secs() < 5, "index did not finish");
            std::thread::yield_now();
        }
    }

    let (root, mut ws, mut settings, mut toasts) = workspace("palette-flow");
    let ctx = egui::Context::default();

    ws.handle(Action::OpenPalette(palette::Mode::Commands), &mut settings, &mut toasts);
    assert_eq!(ws.palette.mode(), Some(palette::Mode::Commands));
    wait_index(&mut ws, &ctx);
    let entries = ws.palette_entries(&ctx);
    let has = |group: Group, label: &str| entries.iter().any(|e| e.group == group && e.label == label);
    assert!(has(Group::Command, t("game.run")), "the play command is listed while nothing runs");
    assert!(has(Group::Node, "A"), "the nodes of the open scene are listed");
    assert!(has(Group::File, "main.luau"), "the files of the project are listed");
    let node = &entries[palette::rank(&entries, "A")[0]];
    let Action::SceneSelect(id) = node.action.clone() else { panic!("{:?}", node.action) };
    ws.palette.close();
    ws.handle(Action::SceneSelect(id.clone()), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().selection(), std::slice::from_ref(&id));
    assert!(tab_visible(&ws.dock, &Tab::SceneView), "picking a node shows the scene");

    // A script reference must not choose one of two nodes just by traversal order.
    let doc = ws.scene.as_mut().unwrap();
    let child = doc.create(&NewNode::Empty, Some(&id), engine::Vec3::ZERO).unwrap();
    let original = doc.name(&id);
    doc.rename(&child, &original).unwrap();
    doc.select(id.clone());
    ws.handle(Action::ShowScript, &mut settings, &mut toasts);
    ws.handle(Action::SceneSelectByName(original), &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Script);
    assert_eq!(ws.scene.as_ref().unwrap().selection(), std::slice::from_ref(&id));
    ws.scene.as_mut().unwrap().rename(&child, "Dock").unwrap();
    ws.handle(Action::SceneSelectByName("Dock".into()), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().selection(), std::slice::from_ref(&child));
    assert_eq!(ws.work_area(), chrome::WorkArea::Scene);

    // A prefab of the project shows up in the insert picker and lands in the scene as one undo step.
    let crate_id = ws.scene.as_mut().unwrap().create(&NewNode::cube(), None, engine::Vec3::ZERO).unwrap();
    ws.handle(Action::CreatePrefab(crate_id, "prefabs/crate.prefab".into()), &mut settings, &mut toasts);
    assert!(root.join("prefabs/crate.prefab").is_file());
    wait_index(&mut ws, &ctx);
    ws.handle(Action::OpenPalette(palette::Mode::Insert), &mut settings, &mut toasts);
    let entries = ws.palette_entries(&ctx);
    assert!(entries.iter().any(|e| e.group == Group::Shape), "the built-in shapes are offered");
    let prefab = entries.iter().find(|e| e.group == Group::Prefab).expect("the project's prefab is offered");
    assert!(matches!(&prefab.action, Action::ScenePrefab(p) if p == "prefabs/crate.prefab"), "{:?}", prefab.action);
    let before = ws.scene.as_ref().unwrap().node_count();
    ws.handle(prefab.action.clone(), &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), before + 1);
    ws.handle(Action::SceneUndo, &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn every_insert_preset_creates_a_node_and_the_ribbon_has_the_common_ones() {
    let (root, mut ws, mut settings, mut toasts) = workspace("insert-presets");
    let presets = insert_presets();
    assert!(presets.len() >= 5, "the insert picker offers the common objects");
    for p in presets {
        let before = ws.scene.as_ref().unwrap().node_count();
        ws.handle(Action::SceneCreate(p.node), &mut settings, &mut toasts);
        assert_eq!(ws.scene.as_ref().unwrap().node_count(), before + 1, "{}", p.label);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_insert_picker_needs_an_open_scene_and_the_work_areas_switch_the_middle() {
    let (root, mut ws, mut settings, mut toasts) = workspace("work-areas");
    ws.handle(Action::ShowTab(Tab::Viewport), &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Game);
    ws.handle(Action::ShowScript, &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Script);
    ws.handle(Action::TogglePlay, &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Game);
    ws.handle(Action::Stop, &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Script);
    assert!(ws.active_doc.as_ref().is_none_or(|p| tab_visible(&ws.dock, &Tab::Doc(p.clone()))), "the code tab is in front");
    ws.handle(Action::ShowTab(Tab::SceneView), &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Scene);

    // At the right of a still visible scene, Play belongs to the code
    // tab we entered it from, not to the first leaf in dock order.
    let code = Tab::Doc(root.join("main.luau"));
    let at = ws.dock.find_tab(&code).unwrap();
    ws.dock.remove_tab(at);
    let scene_leaf = ws.dock.find_tab(&Tab::SceneView).unwrap().node;
    ws.dock.main_surface_mut().split_right(scene_leaf, 0.5, vec![code.clone()]);
    ws.handle(Action::ShowScript, &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Script);
    assert_eq!(ws.editing_tab().as_ref(), Some(&code));
    assert!(!ws.scene_shortcuts(), "a scene in the other split does not own the keyboard");
    ws.handle(Action::TogglePlay, &mut settings, &mut toasts);
    assert_eq!(ws.work_area(), chrome::WorkArea::Game);
    ws.handle(Action::Stop, &mut settings, &mut toasts);
    assert_eq!(ws.focused_work(), Some(&code));
    ws.handle(Action::ShowTab(Tab::SceneView), &mut settings, &mut toasts);
    ws.handle(Action::TogglePlay, &mut settings, &mut toasts);
    ws.handle(Action::ShowScript, &mut settings, &mut toasts);
    assert!(tab_visible(&ws.dock, &Tab::Viewport));
    ws.handle(Action::Stop, &mut settings, &mut toasts);
    assert_eq!(ws.focused_work(), Some(&code), "Stop must not take focus from an intentional edit");

    ws.scene = None;
    ws.handle(Action::OpenPalette(palette::Mode::Insert), &mut settings, &mut toasts);
    assert_eq!(ws.palette.mode(), None, "nothing to insert into");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_map_in_another_split_cannot_intercept_game_sidebars_or_save() {
    let (root, mut ws, mut settings, mut toasts) = workspace("game-map-split");
    let path = root.join("route.tmj");
    let saved = r#"{"layers":[{"data":[1]}]}"#;
    std::fs::write(&path, saved).unwrap();
    ws.handle(Action::OpenText(path.clone()), &mut settings, &mut toasts);
    let tile = Tab::Doc(path.clone());
    let at = ws.dock.find_tab(&tile).unwrap();
    ws.dock.remove_tab(at);
    let center = ws.dock.find_tab(&Tab::SceneView).unwrap().node;
    ws.dock.main_surface_mut().split_right(center, 0.5, vec![tile.clone()]);
    ws.show_tab(tile.clone());
    ws.docs.get_mut(&path).unwrap().text.push('\n');
    assert_eq!(ws.visible_map().as_ref(), Some(&path));
    ws.show_tab(Tab::Viewport);
    let side = ws.dock.find_tab(&Tab::Hierarchy).unwrap();
    ws.dock.set_focused_node_and_surface(side.node_path());
    assert!(tab_visible(&ws.dock, &tile));
    assert_eq!(ws.work_area(), chrome::WorkArea::Game);
    assert!(ws.visible_map().is_none());
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    assert!(ws.docs.get(&path).unwrap().is_dirty());
    ws.show_tab(tile);
    ws.handle(Action::SaveActive, &mut settings, &mut toasts);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{saved}\n"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_palette_keys_are_editor_wide() {
    let keys = global_shortcuts();
    let action_for = |modifiers, key| keys.iter().find(|(s, _)| s.modifiers == modifiers && s.logical_key == key).map(|(_, a)| a);
    assert!(matches!(action_for(Modifiers::COMMAND, Key::K), Some(Action::OpenPalette(palette::Mode::Commands))));
    assert!(matches!(action_for(Modifiers::COMMAND | Modifiers::SHIFT, Key::A), Some(Action::OpenPalette(palette::Mode::Insert))));
}

/// Everything about the running game shares one bottom dock; the right side is the inspector and its previews.
#[test]
fn the_game_panels_share_the_bottom_dock() {
    let (root, mut ws, _, _) = workspace("runtime-panels");
    for tab in [Tab::Debug, Tab::Profiler, Tab::Scene] {
        ws.show_tab(tab.clone());
        assert!(tab_visible(&ws.dock, &tab));
    }
    let dock = &ws.dock;
    let leaf_of = |tab: &Tab| dock.find_tab(tab).map(|p| p.node_path());
    for tab in [Tab::Explorer, Tab::Problems, Tab::Debug, Tab::Profiler, Tab::Scene] {
        assert_eq!(leaf_of(&tab), leaf_of(&Tab::Console), "{tab:?}");
    }
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

/// "Like in the editor": the assistant reads the open scene, adds a light as one undo step, selects it, and a code
/// change is written only after the user approved it.
#[test]
fn the_assistant_edits_the_open_scene_with_undo_and_writes_files_only_when_approved() {
    let (root, mut ws, mut settings, mut toasts) = workspace("assistant-tools");
    let state: serde_json::Value = serde_json::from_str(&ws.editor_tool("editor_state", &serde_json::json!({})).text).unwrap();
    assert_eq!(state["scene"]["path"], "scenes/main.scene");
    assert!(ws.editor_tool("scene_read", &serde_json::json!({})).text.contains("a1"));

    // Two edits of one answer: one undo step once the answer is over.
    let before = ws.scene.as_ref().unwrap().node_count();
    let spawn = serde_json::json!({ "commands": [
        { "op": "spawn", "node": { "id": "lamp", "name": "Red cube", "components": { "transform": { "position": [0, 0.5, 0] }, "mesh": "cube", "material": { "color": [1, 0, 0, 1] } } } }
    ]});
    let out = ws.editor_tool("scene_apply", &spawn);
    assert!(!out.is_error, "{}", out.text);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), before + 1);
    ws.handle(Action::ShowScript, &mut settings, &mut toasts);
    let selected = ws.editor_tool("select", &serde_json::json!({ "ids": ["a1", "lamp", "lamp"] }));
    assert_eq!(selected.text, "selected 2");
    assert_eq!(ws.scene.as_ref().unwrap().primary().unwrap().to_string(), "lamp");
    assert!(ws.scene_focus);
    let as_text =
        serde_json::json!({ "commands": "[{\"op\":\"set\",\"node\":\"lamp\",\"path\":\"transform.position\",\"value\":[0,1,0]}]" });
    assert!(!ws.editor_tool("scene_apply", &as_text).is_error, "commands sent as a JSON string are accepted");
    ws.scene.as_mut().unwrap().end_group();
    ws.handle(Action::SceneUndo, &mut settings, &mut toasts);
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), before, "one Ctrl+Z takes back the spawn and the move together");
    let bad = ws.editor_tool("scene_apply", &serde_json::json!({ "commands": [{ "op": "fly" }] }));
    assert!(bad.is_error, "a bad command is reported to the model");
    assert!(ws.editor_tool("select", &serde_json::json!({ "ids": ["lamp"] })).is_error, "the lamp is gone after the undo");

    // Files: read freely, write only through an approved change, never outside the project.
    assert_eq!(ws.editor_tool("read_file", &serde_json::json!({ "path": "main.luau" })).text, "-- one\n");
    assert!(ws.editor_tool("read_file", &serde_json::json!({ "path": "../x" })).is_error);
    assert!(ws.editor_tool("list_files", &serde_json::json!({})).text.contains("main.luau"));
    assert!(ws.editor_tool("write_file", &serde_json::json!({ "path": "a.luau", "content": "x" })).is_error, "no write without approval");
    assert!(
        ws.prepare_write(&serde_json::json!({ "path": "scenes/main.scene", "content": "x" })).is_err(),
        "the open scene is edited with commands"
    );
    let (path, content, old) = ws.prepare_write(&serde_json::json!({ "path": "src/door.luau", "content": "-- door\n" })).unwrap();
    assert_eq!(old, None);
    assert!(!approve_assistant_write(&mut ws, &settings, (path, content, old)).is_error);
    assert_eq!(std::fs::read_to_string(root.join("src/door.luau")).unwrap(), "-- door\n");
    let _ = std::fs::remove_dir_all(&root);
}

/// Take the same route as the Apply button, including the tool result sent back to the assistant.
fn approve_assistant_write(
    ws: &mut Workspace,
    settings: &Settings,
    (path, content, old): (String, String, Option<String>),
) -> crate::ai::mcp::ToolOutput {
    use crate::ai::panel::{PanelAction, PendingWrite};
    let (reply, result) = std::sync::mpsc::channel();
    ws.assistant_action(PanelAction::Write(PendingWrite { path, content, old, reply }), settings);
    result.try_recv().expect("the assistant must receive an answer even on conflict")
}

#[test]
fn assistant_project_read_skips_an_old_nonproject_document_and_scene() {
    use crate::ai::{Scope, panel};
    use serde_json::Value;
    let (root, mut ws, _, _) = workspace("read-scope");
    ws.assistant.change_scope(Scope::Read);
    let status = |ws: &mut Workspace| serde_json::from_str::<Value>(&ws.editor_tool("editor_state", &Value::Null).text).unwrap();
    let local = status(&mut ws);
    assert_eq!(local["project"], ".");
    assert_eq!(local["active_file"], "main.luau");
    assert_eq!(local["scene"]["path"], "scenes/main.scene");
    assert!(!ws.editor_tool("scene_read", &Value::Null).is_error);
    ws.active_doc = Some(root.with_file_name("other.luau"));
    ws.scene.as_mut().unwrap().set_path(&root.with_file_name("other.scene"));
    assert!(panel::scene_anchor(ws.scene.as_ref().unwrap()).is_none());
    let redacted = status(&mut ws);
    assert!(redacted["active_file"].is_null() && redacted["scene"].is_null());
    assert_eq!(redacted["selection"], serde_json::json!([]));
    assert!(ws.editor_tool("scene_read", &Value::Null).is_error);
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn assistant_reference_opens_the_requested_line_without_reloading_edits_or_launching_assets() {
    let (root, mut ws, mut settings, mut toasts) = workspace("answer-link");
    let script = root.join("рычаг.luau");
    std::fs::write(&script, "-- one\n-- two\n-- three\n").unwrap();
    let open = || assistant::open_reference(&root, "рычаг.luau", 3);
    ws.handle(open(), &mut settings, &mut toasts);
    assert_eq!(ws.active_doc.as_ref(), Some(&script));
    assert_eq!(ws.docs.get(&script).unwrap().goto, Some(3));
    let unsaved = "-- one\n-- two\nreturn true";
    ws.docs.get_mut(&script).unwrap().text = unsaved.into();
    ws.handle(open(), &mut settings, &mut toasts);
    assert_eq!(ws.docs.get(&script).unwrap().text, unsaved);
    std::fs::remove_file(&script).unwrap();
    assert!(matches!(open(), Action::Toast(true, _)));
    assert!(matches!(assistant::open_reference(&root, "../other.luau", 1), Action::Toast(true, _)));
    std::fs::write(root.join("image.png"), "").unwrap();
    assert!(matches!(assistant::open_reference(&root, "image.png", 1), Action::Locate(_)));
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn assistant_approval_cannot_overwrite_a_changed_deleted_or_new_file() {
    let (root, mut ws, settings, _) = workspace("assistant-disk-conflict");
    let path = root.join("main.luau");
    let request = serde_json::json!({ "path": "main.luau", "content": "-- assistant\n" });
    let pending = ws.prepare_write(&request).unwrap();
    std::fs::write(&path, "-- two\n").unwrap(); // same length as the reviewed text
    assert!(approve_assistant_write(&mut ws, &settings, pending).is_error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "-- two\n");
    assert_eq!(ws.docs.get(&path).unwrap().text, "-- one\n", "a failed approval must not reload the buffer");

    let pending = ws.prepare_write(&request).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(approve_assistant_write(&mut ws, &settings, pending).is_error);
    assert!(!path.exists());

    let pending = ws.prepare_write(&request).unwrap();
    assert!(pending.2.is_none());
    std::fs::write(&path, "-- created by another writer\n").unwrap();
    assert!(approve_assistant_write(&mut ws, &settings, pending).is_error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "-- created by another writer\n");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn assistant_approval_rechecks_unsaved_buffers_and_the_open_scene() {
    let (root, mut ws, settings, _) = workspace("assistant-buffer-conflict");
    let path = root.join("main.luau");
    let request = serde_json::json!({ "path": "main.luau", "content": "-- assistant\n" });
    let pending = ws.prepare_write(&request).unwrap();
    ws.docs.get_mut(&path).unwrap().text = "-- still typing\n".into();
    assert!(approve_assistant_write(&mut ws, &settings, pending).is_error);
    assert!(ws.docs.get(&path).is_some_and(|doc| doc.is_dirty() && doc.text == "-- still typing\n"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "-- one\n");
    assert!(ws.prepare_write(&request).is_err());

    let scene = ws.scene.take().unwrap();
    let before = std::fs::read(scene.path()).unwrap();
    let pending = ws.prepare_write(&serde_json::json!({ "path": "scenes/main.scene", "content": "replacement" })).unwrap();
    ws.scene = Some(scene);
    assert!(approve_assistant_write(&mut ws, &settings, pending).is_error);
    assert_eq!(std::fs::read(root.join("scenes/main.scene")).unwrap(), before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn assistant_approval_uses_exact_disk_bytes_and_reloads_only_after_success() {
    let (root, mut ws, settings, _) = workspace("assistant-write-reload");
    let path = root.join("main.luau");
    let request = serde_json::json!({ "path": "main.luau", "content": "-- assistant\r\n" });
    std::fs::write(&path, "-- one\r\n").unwrap();
    assert!(ws.docs.get_mut(&path).unwrap().reload());
    let pending = ws.prepare_write(&request).unwrap();
    assert_eq!(pending.2.as_deref(), Some("-- one\r\n"));
    let result = approve_assistant_write(&mut ws, &settings, pending);
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "-- assistant\r\n");
    assert!(ws.docs.get(&path).is_some_and(|doc| !doc.is_dirty() && doc.text == "-- assistant\n"));

    std::fs::write(&path, [0xff]).unwrap();
    assert!(ws.prepare_write(&request).is_err(), "a non-text file is not a new file");
    let _ = std::fs::remove_dir_all(&root);
}

fn assistant_spawn(ws: &mut Workspace, id: &str) {
    let request = serde_json::json!({ "commands": [{ "op": "spawn", "node": { "id": id, "name": id } }] });
    let result = ws.editor_tool("scene_apply", &request);
    assert!(!result.is_error, "{}", result.text);
}

#[test]
fn assistant_undo_reverts_exactly_one_uninterrupted_turn() {
    let (root, mut ws, _, _) = workspace("assistant-undo");
    let user = ws.scene.as_mut().unwrap().create(&NewNode::Empty, None, engine::Vec3::ZERO).unwrap();
    let before = ws.scene.as_ref().unwrap().node_count();
    assistant_spawn(&mut ws, "first");
    assistant_spawn(&mut ws, "second");
    ws.scene.as_mut().unwrap().end_group();
    assert_eq!(ws.scene.as_ref().unwrap().node_count(), before + 2);
    ws.undo_assistant_turn();
    ws.undo_assistant_turn();
    let doc = ws.scene.as_ref().unwrap();
    assert_eq!(doc.node_count(), before);
    assert!(doc.object(&user).is_some());
    assert_eq!(ws.assistant.scene_steps, 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn assistant_undo_cannot_take_a_newer_edit_or_another_documents_step() {
    for reopen in [false, true] {
        let (root, mut ws, _, _) = workspace("assistant-undo-stale");
        assistant_spawn(&mut ws, "helper");
        ws.scene.as_mut().unwrap().end_group();
        if reopen {
            // Same path, same history state number, different document and different author.
            ws.scene = Some(SceneDocument::open(&root, &root.join("scenes/main.scene")).unwrap());
        }
        let user = ws.scene.as_mut().unwrap().create(&NewNode::Empty, None, engine::Vec3::ZERO).unwrap();
        ws.undo_assistant_turn();
        assert!(ws.scene.as_ref().unwrap().object(&user).is_some());
        assert_eq!(ws.assistant.scene_steps, 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn assistant_undo_does_not_merge_a_manual_drag_between_tool_calls() {
    let (root, mut ws, _, _) = workspace("assistant-undo-drag");
    let id = engine::NodeId::new("a1").unwrap();
    assistant_spawn(&mut ws, "first");
    let doc = ws.scene.as_mut().unwrap();
    for x in [1.0, 2.0] {
        doc.set_axis(std::slice::from_ref(&id), "transform.position", 0, x, true).unwrap();
    }
    doc.end_interaction();
    assistant_spawn(&mut ws, "second");
    ws.scene.as_mut().unwrap().end_group();
    ws.undo_assistant_turn();
    let doc = ws.scene.as_mut().unwrap();
    assert_eq!(doc.history().len(), 3, "the manual drag and the two assistant groups must be separate");
    assert_eq!(doc.node_count(), 3, "no partial undo of an interrupted turn");
    doc.undo().unwrap();
    assert_eq!(doc.node_count(), 2);
    assert_eq!(doc.world.scene[doc.object(&id).unwrap()].transform.position.x, 2.0);
    doc.undo().unwrap();
    assert_eq!(doc.world.scene[doc.object(&id).unwrap()].transform.position.x, 0.0);
    doc.undo().unwrap();
    assert_eq!(doc.node_count(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ordinary_undo_during_an_assistant_answer_sends_the_complete_inverse_to_the_game() {
    let (root, mut ws, _, _) = workspace("assistant-undo-live");
    assistant_spawn(&mut ws, "first");
    assistant_spawn(&mut ws, "second");
    let doc = ws.scene.as_mut().unwrap();
    doc.drop_applied();
    doc.undo().unwrap();
    assert_eq!(doc.node_count(), 1);
    let inverse = doc.history().redo_steps().last().unwrap().inverse.clone();
    assert_eq!(doc.take_applied(), [inverse]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mixed_position_can_be_edited_and_undone_in_the_default_dock_at_every_scale() {
    use egui::{Event, PointerButton, Pos2, Rect};
    use engine::Vec3;
    for (width, height) in [(1366., 768.), (1920., 1080.)] {
        for scale in [1., 1.25, 1.5] {
            let (root, mut ws, mut settings, mut toasts) = workspace("mixed-dpi");
            ws.watcher_started = true;
            ws.show_tab(Tab::SceneView);
            let doc = ws.scene.as_mut().unwrap();
            let a = doc.create(&NewNode::cube(), None, Vec3::new(1., 2., 3.)).unwrap();
            let b = doc.create(&NewNode::cube(), None, Vec3::new(4., 5., 6.)).unwrap();
            doc.set_selection(vec![a.clone(), b.clone()]);
            let positions = |ws: &Workspace| {
                let doc = ws.scene.as_ref().unwrap();
                [&a, &b].map(|id| doc.world.scene[doc.object(id).unwrap()].transform.position)
            };
            let original = positions(&ws);
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, scale);
            let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(width, height) / scale);
            let mut draw = |ws: &mut Workspace, events| {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                    ws.ui(ui, None, &mut settings, &mut toasts);
                });
                out.textures_delta.clear();
                assert!((out.pixels_per_point - scale).abs() < 0.01);
                out.shapes
                    .into_iter()
                    .filter_map(|s| {
                        let egui::Shape::Text(t) = s.shape else { return None };
                        let rect = t.visual_bounding_rect();
                        (s.clip_rect.intersect(screen).contains_rect(rect) && rect.center().x > screen.width() * 0.6)
                            .then(|| (t.galley.text().to_owned(), rect.center()))
                    })
                    .collect::<Vec<_>>()
            };
            draw(&mut ws, vec![]);
            let labels = draw(&mut ws, vec![]);
            let dashes: Vec<_> = labels.iter().filter(|(label, _)| label == "—").map(|(_, p)| *p).collect();
            assert!(dashes.len() >= 3, "{width} @ {scale}: {labels:?}");
            let x = dashes[0];
            let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
            let click = |pressed| Event::PointerButton { pos: x, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            for (typed, commit) in [("-", false), ("4", true)] {
                draw(&mut ws, vec![Event::PointerMoved(x), click(true)]);
                draw(&mut ws, vec![click(false)]);
                draw(&mut ws, vec![]);
                draw(&mut ws, vec![Event::Text(typed.into())]);
                assert_eq!(positions(&ws), original, "partial input must not unify a mixed selection");
                draw(&mut ws, vec![key(if commit { Key::Enter } else { Key::Escape }, Modifiers::NONE)]);
                draw(&mut ws, vec![]);
                if !commit {
                    assert_eq!(positions(&ws), original);
                }
            }
            assert_eq!(positions(&ws), [Vec3::new(4., 2., 3.), original[1]], "{width} @ {scale}");
            draw(&mut ws, vec![key(Key::Z, Modifiers::COMMAND)]);
            assert_eq!(positions(&ws), original, "scene Undo should restore both original values");
            drop(ws);
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

#[test]
fn the_two_3d_starters_open_the_advertised_edit_target_in_two_clicks() {
    use crate::{i18n::with_language, theme, welcome::WelcomeScreen};
    use egui::{Event, PointerButton, Pos2, Rect};
    use spark_project::template::Template;

    for language in Lang::ALL {
        for (template, card, hint, target) in [
            (Template::Scene, "hub.scene", "hub.scene_detail", "scenes/main.scene"),
            (Template::D3, "hub.d3", "hub.d3_detail", "src/level.luau"),
        ] {
            with_language(language, || {
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
                let home = std::env::temp_dir().join(format!("spark-starter-{}-{stamp}", std::process::id()));
                std::fs::create_dir(&home).unwrap();
                let mut settings = Settings { projects_dir: Some(home.clone()), language: Some(language), ..Default::default() };
                let ctx = egui::Context::default();
                theme::apply(&ctx, 1.5);
                let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1366., 768.) / 1.5);
                let mut hub = WelcomeScreen::new(&settings);
                let mut create = None;
                let mut frame = |events| {
                    let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                        if let Some(action) = hub.ui(ui, &mut settings) {
                            assert!(create.replace(action).is_none());
                        }
                        theme::dialog::finish_frame(ui.ctx());
                    });
                    out.textures_delta.clear();
                    out.shapes
                        .into_iter()
                        .filter_map(|s| {
                            let egui::Shape::Text(label) = s.shape else { return None };
                            let bounds = label.visual_bounding_rect();
                            (s.clip_rect.intersect(screen).expand(1.).contains_rect(bounds) && !label.galley.elided)
                                .then(|| (label.galley.text().to_owned(), bounds.center()))
                        })
                        .collect::<Vec<_>>()
                };
                assert!(t(hint).contains(target) && t(hint).contains("Ctrl+S"));
                for key in [card, "welcome.create"] {
                    frame(vec![]);
                    let labels = frame(vec![]);
                    let visible =
                        |key| labels.iter().rev().find(|(name, _)| name == t(key)).unwrap_or_else(|| panic!("missing {key}: {labels:?}")).1;
                    visible(hint);
                    let pos = visible(key);
                    let click = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                    frame(vec![Event::PointerMoved(pos), click(true)]);
                    frame(vec![click(false)]);
                }
                let Some(AppAction::CreateProject { dir, title, template: chosen }) = create else { panic!("no project request") };
                assert_eq!(chosen, template);
                assert_eq!(dir.parent(), Some(home.as_path()));
                spark_project::create_from(&dir, &title, chosen).unwrap();
                let mut toasts = Toasts::default();
                let project = spark_project::detect(&dir).unwrap();
                settings.touch_recent(&project.root, &project.title);
                let mut ws = Workspace::open(project, &settings, &mut toasts);
                ws.drafts = Drafts::at(Some(home.join("drafts")));
                ws.start_template(chosen, &mut settings, &mut toasts);
                assert!(!ws.has_unsaved() && !ws.viewport.play_active() && ws.dialog.is_none());
                let path = ws.project.root.join(target);
                let original = std::fs::read(&path).unwrap();
                if chosen == Template::Scene {
                    assert!(tab_visible(&ws.dock, &Tab::SceneView) && tab_visible(&ws.dock, &Tab::Inspector));
                    let doc = ws.scene.as_mut().unwrap();
                    let id = doc.primary().unwrap().clone();
                    assert_eq!(id.as_str(), "crate");
                    doc.set_axis(&[id], "transform.position", 0, 3.25, false).unwrap();
                } else {
                    assert!(ws.scene.is_none() && tab_visible(&ws.dock, &Tab::Doc(path.clone())));
                    let code = &mut ws.docs.get_mut(&path).unwrap().text;
                    assert!(code.contains("spawn(Mesh.cube()"));
                    *code = code.replace("math.cos(a) * 6", "math.cos(a) * 7");
                }
                assert!(ws.has_unsaved());
                assert_eq!(std::fs::read(&path).unwrap(), original);
                let save = Event::Key { key: Key::S, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
                let mut actions = Vec::new();
                let mut out = egui::Context::default().run_ui(
                    egui::RawInput { screen_rect: Some(screen), events: vec![save], ..Default::default() },
                    |ui| {
                        ws.shortcuts(ui, &mut actions);
                    },
                );
                out.textures_delta.clear();
                assert!(matches!(actions.as_slice(), [Action::SaveActive]));
                ws.handle(actions.pop().unwrap(), &mut settings, &mut toasts);
                assert!(!ws.has_unsaved());
                ws.remember(&mut settings);
                drop(ws);
                let reopened = Workspace::open(spark_project::detect(&dir).unwrap(), &settings, &mut toasts);
                if let Some(doc) = &reopened.scene {
                    assert_eq!(chosen, Template::Scene);
                    assert!(doc.selection().is_empty(), "ordinary open must not select a starter object");
                    let id = engine::NodeId::new("crate").unwrap();
                    assert_eq!(doc.world.scene[doc.object(&id).unwrap()].transform.position.x, 3.25);
                } else {
                    assert_eq!(chosen, Template::D3);
                    assert!(reopened.docs.get(&path).unwrap().text.contains("math.cos(a) * 7"));
                }
                drop(reopened);
                std::fs::remove_dir_all(home).unwrap();
            });
        }
    }
}

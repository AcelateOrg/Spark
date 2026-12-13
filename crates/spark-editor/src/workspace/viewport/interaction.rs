//! End-to-end Game tab checks need a graphics device, but no display or window.
use super::*;
use crate::workspace::{Workspace, tests::workspace};
use egui::{Event, Key, Modifiers, PointerButton};
use egui_wgpu::RenderState;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

// eframe usually does this once while opening the native window. Use its same
// device configuration here without opening a display or adding an executor.
fn headless() -> RenderState {
    struct Notify(std::thread::Thread);
    impl Wake for Notify {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let config = crate::wgpu_options();
    let mut startup = std::pin::pin!(RenderState::create(&config, &instance, None, Default::default()));
    let waker = Waker::from(Arc::new(Notify(std::thread::current())));
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Poll::Ready(result) = startup.as_mut().poll(&mut Context::from_waker(&waker)) {
            return result.expect("viewport test needs a compatible wgpu adapter");
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "viewport test device initialization timed out");
        std::thread::park_timeout(remaining);
    }
}

#[test]
#[ignore = "offscreen Game tab: requires a wgpu adapter"]
fn snapshot_label_survives_f11_and_inspection_never_leaks_into_pause_or_stop() {
    let (root, mut ws, mut settings, mut toasts) = workspace("game-view-switch");
    let file = root.join("scenes/main.scene");
    let before = std::fs::read(&file).unwrap();
    let authored = ws.scene.as_ref().unwrap().world.scene.camera;
    std::fs::write(root.join("main.luau"), "function start() spawn(Mesh.cube(), 'red') end\n").unwrap();
    ws.watcher_started = true;
    ws.viewport.mute = true;
    // Keep this small even on a software adapter. F11 changes only the display rectangle.
    ws.viewport.output = GameFrame::Pixels(320, 180);
    let ctx = egui::Context::default();
    theme::apply(&ctx, 1.);
    let gpu = headless();
    let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1024., 640.));
    let mut draw = |ws: &mut Workspace, events| {
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            ws.ui(ui, Some(&gpu), &mut settings, &mut toasts);
        });
        out.textures_delta.clear();
        assert!(ws.viewport.gpu_error.is_none(), "{:?}", ws.viewport.gpu_error);
        assert!(ws.viewport.last_error.is_none(), "{:?}", ws.viewport.last_error);
        out.shapes
            .into_iter()
            .filter_map(|s| {
                let egui::Shape::Text(txt) = s.shape else { return None };
                let rect = txt.visual_bounding_rect();
                s.clip_rect.intersect(screen).contains_rect(rect).then(|| (txt.galley.text().to_owned(), rect.center()))
            })
            .collect::<Vec<_>>()
    };
    let key =
        |key, modifiers| [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec();
    let click = |pos| {
        [true, false].map(|pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE })
    };
    ws.show_tab(Tab::Viewport);
    draw(&mut ws, vec![]);
    let normal = draw(&mut ws, vec![]);
    assert!(ws.viewport.pending.is_none() && ws.viewport.session.is_none());
    assert!(normal.iter().any(|(s, _)| s.contains(t("viewport.document"))));
    let expanded = draw(&mut ws, key(Key::F11, Modifiers::NONE));
    assert!(ws.viewport.maximized);
    let locate = |labels: &[(String, Pos2)], name: &str| {
        labels.iter().find(|(s, _)| s == name).unwrap_or_else(|| panic!("missing {name}: {labels:?}")).1
    };
    let capture = locate(&expanded, t("viewport.capture"));
    let [press, release] = click(capture);
    draw(&mut ws, vec![Event::PointerMoved(capture), press]);
    draw(&mut ws, vec![release]);
    assert!(ws.viewport.pending.is_some() || ws.viewport.captured.is_some());
    let deadline = Instant::now() + Duration::from_secs(30);
    while ws.viewport.pending.is_some() {
        draw(&mut ws, vec![]);
        assert!(Instant::now() < deadline);
    }
    let label = ws.viewport.preview_label(None);
    assert!(label.contains("main.luau") && label.contains("UTC"));
    for maximized in [false, true] {
        let shown = draw(&mut ws, key(Key::F11, Modifiers::NONE));
        assert_eq!(ws.viewport.maximized, maximized);
        assert!(shown.iter().any(|(s, _)| s == &label), "missing snapshot label {label}: {shown:?}");
        assert_eq!(ws.viewport.target.as_ref().unwrap().size, (320, 180));
        let frozen = &ws.viewport.session.as_ref().unwrap().world;
        assert_eq!((frozen.scene.len(), frozen.time.frame), (1, 1));
    }
    draw(&mut ws, key(Key::F7, Modifiers::COMMAND));
    while ws.viewport.pending.is_some() {
        draw(&mut ws, vec![]);
        assert!(Instant::now() < deadline);
    }
    assert!(ws.viewport.is_paused());
    let session = |ws: &Workspace| {
        let w = &ws.viewport.session.as_ref().unwrap().world;
        (w.time.frame, w.scene.camera.position, w.scene.camera.rotation)
    };
    let visible = |labels: &[(String, Pos2)], expected: &str| {
        assert!(labels.iter().any(|(s, _)| s.contains(expected)), "missing {expected}: {labels:?}");
    };
    let paused_label = |frame: u64| tf("viewport.paused_frame", &[("frame", &frame)]);
    assert_eq!(session(&ws).0, 1);
    visible(&draw(&mut ws, vec![]), &paused_label(1));
    draw(&mut ws, key(Key::F7, Modifiers::NONE));
    assert_eq!(session(&ws).0, 2);
    visible(&draw(&mut ws, vec![]), &paused_label(2));
    draw(&mut ws, key(Key::F6, Modifiers::NONE));
    draw(&mut ws, vec![]);
    assert!(ws.viewport.wants_keyboard());
    visible(&draw(&mut ws, vec![]), t("shell.release_input"));
    draw(&mut ws, key(Key::Escape, Modifiers::SHIFT));
    assert!(!ws.viewport.wants_keyboard());
    visible(&draw(&mut ws, vec![]), t("viewport.click_to_play"));
    draw(&mut ws, key(Key::F6, Modifiers::NONE));
    assert!(ws.viewport.is_paused());
    let paused = session(&ws);
    let inspect = locate(&draw(&mut ws, vec![]), t("viewport.inspect"));
    let [press, release] = click(inspect);
    draw(&mut ws, vec![Event::PointerMoved(inspect), press]);
    draw(&mut ws, vec![release]);
    assert!(ws.viewport.inspecting);
    let origin = ws.viewport.cam.pos;
    let wheel = Event::MouseWheel {
        phase: egui::TouchPhase::Move,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., 2.),
        modifiers: Modifiers::NONE,
    };
    let moved = draw(&mut ws, vec![Event::PointerMoved(screen.center()), wheel]);
    assert_ne!(ws.viewport.cam.pos, origin);
    assert!(moved.iter().any(|(s, _)| s.contains(t("viewport.temporary"))));
    assert_eq!(session(&ws), paused);
    draw(&mut ws, key(Key::F5, Modifiers::SHIFT));
    let restored = draw(&mut ws, vec![]);
    assert!(ws.viewport.is_edit() && !ws.viewport.maximized && !ws.viewport.inspecting && ws.viewport.session.is_none());
    assert!(restored.iter().any(|(s, _)| s.contains(t("viewport.document"))));
    let doc = ws.scene.as_ref().unwrap();
    assert_eq!(doc.world.scene.camera.position, authored.position);
    assert_eq!(doc.world.scene.camera.rotation, authored.rotation);
    assert!(!doc.is_dirty());
    assert_eq!(std::fs::read(&file).unwrap(), before);
    drop(ws);
    let _ = std::fs::remove_dir_all(&root);
}

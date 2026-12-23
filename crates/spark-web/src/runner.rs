//! Runs a game in a canvas that fills the page.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use js_sys::Uint8Array;
use spark_core::branding::{SPARK_URL, Splash, splash_frame};
use spark_core::clock::Instant;
use spark_core::{Game, Key, VERSION, Vec2, World, run_frame};
use spark_project::manifest::Manifest;
use spark_render::Renderer;
use spark_script::ScriptGame;
use spark_window::pointer::{Pointer, set_input_activity};
use spark_window::{Gamepads, winit};
use wasm_bindgen::prelude::*;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::web::{WindowAttributesExtWebSys, WindowExtWebSys};
use winit::window::{Fullscreen, Window, WindowId};

use crate::page;

/// A tab in the background gets no frames. The game goes on where it was, not where it would be.
const LONGEST_FRAME: f32 = 0.1;

/// The GPU answers later; the frames look here until it did.
type Arriving = Rc<RefCell<Option<Result<Renderer, String>>>>;

pub struct Runner {
    world: World,
    /// Gone after the end of the run; its `Drop` flushes the save.
    game: Option<ScriptGame>,
    splash: Option<Splash>,
    arriving: Arriving,
    renderer: Option<Renderer>,
    window: Option<Arc<Window>>,
    title: String,
    applied_title: Option<String>,
    show_fps: bool,
    last: Instant,
    fps_timer: Instant,
    fps_frames: u32,
    focused: bool,
    pointer: Pointer,
    /// The mouse was captured in the last frame.
    captured: bool,
    /// The player took the mouse back with Escape: wait for a click.
    let_go: bool,
    /// What the game asked for, and what the browser showed in the last frame.
    applied_fullscreen: bool,
    was_fullscreen: bool,
    gamepads: Gamepads,
    pastes: page::Pastes,
    /// Told about every file the game writes.
    keep: js_sys::Function,
    ended: bool,
}

fn new_world() -> World {
    let mut world = World::new();
    world.time.fixed_dt = 1.0 / 60.0;
    spark_physics::install(&mut world);
    spark_audio::install(&mut world);
    world
}

impl Runner {
    pub fn new(game: ScriptGame, manifest: &Manifest, keep: js_sys::Function) -> Self {
        let now = Instant::now();
        let mut world = new_world();
        world.window.fullscreen = manifest.fullscreen;
        let mut gamepads = Gamepads::new();
        gamepads.init(&mut world.input);
        Self {
            world,
            game: Some(game),
            splash: manifest.splash.then(Splash::new),
            arriving: Rc::default(),
            renderer: None,
            window: None,
            title: manifest.title.clone().unwrap_or_else(|| "Spark".into()),
            applied_title: None,
            show_fps: manifest.show_fps.unwrap_or(false),
            last: now,
            fps_timer: now,
            fps_frames: 0,
            focused: true,
            pointer: Pointer::default(),
            captured: false,
            let_go: false,
            applied_fullscreen: false,
            was_fullscreen: false,
            gamepads,
            pastes: page::Pastes::listen(),
            keep,
            ended: false,
        }
    }

    /// Stops the game for good and says why.
    fn end(&mut self, event_loop: &ActiveEventLoop, message: &str, error: bool) {
        if self.ended {
            return;
        }
        self.ended = true;
        if error {
            log::error!("{message}");
        } else {
            log::info!("{message}");
        }
        self.game = None;
        self.keep_files();
        if self.pointer.locked()
            && let Some(document) = page::document()
        {
            document.exit_pointer_lock();
        }
        page::message(message, error);
        event_loop.exit();
    }

    /// Gives the page the files the game has written, for its database.
    fn keep_files(&self) {
        for (name, bytes) in spark_core::web_disk::take_changes() {
            let bytes = bytes.map_or(JsValue::UNDEFINED, |b| Uint8Array::from(b.as_slice()).into());
            if let Err(e) = self.keep.call2(&JsValue::NULL, &name.into(), &bytes) {
                log::error!("a file could not be kept: {e:?}");
            }
        }
    }

    fn open_canvas(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        // winit creates the canvas but inserts it only with `append`.
        let attributes = Window::default_attributes().with_title(self.title.clone()).with_append(true);
        let window = Arc::new(event_loop.create_window(attributes).map_err(|e| format!("cannot create the canvas: {e}"))?);
        let canvas = window.canvas().ok_or("the browser window has no canvas")?;
        // The page decides how large the game is, and winit reports every change as a resize.
        for (name, value) in [("width", "100%"), ("height", "100%")] {
            canvas.style().set_property(name, value).map_err(|e| format!("cannot size the canvas: {e:?}"))?;
        }
        let _ = canvas.focus();
        let scale = window.scale_factor();
        let pixels = |css: i32| ((f64::from(css) * scale).round() as u32).max(1);
        let (w, h) = (pixels(canvas.client_width()), pixels(canvas.client_height()));
        self.world.canvas.set_output_size(w, h);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|e| format!("cannot create the WebGPU canvas surface: {e}"))?;
        let arriving = self.arriving.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let result = Renderer::new_web(instance, surface, w, h).await;
            *arriving.borrow_mut() = Some(result);
        });
        self.window = Some(window);
        Ok(())
    }

    /// Takes the GPU when it is there and starts the game. `false` while there is nothing to draw with.
    fn ready(&mut self) -> Result<bool, String> {
        if self.renderer.is_some() {
            return Ok(true);
        }
        let Some(result) = self.arriving.borrow_mut().take() else { return Ok(false) };
        let mut renderer = result?;
        log::info!("Spark {VERSION} | GPU: {}", renderer.info());
        renderer.configure_skinning(&mut self.world);
        // The page may have changed its size meanwhile.
        if let Some(size) = self.window.as_ref().map(|w| w.inner_size()).filter(|s| s.width > 0 && s.height > 0) {
            renderer.resize(size.width, size.height);
        }
        let (w, h) = renderer.size();
        self.world.canvas.set_output_size(w, h);
        self.renderer = Some(renderer);
        if self.splash.is_none() {
            self.start_game();
        }
        self.last = Instant::now();
        Ok(true)
    }

    fn start_game(&mut self) {
        if let Some(game) = self.game.as_mut() {
            game.start(&mut self.world);
        }
        self.last = Instant::now();
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        if self.ended {
            return;
        }
        match self.ready() {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => return self.end(event_loop, &e, true),
        }
        let now = Instant::now();
        let real = (now - self.last).as_secs_f32().min(LONGEST_FRAME);
        self.last = now;
        self.sync_input();
        self.world.debug.record_frame(real);
        if let Some(splash) = &mut self.splash {
            if !splash_frame(&mut self.world, splash, real) {
                self.splash = None;
                self.start_game();
                return;
            }
        } else {
            self.run_game(real);
            if let Some(error) = self.game.as_ref().and_then(|g| g.error()).map(str::to_string) {
                return self.end(event_loop, &format!("Script error: {error}"), true);
            }
        }
        self.sync_window(event_loop);
        let Some(renderer) = self.renderer.as_mut() else { return };
        if let Err(e) = renderer.render(&self.world) {
            let lost = renderer.is_device_lost();
            let message = if lost { "The browser has reset the graphics card. Reload the page to continue.".into() } else { e };
            return self.end(event_loop, &message, true);
        }
        self.count_frame(now);
        self.keep_files();
        if self.world.quit_requested() {
            self.end(event_loop, "The game has ended. Reload the page to play again.", false);
        }
    }

    fn run_game(&mut self, real: f32) {
        let pasted = self.pastes.take();
        let paste = pasted.is_some();
        if let Some(text) = pasted {
            self.world.ui.clipboard = text;
            self.world.input.key_event(Key::V, true);
        }
        if let Some(game) = self.game.as_mut() {
            run_frame(game, &mut self.world, real);
        }
        if paste {
            self.world.input.key_event(Key::V, false);
        }
        if let Some(text) = self.world.ui.take_clipboard_write() {
            page::copy(text);
        }
        let stats = self.renderer.as_ref().map(|r| (r.info().name.clone(), r.last_stats()));
        if let Some((gpu, stats)) = stats {
            spark_core::debug::draw_overlay(&mut self.world, &gpu, stats.draw_calls, stats.triangles);
        }
    }

    fn sync_input(&mut self) {
        set_input_activity(&mut self.world.input, self.focused, false, false, |input| self.gamepads.poll(input));
        self.gamepads.poll(&mut self.world.input);
    }

    /// Applies what the game wants of its window, and hears what the player did to it past the game.
    fn sync_window(&mut self, event_loop: &ActiveEventLoop) {
        let Some(window) = &self.window else { return };
        let captured = page::mouse_captured();
        self.let_go |= self.captured && !captured && self.pointer.locked();
        self.captured = captured;
        self.pointer.sync_lock(window, &self.world, self.focused && !self.let_go);
        if self.world.branding.take_open_request() {
            page::open_url(SPARK_URL);
        }
        self.pointer.show(window, event_loop, &self.world);

        let fullscreen = page::fullscreen();
        if self.was_fullscreen && !fullscreen && self.applied_fullscreen {
            self.world.window.fullscreen = false;
            self.applied_fullscreen = false;
        }
        self.was_fullscreen = fullscreen;
        if self.world.window.fullscreen != self.applied_fullscreen {
            self.applied_fullscreen = self.world.window.fullscreen;
            // The browser waits for the next click or key when the game asks by itself.
            window.set_fullscreen(self.applied_fullscreen.then_some(Fullscreen::Borderless(None)));
        }
        if self.world.window.title != self.applied_title {
            self.applied_title = self.world.window.title.clone();
            page::set_title(self.applied_title.as_deref().unwrap_or(&self.title));
        }
    }

    fn count_frame(&mut self, now: Instant) {
        self.fps_frames += 1;
        let elapsed = (now - self.fps_timer).as_secs_f32();
        if elapsed < 1.0 {
            return;
        }
        let fps = self.fps_frames as f32 / elapsed;
        self.world.time.fps = fps;
        if self.show_fps {
            page::set_title(&format!("{} | {fps:.0} fps", self.applied_title.as_deref().unwrap_or(&self.title)));
        }
        self.fps_frames = 0;
        self.fps_timer = now;
    }

    /// The player did something. Only now a browser lets a page make sounds and take the mouse.
    fn touched(&mut self) {
        if !self.world.audio().has_backend()
            && let Some(audio) = spark_audio::KiraBackend::new()
        {
            self.world.audio_mut().set_backend(Box::new(audio));
        }
    }

    fn clicked(&mut self) {
        self.touched();
        if self.let_go || self.pointer.locked() && !page::mouse_captured() {
            self.let_go = false;
            self.pointer.released();
        }
    }

    fn hotkeys(&mut self, code: PhysicalKey) {
        if code == PhysicalKey::Code(KeyCode::F1) && self.world.debug.hotkey {
            self.world.debug.toggle();
            self.world.debug.reset_min_max();
        }
        let alt = self.world.input.down(Key::LAlt) || self.world.input.down(Key::RAlt);
        if code == PhysicalKey::Code(KeyCode::F11) || alt && code == PhysicalKey::Code(KeyCode::Enter) {
            self.world.window.fullscreen = !self.world.window.fullscreen;
        }
    }
}

impl ApplicationHandler for Runner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() || self.ended {
            return;
        }
        if let Err(e) = self.open_canvas(event_loop) {
            return self.end(event_loop, &e, true);
        }
        page::set_title(&self.title);
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.ended {
            return;
        }
        match &event {
            WindowEvent::Focused(focused) => {
                self.focused = *focused;
                self.sync_input();
                return;
            }
            WindowEvent::KeyboardInput { event: key, .. } if key.state.is_pressed() && !key.repeat => {
                self.touched();
                if !self.world.input.suspended() {
                    self.hotkeys(key.physical_key);
                }
            }
            WindowEvent::MouseInput { .. } | WindowEvent::Touch(_) => self.clicked(),
            _ => {}
        }
        if spark_window::handle_input_event(&mut self.world.input, &event) {
            return;
        }
        match event {
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                self.world.canvas.set_output_size(size.width, size.height);
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && self.captured
        {
            self.world.input.mouse_motion(Vec2::new(delta.0 as f32, delta.1 as f32));
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.ended {
            return;
        }
        // Browsers drive `ControlFlow::Poll` with requestAnimationFrame, so this asks for the next frame.
        event_loop.set_control_flow(ControlFlow::Poll);
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

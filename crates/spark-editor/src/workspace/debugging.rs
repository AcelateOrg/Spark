//! Carries the messages between the script debugger and the game that runs, and does what they ask of the window.

use std::time::Duration;

use eframe::egui;
use spark_devtools::debug::DebugCommand;

use super::debugger::{DebugEvent, ScriptDebugger};
use super::{Tab, Workspace, tab_visible};
use crate::keys::Cmd;
use crate::toasts::Toasts;

impl Workspace {
    /// Once per frame, before anything is drawn.
    pub(super) fn poll_debugger(&mut self, ctx: &egui::Context, toasts: &mut Toasts) {
        self.debugger.follow(&self.project.root, &self.docs);
        let embedded = self.viewport.play_active();
        let run = if embedded { self.viewport.debug_run() } else { self.game.debug_run() };
        self.debugger.sync(run);
        self.debugger.next_shot_step();
        for (request, command) in self.debugger.take_out() {
            if embedded {
                self.viewport.debug_send(request, command);
            } else {
                self.game.debug_send(request, command);
            }
        }
        self.viewport.debug_attached = embedded && self.debugger.attached();
        let visible = tab_visible(&self.dock, &Tab::Viewport);
        self.viewport.debug_tick(visible, self.debugger.stepping());
        let messages = if embedded { self.viewport.debug_messages() } else { self.game.debug_messages() };
        for message in messages {
            self.debugger.receive(message);
        }
        for event in self.debugger.take_events() {
            match event {
                DebugEvent::Paused(place) => {
                    if embedded && visible {
                        self.debug_return = true;
                    }
                    self.viewport.maximized = false;
                    if let Some((file, line)) = place {
                        let path = ScriptDebugger::path(&self.project.root, &file);
                        if path.is_file() {
                            self.open_file(&path, Some(line), toasts);
                        }
                    }
                    self.show_tab(Tab::Debugger);
                    if !embedded {
                        // The window of the game is in front of the code.
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
                DebugEvent::Resumed => {
                    if std::mem::take(&mut self.debug_return) && self.viewport.play_active() {
                        self.show_tab(Tab::Viewport);
                        self.viewport.focus_game();
                    }
                }
                DebugEvent::Problem(text) => toasts.warning(text),
            }
        }
        if !self.viewport.play_active() {
            self.debug_return = false;
        }
        let wait = self.debugger.wanted();
        (self.viewport.debug_wait, self.game.debug_wait) = (wait, wait);
        let state = self.debugger.state();
        if self.local.state.debugger != state {
            self.local.state.debugger = state;
        }
        if self.debugger.waiting() || self.debugger.stepping() {
            ctx.request_repaint_after(Duration::from_millis(10));
        } else if self.debugger.running() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// The script and line the caret is in.
    pub(super) fn debug_line(&self) -> Option<(String, u32)> {
        let doc = self.docs.get(&self.context_doc()?)?;
        let file = ScriptDebugger::file_of(&self.project.root, &doc.path)?;
        Some((file, doc.cursor.0.max(1) as u32))
    }

    pub(super) fn debug_command(&mut self, cmd: Cmd) {
        let command = match cmd {
            Cmd::DebugContinue => DebugCommand::Continue,
            Cmd::DebugPause => DebugCommand::Pause,
            Cmd::StepOver => DebugCommand::StepOver,
            Cmd::StepInto => DebugCommand::StepInto,
            Cmd::StepOut => DebugCommand::StepOut,
            Cmd::RunToCursor | Cmd::ToggleBreakpoint => {
                let Some((file, line)) = self.debug_line() else { return };
                if cmd == Cmd::RunToCursor {
                    self.debugger.run_to(&file, line);
                } else {
                    self.debugger.toggle(&file, line);
                }
                return;
            }
            _ => return,
        };
        self.debugger.go(command);
    }
}

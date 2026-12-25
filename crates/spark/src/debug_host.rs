//! What the script debugger needs from the runner (see `spark_script::DebugHost`): its messages travel over the devtools
//! link, and while a script is paused in the middle of a frame the window stays alive.
//!
//! The paused script blocks the event loop, so the host handles the window's messages itself. On Windows a window that
//! does not is shown as "not responding" after five seconds. winit keeps what it learns meanwhile and delivers it after
//! the frame. Input for the game is thrown away: a click on the frozen picture must not fire later. On other systems
//! nothing is pumped: the window stands still until the script goes on (the desktop may offer to close it).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use spark_core::World;
use spark_devtools::debug::{DebugCommand, DebugMessage};
use spark_devtools::{EditorCommand, GameMessage, Link};
use spark_script::DebugHost;
use spark_window::winit::window::{CursorGrabMode, Window};

/// Time spent in pauses, and since when the current one lasts. The `--timeout` watchdog thread reads it.
static PAUSED: Mutex<(Duration, Option<Instant>)> = Mutex::new((Duration::ZERO, None));

/// How long the debugger has held the game so far.
pub(crate) fn time_paused() -> Duration {
    let (total, since) = *PAUSED.lock().unwrap_or_else(PoisonError::into_inner);
    total + since.map_or(Duration::ZERO, |t| t.elapsed())
}

pub(crate) struct Host {
    link: Rc<Link<GameMessage, EditorCommand>>,
    window: Option<Arc<Window>>,
    commands: RefCell<VecDeque<(u64, DebugCommand)>>,
    /// Commands for the runner that arrived during a pause.
    later: RefCell<VecDeque<EditorCommand>>,
    /// Title of the window before the pause.
    title: RefCell<Option<String>>,
}

impl Host {
    pub fn new(link: Rc<Link<GameMessage, EditorCommand>>, window: Option<Arc<Window>>) -> Rc<Self> {
        Rc::new(Self { link, window, commands: RefCell::default(), later: RefCell::default(), title: RefCell::default() })
    }

    /// A command the runner took off the link.
    pub fn push(&self, request: u64, command: DebugCommand) {
        self.commands.borrow_mut().push_back((request, command));
    }

    /// Commands for the runner, oldest first.
    pub fn drain_later(&self) -> Vec<EditorCommand> {
        self.later.borrow_mut().drain(..).collect()
    }

    /// Ends the pause: whoever closes or restarts the game does not want to press "continue" first.
    fn release(&self, command: DebugCommand) {
        self.commands.borrow_mut().push_front((0, command));
    }
}

impl DebugHost for Host {
    fn receive(&self) -> Option<(u64, DebugCommand)> {
        while let Some(command) = self.link.try_recv() {
            match command {
                EditorCommand::Debug { request, command } => self.push(request, command),
                other => {
                    match other {
                        EditorCommand::Quit => self.release(DebugCommand::Detach),
                        EditorCommand::Reload => self.release(DebugCommand::Continue),
                        _ => {}
                    }
                    self.later.borrow_mut().push_back(other);
                }
            }
        }
        self.commands.borrow_mut().pop_front()
    }

    fn send(&self, message: DebugMessage) {
        self.link.send_reliable(GameMessage::Debug { message });
    }

    fn alive(&self) -> bool {
        self.link.is_alive()
    }

    fn pause(&self, _world: &mut World, paused: bool) {
        {
            let mut time = PAUSED.lock().unwrap_or_else(PoisonError::into_inner);
            if paused {
                time.1 = Some(Instant::now());
            } else if let Some(since) = time.1.take() {
                time.0 += since.elapsed();
            }
        }
        let Some(window) = &self.window else { return };
        if paused {
            // Without its mouse nobody could get to the debugger.
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
            let title = window.title();
            window.set_title(&format!("{title} [paused in the debugger]"));
            *self.title.borrow_mut() = Some(title);
        } else if let Some(title) = self.title.take() {
            window.set_title(&title);
        }
    }

    fn idle(&self) {
        if self.window.is_some() && pump_messages() {
            self.release(DebugCommand::Detach);
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Handles what waits in the message queue of this thread. `true` = the user closes the window.
#[cfg(windows)]
#[allow(unsafe_code)]
fn pump_messages() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    const F4: usize = 0x73;
    /// Without WM_PAINT: nobody draws now, and it comes back until somebody does.
    const WHAT: u32 = PM_REMOVE | PM_QS_INPUT | PM_QS_POSTMESSAGE | PM_QS_SENDMESSAGE;
    let mut closed = false;
    // SAFETY: plain Win32 calls on the thread that owns the window. `msg` is a valid out pointer, and all-zero is a valid
    // MSG. winit's window procedure allows being called while its handler runs: it buffers the events.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        // Bounded: a flood of messages must not keep the debugger from answering.
        for _ in 0..500 {
            if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, WHAT) == 0 {
                break;
            }
            match msg.message {
                WM_QUIT => {
                    PostQuitMessage(msg.wParam as i32);
                    return true;
                }
                WM_SYSKEYDOWN if msg.wParam == F4 => closed = true,
                WM_CLOSE => closed = true,
                WM_INPUT => {
                    // Windows wants to clean up after raw input, the game must not see it.
                    DefWindowProcW(msg.hwnd, msg.message, msg.wParam, msg.lParam);
                    continue;
                }
                WM_KEYFIRST..=WM_KEYLAST | WM_MOUSEFIRST..=WM_MOUSELAST | WM_TOUCH | WM_POINTERUPDATE..=WM_POINTERUP => continue,
                _ => {}
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if msg.message == WM_NCLBUTTONDOWN && msg.wParam == HTCLOSE as usize {
                // The button of the title bar was handled inside of that call, until the mouse went up.
                let mut at = std::mem::zeroed();
                GetCursorPos(&mut at);
                let place = ((at.y as u32) << 16 | (at.x as u32 & 0xffff)) as i32 as isize;
                closed |= SendMessageW(msg.hwnd, WM_NCHITTEST, 0, place) == HTCLOSE as isize;
            }
        }
    }
    closed
}

#[cfg(not(windows))]
fn pump_messages() -> bool {
    false
}

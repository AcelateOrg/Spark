//! Spark Engine - Window and input: maps winit events to [`spark_core::Input`].
#![forbid(unsafe_code)]

pub use winit;

#[cfg(not(target_arch = "wasm32"))]
mod gamepad;
#[cfg(target_arch = "wasm32")]
#[path = "gamepad_web.rs"]
mod gamepad;
#[cfg(not(target_arch = "wasm32"))]
mod motion;
pub mod pointer;
pub use gamepad::Gamepads;

use spark_core::{Input, Key, MouseButton, Vec2};
use winit::event::{ElementState, Ime, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

/// Feeds a window event into `input`. Returns true if it was an input event.
pub fn handle_input_event(input: &mut Input, event: &WindowEvent) -> bool {
    match event {
        WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
            let pressed = event.state == ElementState::Pressed;
            // Some platforms replay held keys on focus gain. Only a fresh physical press
            // should activate a shortcut or start typing in a newly focused game.
            if pressed && *is_synthetic {
                return true;
            }
            if let PhysicalKey::Code(code) = event.physical_key
                && let Some(key) = map_key(code)
            {
                if event.repeat && !input.down(key) {
                    return true;
                }
                input.key_event(key, pressed);
            }
            if pressed && let Some(text) = &event.text {
                input.text_event(text);
            }
            true
        }
        WindowEvent::Ime(_) if input.suspended() => true,
        WindowEvent::Ime(Ime::Preedit(text, cursor)) => {
            input.ime_preedit.clone_from(text);
            input.ime_cursor = cursor.map(|(_, end)| end);
            true
        }
        WindowEvent::Ime(Ime::Commit(text)) => {
            input.ime_preedit.clear();
            input.ime_cursor = None;
            input.ime_committed = !text.is_empty();
            input.text_event(text);
            true
        }
        WindowEvent::Ime(Ime::Disabled) => {
            input.ime_preedit.clear();
            input.ime_cursor = None;
            true
        }
        WindowEvent::MouseInput { state, button, .. } => {
            if let Some(b) = map_mouse_button(*button) {
                input.mouse_button_event(b, *state == ElementState::Pressed);
            }
            true
        }
        WindowEvent::Touch(touch) => {
            let point = Vec2::new(touch.location.x as f32, touch.location.y as f32);
            match touch.phase {
                TouchPhase::Started => input.touch_start(touch.id, point),
                TouchPhase::Moved => input.touch_move(touch.id, point),
                TouchPhase::Ended => input.touch_end(touch.id, Some(point)),
                TouchPhase::Cancelled => input.touch_end(touch.id, None),
            }
            true
        }
        WindowEvent::CursorMoved { position, .. } => {
            input.mouse_moved(Vec2::new(position.x as f32, position.y as f32));
            true
        }
        WindowEvent::MouseWheel { delta, .. } => {
            input.wheel_event(match delta {
                MouseScrollDelta::LineDelta(_, y) => *y,
                MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
            });
            true
        }
        WindowEvent::Focused(focused) => {
            input.set_suspended(!*focused);
            true
        }
        _ => false,
    }
}

pub fn map_mouse_button(button: winit::event::MouseButton) -> Option<MouseButton> {
    match button {
        winit::event::MouseButton::Left => Some(MouseButton::Left),
        winit::event::MouseButton::Right => Some(MouseButton::Right),
        winit::event::MouseButton::Middle => Some(MouseButton::Middle),
        winit::event::MouseButton::Back => Some(MouseButton::Back),
        winit::event::MouseButton::Forward => Some(MouseButton::Forward),
        winit::event::MouseButton::Other(_) => None,
    }
}

pub fn map_key(code: KeyCode) -> Option<Key> {
    use KeyCode as C;
    Some(match code {
        C::KeyA => Key::A,
        C::KeyB => Key::B,
        C::KeyC => Key::C,
        C::KeyD => Key::D,
        C::KeyE => Key::E,
        C::KeyF => Key::F,
        C::KeyG => Key::G,
        C::KeyH => Key::H,
        C::KeyI => Key::I,
        C::KeyJ => Key::J,
        C::KeyK => Key::K,
        C::KeyL => Key::L,
        C::KeyM => Key::M,
        C::KeyN => Key::N,
        C::KeyO => Key::O,
        C::KeyP => Key::P,
        C::KeyQ => Key::Q,
        C::KeyR => Key::R,
        C::KeyS => Key::S,
        C::KeyT => Key::T,
        C::KeyU => Key::U,
        C::KeyV => Key::V,
        C::KeyW => Key::W,
        C::KeyX => Key::X,
        C::KeyY => Key::Y,
        C::KeyZ => Key::Z,
        C::Digit0 => Key::Num0,
        C::Digit1 => Key::Num1,
        C::Digit2 => Key::Num2,
        C::Digit3 => Key::Num3,
        C::Digit4 => Key::Num4,
        C::Digit5 => Key::Num5,
        C::Digit6 => Key::Num6,
        C::Digit7 => Key::Num7,
        C::Digit8 => Key::Num8,
        C::Digit9 => Key::Num9,
        C::Space => Key::Space,
        C::Enter | C::NumpadEnter => Key::Enter,
        C::Escape => Key::Escape,
        C::Tab => Key::Tab,
        C::Backspace => Key::Backspace,
        C::ArrowLeft => Key::Left,
        C::ArrowRight => Key::Right,
        C::ArrowUp => Key::Up,
        C::ArrowDown => Key::Down,
        C::ShiftLeft => Key::LShift,
        C::ShiftRight => Key::RShift,
        C::ControlLeft => Key::LCtrl,
        C::ControlRight => Key::RCtrl,
        C::AltLeft => Key::LAlt,
        C::AltRight => Key::RAlt,
        C::F1 => Key::F1,
        C::F2 => Key::F2,
        C::F3 => Key::F3,
        C::F4 => Key::F4,
        C::F5 => Key::F5,
        C::F6 => Key::F6,
        C::F7 => Key::F7,
        C::F8 => Key::F8,
        C::F9 => Key::F9,
        C::F10 => Key::F10,
        C::F11 => Key::F11,
        C::F12 => Key::F12,
        C::F13 => Key::F13,
        C::F14 => Key::F14,
        C::F15 => Key::F15,
        C::F16 => Key::F16,
        C::F17 => Key::F17,
        C::F18 => Key::F18,
        C::F19 => Key::F19,
        C::F20 => Key::F20,
        C::F21 => Key::F21,
        C::F22 => Key::F22,
        C::F23 => Key::F23,
        C::F24 => Key::F24,
        C::Minus => Key::Minus,
        C::Equal => Key::Equal,
        C::BracketLeft => Key::BracketLeft,
        C::BracketRight => Key::BracketRight,
        C::Backslash | C::IntlBackslash => Key::Backslash,
        C::Semicolon => Key::Semicolon,
        C::Quote => Key::Quote,
        C::Comma => Key::Comma,
        C::Period => Key::Period,
        C::Slash => Key::Slash,
        C::Backquote => Key::Backquote,
        C::Insert => Key::Insert,
        C::Delete => Key::Delete,
        C::Home => Key::Home,
        C::End => Key::End,
        C::PageUp => Key::PageUp,
        C::PageDown => Key::PageDown,
        C::CapsLock => Key::CapsLock,
        C::NumLock => Key::NumLock,
        C::ScrollLock => Key::ScrollLock,
        C::PrintScreen => Key::PrintScreen,
        C::Pause => Key::Pause,
        C::ContextMenu => Key::Menu,
        C::SuperLeft | C::Meta => Key::LSuper,
        C::SuperRight => Key::RSuper,
        C::Numpad0 => Key::Numpad0,
        C::Numpad1 => Key::Numpad1,
        C::Numpad2 => Key::Numpad2,
        C::Numpad3 => Key::Numpad3,
        C::Numpad4 => Key::Numpad4,
        C::Numpad5 => Key::Numpad5,
        C::Numpad6 => Key::Numpad6,
        C::Numpad7 => Key::Numpad7,
        C::Numpad8 => Key::Numpad8,
        C::Numpad9 => Key::Numpad9,
        C::NumpadAdd => Key::NumpadAdd,
        C::NumpadSubtract => Key::NumpadSubtract,
        C::NumpadMultiply | C::NumpadStar => Key::NumpadMultiply,
        C::NumpadDivide => Key::NumpadDivide,
        C::NumpadDecimal | C::NumpadComma => Key::NumpadDecimal,
        _ => return None,
    })
}

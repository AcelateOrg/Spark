//! Drag and drop between the widgets of a game: an item is picked up with the mouse or, from a pad or the keyboard,
//! with the accept button, and dropped on a target. What is carried is the game's business.

use glam::Vec2;

use crate::canvas::Canvas;
use crate::ui::{Rect, Ui};

/// How far the mouse moves with the button held before a press becomes a drag (virtual pixels).
const THRESHOLD: f32 = 5.0;

/// The item in the air.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Carried {
    pub id: u64,
    /// Where the press began, and where the item was then.
    start: Vec2,
    from: Rect,
    /// The mouse went far enough, or it was picked up with a button.
    pub moving: bool,
    /// Picked up from the keyboard or a pad: it is dropped with accept, not with a mouse button.
    by_button: bool,
    /// Dropped this frame: gone after it.
    done: bool,
}

/// What happened to a drag source this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DragPhase {
    #[default]
    Idle,
    /// Pressed and released without moving.
    Clicked,
    Started,
    Dragging,
    /// Let go this frame, over a target or not.
    Released,
}

impl Ui {
    /// An item that can be picked up. Call it every frame, also while it is carried.
    pub fn drag_source(&mut self, canvas: &mut Canvas, id: u64, rect: Rect) -> DragPhase {
        let hovered = self.hover(Some(id), rect);
        // Only targets take the focus while something is carried by button.
        let accepted = if self.carried.is_none_or(|c| !c.by_button) { self.focusable(canvas, id, rect).1 } else { false };
        if accepted && self.carried.is_none() {
            self.carried = Some(Carried { id, start: rect.center(), from: rect, moving: true, by_button: true, done: false });
            return DragPhase::Started;
        }
        if self.mouse_pressed && hovered && self.active.is_none() && self.carried.is_none() {
            self.active = Some(id);
            self.carried = Some(Carried { id, start: self.mouse_pos, from: rect, moving: false, by_button: false, done: false });
        }
        let (mouse, down) = (self.mouse_pos, self.mouse_down);
        let Some(c) = self.carried.as_mut().filter(|c| c.id == id) else { return DragPhase::Idle };
        if c.done || (!c.by_button && !down) {
            return match c.moving {
                true => DragPhase::Released,
                false if hovered => DragPhase::Clicked,
                false => DragPhase::Idle,
            };
        }
        if !c.moving && c.start.distance(mouse) > THRESHOLD {
            c.moving = true;
            return DragPhase::Started;
        }
        if c.moving { DragPhase::Dragging } else { DragPhase::Idle }
    }

    /// A place that takes items. Returns (an item is over it, an item was let go on it this frame).
    pub fn drop_target(&mut self, canvas: &mut Canvas, id: u64, rect: Rect) -> (bool, bool) {
        let Some(c) = self.carried.filter(|c| c.moving && !c.done) else { return (false, false) };
        if !c.by_button {
            let over = self.hover(None, rect);
            return (over, over && !self.mouse_down);
        }
        if self.focus.is_none() && rect.contains(c.from.center()) {
            self.focus = Some(id);
        }
        let (focused, accepted) = self.focusable(canvas, id, rect);
        if accepted && let Some(c) = &mut self.carried {
            c.done = true;
        }
        (focused, accepted)
    }

    /// The source of the item in the air and where to draw it: its top left corner.
    pub fn dragged(&self) -> Option<(u64, Vec2)> {
        let c = self.carried.filter(|c| c.moving)?;
        let corner = Vec2::new(c.from.x, c.from.y);
        if !c.by_button {
            return Some((c.id, corner + self.mouse_pos - c.start));
        }
        // Carried by button: beside the target that has the focus.
        let at = self.focus_rect().map_or(corner, |r| Vec2::new(r.x, r.y) + Vec2::splat(8.0));
        Some((c.id, at))
    }

    /// Puts the carried item back.
    pub fn cancel_drag(&mut self) {
        self.carried = None;
    }

    /// The end of a frame: a dropped item is gone.
    pub(crate) fn end_drag(&mut self) {
        if self.carried.is_some_and(|c| c.done || (!c.by_button && !self.mouse_down && !self.held_elsewhere)) {
            self.carried = None;
        }
    }
}

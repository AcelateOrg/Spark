//! Immediate-mode UI: panels, buttons, labels, images, sliders, checkboxes and progress bars.
//!
//! Widgets are drawn through the [`Canvas`] on [`Layer::Ui`] in virtual pixels (origin top-left,
//! Y down) and return their interaction result right away:
//!
//! ```ignore
//! if world.ui.button(&mut world.canvas, 1, Rect::new(10.0, 10.0, 200.0, 40.0), "Start") {
//!     // clicked this frame
//! }
//! ```
//!
//! The frame runner calls [`Ui::begin`] before `update` and [`Ui::end`] after `draw`, so widgets
//! work in both. Interactive widgets need an `id` that stays the same from frame to frame (a press
//! and the release that completes a click happen in different frames).

use glam::{Affine2, Vec2};
use unicode_segmentation::UnicodeSegmentation;

use crate::canvas::{Align, Canvas, Layer, NineSlice, SpriteParams, TextParams};
use crate::drag::Carried;
use crate::shape::{BoxLook, Gradient, Shadow, TextLook};
use spark_types::Color;
use spark_types::TextureId;
use spark_types::input::{Input, Key, MouseButton, PadAxis, PadButton};

/// Rectangle in virtual pixels (origin top-left, Y down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// True if `p` is inside the rectangle (edges included).
    pub fn contains(&self, p: Vec2) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }

    pub fn center(&self) -> Vec2 {
        Vec2::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    fn pos(&self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }

    fn size(&self) -> Vec2 {
        Vec2::new(self.w, self.h)
    }
}

/// Colors of the built-in widgets.
#[derive(Clone, Debug, PartialEq)]
pub struct UiStyle {
    pub panel: Color,
    pub widget: Color,
    pub widget_hover: Color,
    pub widget_pressed: Color,
    pub border: Color,
    pub track: Color,
    pub fill: Color,
    pub fill_hover: Color,
    pub check: Color,
    pub text: Color,
    /// Frame around the focused widget (keyboard / gamepad) and the text cursor.
    pub focus: Color,
    /// Largest text size of button labels (smaller buttons get smaller text).
    pub button_text_size: f32,
    /// Corner radius of every widget that no style rounds.
    pub radius: f32,
    /// Seconds a widget takes to change its colors on hover, press and focus; 0 = at once.
    pub transition: f32,
}

impl Default for UiStyle {
    fn default() -> Self {
        Self {
            panel: Color::rgba(0.1, 0.1, 0.12, 0.9),
            widget: Color::rgb(0.25, 0.27, 0.33),
            widget_hover: Color::rgb(0.36, 0.38, 0.43),
            widget_pressed: Color::rgb(0.18, 0.19, 0.23),
            border: Color::rgb(0.12, 0.12, 0.15),
            track: Color::rgb(0.15, 0.15, 0.18),
            fill: Color::rgb(0.25, 0.45, 0.85),
            fill_hover: Color::rgb(0.35, 0.55, 0.95),
            check: Color::rgb(0.35, 0.8, 0.45),
            text: Color::WHITE,
            focus: Color::rgb(1.0, 0.85, 0.35),
            button_text_size: 18.0,
            radius: 0.0,
            transition: 0.0,
        }
    }
}

/// Text height a label draws with when nothing sets one (virtual pixels).
pub const LABEL_TEXT_SIZE: f32 = 16.0;

/// The style name does not exist.
pub const UNKNOWN_STYLE: &str = "ui.style.unknown_style";
/// The style name is empty, longer than 64 bytes or has control characters.
pub const BAD_STYLE_NAME: &str = "ui.style.bad_name";
/// Two styles extend each other, so the chain has no root.
pub const STYLE_CYCLE: &str = "ui.style.cycle";

/// The fields a named style sets. `None` inherits, so a style states only what it changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleSpec {
    /// A style this one extends: its fields apply first, the fields below win over it.
    pub extends: Option<String>,
    pub background: Option<Color>,
    pub border: Option<Color>,
    /// Colour of the text of this node and of its children.
    pub text: Option<Color>,
    /// Height of a line of text, in virtual pixels.
    pub text_size: Option<f32>,
    /// Space between a container's edge and its children, in virtual pixels.
    pub pad: Option<f32>,
    /// Space between the children of a container, in virtual pixels.
    pub gap: Option<f32>,
    /// Background while the mouse is over the widget, and while it is pressed.
    pub hover: Option<Color>,
    pub pressed: Option<Color>,
    /// Corner radii: top left, top right, bottom right, bottom left.
    pub radius: Option<[f32; 4]>,
    pub border_width: Option<f32>,
    pub gradient: Option<Gradient>,
    pub shadow: Option<Shadow>,
    /// Blur of what is behind the widget.
    pub blur: Option<f32>,
    /// A frame picture drawn instead of the plain box, tinted by the background.
    pub image: Option<StyleImage>,
    /// Outline and glow of the text.
    pub outline: Option<(f32, Color)>,
    pub glow: Option<(f32, Color)>,
    /// Seconds the colors, the border and the corners take to change.
    pub transition: Option<f32>,
}

/// The picture of a nine-slice background.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StyleImage {
    pub texture: TextureId,
    /// Size of the texture in pixels.
    pub size: (u32, u32),
    /// Width of the frame in texture pixels: left, top, right, bottom.
    pub border: [f32; 4],
    pub scale: f32,
    pub tile: bool,
}

impl StyleSpec {
    /// What a child node inherits from a parent's style: the text colour and its size. Padding, spacing and
    /// the background belong to the node itself, so a label in a padded menu does not add the padding again.
    pub fn inherited(&self) -> Self {
        Self { text: self.text, text_size: self.text_size, outline: self.outline, glow: self.glow, ..Self::default() }
    }

    /// Every field `top` sets replaces the one here.
    pub fn overlay(&mut self, top: &StyleSpec) {
        macro_rules! take {
            ($($field:ident),* $(,)?) => { $(if top.$field.is_some() { self.$field = top.$field; })* };
        }
        take!(
            background,
            border,
            text,
            text_size,
            pad,
            gap,
            hover,
            pressed,
            radius,
            border_width,
            gradient,
            shadow,
            blur,
            image,
            outline,
            glow,
            transition,
        );
    }
}

/// A named style with every field filled in: what a widget or a view node draws with.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedStyle {
    pub name: String,
    pub background: Color,
    pub border: Color,
    pub text: Color,
    pub text_size: f32,
    pub pad: f32,
    pub gap: f32,
}

/// The exact values a widget was drawn with, recorded in `WidgetInfo` so a tool or a test can read them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WidgetStyle {
    /// Named style in force (`""` = the look of `ui.theme`).
    pub name: String,
    pub background: Color,
    pub border: Color,
    pub text: Color,
    pub text_size: f32,
    pub pad: f32,
    pub gap: f32,
}

/// A coded style error: `code` is the stable string a game can match on (also the start of `message`),
/// and `message` names the styles that do exist, so a typo lists what it could have been.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleError {
    pub code: &'static str,
    pub message: String,
}

impl StyleError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl std::fmt::Display for StyleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StyleError {}

fn valid_style_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}
/// A widget kind as the `&'static str` the engine records (see [WidgetInfo]), for putting the widgets of a
/// restored frame back (crate::snapshot). The engine's widget calls pass these six literals; anything else is
/// `None`, and a snapshot cannot bring such a widget back.
pub fn widget_kind(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "button" => "button",
        "slider" => "slider",
        "checkbox" => "checkbox",
        "text_field" => "text_field",
        "text_area" => "text_area",
        "scroll" => "scroll",
        "drag" => "drag",
        "drop" => "drop",
        _ => return None,
    })
}

/// Named styles and their `extends` chains.
///
/// The resolution order, lowest priority first:
/// 1. the built-in [`UiStyle`] palette (what `ui.theme` sets) is the value of every field;
/// 2. the style's `extends` chain, root first and the style itself last;
/// 3. the text colour and text size inherited from a parent view node;
/// 4. the node's own inline fields, or the scope pushed by `ui.with_style`.
///
/// Padding and spacing are per-node layout values: they are never inherited from a parent node.
#[derive(Clone, Debug, Default)]
pub struct StyleSheet {
    styles: std::collections::BTreeMap<String, StyleSpec>,
}

impl StyleSheet {
    /// Defines or redefines a style. `extends` may name a style defined later: the chain is checked when
    /// the style is resolved, where the error can list every style that exists.
    pub fn define(&mut self, name: &str, spec: StyleSpec) -> Result<(), StyleError> {
        if !valid_style_name(name) {
            return Err(StyleError::new(
                BAD_STYLE_NAME,
                format!("{BAD_STYLE_NAME}: '{name}' is not a style name (1 to 64 bytes, no control characters)"),
            ));
        }
        self.styles.insert(name.to_owned(), spec);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> bool {
        self.styles.remove(name).is_some()
    }

    pub fn has(&self, name: &str) -> bool {
        self.styles.contains_key(name)
    }

    pub fn spec(&self, name: &str) -> Option<&StyleSpec> {
        self.styles.get(name)
    }

    /// The defined names, sorted.
    pub fn names(&self) -> Vec<String> {
        self.styles.keys().cloned().collect()
    }

    /// The names a game may use, quoted and sorted: the `allowed` part of an error message.
    pub fn allowed(&self) -> String {
        if self.styles.is_empty() {
            return "none yet".to_owned();
        }
        let quote = '"';
        self.styles.keys().map(|name| format!("{quote}{name}{quote}")).collect::<Vec<_>>().join(", ")
    }

    fn unknown(&self, looked_up: &str, asked_by: Option<&str>) -> StyleError {
        let message = match asked_by {
            Some(asked_by) => format!(
                "{UNKNOWN_STYLE}: the style '{asked_by}' extends '{looked_up}', which is not defined (allowed: {}; define one with ui.define_style)",
                self.allowed()
            ),
            None => format!("{UNKNOWN_STYLE}: unknown style '{looked_up}' (allowed: {}; define one with ui.define_style)", self.allowed()),
        };
        StyleError::new(UNKNOWN_STYLE, message)
    }

    /// The style's fields merged along its `extends` chain, with `inherited` filling every field the
    /// chain leaves unset. This is the one function that defines the documented resolution order.
    pub fn merge(&self, name: &str, inherited: &StyleSpec) -> Result<StyleSpec, StyleError> {
        if !self.has(name) {
            return Err(self.unknown(name, None));
        }
        let mut chain: Vec<&str> = Vec::new();
        let mut current = name;
        loop {
            if chain.contains(&current) {
                let mut cycle: Vec<&str> = chain.clone();
                cycle.push(current);
                return Err(StyleError::new(
                    STYLE_CYCLE,
                    format!("{STYLE_CYCLE}: the style '{name}' extends itself ({}; allowed: {})", cycle.join(" -> "), self.allowed()),
                ));
            }
            let Some(spec) = self.spec(current) else {
                return Err(self.unknown(current, chain.last().copied()));
            };
            chain.push(current);
            match spec.extends.as_deref() {
                Some(parent) => current = parent,
                None => break,
            }
        }
        let mut out = inherited.clone();
        for style in chain.iter().rev() {
            let Some(spec) = self.spec(style) else {
                return Err(self.unknown(style, None));
            };
            out.overlay(spec);
        }
        // The merged fields are the effective style; `extends` still names the style this one started from, so
        // "ui.style_fields(name).extends" answers "what does this style extend", not the whole chain.
        out.extends = self.spec(name).and_then(|spec| spec.extends.clone());
        Ok(out)
    }

    /// The style with every field filled in over `theme`: what `ui.style(name)` returns.
    pub fn resolve(&self, name: &str, theme: &UiStyle) -> Result<ResolvedStyle, StyleError> {
        let spec = self.merge(name, &StyleSpec::default())?;
        Ok(ResolvedStyle {
            name: name.to_owned(),
            background: spec.background.unwrap_or(theme.widget),
            border: spec.border.unwrap_or(theme.border),
            text: spec.text.unwrap_or(theme.text),
            text_size: spec.text_size.unwrap_or(LABEL_TEXT_SIZE),
            pad: spec.pad.unwrap_or(0.0),
            gap: spec.gap.unwrap_or(0.0),
        })
    }
}

/// One entry of the style scope stack: the merged fields and the name they came from.
#[derive(Clone, Debug, Default)]
struct ActiveStyle {
    name: String,
    spec: StyleSpec,
}

/// Every value a widget paints with, after the active style was applied over the theme.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PaintStyle {
    background: Color,
    hover: Color,
    pressed: Color,
    border: Color,
    text: Color,
    text_size: f32,
    look: BoxLook,
    border_width: f32,
    image: Option<StyleImage>,
    text_look: TextLook,
    transition: f32,
}

/// An interactive widget as the game drew it: what an agent or a test needs to find and press it by name.
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetInfo {
    /// Stable numeric identity shared with input and the host accessibility tree.
    pub id: u64,
    /// The id the game gave it (`"save"` in `ui.button("save", ...)`; numbers are written as text).
    pub name: String,
    /// `button`, `slider`, `checkbox`, `text_field` or `scroll`.
    pub kind: &'static str,
    pub rect: Rect,
    /// Button caption or the text of a field; empty otherwise.
    pub text: String,
    pub accessible_label: Option<String>,
    pub range: Option<(f32, f32, f32)>,
    /// The named style in force and the exact values it resolved to for this widget.
    pub style: WidgetStyle,
}

/// Immediate-mode UI state, kept across frames in `World::ui`.
#[derive(Clone, Debug, Default)]
pub struct Ui {
    /// Widget under the mouse cursor this frame.
    pub hot: Option<u64>,
    /// Widget being pressed or dragged (left mouse button held since the press on it).
    pub active: Option<u64>,
    /// Widget colors.
    pub style: UiStyle,
    /// Named styles the game defined with `ui.define_style` and the scopes they are drawn in.
    pub styles: StyleSheet,
    /// Style scopes pushed by `ui.push_style` / `ui.with_style`, innermost last.
    style_stack: Vec<ActiveStyle>,
    /// Widgets that are drawn but stay out of the focus order (`ui.focus_skip`).
    focus_skipped: std::collections::HashSet<u64>,
    /// Mouse position in virtual pixels.
    pub mouse_pos: Vec2,
    /// Left mouse button held.
    pub mouse_down: bool,
    /// Left mouse button pressed this frame.
    pub mouse_pressed: bool,
    /// The button is held in another window than the one of the screen.
    pub(crate) held_elsewhere: bool,
    /// Canvas size in virtual pixels.
    pub screen_size: Vec2,
    /// Widget that gets the keyboard: the text field being edited, or the one picked with arrows / d-pad.
    pub focus: Option<u64>,
    /// Arrows, Tab and the d-pad / left stick move the focus between widgets; Enter or pad A presses the focused one.
    /// The focus order is documented on [`Ui::move_focus`]: the first focusable drawn takes the initial focus,
    /// a direction picks the nearest widget that way, and with nothing that way the focus wraps around.
    pub navigation: bool,
    /// While navigation is on and nothing is focused, the first focusable widget drawn takes the focus
    /// (`ui.initial_focus`). Off by default, so keys stay the game's until it asks for focus navigation.
    pub initial_focus: bool,
    /// What the keyboard and pads did this frame.
    keys: Keys,
    /// Focusable widgets drawn this frame, in order, and those of the previous frame.
    focusable: Vec<(u64, Rect)>,
    focusable_prev: Vec<(u64, Rect)>,
    /// Named widgets drawn this frame, and those of the last finished frame ([`Ui::last_widgets`]).
    widgets: Vec<WidgetInfo>,
    widgets_prev: Vec<WidgetInfo>,
    semantic_click: Option<u64>,
    semantic_text: Option<(u64, String)>,
    semantic_number: Option<(u64, f32)>,
    modal_depth: usize,
    modal_seen: bool,
    modal_blocked: bool,
    /// The focus moved by itself this frame (a scroll area brings it into view).
    focus_moved: bool,
    /// The text field that had the focus when it was last drawn.
    editing: Option<u64>,
    editing_area: bool,
    /// Text cursor (characters) of the focused field.
    caret: usize,
    /// Horizontal offset of the text in the last drawn focused field.
    text_scroll: f32,
    text_scroll_y: f32,
    /// The other end of the selection in the focused field (the selection is between it and `caret`).
    sel_anchor: Option<usize>,
    /// The item being dragged.
    pub(crate) carried: Option<Carried>,
    /// Seconds since the last frame, not slowed by the time scale: set by the frame runner before [`Ui::begin`].
    pub dt: f32,
    /// Values on their way to a target, by id ([`Ui::approach`]).
    blends: std::collections::HashMap<u64, Blend>,
    /// Text available to paste, also used in headless runs.
    pub clipboard: String,
    clipboard_changed: bool,
    /// Virtual rectangle at the text caret, for positioning native IME candidates.
    pub ime_area: Option<Rect>,
    /// Scroll areas: offset and the frame it was last drawn by id; the ones being drawn now.
    scroll: std::collections::HashMap<u64, (f32, u64)>,
    /// Frames begun (to forget scroll areas that are not drawn any more).
    frame: u64,
    scrolling: Vec<ScrollArea>,
    /// The stick was pushed last frame (a push moves the focus once).
    stick: Vec2,
    wheel: f32,
    /// The cursor is over a widget or panel drawn this frame / the previous frame.
    over: bool,
    over_prev: bool,
}

/// A value of [`Ui::approach`] and the frame it was last moved in.
#[derive(Clone, Copy, Debug)]
struct Blend {
    value: [f32; 4],
    target: [f32; 4],
    /// How far it had to go when the target last changed.
    way: f32,
    frame: u64,
}

/// What the screen's widgets saw before [`Ui::begin_surface`].
#[derive(Debug)]
pub struct SurfacePointer {
    mouse: Vec2,
    screen: Vec2,
    over: (bool, bool),
    scrolling: Vec<ScrollArea>,
    button: (bool, bool),
    wheel: Option<f32>,
}

/// The mouse of another window, for [`Ui::begin_window`].
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowMouse {
    pub pointer: Option<Vec2>,
    pub down: bool,
    pub pressed: bool,
    pub wheel: f32,
}

#[derive(Clone, Debug, Default)]
struct Keys {
    text: String,
    preedit: String,
    ime_cursor: Option<usize>,
    ime_committed: bool,
    left: bool,
    right: bool,
    up: bool,
    down: bool,
    home: bool,
    end: bool,
    backspace: bool,
    delete: bool,
    /// Ctrl (Cmd on macOS) is held.
    ctrl: bool,
    select_all: bool,
    copy: bool,
    cut: bool,
    paste: bool,
    tab: bool,
    shift: bool,
    /// Enter or pad A.
    accept: bool,
    /// Escape or pad B.
    cancel: bool,
}

/// A scroll area between `begin_scroll` and `end_scroll`.
#[derive(Clone, Debug)]
struct ScrollArea {
    id: u64,
    rect: Rect,
    content: f32,
    clip: Option<[f32; 4]>,
    /// Widgets drawn before it.
    first: usize,
}

/// Result of [`Ui::text_field`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextEdit {
    /// The text after this frame's typing, if it changed.
    pub changed: Option<String>,
    /// Enter was pressed in it.
    pub submitted: bool,
}

/// Puts the canvas on the UI layer without a transform for the widget and restores it afterwards,
/// so widgets never change where the game's own `draw` calls go.
fn on_ui_layer<R>(canvas: &mut Canvas, f: impl FnOnce(&mut Canvas) -> R) -> R {
    let (layer, transform) = (canvas.layer(), canvas.transform());
    canvas.set_layer(Layer::Ui);
    canvas.set_transform(Affine2::IDENTITY);
    let r = f(canvas);
    canvas.set_layer(layer);
    canvas.set_transform(transform);
    r
}

impl Ui {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the mouse state for this frame. Called by the frame runner before `update`.
    pub fn begin(&mut self, canvas: &Canvas, input: &Input) {
        self.screen_size = canvas.size();
        self.mouse_pos = canvas.to_virtual(input.mouse_position);
        self.mouse_down = input.mouse_down(MouseButton::Left);
        self.mouse_pressed = input.mouse_pressed(MouseButton::Left);
        self.held_elsewhere = false;
        self.keys = Keys::read(input);
        self.modal_blocked = std::mem::take(&mut self.modal_seen);
        self.modal_depth = 0;
        self.ime_area = None;
        let stick = input.pads.iter().map(|p| Vec2::new(p.axis(PadAxis::LeftX), p.axis(PadAxis::LeftY))).find(|s| s.length() > 0.6);
        let stick = stick.unwrap_or(Vec2::ZERO);
        if stick != Vec2::ZERO && self.stick == Vec2::ZERO {
            if stick.x.abs() > stick.y.abs() {
                (self.keys.left, self.keys.right) = (stick.x < 0.0, stick.x > 0.0);
            } else {
                (self.keys.down, self.keys.up) = (stick.y < 0.0, stick.y > 0.0);
            }
        }
        self.stick = stick;
        self.wheel = input.wheel;
        self.focusable_prev = std::mem::take(&mut self.focusable);
        self.widgets_prev = std::mem::take(&mut self.widgets);
        self.focus_moved = false;
        self.scrolling.clear();
        // Areas made from changing ids (a list per item) are forgotten once they have not been drawn for a minute.
        self.frame += 1;
        let now = self.frame;
        self.blends.retain(|_, b| now - b.frame < 3);
        if self.carried.is_some() && self.keys.cancel {
            self.cancel_drag();
        }
        if self.scroll.len() > 256 {
            self.scroll.retain(|_, s| now - s.1 < 3600);
        }
        if self.focus.is_some_and(|f| !self.focusable_prev.iter().any(|(id, _)| *id == f)) {
            // The focused widget is gone.
            self.focus = None;
        }
        if self.focus.is_some_and(|f| self.focus_skipped.contains(&f)) {
            // The focused widget was taken out of the focus order.
            self.focus = None;
        }
        if self.mouse_pressed {
            // A click elsewhere takes the focus away; the widget under the cursor takes it when it is drawn.
            self.focus = None;
        }
        if self.navigation {
            if self.initial_focus && self.focus.is_none() && !self.mouse_pressed {
                self.focus = self.first_focusable();
            }
            self.move_focus();
        }
        self.hot = None;
        self.over_prev = self.over;
        self.over = false;
    }

    /// Ends the frame. Called by the frame runner after `draw`. Releases the active widget when
    /// the mouse button is up, even if that widget was not drawn this frame.
    pub fn end(&mut self) {
        if !self.mouse_down && !self.held_elsewhere {
            self.active = None;
        }
        self.end_drag();
        self.mouse_pressed = false;
        self.semantic_click = None;
        self.semantic_text = None;
        self.semantic_number = None;
    }

    /// Records a widget under the name the game gave it (every `ui.*` widget with an id calls this).
    pub fn note_widget(&mut self, id: u64, name: String, kind: &'static str, rect: Rect, text: &str) {
        if self.widgets.len() < 4096 && self.accepts_widget_input() {
            let clipped = self.scrolling.iter().fold(intersect(None, rect), |bounds, area| intersect(Some(bounds), area.rect));
            if clipped[0] < clipped[2] && clipped[1] < clipped[3] {
                self.widgets.push(WidgetInfo {
                    id,
                    name,
                    kind,
                    rect: Rect::new(clipped[0], clipped[1], clipped[2] - clipped[0], clipped[3] - clipped[1]),
                    text: text.to_owned(),
                    accessible_label: None,
                    range: None,
                    style: self.widget_style(self.paint()),
                });
            }
        }
    }

    fn accepts_widget_input(&self) -> bool {
        !self.modal_blocked || self.modal_depth > 0
    }

    pub fn begin_modal(&mut self) {
        if !self.modal_blocked {
            self.focusable.clear();
            self.widgets.clear();
            self.focus = None;
            self.active = None;
        }
        self.modal_blocked = true;
        self.modal_seen = true;
        self.modal_depth += 1;
    }

    pub fn end_modal(&mut self, closed: bool) {
        self.modal_depth = self.modal_depth.saturating_sub(1);
        if closed && self.modal_depth == 0 {
            self.modal_seen = false;
        }
    }

    pub fn describe_widget(&mut self, id: u64, label: String) {
        if let Some(widget) = self.widgets.iter_mut().rev().find(|widget| widget.id == id) {
            widget.accessible_label = Some(label);
        }
    }

    pub fn note_range(&mut self, id: u64, value: f32, min: f32, max: f32) {
        if let Some(widget) = self.widgets.last_mut().filter(|widget| widget.id == id) {
            widget.range = Some((value, min, max));
        }
    }

    pub fn visible_widgets(&self) -> &[WidgetInfo] {
        &self.widgets
    }

    pub fn semantic_focus(&mut self, id: u64, click: bool) {
        if self.widgets.iter().any(|widget| widget.id == id && widget.kind != "scroll") {
            self.focus = Some(id);
            if click {
                self.semantic_click = Some(id);
            }
        }
    }

    pub fn semantic_set_text(&mut self, id: u64, text: String) {
        if text.len() <= 65536 && self.widgets.iter().any(|widget| widget.id == id && matches!(widget.kind, "text_field" | "text_area")) {
            self.focus = Some(id);
            self.semantic_text = Some((id, text));
        }
    }

    pub fn semantic_set_number(&mut self, id: u64, value: f32) {
        if value.is_finite() && self.widgets.iter().any(|widget| widget.id == id && widget.range.is_some()) {
            self.focus = Some(id);
            self.semantic_number = Some((id, value));
        }
    }

    /// The named widgets of the last finished frame, in draw order.
    pub fn last_widgets(&self) -> &[WidgetInfo] {
        &self.widgets_prev
    }
    /// Installs the widgets a restored frame had recorded (see crate::snapshot): what that frame itself drew
    /// (`drawn`) and what last_widgets reports about the frame before the snapshot (`last`).
    pub fn restore_widgets(&mut self, drawn: Vec<WidgetInfo>, last: Vec<WidgetInfo>) {
        self.widgets = drawn;
        self.widgets_prev = last;
    }

    /// True when the cursor is over UI drawn this frame or the previous one: lets the game ignore
    /// clicks meant for the UI (e.g. `if input.mouse_pressed("left") and not ui.hovered() then shoot() end`).
    pub fn hovered(&self) -> bool {
        self.over || self.over_prev
    }

    /// The first focusable widget of the last frame that is not skipped, in draw order.
    fn first_focusable(&self) -> Option<u64> {
        self.focusable_prev.iter().find(|(id, _)| !self.focus_skipped.contains(id)).map(|(id, _)| *id)
    }

    /// Keeps a widget out of the focus order (`ui.focus_skip`), or puts it back. It is still drawn, still
    /// hovers and still clicks; only navigation and [`Ui::focus_first`] pass over it.
    pub fn focus_skip(&mut self, id: u64, skip: bool) {
        if skip {
            self.focus_skipped.insert(id);
            if self.focus == Some(id) {
                self.focus = None;
            }
        } else {
            self.focus_skipped.remove(&id);
        }
    }

    /// Moves the focus to the first focusable widget of the last frame; false when there was none.
    pub fn focus_first(&mut self) -> bool {
        let Some(id) = self.first_focusable() else {
            return false;
        };
        self.focus = Some(id);
        self.focus_moved = true;
        self.caret = usize::MAX;
        true
    }

    /// Picks the focused widget from the arrows / d-pad / Tab.
    ///
    /// The order is fixed and documented, so a menu behaves the same on every machine:
    /// * with nothing focused, the first focusable widget in draw order takes it;
    /// * Tab walks draw order and wraps around, Shift + Tab walks backwards and wraps;
    /// * an arrow or d-pad direction picks the nearest widget that way, counting the sideways distance three
    ///   times (score = distance ahead + 3 * distance sideways), ties going to the earlier widget drawn;
    /// * when nothing lies that way the focus wraps: it goes to the farthest widget behind, the nearest one
    ///   sideways first, so one key cycles a column or a row;
    /// * skipped widgets ([`Ui::focus_skip`]) are passed over by every one of these steps.
    ///
    /// Keyboard, d-pad and a left-stick push all arrive here as the same key flags, so the same steps give the
    /// same sequence whichever device the player uses.
    fn move_focus(&mut self) {
        let k = &self.keys;
        // Left / right belong to the text field, arrows with Shift to a slider.
        let side = if self.focus.is_some() && self.editing == self.focus { 0.0 } else { f32::from(k.right) - f32::from(k.left) };
        let vertical =
            if self.focus.is_some() && self.focus == self.editing && self.editing_area { 0.0 } else { f32::from(k.down) - f32::from(k.up) };
        let dir = if k.shift { Vec2::ZERO } else { Vec2::new(side, vertical) };
        let composing = self.focus.is_some() && self.focus == self.editing && !k.preedit.is_empty();
        let list: Vec<(u64, Rect)> = self.focusable_prev.iter().copied().filter(|(id, _)| !self.focus_skipped.contains(id)).collect();
        if list.is_empty() || composing || (dir == Vec2::ZERO && !k.tab) {
            return;
        }
        let at = self.focus.and_then(|f| list.iter().position(|(id, _)| *id == f));
        let next = match at {
            None => Some(0),
            Some(i) if k.tab => Some(if k.shift { (i + list.len() - 1) % list.len() } else { (i + 1) % list.len() }),
            Some(i) => {
                let from = list[i].1.center();
                // (score, index) of the nearest widget ahead; (-back, sideways, index) of the farthest one
                // behind, which is the wrap-around step. Sorting keeps both deterministic.
                let mut ahead: Vec<(f32, usize)> = Vec::new();
                let mut behind: Vec<(f32, f32, usize)> = Vec::new();
                for (j, (_, rect)) in list.iter().enumerate() {
                    if j == i {
                        continue;
                    }
                    let to = rect.center() - from;
                    let along = to.dot(dir);
                    let sideways = to.perp_dot(dir).abs();
                    if along > 0.5 {
                        ahead.push((along + sideways * 3.0, j));
                    } else if along < -0.5 {
                        // along is negative behind us, so sorting it ascending puts the farthest behind first.
                        behind.push((along, sideways, j));
                    }
                }
                ahead.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                behind.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
                ahead.first().map(|(_, j)| *j).or_else(|| behind.first().map(|(_, _, j)| *j))
            }
        };
        if let Some(j) = next {
            self.focus = Some(list[j].0);
            self.focus_moved = true;
            self.caret = usize::MAX;
        }
    }

    /// Registers a focusable widget. Returns (focused, accepted by Enter / pad A).
    pub(crate) fn focusable(&mut self, canvas: &mut Canvas, id: u64, rect: Rect) -> (bool, bool) {
        if !self.accepts_widget_input() {
            return (false, false);
        }
        self.focusable.push((id, rect));
        let focused = self.focus == Some(id);
        if focused && self.navigation {
            let color = self.style.focus;
            let grow = Vec2::splat(3.0);
            on_ui_layer(canvas, |c| c.rect_line(rect.pos() - grow, rect.size() + grow * 2.0, 2.0, color, Align::TOP_LEFT));
        }
        (focused, focused && self.navigation && self.keys.accept)
    }

    pub(crate) fn hover(&mut self, id: Option<u64>, rect: Rect) -> bool {
        let in_areas = self.scrolling.iter().all(|a| a.rect.contains(self.mouse_pos));
        let hovered = self.accepts_widget_input() && in_areas && rect.contains(self.mouse_pos);
        if hovered {
            self.over = true;
            if id.is_some() {
                self.hot = id;
            }
        }
        hovered
    }

    /// Press on the widget makes it active; returns true on the release that ends that press
    /// while the cursor is still over the widget (a click).
    fn click(&mut self, id: u64, hovered: bool) -> bool {
        if !self.accepts_widget_input() {
            false
        } else if self.semantic_click == Some(id) {
            self.semantic_click = None;
            true
        } else if self.mouse_pressed && hovered && self.active.is_none() {
            self.active = Some(id);
            false
        } else if !self.mouse_down && self.active == Some(id) {
            self.active = None;
            hovered
        } else {
            false
        }
    }

    // ---- named styles -------------------------------------------------------------------------

    /// The built-in look of the current `ui.theme` palette, before any named style applies.
    pub fn theme_style(&self) -> ResolvedStyle {
        ResolvedStyle {
            name: String::new(),
            background: self.style.widget,
            border: self.style.border,
            text: self.style.text,
            text_size: LABEL_TEXT_SIZE,
            pad: 0.0,
            gap: 0.0,
        }
    }

    /// Applies a named style and/or explicit fields to every widget drawn until [`Ui::pop_style`].
    /// The fields are resolved by the documented order: the parent scope's text colour and size, then the
    /// named style's `extends` chain, then the explicit fields of `spec`.
    pub fn push_style(&mut self, name: Option<&str>, spec: &StyleSpec) -> Result<(), StyleError> {
        let inherited = self.active_style().inherited();
        let mut merged = match name {
            Some(name) => self.styles.merge(name, &inherited)?,
            None => inherited,
        };
        merged.overlay(spec);
        let name = match name {
            Some(name) => name.to_owned(),
            None => self.active_style_name().to_owned(),
        };
        self.style_stack.push(ActiveStyle { name, spec: merged });
        Ok(())
    }

    /// Ends the innermost style scope; false when there was none.
    pub fn pop_style(&mut self) -> bool {
        self.style_stack.pop().is_some()
    }

    /// The fields of the innermost style scope (all `None` when none is pushed).
    pub fn active_style(&self) -> &StyleSpec {
        static EMPTY: std::sync::LazyLock<StyleSpec> = std::sync::LazyLock::new(StyleSpec::default);
        self.style_stack.last().map_or(&*EMPTY, |active| &active.spec)
    }

    /// The named style of the innermost scope, or `""` for the built-in look.
    pub fn active_style_name(&self) -> &str {
        self.style_stack.last().map_or("", |active| active.name.as_str())
    }

    /// The text height the active style sets, or `fallback` when it sets none.
    pub fn text_size(&self, fallback: f32) -> f32 {
        self.active_style().text_size.unwrap_or(fallback)
    }

    /// The text colour the active style sets, or `fallback` when it sets none.
    pub fn text_color(&self, fallback: Color) -> Color {
        self.active_style().text.unwrap_or(fallback)
    }

    /// What widgets drawn now paint with: the active style over the theme.
    fn paint(&self) -> PaintStyle {
        let active = self.active_style();
        let theme = &self.style;
        PaintStyle {
            // A frame picture keeps its own colors until a style tints it.
            background: active.background.unwrap_or(if active.image.is_some() { Color::WHITE } else { theme.widget }),
            // A named background keeps the hover and pressed shades in its own palette instead of jumping back
            // to the theme's grey.
            hover: active.hover.unwrap_or(active.background.map_or(theme.widget_hover, |color| color.lerp(Color::WHITE, 0.12))),
            pressed: active.pressed.unwrap_or(active.background.map_or(theme.widget_pressed, |color| color.lerp(Color::BLACK, 0.12))),
            border: active.border.unwrap_or(theme.border),
            text: active.text.unwrap_or(theme.text),
            text_size: active.text_size.unwrap_or(theme.button_text_size),
            look: BoxLook {
                radius: active.radius.unwrap_or([theme.radius; 4]),
                gradient: active.gradient,
                border: None,
                shadow: active.shadow,
                blur: active.blur.unwrap_or(0.0),
            },
            border_width: active.border_width.unwrap_or(1.0),
            image: active.image,
            text_look: TextLook { outline: active.outline, glow: active.glow, smooth: false },
            transition: active.transition.unwrap_or(theme.transition),
        }
    }

    /// Outline and glow of the text drawn now.
    fn text_look(&self) -> TextLook {
        let active = self.active_style();
        TextLook { outline: active.outline, glow: active.glow, smooth: false }
    }

    /// Moves a value towards `target` so that a change takes `seconds`, however often the target changes on the way.
    /// The first call with an id starts at the target; a value that is not asked for in a frame is forgotten.
    pub fn approach(&mut self, id: u64, target: [f32; 4], seconds: f32) -> [f32; 4] {
        let (frame, dt) = (self.frame, self.dt);
        let blend = self.blends.entry(id).or_insert(Blend { value: target, target, way: 0.0, frame });
        if blend.frame + 1 < frame {
            blend.value = target;
        }
        if blend.target != target {
            blend.target = target;
            blend.way = blend.value.iter().zip(target).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        }
        if blend.frame != frame {
            // 99% of the way in the given time.
            let k = if seconds > 0.0 { 1.0 - (-4.6 * dt / seconds).exp() } else { 1.0 };
            for (value, target) in blend.value.iter_mut().zip(target) {
                *value += (target - *value) * k;
                if (*value - target).abs() <= blend.way * 0.011 {
                    *value = target;
                }
            }
            blend.frame = frame;
        }
        blend.value
    }

    /// The background, border and corners of a widget, on their way to the ones it should have.
    fn ease(&mut self, id: u64, background: Color, paint: &mut PaintStyle) -> Color {
        if paint.transition <= 0.0 {
            return background;
        }
        // Widgets are known by a hash: the neighbours of one are not other widgets.
        let mut at = |slot: u64, target: [f32; 4]| self.approach(id ^ (slot << 56), target, paint.transition);
        let color = |c: Color| [c.r, c.g, c.b, c.a];
        let back = |[r, g, b, a]: [f32; 4]| Color::rgba(r, g, b, a);
        let background = back(at(1, color(background)));
        paint.border = back(at(2, color(paint.border)));
        paint.text = back(at(3, color(paint.text)));
        paint.look.radius = at(4, paint.look.radius);
        background
    }

    /// Draws the box of a widget.
    fn paint_box(canvas: &mut Canvas, rect: Rect, background: Color, border: Option<(f32, Color)>, paint: &PaintStyle) {
        let look = paint.look;
        if let Some(image) = paint.image {
            if look.shadow.is_some() || look.blur > 0.0 {
                let back = BoxLook { gradient: None, ..look };
                canvas.shaped_rect(rect.pos(), rect.size(), Color::rgba(0.0, 0.0, 0.0, 0.0), Align::TOP_LEFT, &back, None);
            }
            let slice = NineSlice { border: image.border, scale: image.scale, color: background, tile: image.tile, ..Default::default() };
            canvas.nine_slice(image.texture, image.size, rect.pos(), rect.size(), &slice);
            return;
        }
        if look.is_plain() {
            canvas.rect(rect.pos(), rect.size(), background, Align::TOP_LEFT);
            if let Some((width, color)) = border {
                canvas.rect_line(rect.pos(), rect.size(), width, color, Align::TOP_LEFT);
            }
            return;
        }
        canvas.shaped_rect(rect.pos(), rect.size(), background, Align::TOP_LEFT, &BoxLook { border, ..look }, None);
    }

    /// A part of a widget: it keeps the corners and nothing else of the style.
    fn paint_part(canvas: &mut Canvas, rect: Rect, color: Color, border: Option<(f32, Color)>, paint: &PaintStyle) {
        let look = BoxLook { radius: paint.look.radius, ..Default::default() };
        Self::paint_box(canvas, rect, color, border, &PaintStyle { look, image: None, ..*paint });
    }

    /// The values a widget is recorded with in [`WidgetInfo::style`].
    fn widget_style(&self, paint: PaintStyle) -> WidgetStyle {
        let active = self.active_style();
        WidgetStyle {
            name: self.active_style_name().to_owned(),
            background: paint.background,
            border: paint.border,
            text: paint.text,
            text_size: paint.text_size,
            pad: active.pad.unwrap_or(0.0),
            gap: active.gap.unwrap_or(0.0),
        }
    }

    // ---- widgets ------------------------------------------------------------------------------

    /// Filled rectangle with an optional border `(thickness, color)`. Returns true when hovered.
    pub fn panel(&mut self, canvas: &mut Canvas, rect: Rect, bg: Color, border: Option<(f32, Color)>) -> bool {
        let mut paint = self.paint();
        if self.style_stack.is_empty() {
            // The radius of the theme is for widgets: a game draws strips and backdrops with panels.
            paint.look = BoxLook::default();
        }
        let border = border.map(|(width, color)| (self.active_style().border_width.unwrap_or(width), color));
        on_ui_layer(canvas, |c| Self::paint_box(c, rect, bg, border, &paint));
        self.hover(None, rect)
    }

    /// Button with a centered label. Returns true when clicked (pressed and released over it).
    pub fn button(&mut self, canvas: &mut Canvas, id: u64, rect: Rect, text: &str) -> bool {
        let hovered = self.hover(Some(id), rect);
        let (_, accepted) = self.focusable(canvas, id, rect);
        let clicked = self.click(id, hovered) || accepted;
        let mut paint = self.paint();
        let color = if self.active == Some(id) {
            paint.pressed
        } else if hovered {
            paint.hover
        } else {
            paint.background
        };
        let color = self.ease(id, color, &mut paint);
        let text_params = TextParams {
            size: paint.text_size.min(rect.h * 0.6).max(1.0),
            color: paint.text,
            align: Align::CENTER,
            look: paint.text_look,
            ..Default::default()
        };
        let border = Some((paint.border_width, paint.border));
        on_ui_layer(canvas, |c| {
            Self::paint_box(c, rect, color, border, &paint);
            c.text(text, rect.center(), &text_params);
        });
        clicked
    }

    /// Text with its top-left corner at `pos`.
    pub fn label(&mut self, canvas: &mut Canvas, pos: Vec2, text: &str, size: f32, color: Color) {
        let p = TextParams { size, color, align: Align::TOP_LEFT, look: self.text_look(), ..Default::default() };
        on_ui_layer(canvas, |c| {
            c.text(text, pos, &p);
        });
    }

    pub fn measure(&mut self, canvas: &mut Canvas, text: &str, size: f32) -> Vec2 {
        let mut size_out = Vec2::ZERO;
        on_ui_layer(canvas, |canvas| {
            size_out = canvas.measure_text(text, &TextParams { size, ..Default::default() });
        });
        size_out
    }

    /// Texture stretched over `rect`.
    pub fn image(&mut self, canvas: &mut Canvas, rect: Rect, texture: TextureId, tint: Color) {
        // With no region the texture size only scales `region`, so (1, 1) gives the full 0..1 UVs.
        let params = SpriteParams { size: Some(rect.size()), color: tint, align: Align::TOP_LEFT, ..Default::default() };
        on_ui_layer(canvas, |c| c.sprite(texture, (1, 1), rect.pos(), &params));
    }

    /// Horizontal slider for `value` in `min..=max`. Returns `Some(new value)` while it is dragged
    /// to a different value, `None` otherwise.
    pub fn slider(&mut self, canvas: &mut Canvas, id: u64, rect: Rect, value: f32, min: f32, max: f32) -> Option<f32> {
        let hovered = self.hover(Some(id), rect);
        if self.mouse_pressed && hovered && self.active.is_none() {
            self.active = Some(id);
        }
        let dragging = self.active == Some(id) && self.mouse_down;
        let (focused, _) = self.focusable(canvas, id, rect);
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let mut shown = value.clamp(lo, hi);
        let mut changed = None;
        if focused && let Some((_, requested)) = self.semantic_number.filter(|(target, _)| *target == id) {
            shown = requested.clamp(lo, hi);
            changed = Some(shown);
        }
        if focused && self.navigation && self.keys.shift && (self.keys.left || self.keys.right) {
            // Shift + arrows: a twentieth of the range.
            let step = (max - min) / 20.0 * if self.keys.right { 1.0 } else { -1.0 };
            let v = (shown + step).clamp(lo, hi);
            if v != value {
                changed = Some(v);
            }
            shown = v;
        }
        if dragging {
            let t = if rect.w > 0.0 { ((self.mouse_pos.x - rect.x) / rect.w).clamp(0.0, 1.0) } else { 0.0 };
            let v = min + t * (max - min);
            if v != value {
                changed = Some(v);
            }
            shown = v;
        }
        if !self.mouse_down && self.active == Some(id) {
            self.active = None;
        }

        let paint = self.paint();
        let s = &self.style;
        let t = if hi > lo { (shown - min) / (max - min) } else { 0.0 };
        let fill_w = rect.w * t.clamp(0.0, 1.0);
        let fill = if dragging || hovered { s.fill_hover } else { s.fill };
        let (track, border, knob) = (s.track, paint.border, paint.text);
        on_ui_layer(canvas, |c| {
            Self::paint_part(c, rect, track, None, &paint);
            Self::paint_part(c, Rect { w: fill_w, ..rect }, fill, None, &paint);
            Self::paint_part(c, rect, Color::rgba(0.0, 0.0, 0.0, 0.0), Some((paint.border_width, border)), &paint);
            c.circle(Vec2::new(rect.x + fill_w, rect.center().y), rect.h * 0.6, knob);
        });
        changed
    }

    /// Checkbox. Returns `Some(new state)` when clicked, `None` otherwise.
    pub fn checkbox(&mut self, canvas: &mut Canvas, id: u64, rect: Rect, checked: bool) -> Option<bool> {
        let hovered = self.hover(Some(id), rect);
        let (_, accepted) = self.focusable(canvas, id, rect);
        let toggled = self.click(id, hovered) || accepted;
        let shown = checked != toggled;
        let mut paint = self.paint();
        let bg = self.ease(id, if hovered { paint.hover } else { paint.background }, &mut paint);
        let (bg, border, check) = (bg, paint.border, self.style.check);
        on_ui_layer(canvas, |c| {
            Self::paint_box(c, rect, bg, Some((paint.border_width, border)), &paint);
            if shown {
                let inset = (rect.w.min(rect.h) * 0.2).max(1.0);
                let size = (rect.size() - Vec2::splat(inset * 2.0)).max(Vec2::ZERO);
                let mark = Rect::new(rect.x + inset, rect.y + inset, size.x, size.y);
                let radius = paint.look.radius.map(|r| (r - inset).max(0.0));
                let look = BoxLook { radius, ..paint.look };
                Self::paint_part(c, mark, check, None, &PaintStyle { look, ..paint });
            }
        });
        toggled.then_some(shown)
    }

    /// One-line text field. Click it (or move the focus to it) and type; `max` characters at most.
    pub fn text_field(&mut self, canvas: &mut Canvas, id: u64, rect: Rect, text: &str, hint: &str, max: usize) -> TextEdit {
        self.edit_text(canvas, id, rect, text, (hint, max, false))
    }

    /// Multi-line editor. Enter inserts a line break and Ctrl+Enter submits the current text.
    pub fn text_area(&mut self, canvas: &mut Canvas, id: u64, rect: Rect, text: &str, hint: &str, max: usize) -> TextEdit {
        self.edit_text(canvas, id, rect, text, (hint, max, true))
    }

    fn edit_text(&mut self, canvas: &mut Canvas, id: u64, rect: Rect, text: &str, (hint, max, multi): (&str, usize, bool)) -> TextEdit {
        let hovered = self.hover(Some(id), rect);
        if self.mouse_pressed && hovered && self.active.is_none() {
            self.active = Some(id);
            self.focus = Some(id);
        }
        let (focused, _) = self.focusable(canvas, id, rect);
        let size = if multi { 18.0 } else { (rect.h * 0.5).clamp(8.0, 28.0) };
        let align = if multi { Align::TOP_LEFT } else { Align { x: 0.0, y: 0.5 } };
        let params = TextParams { size, color: self.text_color(self.style.text), align, ..Default::default() };
        let line_height = canvas.measure_text("M", &params).y.max(1.0);
        let pad = size * 0.4;
        let mut out = TextEdit::default();
        let mut chars: Vec<char> = text.chars().collect();
        if focused {
            if self.editing != Some(id) {
                self.text_scroll = 0.0;
                self.text_scroll_y = 0.0;
            }
            self.editing = Some(id);
            self.editing_area = multi;
            let k = std::mem::take(&mut self.keys);
            if self.semantic_text.as_ref().is_some_and(|(target, _)| *target == id)
                && let Some((_, value)) = self.semantic_text.take()
            {
                chars = editable_text(&value, multi).chars().take(max).collect();
                self.caret = chars.len();
                self.sel_anchor = None;
                out.changed = Some(chars.iter().collect());
            }
            self.caret = self.caret.min(chars.len());
            if (self.mouse_pressed && hovered) || (self.mouse_down && self.active == Some(id)) {
                let x = self.mouse_pos.x - rect.x - pad + self.text_scroll;
                let y = self.mouse_pos.y - rect.y - pad + self.text_scroll_y;
                let rows = text_rows(&chars, multi);
                let row = (y / line_height).floor().max(0.0) as usize;
                let (start, end) = rows[row.min(rows.len() - 1)];
                self.caret = start + nearest_caret(canvas, &chars[start..end], &params, x);
            }
            if self.mouse_pressed && hovered {
                self.sel_anchor = Some(self.caret);
            }
            let before = chars.len();
            let mut edited = false;
            let selected = |anchor: Option<usize>, caret: usize, len: usize| {
                anchor.map(|a| (a.min(caret).min(len), a.max(caret).min(len))).filter(|(s, e)| s != e)
            };
            // Removes the selection; the caret goes to its start.
            let remove_selection = |chars: &mut Vec<char>, anchor: &mut Option<usize>, caret: &mut usize| -> bool {
                match selected(*anchor, *caret, chars.len()) {
                    Some((s, e)) => {
                        chars.drain(s..e);
                        *caret = s;
                        *anchor = None;
                        true
                    }
                    None => false,
                }
            };
            if k.ctrl && k.select_all {
                self.sel_anchor = Some(0);
                self.caret = chars.len();
            }
            if k.preedit.is_empty()
                && k.ctrl
                && (k.copy || k.cut)
                && let Some((s, e)) = selected(self.sel_anchor, self.caret, chars.len())
            {
                self.set_clipboard(chars[s..e].iter().collect());
                if k.cut {
                    edited |= remove_selection(&mut chars, &mut self.sel_anchor, &mut self.caret);
                }
            }
            if k.preedit.is_empty() && (k.backspace || k.delete) {
                if remove_selection(&mut chars, &mut self.sel_anchor, &mut self.caret) {
                    edited = true;
                } else if k.backspace && self.caret > 0 {
                    let start = if k.ctrl { word_left(&chars, self.caret) } else { self.caret - 1 };
                    let start = grapheme_stops(&chars).into_iter().take_while(|stop| *stop <= start).last().unwrap_or(0);
                    chars.drain(start..self.caret);
                    self.caret = start;
                    edited = true;
                } else if k.delete && self.caret < chars.len() {
                    let end = if k.ctrl { word_right(&chars, self.caret) } else { self.caret + 1 };
                    let end = grapheme_stops(&chars).into_iter().find(|stop| *stop >= end).unwrap_or(chars.len());
                    chars.drain(self.caret..end);
                    edited = true;
                }
            }
            let mut typed: String = k.text.clone();
            if k.ctrl && k.paste && k.preedit.is_empty() {
                typed.push_str(&editable_text(&self.clipboard, multi));
            }
            if multi && k.accept && !k.ctrl && !k.ime_committed && k.preedit.is_empty() {
                typed.push('\n');
            }
            if !typed.is_empty() {
                edited |= remove_selection(&mut chars, &mut self.sel_anchor, &mut self.caret);
                self.sel_anchor = None;
            }
            for cluster in typed.graphemes(true) {
                let len = cluster.chars().count();
                if chars.len().saturating_add(len) > max {
                    break;
                }
                chars.splice(self.caret..self.caret, cluster.chars());
                self.caret += len;
                edited = true;
            }
            if !self.focus_moved && k.preedit.is_empty() {
                let old = self.caret;
                let rows = text_rows(&chars, multi);
                let row = row_for(&rows, old);
                let (start, end) = rows[row];
                let to = match () {
                    _ if k.home => Some(if k.ctrl { 0 } else { start }),
                    _ if k.end => Some(if k.ctrl { chars.len() } else { end }),
                    _ if k.ctrl && k.left => Some(word_left(&chars, old)),
                    _ if k.ctrl && k.right => Some(word_right(&chars, old)),
                    _ if multi && k.up && row > 0 => Some(vertical_caret(canvas, &chars, &params, (start, end), rows[row - 1], old)),
                    _ if multi && k.down && row + 1 < rows.len() => {
                        Some(vertical_caret(canvas, &chars, &params, (start, end), rows[row + 1], old))
                    }
                    _ if k.left && old == start && row > 0 => Some(rows[row - 1].1),
                    _ if k.right && old == end && row + 1 < rows.len() => Some(rows[row + 1].0),
                    _ if k.left || k.right => Some(start + visual_caret(canvas, &chars[start..end], &params, old - start, k.right)),
                    _ => None,
                };
                if let Some(to) = to {
                    match (k.shift, selected(self.sel_anchor, old, chars.len())) {
                        (true, _) => {
                            self.sel_anchor.get_or_insert(old);
                            self.caret = to;
                        }
                        // Left / Right with a selection collapse it to its edge.
                        (false, Some((s, e))) if k.left || k.right => {
                            self.caret = if k.left { s } else { e };
                            self.sel_anchor = None;
                        }
                        (false, _) => {
                            self.caret = to;
                            self.sel_anchor = None;
                        }
                    }
                }
            }
            self.sel_anchor = self.sel_anchor.map(|a| a.min(chars.len()));
            if edited || chars.len() != before {
                out.changed = Some(chars.iter().collect());
            }
            out.submitted = k.accept && (!multi || k.ctrl) && k.preedit.is_empty() && !k.ime_committed;
            if k.cancel && k.preedit.is_empty() {
                self.focus = None;
            }
            self.keys.preedit = k.preedit;
            self.keys.ime_cursor = k.ime_cursor;
        }
        let selection = if focused {
            self.sel_anchor.map(|a| (a.min(self.caret).min(chars.len()), a.max(self.caret).min(chars.len()))).filter(|(s, e)| s != e)
        } else {
            None
        };
        let preedit = if focused { self.keys.preedit.as_str() } else { "" };
        let edit_start = selection.map_or(self.caret, |(start, _)| start).min(chars.len());
        let edit_end = selection.map_or(edit_start, |(_, end)| end);
        let shown: String = if preedit.is_empty() {
            chars.iter().collect()
        } else {
            chars[..edit_start].iter().copied().chain(preedit.chars()).chain(chars[edit_end..].iter().copied()).collect()
        };
        let mut lines = Vec::new();
        let mut offset = 0;
        if focused {
            for row in shown.split('\n') {
                let stops = canvas.text_carets(row, &params);
                let end = offset + stops.len().saturating_sub(1);
                lines.push(((offset, end), stops));
                offset = end + 1;
            }
        }
        let point = |index: usize| {
            let row = lines.partition_point(|((start, _), _)| *start <= index).saturating_sub(1);
            let ((start, end), stops) = &lines[row];
            Vec2::new(stops[index.clamp(*start, *end) - start], row as f32 * line_height)
        };
        let composition = (!preedit.is_empty()).then(|| {
            let start = point(edit_start);
            let end = point(edit_start + preedit.chars().count());
            let cursor = self.keys.ime_cursor.and_then(|byte| preedit.get(..byte)).unwrap_or(preedit);
            (start, end, point(edit_start + cursor.chars().count()))
        });
        let caret = focused.then(|| composition.map_or_else(|| point(self.caret.min(chars.len())), |(_, _, cursor)| cursor));
        let base_y = if multi { rect.y + pad } else { rect.center().y };
        let shift = caret.map_or(Vec2::ZERO, |p| {
            let x = (p.x - (rect.w - pad * 2.0)).max(0.0);
            let y = if multi { (p.y + line_height - (rect.h - pad * 2.0)).max(0.0) } else { 0.0 };
            Vec2::new(x, y)
        });
        if let Some(caret) = caret {
            self.text_scroll = shift.x;
            self.text_scroll_y = shift.y;
            let top = base_y + caret.y - shift.y - if multi { 0.0 } else { line_height / 2.0 };
            self.ime_area = Some(Rect::new(rect.x + pad - shift.x + caret.x, top, 2.0, line_height));
        }
        let mut paint = self.paint();
        paint.border = if focused { self.style.focus } else { self.active_style().border.unwrap_or(self.style.border) };
        // The palette of buttons is not the one of fields: a field takes only the box of the style.
        let bg = self.active_style().background.unwrap_or(self.style.track);
        let bg = self.ease(id, bg, &mut paint);
        let s = &self.style;
        let (border, focus) = (Some((paint.border_width, paint.border)), s.focus);
        let hint_color = Color::rgba(s.text.r, s.text.g, s.text.b, 0.4);
        on_ui_layer(canvas, |c| {
            Self::paint_box(c, rect, bg, border, &paint);
            let old = c.clip();
            c.set_clip(Some(intersect(old, rect)));
            let at = Vec2::new(rect.x + pad, base_y) - shift;
            if shown.is_empty() && !focused {
                c.text(hint, at, &TextParams { color: hint_color, ..params });
            } else {
                c.text(&shown, at, &params);
            }
            if let Some((start, end, _)) = composition {
                let underline = if multi { line_height } else { line_height / 2.0 };
                c.rect(
                    at + Vec2::new(start.x.min(end.x), start.y + underline),
                    Vec2::new((end.x - start.x).abs().max(1.0), 1.0),
                    focus,
                    Align::TOP_LEFT,
                );
            } else if let Some((s, e)) = selection {
                for (line, ((first, last), stops)) in lines.iter().enumerate() {
                    if s > *last || e <= *first {
                        continue;
                    }
                    let a = stops[s.max(*first) - first];
                    let b = stops[e.min(*last) - first];
                    c.rect(
                        at + Vec2::new(a.min(b), line as f32 * line_height),
                        Vec2::new((a - b).abs().max(1.0), line_height),
                        Color::rgba(focus.r, focus.g, focus.b, 0.35),
                        params.align,
                    );
                }
            }
            if let Some(caret) = caret {
                c.rect(at + caret, Vec2::new(1.5, line_height), focus, params.align);
            }
            c.set_clip(old);
        });
        out
    }

    pub fn set_clipboard(&mut self, text: String) {
        self.clipboard = text;
        self.clipboard_changed = true;
    }

    /// A native host can publish explicit copies to the system clipboard after a frame.
    pub fn take_clipboard_write(&mut self) -> Option<&str> {
        std::mem::take(&mut self.clipboard_changed).then_some(self.clipboard.as_str())
    }

    /// Only read the host clipboard when a focused text field is about to paste.
    pub fn wants_clipboard_paste(&self, input: &Input) -> bool {
        self.focus.is_some()
            && self.focus == self.editing
            && input.ime_preedit.is_empty()
            && input.pressed(Key::V)
            && [Key::LCtrl, Key::RCtrl, Key::LSuper, Key::RSuper].into_iter().any(|key| input.down(key))
    }

    /// Rectangle of the focused widget, as last drawn.
    pub(crate) fn focus_rect(&self) -> Option<Rect> {
        let focus = self.focus?;
        self.focusable.iter().chain(&self.focusable_prev).find(|(id, _)| *id == focus).map(|(_, rect)| *rect)
    }

    /// Widgets drawn until [`Ui::end_surface`] sit on a picture in the world: `pointer` is where the player points at
    /// it, in its own virtual pixels, if they do.
    pub fn begin_surface(&mut self, size: Vec2, pointer: Option<Vec2>) -> SurfacePointer {
        let away = Vec2::splat(-1e6);
        SurfacePointer {
            mouse: std::mem::replace(&mut self.mouse_pos, pointer.unwrap_or(away)),
            screen: std::mem::replace(&mut self.screen_size, size),
            over: (self.over, self.over_prev),
            scrolling: std::mem::take(&mut self.scrolling),
            button: (self.mouse_down, self.mouse_pressed),
            wheel: None,
        }
    }

    /// [`Ui::begin_surface`] for the content of another window, which has a mouse of its own.
    pub fn begin_window(&mut self, size: Vec2, mouse: WindowMouse) -> SurfacePointer {
        let mut saved = self.begin_surface(size, mouse.pointer);
        (self.mouse_down, self.mouse_pressed) = (mouse.down, mouse.pressed);
        saved.wheel = Some(std::mem::replace(&mut self.wheel, mouse.wheel));
        self.held_elsewhere |= mouse.down;
        if mouse.pressed {
            self.focus = None;
        }
        saved
    }

    pub fn end_surface(&mut self, saved: SurfacePointer) {
        self.mouse_pos = saved.mouse;
        self.screen_size = saved.screen;
        // A click on a screen in the world is still a click in the world.
        (self.over, self.over_prev) = saved.over;
        self.scrolling = saved.scrolling;
        (self.mouse_down, self.mouse_pressed) = saved.button;
        if let Some(wheel) = saved.wheel {
            self.wheel = wheel;
        }
    }

    /// Starts an area of `rect` that shows a part of `content` pixels of height. Draw its widgets at
    /// `y - offset` (the returned number) and call [`Ui::end_scroll`]. The wheel scrolls it.
    pub fn begin_scroll(&mut self, canvas: &mut Canvas, id: u64, rect: Rect, content: f32) -> f32 {
        let hovered = self.hover(None, rect);
        let max = (content - rect.h).max(0.0);
        let mut offset = self.scroll.get(&id).map_or(0.0, |s| s.0);
        if hovered && self.wheel != 0.0 {
            offset -= self.wheel * 40.0;
            self.wheel = 0.0;
        }
        offset = offset.clamp(0.0, max);
        self.scroll.insert(id, (offset, self.frame));
        let clip = canvas.clip();
        canvas.set_clip(Some(intersect(clip, rect)));
        self.scrolling.push(ScrollArea { id, rect, content, clip, first: self.focusable.len() });
        offset
    }

    /// Ends the innermost scroll area. False if there is none.
    pub fn end_scroll(&mut self, canvas: &mut Canvas) -> bool {
        let Some(a) = self.scrolling.pop() else { return false };
        canvas.set_clip(a.clip);
        let max = (a.content - a.rect.h).max(0.0);
        let mut offset = self.scroll.get(&a.id).map_or(0.0, |s| s.0);
        // A focus moved by keys or pad is scrolled into view.
        let focused = self.focusable[a.first.min(self.focusable.len())..].iter().find(|(id, _)| Some(*id) == self.focus);
        if self.focus_moved
            && let Some((_, r)) = focused
        {
            let (top, bottom) = (a.rect.y, a.rect.y + a.rect.h);
            if r.y < top {
                offset -= top - r.y;
            } else if r.y + r.h > bottom {
                offset += r.y + r.h - bottom;
            }
            offset = offset.clamp(0.0, max);
            self.scroll.insert(a.id, (offset, self.frame));
        }
        if max > 0.0 {
            let h = (a.rect.h * a.rect.h / a.content).max(12.0).min(a.rect.h);
            let y = a.rect.y + (a.rect.h - h) * offset / max;
            let (track, knob) = (self.style.track, self.style.widget_hover);
            on_ui_layer(canvas, |c| {
                let x = a.rect.x + a.rect.w - 6.0;
                c.rect(Vec2::new(x, a.rect.y), Vec2::new(6.0, a.rect.h), track, Align::TOP_LEFT);
                c.rect(Vec2::new(x, y), Vec2::new(6.0, h), knob, Align::TOP_LEFT);
            });
        }
        true
    }

    /// Progress bar, `progress` 0..1 (clamped).
    pub fn progress(&mut self, canvas: &mut Canvas, rect: Rect, progress: f32, color: Color) {
        let fill = rect.w * progress.clamp(0.0, 1.0);
        let paint = self.paint();
        let (track, border) = (self.style.track, (paint.border_width, self.active_style().border.unwrap_or(self.style.border)));
        on_ui_layer(canvas, |c| {
            Self::paint_part(c, rect, track, None, &paint);
            Self::paint_part(c, Rect { w: fill, ..rect }, color, None, &paint);
            Self::paint_part(c, rect, Color::rgba(0.0, 0.0, 0.0, 0.0), Some(border), &paint);
        });
    }
}

impl Keys {
    fn read(input: &Input) -> Self {
        let pad = |b: PadButton| input.pads.iter().any(|p| p.pressed(b));
        let key = |k: Key| input.repeated(k);
        Self {
            text: input.text().to_string(),
            preedit: input.ime_preedit.clone(),
            ime_cursor: input.ime_cursor,
            ime_committed: input.ime_committed,
            left: key(Key::Left) || pad(PadButton::Left),
            right: key(Key::Right) || pad(PadButton::Right),
            up: key(Key::Up) || pad(PadButton::Up),
            down: key(Key::Down) || pad(PadButton::Down),
            home: key(Key::Home),
            end: key(Key::End),
            backspace: key(Key::Backspace),
            delete: key(Key::Delete),
            ctrl: input.down(Key::LCtrl) || input.down(Key::RCtrl) || input.down(Key::LSuper) || input.down(Key::RSuper),
            select_all: input.pressed(Key::A),
            copy: input.pressed(Key::C),
            cut: input.pressed(Key::X),
            paste: input.pressed(Key::V),
            tab: key(Key::Tab),
            shift: input.down(Key::LShift) || input.down(Key::RShift),
            accept: input.pressed(Key::Enter) || pad(PadButton::A),
            cancel: input.pressed(Key::Escape) || pad(PadButton::B),
        }
    }
}

fn word_kind(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if ch.is_alphanumeric() || ch == '_' {
        1
    } else {
        2
    }
}

fn nearest_caret(canvas: &mut Canvas, chars: &[char], params: &TextParams, x: f32) -> usize {
    let stops = canvas.text_carets(&chars.iter().collect::<String>(), params);
    grapheme_stops(chars).into_iter().min_by(|&a, &b| (stops[a] - x).abs().total_cmp(&(stops[b] - x).abs())).unwrap_or(0)
}

fn editable_text(value: &str, multi: bool) -> String {
    if multi {
        value.replace("\r\n", "\n").chars().filter(|&ch| ch == '\n' || !ch.is_control()).collect()
    } else {
        value.lines().next().unwrap_or_default().chars().filter(|ch| !ch.is_control()).collect()
    }
}

fn text_rows(chars: &[char], multi: bool) -> Vec<(usize, usize)> {
    let mut rows = Vec::new();
    let mut start = 0;
    if multi {
        for (index, ch) in chars.iter().enumerate().filter(|(_, ch)| **ch == '\n') {
            let _ = ch;
            rows.push((start, index));
            start = index + 1;
        }
    }
    rows.push((start, chars.len()));
    rows
}

fn row_for(rows: &[(usize, usize)], index: usize) -> usize {
    rows.partition_point(|(start, _)| *start <= index).saturating_sub(1)
}

fn vertical_caret(
    canvas: &mut Canvas,
    chars: &[char],
    params: &TextParams,
    (start, end): (usize, usize),
    next: (usize, usize),
    old: usize,
) -> usize {
    let stops = canvas.text_carets(&chars[start..end].iter().collect::<String>(), params);
    next.0 + nearest_caret(canvas, &chars[next.0..next.1], params, stops[old - start])
}

fn visual_caret(canvas: &mut Canvas, chars: &[char], params: &TextParams, caret: usize, right: bool) -> usize {
    let stops = canvas.text_carets(&chars.iter().collect::<String>(), params);
    let direction = if right { 1.0 } else { -1.0 };
    grapheme_stops(chars)
        .into_iter()
        .map(|index| (index, (stops[index] - stops[caret]) * direction))
        .filter(|&(_, distance)| distance > 0.001)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(caret, |(index, _)| index)
}

fn grapheme_stops(chars: &[char]) -> Vec<usize> {
    let text: String = chars.iter().collect();
    let mut stops = vec![0];
    let mut index = 0;
    for cluster in text.graphemes(true) {
        index += cluster.chars().count();
        stops.push(index);
    }
    stops
}

fn word_left(chars: &[char], mut caret: usize) -> usize {
    while caret > 0 && chars[caret - 1].is_whitespace() {
        caret -= 1;
    }
    if caret > 0 {
        let kind = word_kind(chars[caret - 1]);
        while caret > 0 && word_kind(chars[caret - 1]) == kind {
            caret -= 1;
        }
    }
    caret
}

fn word_right(chars: &[char], mut caret: usize) -> usize {
    if let Some(&ch) = chars.get(caret) {
        let kind = word_kind(ch);
        while caret < chars.len() && word_kind(chars[caret]) == kind {
            caret += 1;
        }
        while caret < chars.len() && chars[caret].is_whitespace() {
            caret += 1;
        }
    }
    caret
}

fn intersect(clip: Option<[f32; 4]>, r: Rect) -> [f32; 4] {
    let [l, t, right, b] = clip.unwrap_or([f32::MIN, f32::MIN, f32::MAX, f32::MAX]);
    [l.max(r.x), t.max(r.y), right.min(r.x + r.w), b.min(r.y + r.h)]
}

/// Splits `rect` into cells along one axis: `sizes` in pixels, or negative for a share of what is left
/// (`-1.0`, `-2.0` = twice as much). `gap` is the space between cells.
pub fn split(rect: Rect, vertical: bool, sizes: &[f32], gap: f32) -> Vec<Rect> {
    let total = if vertical { rect.h } else { rect.w };
    let fixed: f32 = sizes.iter().filter(|s| **s >= 0.0).sum::<f32>() + gap * sizes.len().saturating_sub(1) as f32;
    let shares: f32 = sizes.iter().filter(|s| **s < 0.0).map(|s| -s).sum();
    let unit = if shares > 0.0 { (total - fixed).max(0.0) / shares } else { 0.0 };
    let mut at = 0.0;
    sizes
        .iter()
        .map(|s| {
            let size = if *s >= 0.0 { *s } else { -s * unit };
            let cell = if vertical { Rect::new(rect.x, rect.y + at, rect.w, size) } else { Rect::new(rect.x + at, rect.y, size, rect.h) };
            at += size + gap;
            cell
        })
        .collect()
}

/// One child of a [`flex`] layout.
///
/// `basis`, `min` and `max` are main-axis sizes in virtual pixels; `grow` and `shrink` are relative
/// weights (`1.0` is one share). `cross` is the cross-axis size in virtual pixels; `None` fills the
/// line. Defaults: zero basis, no grow, shrink 1, min 0, no max, cross `None`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlexItem {
    pub basis: f32,
    pub grow: f32,
    pub shrink: f32,
    pub min: f32,
    pub max: f32,
    pub cross: Option<f32>,
}

impl Default for FlexItem {
    fn default() -> Self {
        Self { basis: 0.0, grow: 0.0, shrink: 1.0, min: 0.0, max: f32::INFINITY, cross: None }
    }
}

/// Where an item sits on the cross axis of a [`flex`] line. `Stretch` fills the line when the item
/// has no explicit `cross` size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlexAlign {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

/// Where a [`flex`] line sits on the main axis when grow leaves free space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlexJustify {
    #[default]
    Start,
    Center,
    End,
}

/// A flex container: direction, spacing and line placement. All sizes are virtual pixels.
///
/// Defaults: row, no gap, no padding, `align` stretch, `justify` start, no wrap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flex {
    /// Lay items out top to bottom instead of left to right.
    pub column: bool,
    /// Space between items: on the main axis, and between wrapped lines on the cross axis.
    pub gap: f32,
    /// Inset of the content box: left, top, right, bottom.
    pub padding: [f32; 4],
    /// Cross-axis placement of items inside their line.
    pub align: FlexAlign,
    /// Main-axis placement of a line that grow did not fill.
    pub justify: FlexJustify,
    /// Start a new line when the next item no longer fits on the main axis.
    pub wrap: bool,
}

impl Default for Flex {
    fn default() -> Self {
        Self { column: false, gap: 0.0, padding: [0.0; 4], align: FlexAlign::Stretch, justify: FlexJustify::Start, wrap: false }
    }
}

/// Lays `items` out in `rect` as a row or a column, honoring growth, shrink limits, gaps, padding,
/// wrapping and alignment. Returns one rect per item, in item order.
pub fn flex(rect: Rect, layout: &Flex, items: &[FlexItem]) -> Vec<Rect> {
    if items.is_empty() {
        return Vec::new();
    }
    // Callers may pass anything; clamp the numbers the algorithm divides by.
    let gap = layout.gap.max(0.0);
    let [left, top, right, bottom] = layout.padding.map(|side| side.max(0.0));
    let inner = Rect::new(rect.x + left, rect.y + top, (rect.w - left - right).max(0.0), (rect.h - top - bottom).max(0.0));
    let main = if layout.column { inner.h } else { inner.w };
    let cross = if layout.column { inner.w } else { inner.h };
    let items: Vec<FlexItem> = items
        .iter()
        .map(|item| {
            let min = item.min.max(0.0);
            FlexItem {
                basis: item.basis.max(0.0),
                grow: item.grow.max(0.0),
                shrink: item.shrink.max(0.0),
                min,
                max: item.max.max(min),
                cross: item.cross.map(|size| size.max(0.0)),
            }
        })
        .collect();

    let mut lines: Vec<Vec<usize>> = Vec::new();
    if layout.wrap {
        let mut line: Vec<usize> = Vec::new();
        let mut used = 0.0;
        for (index, item) in items.iter().enumerate() {
            // Break on the size the item will not shrink below, so a minimum size cannot push a line past the
            // container when the items on it are otherwise small.
            let extent = item.basis.max(item.min);
            if line.is_empty() {
                line.push(index);
                used = extent;
            } else if used + gap + extent <= main {
                used += gap + extent;
                line.push(index);
            } else {
                lines.push(std::mem::take(&mut line));
                line.push(index);
                used = item.basis;
            }
        }
        lines.push(line);
    } else {
        lines.push((0..items.len()).collect());
    }

    let mut rects = vec![Rect::default(); items.len()];
    let mut cross_at = if layout.column { inner.x } else { inner.y };
    for line in &lines {
        let line_cross = if layout.wrap {
            // A line with no explicit cross size shares the cross axis, gaps included, so wrapped lines stay
            // inside the container instead of running past its bottom edge.
            line.iter()
                .filter_map(|&index| items[index].cross)
                .reduce(f32::max)
                .unwrap_or(((cross - gap * (lines.len() - 1) as f32) / lines.len() as f32).max(0.0))
        } else {
            cross
        };
        let mut sizes: Vec<f32> = line.iter().map(|&index| items[index].basis).collect();
        let total_gap = gap * line.len().saturating_sub(1) as f32;
        let free = main - total_gap - sizes.iter().sum::<f32>();
        if free > 0.0 {
            grow_line(&mut sizes, line, &items, free);
        } else if free < 0.0 {
            shrink_line(&mut sizes, line, &items, main, total_gap);
        }
        for (slot, &index) in line.iter().enumerate() {
            sizes[slot] = sizes[slot].max(items[index].min).min(items[index].max);
        }
        let leftover = (main - total_gap - sizes.iter().sum::<f32>()).max(0.0);
        let offset = match layout.justify {
            FlexJustify::Start => 0.0,
            FlexJustify::Center => leftover * 0.5,
            FlexJustify::End => leftover,
        };
        let main_start = if layout.column { inner.y } else { inner.x };
        let mut at = main_start + offset;
        for (slot, &index) in line.iter().enumerate() {
            let item_cross = items[index].cross.unwrap_or(line_cross);
            let cross_pos = match layout.align {
                FlexAlign::Start | FlexAlign::Stretch => cross_at,
                FlexAlign::Center => cross_at + (line_cross - item_cross) * 0.5,
                FlexAlign::End => cross_at + line_cross - item_cross,
            };
            let size = sizes[slot];
            rects[index] =
                if layout.column { Rect::new(cross_pos, at, item_cross, size) } else { Rect::new(at, cross_pos, size, item_cross) };
            at += size;
            if slot + 1 < line.len() {
                at += gap;
            }
        }
        // The gap separates wrapped lines on the cross axis too, as the public docs promise; after the last
        // line it costs nothing because no rect is placed there.
        cross_at += line_cross + gap;
    }
    rects
}

/// Gives `free` pixels of main-axis space to the grow weights in `line`, clamping at each max and
/// re-sharing the part a clamped item did not take.
fn grow_line(sizes: &mut [f32], line: &[usize], items: &[FlexItem], free: f32) {
    let mut spare = free;
    let mut at_max = vec![false; line.len()];
    for _ in 0..line.len() {
        if spare <= 0.0 {
            break;
        }
        let mut weight = 0.0;
        for (slot, &index) in line.iter().enumerate() {
            if sizes[slot] >= items[index].max {
                at_max[slot] = true;
            }
            if !at_max[slot] && items[index].grow > 0.0 {
                weight += items[index].grow;
            }
        }
        if weight <= 0.0 {
            break;
        }
        let mut left = 0.0;
        for (slot, &index) in line.iter().enumerate() {
            if at_max[slot] || items[index].grow <= 0.0 {
                continue;
            }
            let share = spare * items[index].grow / weight;
            let room = (items[index].max - sizes[slot]).max(0.0);
            let added = share.min(room);
            sizes[slot] += added;
            left += share - added;
            if sizes[slot] >= items[index].max {
                at_max[slot] = true;
            }
        }
        spare = left;
    }
}

/// Takes the negative `space` out of the shrink weights in `line`, freezing items at their min and
/// recomputing what is left until the line fits or nothing can shrink further.
fn shrink_line(sizes: &mut [f32], line: &[usize], items: &[FlexItem], main: f32, total_gap: f32) {
    let mut frozen = vec![false; line.len()];
    for _ in 0..=line.len() {
        let space = main - total_gap - sizes.iter().sum::<f32>();
        if space >= 0.0 {
            return;
        }
        let mut total_weight = 0.0;
        for (slot, &index) in line.iter().enumerate() {
            if frozen[slot] {
                continue;
            }
            if sizes[slot] <= items[index].min {
                frozen[slot] = true;
                sizes[slot] = items[index].min;
            } else {
                total_weight += items[index].shrink * items[index].basis;
            }
        }
        if total_weight <= 0.0 {
            return;
        }
        let mut froze = false;
        for (slot, &index) in line.iter().enumerate() {
            if frozen[slot] {
                continue;
            }
            let weight = items[index].shrink * items[index].basis;
            if weight <= 0.0 {
                continue;
            }
            let target = sizes[slot] + space * weight / total_weight;
            if target < items[index].min {
                sizes[slot] = items[index].min;
                frozen[slot] = true;
                froze = true;
            } else {
                sizes[slot] = target;
            }
        }
        if !froze {
            return;
        }
    }
}

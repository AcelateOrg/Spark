//! The editor look: one dark theme ("Spark Night"), the Spark orange accent, Noto Sans (Latin + Cyrillic) for text
//! and Spark's vector symbols. Widgets that several panels share (icon buttons, toolbar groups, section cards, search
//! fields, key chips) live here too, so every panel looks the same.
//! Keyboard focus is transient and blue. Selection belongs to the underlying
//! document and stays orange when focus moves to another dock. Hover must
//! never transfer either. A search clear is an edit, not a navigation action.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Response, RichText, Sense, Stroke, Ui, Visuals,
    vec2,
};

use crate::syntax::Token;

pub(crate) mod dialog;
mod symbols;
pub use symbols::{symbol, symbol_label};

// ------------------------------------------------------------------------------------------------------- palette

pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x85, 0x1b);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xff, 0x92, 0x40);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x7a, 0x3e, 0x14);
/// Selected rows and active toggles: subtle accent tint over the panel.
pub const SELECT: Color32 = Color32::from_rgb(0x3d, 0x2b, 0x1d);
/// Level 0 — window background and dock gaps (#0F1115).
pub const BG: Color32 = Color32::from_rgb(0x11, 0x13, 0x18);
/// Level 1 — main panels: Hierarchy, Inspector, Asset Browser, Console (#191B20).
pub const PANEL: Color32 = Color32::from_rgb(0x19, 0x1c, 0x22);
/// Level 2 — panel headers, active tabs, toolbars, component cards (#22252C).
pub const SURFACE: Color32 = Color32::from_rgb(0x20, 0x24, 0x2c);
/// Level 3 — recessed inputs, DragValues, search bars, unchecked checkboxes (#121418).
pub const INPUT_BG: Color32 = Color32::from_rgb(0x13, 0x16, 0x1b);
/// Elevated buttons and hovered rows (#2B2F38).
pub const RAISED: Color32 = Color32::from_rgb(0x29, 0x2e, 0x38);
/// Crisp 1px borders between panels and cards (#2A2E37).
pub const BORDER: Color32 = Color32::from_rgb(0x2d, 0x32, 0x3c);
/// Border for recessed text/number inputs (#2E323C).
pub const INPUT_BORDER: Color32 = Color32::from_rgb(0x2e, 0x32, 0x3c);
/// High-contrast border for unchecked checkboxes and toggles (#4A5160).
pub const CHECKBOX_BORDER: Color32 = Color32::from_rgb(0x4a, 0x51, 0x60);
pub const TEXT: Color32 = Color32::from_rgb(0xe5, 0xe8, 0xed);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0xa1, 0xa9, 0xb6);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x85, 0x8e, 0x9d);
const FOCUS: Color32 = Color32::from_rgb(0x8b, 0xc6, 0xff);
pub const OK: Color32 = Color32::from_rgb(0x42, 0xce, 0x82);
pub const WARN: Color32 = Color32::from_rgb(0xe9, 0xb9, 0x49);
pub const ERROR: Color32 = Color32::from_rgb(0xf0, 0x64, 0x64);
pub const ASSISTANT: Color32 = Color32::from_rgb(0xae, 0x98, 0xf5);
pub const INFO: Color32 = Color32::from_rgb(0x58, 0xa6, 0xff);
/// Opaque ink against every axis badge, including green and gray. White on
/// green only reaches ~2:1, so hue cannot be the only indication of the axis.
pub const AXIS_INK: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x10);
/// X / Y / Z / W: muted engineering axis colors matching the gizmo.
pub const AXES: [Color32; 4] = [
    Color32::from_rgb(0xe0, 0x52, 0x52),
    Color32::from_rgb(0x4c, 0xc3, 0x6b),
    Color32::from_rgb(0x4a, 0x8f, 0xe7),
    Color32::from_rgb(0x9a, 0xa1, 0xae),
];

/// Corner radius of buttons and inputs.
pub const RADIUS: u8 = 4;

/// Stable symbols shared by command entries, objects and tools. Custom-painted rows use
/// Spark paths; the same identifiers in text-only widgets have an embedded Phosphor fallback.
pub mod icon {
    use egui_phosphor::regular as p;

    pub const RUN: &str = p::PLAY;
    pub const STOP: &str = p::STOP;
    pub const PAUSE: &str = p::PAUSE;
    pub const STEP: &str = p::SKIP_FORWARD;
    pub const FIRST_FRAME: &str = p::FILM_STRIP;
    pub const RELOAD: &str = p::ARROWS_CLOCKWISE;
    pub const RESTART: &str = p::ARROW_COUNTER_CLOCKWISE;
    pub const CHECK: &str = p::CHECK_CIRCLE;
    pub const BUILD: &str = p::HAMMER;
    pub const IMPORT: &str = p::DOWNLOAD_SIMPLE;
    pub const FOLDER: &str = p::FOLDER;
    pub const FOLDER_OPEN: &str = p::FOLDER_OPEN;
    pub const FILE: &str = p::FILE;
    pub const FILE_TEXT: &str = p::FILE_TEXT;
    pub const SCRIPT: &str = p::FILE_CODE;
    pub const IMAGE: &str = p::IMAGE;
    pub const SOUND: &str = p::MUSIC_NOTES;
    pub const MODEL: &str = p::CUBE_TRANSPARENT;
    pub const SHADER: &str = p::LIGHTNING;
    pub const SETTINGS: &str = p::GEAR_SIX;
    pub const SEARCH: &str = p::MAGNIFYING_GLASS;
    pub const INFO: &str = p::INFO;
    pub const WARN: &str = p::WARNING;
    pub const ERROR: &str = p::X_CIRCLE;
    pub const BUG: &str = p::BUG;
    pub const SCENE: &str = p::STACK;
    pub const HIERARCHY: &str = p::TREE_STRUCTURE;
    pub const VIEWPORT: &str = p::GAME_CONTROLLER;
    pub const CONSOLE: &str = p::TERMINAL_WINDOW;
    pub const PROFILER: &str = p::CHART_BAR;
    pub const LIVE: &str = p::BROADCAST;
    pub const INSPECTOR: &str = p::SLIDERS_HORIZONTAL;
    pub const HOME: &str = p::HOUSE;
    pub const DOT: &str = "•";
    pub const MENU: &str = p::DOTS_THREE;
    pub const COMMAND: &str = p::COMMAND;
    pub const CODE: &str = p::CODE;
    pub const SAVE: &str = p::FLOPPY_DISK;
    pub const UNDO: &str = p::ARROW_U_UP_LEFT;
    pub const REDO: &str = p::ARROW_U_UP_RIGHT;
    pub const COPY: &str = p::COPY;
    pub const TRASH: &str = p::TRASH;
    pub const PLUS: &str = p::PLUS;
    pub const CLOSE: &str = p::X;
    pub const CARET_RIGHT: &str = p::CARET_RIGHT;
    pub const CARET_DOWN: &str = p::CARET_DOWN;
    pub const EYE: &str = p::EYE;
    pub const EYE_SLASH: &str = p::EYE_SLASH;
    pub const FILE_PLUS: &str = p::FILE_PLUS;
    pub const FOLDER_PLUS: &str = p::FOLDER_PLUS;
    pub const EXTERNAL: &str = p::ARROW_SQUARE_OUT;
    pub const KEYBOARD: &str = p::KEYBOARD;
    pub const LAYOUT: &str = p::LAYOUT;
    pub const ARROW_LEFT: &str = p::ARROW_LEFT;
    pub const ARROW_RIGHT: &str = p::ARROW_RIGHT;
    pub const LOCK: &str = p::LOCK;
    pub const LOCK_OPEN: &str = p::LOCK_OPEN;
    pub const SQUARES: &str = p::SQUARES_FOUR;
    pub const LIST: &str = p::LIST;
    pub const SEND: &str = p::PAPER_PLANE_RIGHT;
    pub const CHECK_MARK: &str = p::CHECK;
    pub const BROOM_NEW: &str = p::NOTE_PENCIL;
    pub const ASSISTANT: &str = p::SPARKLE;
    pub const TEXT_T: &str = p::CURSOR_TEXT;
    pub const ROOT: &str = p::ARROW_ELBOW_LEFT_UP;

    // Scene tools.
    pub const SELECT: &str = p::CURSOR;
    pub const MOVE: &str = p::ARROWS_OUT_CARDINAL;
    pub const ROTATE: &str = p::ARROW_CLOCKWISE;
    pub const SCALE: &str = p::ARROWS_OUT;
    pub const WORLD: &str = p::GLOBE;
    pub const LOCAL: &str = p::CUBE_FOCUS;
    pub const SNAP: &str = p::MAGNET;
    pub const GRID: &str = p::GRID_FOUR;
    pub const MARKER: &str = p::MAP_PIN;
    pub const FRAME: &str = p::CORNERS_OUT;
    pub const CAMERA_RESET: &str = p::CAMERA_ROTATE;
    pub const SPIN: &str = p::ARROWS_COUNTER_CLOCKWISE;
    pub const LOOP: &str = p::REPEAT;
    pub const VOLUME: &str = p::SPEAKER_HIGH;
    pub const MUTE: &str = p::SPEAKER_SLASH;

    // Node kinds and things to insert.
    pub const EMPTY: &str = p::CIRCLE_DASHED;
    pub const CUBE: &str = p::CUBE;
    pub const SPHERE: &str = p::GLOBE_SIMPLE;
    pub const CYLINDER: &str = p::CYLINDER;
    pub const PLANE: &str = p::SQUARE;
    pub const QUAD: &str = p::SQUARE_HALF;
    pub const POINT_LIGHT: &str = p::LIGHTBULB;
    pub const SPOT_LIGHT: &str = p::FLASHLIGHT;
    pub const CAMERA: &str = p::VIDEO_CAMERA;
    pub const PREFAB: &str = p::PACKAGE;

    // Components.
    pub const TRANSFORM: &str = p::ARROWS_OUT_CARDINAL;
    pub const MESH: &str = p::CUBE;
    pub const MATERIAL: &str = p::PALETTE;
    pub const BODY: &str = p::ATOM;
    pub const BODY_2D: &str = p::VECTOR_TWO;
    pub const VEHICLE: &str = p::CAR;
    pub const CLOTH: &str = p::FLAG;
    pub const PARTICLES: &str = p::SHOOTING_STAR;
    pub const ANIMATOR: &str = p::PERSON_SIMPLE_RUN;
    pub const CAMERA_RIG: &str = p::CAMERA;
    pub const DECAL: &str = p::STICKER;
    pub const PROBE: &str = p::SPHERE;
    pub const TERRAIN: &str = p::MOUNTAINS;
    pub const DESTRUCTIBLE: &str = p::WALL;
    pub const TRAIL: &str = p::WIND;
    pub const SPLINE: &str = p::BEZIER_CURVE;
    pub const NAV_AGENT: &str = p::COMPASS;
    pub const NAV_OBSTACLE: &str = p::BARRICADE;
    pub const COMPONENT: &str = p::PUZZLE_PIECE;
    pub const ENVIRONMENT: &str = p::CLOUD_SUN;
    pub const TAG: &str = p::TAG;
}

/// The icon of a registry component (`"material"` -> palette).
pub fn component_icon(name: &str) -> &'static str {
    match name {
        "transform" => icon::TRANSFORM,
        "mesh" => icon::MESH,
        "material" => icon::MATERIAL,
        "body" => icon::BODY,
        "body2d" => icon::BODY_2D,
        "vehicle" => icon::VEHICLE,
        "cloth" => icon::CLOTH,
        "light" => icon::POINT_LIGHT,
        "camera" => icon::CAMERA,
        "particles" => icon::PARTICLES,
        "animator" => icon::ANIMATOR,
        "script" => icon::SCRIPT,
        "camera_rig" => icon::CAMERA_RIG,
        "decal" => icon::DECAL,
        "reflection_probe" => icon::PROBE,
        "terrain" => icon::TERRAIN,
        "destructible" => icon::DESTRUCTIBLE,
        "trail" => icon::TRAIL,
        "spline" => icon::SPLINE,
        "nav_agent" => icon::NAV_AGENT,
        "nav_obstacle" => icon::NAV_OBSTACLE,
        _ => icon::COMPONENT,
    }
}

/// The color of a component's icon: physics blue, looks orange, logic green.
pub fn component_color(name: &str) -> Color32 {
    match name {
        "transform" => Color32::from_rgb(0xe0, 0x8a, 0x4a),
        "mesh" | "material" | "particles" | "cloth" | "decal" | "reflection_probe" | "terrain" => Color32::from_rgb(0xd8, 0x7a, 0xd0),
        "body" | "body2d" | "vehicle" | "destructible" | "nav_agent" | "nav_obstacle" => INFO,
        "light" => WARN,
        "camera" | "camera_rig" => Color32::from_rgb(0x4a, 0xc8, 0xc8),
        "animator" | "script" => OK,
        "trail" | "spline" => Color32::from_rgb(0x9b, 0x92, 0xf6),
        _ => TEXT_DIM,
    }
}

/// `"cast_shadow"` -> `"Cast shadow"`, `"body2d"` -> `"Body2d"`: field and component names as people read them.
pub fn pretty(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (i, part) in name.split('_').filter(|p| !p.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(part);
    }
    let mut chars = out.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

// ------------------------------------------------------------------------------------------------------- setup

pub fn apply(ctx: &egui::Context, ui_scale: f32) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, visuals());
    ctx.set_zoom_factor(ui_scale);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(6.0, 4.0);
        s.spacing.button_padding = vec2(6.0, 3.0);
        s.spacing.interact_size.y = 22.0;
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.window_margin = Margin::same(12);
        s.spacing.combo_height = 320.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
        s.interaction.tooltip_delay = 0.35;
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(13.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(13.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(11.0));
        s.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(17.5));
        s.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(12.5));
    });
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    // The engine's font: complete Latin + Cyrillic coverage, matches the in-game look.
    fonts
        .font_data
        .insert("noto".into(), Arc::new(FontData::from_static(include_bytes!("../../spark-ui/assets/fonts/NotoSans-Regular.ttf"))));
    if let Some(p) = fonts.families.get_mut(&FontFamily::Proportional) {
        p.insert(0, "noto".into());
    }
    // Icons go right after the text font, so `"{icon} Label"` works in any widget.
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // Monospace keeps egui's Hack first; Noto fills in Cyrillic, Phosphor the icons.
    if let Some(m) = fonts.families.get_mut(&FontFamily::Monospace) {
        m.push("noto".into());
        m.push("phosphor".into());
    }
    fonts
}

fn visuals() -> Visuals {
    let mut v = Visuals::dark();
    let r = CornerRadius::same(RADIUS);
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = INPUT_BG;
    v.text_edit_bg_color = Some(INPUT_BG);
    v.faint_bg_color = Color32::from_rgb(0x1d, 0x20, 0x26);
    v.code_bg_color = BG;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(10);
    v.window_shadow = egui::epaint::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(110) };
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(100) };
    v.menu_corner_radius = CornerRadius::same(8);
    v.hyperlink_color = INFO;
    v.warn_fg_color = WARN;
    v.error_fg_color = ERROR;
    v.weak_text_color = Some(TEXT_FAINT);
    v.selection.bg_fill = SELECT;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.override_text_color = None;
    v.striped = false;
    v.indent_has_left_vline = false;
    v.collapsing_header_frame = false;
    v.button_frame = true;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.corner_radius = r;

    // Recessed inputs and high-contrast checkboxes stand out clearly against Level 1/2 panels.
    w.inactive.bg_fill = INPUT_BG;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.bg_stroke = Stroke::new(1.0, CHECKBOX_BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = r;
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = Color32::from_rgb(0x24, 0x28, 0x31);
    w.hovered.weak_bg_fill = RAISED;
    w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x5e, 0x66, 0x78));
    w.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = SELECT;
    w.active.weak_bg_fill = SELECT;
    w.active.bg_stroke = Stroke::new(1.4, FOCUS);
    w.active.fg_stroke = Stroke::new(2.0, Color32::WHITE);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open.bg_fill = RAISED;
    w.open.weak_bg_fill = RAISED;
    w.open.bg_stroke = Stroke::new(1.0, BORDER);
    w.open.corner_radius = r;
    v
}

// ------------------------------------------------------------------------------------------------------- widgets

/// The orange call-to-action button.
pub fn primary_button<'a>(text: impl Into<egui::WidgetText>) -> egui::Button<'a> {
    egui::Button::new(RichText::from(text.into().text()).color(Color32::WHITE).strong())
        .fill(ACCENT_DIM)
        .stroke(Stroke::new(1.0, ACCENT))
        .corner_radius(CornerRadius::same(RADIUS))
}

/// Keep the same symbol, focus behaviour and accessible name across captions and compact modes.
pub fn icon_button(ui: &mut Ui, glyph: &str, on: bool, hint: &str) -> Response {
    icon_button_sized(ui, glyph, on, hint, 26.0)
}

pub fn icon_button_sized(ui: &mut Ui, glyph: &str, on: bool, hint: &str, side: f32) -> Response {
    control(ui, glyph, "", on, hint, vec2(side, side), command_tint(glyph))
}

pub fn tool_button(ui: &mut Ui, glyph: &str, label: &str, color: Color32, hint: &str) -> Response {
    control(ui, glyph, label, false, hint, vec2(0.0, 28.0), color)
}

pub fn command_button(ui: &mut Ui, glyph: &str, label: &str, on: bool, hint: &str) -> Response {
    command_slot(ui, glyph, label, on, hint, 0.0)
}

/// Stable hit targets for Play/Stop and Pause/Resume, including in longer translations.
pub fn command_slot(ui: &mut Ui, glyph: &str, label: &str, on: bool, hint: &str, min_width: f32) -> Response {
    control(ui, glyph, label, on, hint, vec2(min_width, 22.0), command_tint(glyph))
}

pub fn command_tint(glyph: &str) -> Color32 {
    match glyph {
        icon::RUN => OK,
        icon::STOP => ERROR,
        icon::PAUSE => WARN,
        icon::ASSISTANT => ASSISTANT,
        _ => TEXT_DIM,
    }
}

fn caption_galley(ui: &Ui, label: &str) -> Option<Arc<egui::Galley>> {
    (!label.is_empty()).then(|| ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(12.5), Color32::PLACEHOLDER))
}

/// Measure actual localized text before deciding whether a command can include its caption.
pub fn command_width(ui: &Ui, label: &str) -> f32 {
    22.0 + caption_galley(ui, label).map_or(0.0, |g| g.size().x + 6.0)
}

fn control(ui: &mut Ui, glyph: &str, label: &str, on: bool, hint: &str, slot: egui::Vec2, tint: Color32) -> Response {
    let side = slot.y;
    let caption = caption_galley(ui, label);
    let width = side + caption.as_ref().map_or(0.0, |g| g.size().x + 6.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width.max(slot.x), side), Sense::click());
    let enabled = ui.is_enabled();
    let name = if hint.is_empty() { label } else { hint };
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, on, name));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        let danger = matches!(glyph, icon::TRASH | icon::STOP);
        let selected = if danger {
            ERROR
        } else if glyph == icon::ASSISTANT {
            ASSISTANT
        } else {
            ACCENT
        };
        let radius = CornerRadius::same(RADIUS);
        if on || pressed || hovered {
            let fill = if pressed {
                selected.gamma_multiply(0.28)
            } else if on && glyph == icon::ASSISTANT {
                ASSISTANT.gamma_multiply(0.20)
            } else if on {
                SELECT
            } else if danger {
                ERROR.gamma_multiply(0.16)
            } else {
                RAISED
            };
            painter.rect_filled(rect, radius, fill);
        }
        if on {
            painter.rect_stroke(rect, radius, Stroke::new(1.0, selected.gamma_multiply(0.75)), egui::StrokeKind::Inside);
        }
        // Disabled painters are already dimmed by egui. Multiplying the opacity twice made
        // controls that are waiting for Play nearly invisible at 100% on dark displays.
        let ink = if !enabled {
            TEXT
        } else if danger && (hovered || on) {
            ERROR
        } else if on && glyph == icon::ASSISTANT {
            ASSISTANT
        } else if on {
            ACCENT_HOVER
        } else if hovered && tint == TEXT_DIM {
            Color32::WHITE
        } else {
            tint
        };
        let origin = rect.left_center() + vec2((rect.width() - width) * 0.5, 0.0);
        symbol(painter, origin + vec2(side * 0.5, 0.0), glyph, (side - 6.0).clamp(10.0, 19.0), ink);
        if let Some(caption) = caption {
            let color = if on {
                ink
            } else if hovered {
                Color32::WHITE
            } else {
                TEXT
            };
            painter.galley(origin + vec2(side, -caption.size().y * 0.5), caption, color);
        }
        show_keyboard_focus(ui, &response);
    }
    let response = if hint.is_empty() {
        response
    } else if enabled {
        response.on_hover_text(hint)
    } else {
        response.on_disabled_hover_text(hint)
    };
    if enabled { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}

/// Paint *after* a custom row. Never expand the hit box or move adjacent rows.
pub fn focus_ring(ui: &Ui, rect: egui::Rect) {
    if ui.is_enabled() && rect.is_positive() && ui.is_rect_visible(rect) {
        ui.painter().rect_stroke(rect, CornerRadius::same(RADIUS), Stroke::new(1.5, FOCUS), egui::StrokeKind::Inside);
    }
}

fn show_keyboard_focus(ui: &Ui, response: &Response) {
    if response.has_focus() {
        focus_ring(ui, response.rect);
    }
}

/// A floating toolbar over a 3D view: dark glass, rounded.
pub fn overlay_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(0x18, 0x19, 0x1d, 0xe6))
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(18)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .shadow(egui::epaint::Shadow { offset: [0, 2], blur: 10, spread: 0, color: Color32::from_black_alpha(90) })
}

/// A short vertical divider inside a horizontal toolbar.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 18.0), Sense::hover());
    ui.painter().vline(rect.center().x, rect.y_range(), Stroke::new(1.0, BORDER));
}

/// A search box with a magnifier and a clear button. Returns the text field's response.
pub fn search_field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    let width = width.min(ui.available_width()).max(0.0);
    let field = egui::Frame::new()
        .fill(INPUT_BG)
        .stroke(Stroke::new(1.0, INPUT_BORDER))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::symmetric(6, 0))
        .show(ui, |ui| {
            ui.set_width((width - 14.0).max(0.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if width >= 100.0 {
                    symbol_label(ui, icon::SEARCH, 14.0, TEXT_FAINT);
                }
                let clear = !text.is_empty() && width >= 64.0;
                let edit_width = (ui.available_width() - if clear { 22.0 } else { 0.0 }).max(0.0);
                let mut response = ui.add(
                    egui::TextEdit::singleline(text)
                        .hint_text(hint)
                        .frame(egui::Frame::NONE)
                        .desired_width(edit_width)
                        .margin(vec2(0.0, 4.0)),
                );
                if clear && icon_button_sized(ui, icon::CLOSE, false, crate::i18n::t("common.clear_filter"), 18.0).clicked() {
                    text.clear();
                    response.mark_changed();
                    response.request_focus();
                }
                response
            })
            .inner
        });
    if field.inner.has_focus() {
        focus_ring(ui, field.response.rect);
    }
    field.inner
}

/// A keyboard shortcut drawn as a little key cap: `Ctrl+K`.
pub fn key_chip(ui: &mut Ui, keys: &str) {
    egui::Frame::new()
        .fill(RAISED)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| ui.label(RichText::new(keys).size(11.0).color(TEXT_DIM)));
}

/// A small uppercase caption above a group of controls ("TRANSFORM", "INSERT").
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).size(11.0).color(TEXT_DIM).strong());
}

pub fn token_color(token: Token) -> Color32 {
    match token {
        Token::Text => Color32::from_rgb(0xc8, 0xcb, 0xd2),
        Token::Keyword => Color32::from_rgb(0xff, 0x8f, 0x5a),
        Token::Builtin => Color32::from_rgb(0x6a, 0xb4, 0xff),
        Token::Function => Color32::from_rgb(0x66, 0xd0, 0xe0),
        Token::Number => Color32::from_rgb(0xd0, 0xa8, 0xff),
        Token::String => Color32::from_rgb(0x8c, 0xd0, 0x7a),
        Token::Comment => Color32::from_rgb(0x6a, 0x70, 0x7a),
        Token::Punct => Color32::from_rgb(0xa9, 0xb2, 0xc0),
        Token::Heading => ACCENT,
    }
}

/// A stable color for a project avatar (welcome screen), from its name.
pub fn avatar_color(name: &str) -> Color32 {
    const COLORS: [Color32; 8] = [
        Color32::from_rgb(0xd9, 0x6c, 0x2c),
        Color32::from_rgb(0x3d, 0x8b, 0xd9),
        Color32::from_rgb(0x5f, 0xa8, 0x55),
        Color32::from_rgb(0xa8, 0x5f, 0xc9),
        Color32::from_rgb(0xc9, 0x4f, 0x6d),
        Color32::from_rgb(0x2f, 0xa5, 0x9b),
        Color32::from_rgb(0xc9, 0xa2, 0x2f),
        Color32::from_rgb(0x6d, 0x7b, 0xd9),
    ];
    let h = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    COLORS[h as usize % COLORS.len()]
}

/// Two-letter project initials: "My Game" -> "MG", "metro" -> "ME".
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let s: String = match words.as_slice() {
        [] => "?".into(),
        [one] => one.chars().take(2).collect(),
        [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
    };
    s.to_uppercase()
}

#[cfg(test)]
mod tests {
    #[test]
    fn initials() {
        assert_eq!(super::initials("My Game"), "MG");
        assert_eq!(super::initials("metro"), "ME");
        assert_eq!(super::initials("глубокая ночь"), "ГН");
        assert_eq!(super::initials(""), "?");
    }

    #[test]
    fn names_read_like_words() {
        assert_eq!(super::pretty("cast_shadow"), "Cast shadow");
        assert_eq!(super::pretty("body2d"), "Body2d");
        assert_eq!(super::pretty("x"), "X");
        assert_eq!(super::pretty(""), "");
    }
}

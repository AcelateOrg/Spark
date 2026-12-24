//! The editor look: one dark theme ("Spark Night"), the Spark orange accent, Noto Sans (Latin + Cyrillic) for text
//! and Spark's vector symbols. Widgets that several panels share (icon buttons, toolbar groups, section bars, search
//! fields, key chips) live here too, so every panel looks the same.
//! Keyboard focus is transient and blue. Selection belongs to the underlying
//! document and stays visible when focus moves to another dock. Hover must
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

pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x98, 0x4f);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xff, 0xb4, 0x77);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x86, 0x45, 0x23);
/// Selected rows and active toggles: neutral highlight over the panel.
pub const SELECT: Color32 = Color32::from_rgb(0x41, 0x45, 0x4e);
/// Level 0 — window background and dock gaps.
pub const BG: Color32 = Color32::from_rgb(0x17, 0x18, 0x1a);
/// Level 1 — main panels: Hierarchy, Inspector, Asset Browser, Console.
pub const PANEL: Color32 = Color32::from_rgb(0x23, 0x24, 0x27);
/// Level 2 — panel headers, active tabs, toolbars, section headers.
pub const SURFACE: Color32 = Color32::from_rgb(0x30, 0x31, 0x35);
/// Level 3 — recessed inputs, DragValues, search bars, unchecked checkboxes.
pub const INPUT_BG: Color32 = Color32::from_rgb(0x19, 0x1a, 0x1c);
/// Elevated buttons and hovered rows.
pub const RAISED: Color32 = Color32::from_rgb(0x41, 0x43, 0x48);
/// Thin borders between panels and sections.
pub const BORDER: Color32 = Color32::from_rgb(0x37, 0x39, 0x3d);
/// Border for recessed text/number inputs.
pub const INPUT_BORDER: Color32 = Color32::from_rgb(0x34, 0x35, 0x39);
/// High-contrast border for unchecked checkboxes and toggles.
pub const CHECKBOX_BORDER: Color32 = Color32::from_rgb(0x48, 0x4a, 0x4f);
pub const TEXT: Color32 = Color32::from_rgb(0xe9, 0xe9, 0xeb);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0xbc, 0xbe, 0xc4);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0xa0, 0xa2, 0xaa);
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
    Color32::from_rgb(0xff, 0x80, 0x80),
    Color32::from_rgb(0x73, 0xdc, 0x98),
    Color32::from_rgb(0x7d, 0xb5, 0xff),
    Color32::from_rgb(0x9a, 0xa1, 0xae),
];

/// Corner radius of buttons and inputs.
pub const RADIUS: u8 = 3;
pub const CONTROL_HEIGHT: f32 = 24.0;

/// Stable symbols shared by command entries, objects and tools. Custom-painted rows use
/// Spark paths; the same identifiers in text-only widgets have an embedded Phosphor fallback.
pub mod icon {
    use egui_phosphor::regular as p;

    pub const RUN: &str = p::PLAY;
    pub const STOP: &str = p::STOP;
    pub const PAUSE: &str = p::PAUSE;
    pub const STEP: &str = p::SKIP_FORWARD;
    pub const FIRST_FRAME: &str = p::FILM_STRIP;
    pub const BREAKPOINT: &str = p::RECORD;
    pub const STEP_OVER: &str = p::ARROW_ARC_RIGHT;
    pub const STEP_INTO: &str = p::ARROW_LINE_DOWN;
    pub const STEP_OUT: &str = p::ARROW_LINE_UP;
    pub const GIT: &str = p::GIT_BRANCH;
    pub const PEOPLE: &str = p::USERS_THREE;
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
    pub const CARET_UP: &str = p::CARET_UP;
    pub const EYE: &str = p::EYE;
    pub const EYE_SLASH: &str = p::EYE_SLASH;
    pub const FILE_PLUS: &str = p::FILE_PLUS;
    pub const FOLDER_PLUS: &str = p::FOLDER_PLUS;
    pub const EXTERNAL: &str = p::ARROW_SQUARE_OUT;
    pub const KEYBOARD: &str = p::KEYBOARD;
    pub const LAYOUT: &str = p::LAYOUT;
    pub const ARROW_UP: &str = p::ARROW_UP;
    pub const ARROW_DOWN: &str = p::ARROW_DOWN;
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
    pub const MIRROR: &str = p::FLIP_HORIZONTAL;
    pub const SCALE: &str = p::ARROWS_OUT;
    pub const WORLD: &str = p::GLOBE;
    pub const LOCAL: &str = p::CUBE_FOCUS;
    pub const SNAP: &str = p::MAGNET;
    pub const BRUSH: &str = p::PAINT_BRUSH;
    pub const FILL: &str = p::PAINT_BUCKET;
    pub const PICK: &str = p::EYEDROPPER;
    pub const ERASER: &str = p::ERASER;
    pub const GRID: &str = p::GRID_FOUR;
    pub const TABLE: &str = p::TABLE;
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
    pub const WATER: &str = p::WAVES;
    pub const FOLIAGE: &str = p::PLANT;
    pub const HAIR: &str = p::FEATHER;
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
        "soft_body" => icon::BODY,
        "light" => icon::POINT_LIGHT,
        "camera" => icon::CAMERA,
        "particles" => icon::PARTICLES,
        "animator" => icon::ANIMATOR,
        "script" => icon::SCRIPT,
        "camera_rig" => icon::CAMERA_RIG,
        "decal" => icon::DECAL,
        "reflection_probe" => icon::PROBE,
        "water" => icon::WATER,
        "foliage" => icon::FOLIAGE,
        "hair" => icon::HAIR,
        "terrain" => icon::TERRAIN,
        "destructible" => icon::DESTRUCTIBLE,
        "trail" => icon::TRAIL,
        "spline" => icon::SPLINE,
        "sequence" => icon::FIRST_FRAME,
        "sound" => icon::VOLUME,
        "blocks" | "solid" => icon::CUBE,
        "nav_agent" => icon::NAV_AGENT,
        "nav_obstacle" => icon::NAV_OBSTACLE,
        _ => icon::COMPONENT,
    }
}

/// The color of a component's icon: physics blue, looks orange, logic green.
pub fn component_color(name: &str) -> Color32 {
    match name {
        "transform" => Color32::from_rgb(0xe0, 0x8a, 0x4a),
        "mesh" | "material" | "particles" | "cloth" | "decal" | "reflection_probe" | "water" | "foliage" | "hair" | "terrain" => {
            Color32::from_rgb(0xd8, 0x7a, 0xd0)
        }
        "body" | "body2d" | "soft_body" | "vehicle" | "destructible" | "nav_agent" | "nav_obstacle" => INFO,
        "light" => WARN,
        "camera" | "camera_rig" => Color32::from_rgb(0x4a, 0xc8, 0xc8),
        "animator" | "script" => OK,
        "trail" | "spline" | "sequence" | "sound" => Color32::from_rgb(0x9b, 0x92, 0xf6),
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
        s.spacing.item_spacing = vec2(6.0, 3.0);
        s.spacing.button_padding = vec2(7.0, 2.0);
        s.spacing.interact_size.y = CONTROL_HEIGHT;
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.window_margin = Margin::same(12);
        s.spacing.combo_height = 320.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
        s.interaction.tooltip_delay = 0.35;
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(13.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(13.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(20.0));
        s.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(13.0));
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
    v.faint_bg_color = SURFACE;
    v.code_bg_color = BG;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(4);
    v.window_shadow = egui::epaint::Shadow { offset: [0, 4], blur: 12, spread: 0, color: Color32::from_black_alpha(110) };
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 2], blur: 8, spread: 0, color: Color32::from_black_alpha(100) };
    v.menu_corner_radius = CornerRadius::same(RADIUS);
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

    w.hovered.bg_fill = SURFACE;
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
    egui::Button::new(RichText::from(text.into().text()).color(BG).strong())
        .fill(ACCENT)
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
            painter.hline(rect.shrink(3.).x_range(), rect.bottom() - 1., (2., selected));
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

/// Opaque tool strips stay legible against bright scenes.
pub fn overlay_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(18)))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(3))
        .shadow(egui::epaint::Shadow { offset: [0, 1], blur: 4, spread: 0, color: Color32::from_black_alpha(90) })
}

/// Keep the entire caption clickable, including in narrow settings sheets.
pub fn switch(ui: &mut Ui, value: &mut bool, mixed: bool, caption: &str, name: &str) -> Response {
    let label =
        ui.painter().layout(caption.to_owned(), egui::TextStyle::Body.resolve(ui.style()), TEXT, (ui.available_width() - 40.).max(20.));
    let width = if caption.is_empty() { 32. } else { 40. + label.size().x };
    let (rect, mut hit) = ui.allocate_exact_size(vec2(width, label.size().y.max(22.)), Sense::click());
    if hit.clicked() {
        *value = mixed || !*value;
        hit.mark_changed();
    }
    hit.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *value, name));
    let center = rect.left_center() + vec2(16., 0.);
    let track = egui::Rect::from_center_size(center, vec2(30., 16.));
    let active = *value && !mixed;
    let tint = if active { ACCENT } else { RAISED };
    let paint = ui.painter();
    paint.rect_filled(track, 8., tint);
    let dot = if active { INPUT_BG } else { TEXT };
    if mixed {
        paint.rect_filled(egui::Rect::from_center_size(center, vec2(10., 2.)), 1., dot);
    } else {
        paint.circle_filled(center + vec2(if active { 7. } else { -7. }, 0.), 5.5, dot);
    }
    if hit.hovered() || hit.has_focus() {
        paint.rect_stroke(
            track.expand(1.5),
            10.,
            Stroke::new(1., if hit.has_focus() { ACCENT } else { TEXT_DIM }),
            egui::StrokeKind::Outside,
        );
    }
    if !caption.is_empty() {
        paint.galley(rect.left_center() + vec2(40., -label.size().y * 0.5), label, TEXT);
    }
    hit
}

pub fn setting_switch(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    switch(ui, value, false, label, label)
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
/// Align captions and key hints in both context menus and the application menu.
pub fn menu_action(ui: &mut Ui, glyph: &str, label: &str, shortcut: &str, enabled: bool) -> Response {
    ui.set_min_width((ui.ctx().content_rect().width() - 32.).clamp(110., 210.));
    let caption = RichText::new(format!("{glyph}   {label}"));
    let caption = if glyph == icon::TRASH { caption.color(ERROR) } else { caption };
    ui.add_enabled(enabled, egui::Button::new(caption).shortcut_text(shortcut).min_size(vec2(0., 25.)))
}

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
        Token::Keyword => Color32::from_rgb(0xf3, 0xa2, 0x77),
        Token::Builtin => Color32::from_rgb(0x6a, 0xb4, 0xff),
        Token::Function => Color32::from_rgb(0x8b, 0xcb, 0xd7),
        Token::Number => Color32::from_rgb(0xd0, 0xa8, 0xff),
        Token::String => Color32::from_rgb(0xac, 0xce, 0x90),
        Token::Comment => Color32::from_rgb(0x96, 0x9d, 0x96),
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
    COLORS[h as usize % COLORS.len()].lerp_to_gamma(SURFACE, 0.65)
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

/// A full-width section label for settings and tools.
/// Keep the disclosure state local to the inspected component and language-independent.
pub fn property_group(ui: &mut Ui, key: impl std::hash::Hash + std::fmt::Debug, title: &str, searching: bool) -> bool {
    let id = ui.make_persistent_id(("property-group", key));
    let mut closed = !searching && ui.data(|d| d.get_temp::<bool>(id).unwrap_or_default());
    let (r, hit) = ui.allocate_exact_size(vec2(ui.available_width().max(1.), 23.), if searching { Sense::hover() } else { Sense::click() });
    if hit.clicked() && !searching {
        closed = !closed;
        ui.data_mut(|d| d.insert_temp(id, closed));
    }
    let paint = ui.painter_at(r);
    paint.rect_filled(r, 3., if hit.hovered() && !searching { RAISED } else { INPUT_BG });
    symbol(
        &paint,
        r.left_center() + vec2(11., 0.),
        if searching {
            icon::SEARCH
        } else if closed {
            icon::CARET_RIGHT
        } else {
            icon::CARET_DOWN
        },
        12.,
        TEXT_DIM,
    );
    paint.text(
        r.left_center() + vec2(23., 0.),
        egui::Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.5),
        if closed { TEXT_DIM } else { TEXT },
    );
    if hit.has_focus() {
        focus_ring(ui, r);
    }
    hit.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, !searching, !closed, title));
    hit.on_hover_text(title);
    !closed
}

pub fn subsection(ui: &mut Ui, label: &str) {
    let (row, hit) = ui.allocate_exact_size(vec2(ui.available_width().max(1.), 20.), Sense::hover());
    let p = ui.painter_at(row);
    let bounds = p.text(row.left_center(), egui::Align2::LEFT_CENTER, label, FontId::proportional(12.), TEXT_FAINT);
    if bounds.right() + 12. < row.right() {
        p.hline(bounds.right() + 9. ..=row.right(), row.center().y, (1., BORDER));
    }
    hit.on_hover_text(label);
}

pub fn section_bar(ui: &mut Ui, glyph: &str, label: &str) {
    panel_header(ui, glyph, label, "", TEXT_DIM);
}

/// A fixed trailing measurement leaves the full heading available on hover.
pub fn panel_header(ui: &mut Ui, glyph: &str, label: &str, detail: &str, tint: Color32) {
    let (rect, hit) = ui.allocate_exact_size(vec2(ui.available_width(), 26.), Sense::hover());
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, 0., SURFACE);
    symbol(&paint, rect.left_center() + vec2(14., 0.), glyph, 15., tint);
    let mut end = rect.right() - 6.;
    if !detail.is_empty() && rect.width() > 154. {
        let data = paint.layout_no_wrap(detail.to_owned(), FontId::monospace(11.5), TEXT_DIM);
        if data.size().x < rect.width() * 0.48 {
            end -= data.size().x;
            paint.galley(egui::pos2(end, rect.center().y - data.size().y * 0.5), data, TEXT_DIM);
            end -= 9.;
        }
    }
    let mut job = egui::text::LayoutJob::simple(label.to_owned(), FontId::proportional(13.), TEXT, (end - rect.left() - 28.).max(1.));
    job.wrap.max_rows = 1;
    let title = paint.layout_job(job);
    paint.galley(rect.left_center() + vec2(28., -title.size().y * 0.5), title, TEXT);
    hit.on_hover_text(if detail.is_empty() { label.to_owned() } else { format!("{label}  ·  {detail}") });
}

/// Compact empty state that also fits a shallow bottom dock.
pub fn empty_state(ui: &mut Ui, glyph: &str, text: &str) {
    let room = ui.available_height();
    let width = ui.available_width();
    let color = match glyph {
        icon::CHECK => OK,
        icon::PROFILER => ASSISTANT,
        icon::VIEWPORT | icon::LIVE => INFO,
        _ => TEXT_DIM,
    };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout(text.to_owned(), font, TEXT_DIM, (width - 48.).clamp(20., 520.));
    let height = (galley.size().y + 8.).max(32.);
    ui.add_space(((room - height) * 0.4).clamp(0., 64.));
    let (area, hit) = ui.allocate_exact_size(vec2(width.max(1.), height), Sense::hover());
    let paint = ui.painter_at(area);
    let x = area.center().x - (galley.size().x + 40.) * 0.5;
    let mid = egui::pos2(x + 14., area.center().y);
    paint.circle_filled(mid, 14., color.gamma_multiply(0.10));
    symbol(&paint, mid, glyph, 17., color);
    paint.galley(egui::pos2(x + 40., area.center().y - galley.size().y * 0.5), galley, TEXT_DIM);
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), text));
}

/// Align form controls on one baseline. Narrow dialogs stack the caption.
pub fn form_row(ui: &mut Ui, label: &str, field: impl FnOnce(&mut Ui)) {
    ui.push_id(label, |ui| {
        let width = ui.available_width();
        let cell = (width * 0.34).clamp(124., 188.);
        let text = RichText::new(label).color(TEXT_DIM);
        if width - cell < 238. {
            ui.label(text);
            ui.horizontal_wrapped(field);
        } else {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(vec2(cell, CONTROL_HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_width(cell);
                    ui.add(egui::Label::new(text).wrap());
                });
                ui.horizontal_wrapped(field);
            });
        }
    });
}

/// A value and its unit remain together when a toolbar wraps.
pub fn readout(ui: &mut Ui, label: &str, value: String, ink: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.;
        ui.label(RichText::new(label).small().color(TEXT_DIM));
        ui.label(RichText::new(value).monospace().color(ink));
    });
}

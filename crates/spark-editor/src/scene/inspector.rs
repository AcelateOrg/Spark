//! The Inspector panel: the properties of the selected nodes, or of the scene environment when nothing is selected.
//!
//! Nothing here knows the components by heart: the sections and their widgets are generated from the component
//! registry (`engine::registry::registry()`) and the reflected field metadata (`spark_reflect`), so a field added to
//! a component shows up here without touching the editor. A few sections are special on purpose:
//!
//! - `mesh`: the registry view of a mesh is a runtime handle (read-only), so the panel edits the *recipe*
//!   ([`MeshSource`]) and commits it once per interaction (a drag must not build a mesh per pixel).
//! - `script`: its props are free-form (the script declares them), so they get an editor by the kind of their value.
//! - `body`: the collider list is edited as one field, including changes to the reflected fields of each part.
//!
//! Widgets do not touch the document: they collect [`Edit`]s, which the panel applies as commands afterwards. That
//! keeps the widget code independent of the target (a node, the environment, the pending mesh recipe) and all the
//! value logic in free functions that are tested without a window.

use std::collections::HashSet;

use eframe::egui::{self, Align, Layout, RichText};
use engine::doc::Environment;
use engine::registry::{ComponentInfo, registry};
use engine::{ColliderPart, MeshSource, NodeId};
use spark_reflect::{EnumInfo, FieldFlags, FieldInfo, FieldType, Reflect, ReflectEnum, ReflectField, TypeInfo, Unit, Value, VariantInfo};

use super::SceneEvent;
use super::document::SceneDocument;
use crate::i18n::{t, tf};
use crate::theme;

mod explain;
pub(crate) mod material;
mod physics;
mod picker;
mod property;
mod terrain;

pub use terrain::TerrainTarget;

/// Width of the label column: a share of the panel, within limits.
fn label_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * 0.38).clamp(78.0, 150.0)
}

/// Ranges in the registry use `f32::MAX` / `f32::MIN` for "no bound"; anything this large is treated as unbounded
/// so the widget does not show or clamp to a 39-digit number.
const UNBOUNDED: f64 = 1.0e30;

/// Mesh recipes the inspector can edit (`asset`, `runtime` and `triangles` are shown read-only).
pub const MESH_PRIMITIVES: [&str; 6] = ["cube", "box", "sphere", "cylinder", "plane", "quad"];

// ---------------------------------------------------------------------------------------------------------
// Pure parts: paths, tags, colors, units, defaults

/// `("body", "mass")` -> `"body.mass"`; an empty prefix gives the bare name (environment fields, variant fields).
pub fn join_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_string() } else { format!("{prefix}.{name}") }
}

/// Splits the comma separated tags field: trimmed, empty entries dropped, duplicates removed (first one stays).
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if !out.iter().any(|x| x == tag) {
            out.push(tag.to_string());
        }
    }
    out
}

/// The `tags` value as the text of the tags field.
pub fn tags_text(v: &Value) -> String {
    match v {
        Value::List(items) => {
            items.iter().filter_map(|i| if let Value::Str(s) = i { Some(s.as_str()) } else { None }).collect::<Vec<_>>().join(", ")
        }
        _ => String::new(),
    }
}

/// Tags as the value the `tags` path takes.
pub fn tags_value(tags: &[String]) -> Value {
    Value::List(tags.iter().map(|s| Value::Str(s.clone())).collect())
}

/// Engine colors are sRGB floats 0..1; the color button works on bytes. Values outside 0..1 are clamped.
pub fn color_to_u8(c: [f32; 4]) -> [u8; 4] {
    c.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub fn color_from_u8(c: [u8; 4]) -> [f32; 4] {
    c.map(|x| f32::from(x) / 255.0)
}

/// What a number widget needs to know about its field (also built without a `FieldInfo` for script props).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Meta {
    pub range: Option<(f64, f64)>,
    pub step: Option<f64>,
    pub unit: Option<Unit>,
    pub read_only: bool,
}

impl Meta {
    pub const PLAIN: Meta = Meta { range: None, step: None, unit: None, read_only: false };

    pub fn of(f: &FieldInfo, parent_read_only: bool) -> Meta {
        Meta { range: f.range, step: f.step, unit: f.unit, read_only: parent_read_only || f.flags.contains(FieldFlags::READ_ONLY) }
    }

    /// Stored in radians, shown in degrees.
    fn in_degrees(&self) -> bool {
        self.unit == Some(Unit::Radians)
    }
}

/// Normalizes `-0.0` and sub-micro float noise to positive `0.0` so widgets never display `"-0.0"`.
pub fn sanitize_zero(x: f64) -> f64 {
    if x.abs() < 1.0e-6 { 0.0 } else { x }
}

/// Stored value -> the number the widget shows (radians become degrees, rounded so 45 degrees reads `45`).
pub fn to_shown(meta: &Meta, x: f64) -> f64 {
    let v = if meta.in_degrees() { (x.to_degrees() * 1.0e4).round() / 1.0e4 } else { x };
    sanitize_zero(v)
}

/// The number typed into the widget -> the stored value.
pub fn from_shown(meta: &Meta, x: f64) -> f64 {
    let v = sanitize_zero(x);
    if meta.in_degrees() { v.to_radians() } else { v }
}

/// The widget's range in shown units; "no bound" sentinels become infinities.
pub fn shown_range(meta: &Meta) -> (f64, f64) {
    let Some((min, max)) = meta.range else { return (f64::NEG_INFINITY, f64::INFINITY) };
    let lo = if min <= -UNBOUNDED { f64::NEG_INFINITY } else { to_shown(meta, min) };
    let hi = if max >= UNBOUNDED { f64::INFINITY } else { to_shown(meta, max) };
    (lo, hi)
}

/// Drag speed in shown units per pixel: the field's own step, else a default by the kind of number.
pub fn drag_speed(is_int: bool, meta: &Meta) -> f64 {
    if let Some(step) = meta.step {
        return if meta.in_degrees() { step.to_degrees() } else { step };
    }
    if is_int {
        return 0.1;
    }
    match meta.unit {
        Some(Unit::Radians | Unit::Degrees) => 0.5,
        _ => match shown_range(meta) {
            // A 0..1 style factor needs finer steps than a distance.
            (lo, hi) if hi - lo <= 1.0 => 0.005,
            _ => 0.02,
        },
    }
}

/// The text after the number (`" m"`, `" kg"`); radians are shown in degrees.
pub fn unit_suffix(meta: &Meta) -> String {
    match meta.unit {
        None => String::new(),
        Some(Unit::Radians) => format!(" {}", Unit::Degrees.symbol()),
        Some(u) => format!(" {}", u.symbol()),
    }
}

fn clamp_to(meta: &Meta, x: f64) -> f64 {
    match meta.range {
        Some((min, max)) => x.clamp(min, max),
        None => x,
    }
}

/// True when no variant of the enum carries data (a plain choice, written as `Value::unit`).
pub fn is_unit_enum(info: &EnumInfo) -> bool {
    info.variants.iter().all(|v| v.fields.is_empty())
}

/// A variant with every field at its default: what switching the variant combo writes.
pub fn variant_default(info: &EnumInfo, variant: &str) -> Option<Value> {
    let v = info.variant(variant)?;
    Some(Value::Enum { variant: v.name.to_string(), fields: v.fields.iter().map(|f| (f.name.to_string(), (f.default)())).collect() })
}

/// A struct with every saved field at its default (runtime handles are left for the decoder to fill).
pub fn struct_default(info: &TypeInfo) -> Value {
    Value::Map(
        info.fields.iter().filter(|f| !f.flags.contains(FieldFlags::TRANSIENT)).map(|f| (f.name.to_string(), (f.default)())).collect(),
    )
}

/// The value an `Option` field takes when its "set" checkbox is turned on (the field default is `None`, so the
/// inner type decides): 1 for numbers (a mass of 1 kg, a tile of 1 m; clamped into the range), white, the first
/// enum variant, a struct of defaults.
pub fn default_value(ty: &FieldType, meta: &Meta) -> Value {
    match ty {
        FieldType::Bool => Value::Bool(false),
        FieldType::Int => Value::Int(clamp_to(meta, 1.0).round() as i64),
        FieldType::Float => Value::Float(clamp_to(meta, 1.0)),
        FieldType::Str => Value::Str(String::new()),
        FieldType::Vec2 => Value::Vec2([0.0; 2]),
        FieldType::Vec3 => Value::Vec3([0.0; 3]),
        FieldType::Vec4 => Value::Vec4([0.0; 4]),
        FieldType::Color => Value::Color([1.0; 4]),
        FieldType::Enum(info) => {
            let info = info();
            info.variants.first().and_then(|v| variant_default(info, v.name)).unwrap_or(Value::None)
        }
        FieldType::Struct(info) => struct_default(info()),
        FieldType::Option(inner) => default_value(inner, meta),
        FieldType::List(_) => Value::List(Vec::new()),
        FieldType::NodeRef => Value::NodeRef(String::new()),
        FieldType::Asset(_) => Value::Asset(String::new()),
    }
}

/// The editor for a free-form value (a script prop): by the kind of the value it holds now.
pub fn prop_type(v: &Value) -> Option<FieldType> {
    Some(match v {
        Value::Bool(_) => FieldType::Bool,
        Value::Int(_) => FieldType::Int,
        Value::Float(_) => FieldType::Float,
        Value::Str(_) => FieldType::Str,
        Value::Vec3(_) => FieldType::Vec3,
        Value::Color(_) => FieldType::Color,
        _ => return None,
    })
}

/// Short read-only text of a value the inspector has no editor for.
pub fn value_text(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Str(s) | Value::NodeRef(s) | Value::Asset(s) => s.clone(),
        Value::Vec2(a) => format!("{a:?}"),
        Value::Vec3(a) => format!("{a:?}"),
        Value::Vec4(a) | Value::Color(a) => format!("{a:?}"),
        Value::Enum { variant, .. } => variant.clone(),
        Value::List(items) => format!("[{}]", items.len()),
        Value::Map(pairs) => format!("{{{}}}", pairs.len()),
        Value::None => "-".to_string(),
    }
}

/// Writes a field of an enum value in place (the pending mesh recipe). False when `v` has no such field.
pub fn set_variant_field(v: &mut Value, name: &str, value: Value) -> bool {
    let Value::Enum { fields, .. } = v else { return false };
    match fields.iter_mut().find(|(k, _)| k == name) {
        Some(slot) => {
            slot.1 = value;
            true
        }
        None => false,
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

fn variant_of(v: &Value) -> &str {
    match v {
        Value::Enum { variant, .. } => variant,
        Value::Str(s) => s,
        _ => "",
    }
}

// ---------------------------------------------------------------------------------------------------------
// Widgets: they draw a value and collect edits

/// One change a widget asks for.
#[derive(Clone, Debug, PartialEq)]
struct Edit {
    path: String,
    value: Value,
    /// Part of a drag / of typing: stays in the open undo step.
    continuous: bool,
    /// Only this axis of a vector changed (`value` is the primary node's whole vector).
    axis: Option<(usize, f32)>,
}

/// A text field being typed into: `(key, text)`. Text fields commit when they lose focus, so the text lives here
/// (not in the document) while the field has focus.
type TextBuffer = Option<(String, String)>;

/// Environment and mesh recipes use the same unprefixed field keys. The scope is
/// for presentation only: never translate IDs, property paths or values.
enum FieldOwner {
    Component,
    Environment,
    Mesh,
}

/// What the widgets of one section share.
struct Cx<'a> {
    edits: Vec<Edit>,
    owner: FieldOwner,
    /// A drag stopped or a field lost focus: the undo step is complete.
    end: bool,
    text: &'a mut TextBuffer,
    /// A color button changed a value: the step ends when the mouse button is released (the picker popup gives no
    /// "drag stopped" of its own).
    color_dirty: &'a mut bool,
    /// Mixed values across the selection: the property path or a specific vector axis.
    mixed: HashSet<String>,
    link_scale: bool,
    /// Widest formatted axis in this Transform, shared by all three rows.
    transform_axis: f32,
    menu: Option<property::Menu>,
}

impl<'a> Cx<'a> {
    fn new(text: &'a mut TextBuffer, color_dirty: &'a mut bool) -> Self {
        Self {
            edits: Vec::new(),
            owner: FieldOwner::Component,
            end: false,
            text,
            color_dirty,
            mixed: HashSet::new(),
            link_scale: false,
            transform_axis: 0.,
            menu: None,
        }
    }

    fn push(&mut self, path: &str, value: Value, continuous: bool) {
        self.edits.push(Edit { path: path.to_string(), value, continuous, axis: None });
    }

    fn finish(self) -> (Vec<Edit>, bool) {
        (self.edits, self.end)
    }
}

/// Adds the paths of the properties that differ between two values of the same type (`path`, `path#axis`).
fn mixed_values(path: &str, a: &Value, b: &Value, out: &mut HashSet<String>) {
    let axes = |x: &[f32], y: &[f32], out: &mut HashSet<String>| {
        for i in 0..x.len().min(y.len()) {
            // What the inspector shows has 4 decimals; a rotation read back as angles carries float noise.
            if (x[i] - y[i]).abs() > 5e-5 {
                out.insert(format!("{path}#{i}"));
            }
        }
    };
    match (a, b) {
        (Value::Vec2(x), Value::Vec2(y)) => axes(x, y, out),
        (Value::Vec3(x), Value::Vec3(y)) => axes(x, y, out),
        (Value::Vec4(x), Value::Vec4(y)) => axes(x, y, out),
        (Value::Int(_) | Value::Float(_), Value::Int(_) | Value::Float(_)) if as_f64(a) != as_f64(b) => {
            out.insert(path.to_string());
        }
        (Value::Bool(x), Value::Bool(y)) if x != y => {
            out.insert(path.to_owned());
        }
        (Value::Color(x), Value::Color(y)) if x != y => {
            out.insert(path.to_owned());
        }
        (Value::Str(x), Value::Str(y)) if x != y => {
            out.insert(path.to_owned());
        }
        (Value::Enum { variant, .. }, Value::Enum { variant: other, .. }) if variant != other => {
            out.insert(path.to_owned());
        }
        (Value::Map(x), Value::Map(_)) => {
            for (k, v) in x {
                if let Some(w) = b.field(k) {
                    mixed_values(&join_path(path, k), v, w, out);
                }
            }
        }
        (Value::Enum { variant, fields }, Value::Enum { variant: other, .. }) if variant == other => {
            for (k, v) in fields {
                if let Some(w) = b.field(k) {
                    mixed_values(&join_path(path, k), v, w, out);
                }
            }
        }
        _ => {}
    }
}

/// A label in the left column (the field name as words, the raw name and the doc in its tooltip), then the widgets.
fn row(ui: &mut egui::Ui, label: &str, doc: &str, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    ui.horizontal(|ui| {
        // Longer localized physics captions (in particular CCD) should
        // not stay truncated when the dock has room for the entire name.
        let width = if doc.starts_with("body.") || doc.starts_with("body2d.") {
            (ui.available_width() * 0.43).clamp(78., 220.)
        } else {
            label_width(ui)
        };
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, ui.spacing().interact_size.y), egui::Sense::hover());
        // `place` paints into the reserved cell without moving the cursor a
        // second time according to the width of each translated label.
        let shown = theme::pretty(label);
        let response = ui.place(rect, egui::Label::new(RichText::new(&shown).color(theme::TEXT_DIM)).halign(Align::Min).truncate());
        let tip = match (doc.is_empty(), shown == label) {
            (true, true) => String::new(),
            (true, false) => label.to_string(),
            (false, _) => format!("{label}\n\n{doc}"),
        };
        if !tip.is_empty() {
            response.on_hover_text(tip);
        }
        add(ui)
    })
    .response
}

/// A single-line text field that reports its text once, when it loses focus with a changed text.
fn text_field(ui: &mut egui::Ui, buffer: &mut TextBuffer, key: &str, current: &str, enabled: bool, width: f32) -> Option<String> {
    let mut text = match buffer {
        Some((k, text)) if k == key => text.clone(),
        _ => current.to_string(),
    };
    let edit = egui::TextEdit::singleline(&mut text).id(ui.make_persistent_id(("inspector-text", key))).desired_width(width);
    let response = ui.add_enabled(enabled, edit);
    if response.has_focus() {
        *buffer = Some((key.to_string(), text.clone()));
    } else if buffer.as_ref().is_some_and(|(k, _)| k == key) {
        *buffer = None;
    }
    let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
    (response.lost_focus() && !cancelled && text != current).then_some(text)
}

/// A drag value in shown units. Returns the new stored value and whether the change is part of a drag / typing.
#[allow(clippy::too_many_arguments)] // one widget, every argument is a property of it
fn number(
    ui: &mut egui::Ui,
    cx: &mut Cx,
    meta: &Meta,
    key: &str,
    is_int: bool,
    x: f64,
    prefix: &'static str,
    suffix: bool,
) -> Option<(f64, bool)> {
    let mut shown = to_shown(meta, x);
    let (min, max) = shown_range(meta);
    // A changed text buffer is not necessarily a number. In particular,
    // typing a minus into a mixed field must not copy the primary value to
    // every other object. Only a parsed, committed value can unify the group.
    let mixed = cx.mixed.contains(key);
    let mut accepted = false;
    let mut drag = egui::DragValue::from_get_set(|value| {
        if let Some(value) = value.filter(|x| x.is_finite()) {
            shown = value;
            accepted = true;
        }
        shown
    })
    .speed(drag_speed(is_int, meta))
    .range(min..=max)
    .clamp_existing_to_range(false);
    if mixed {
        drag = drag.custom_formatter(|_, _| "\u{2014}".into()).update_while_editing(false);
    }
    drag = if is_int { drag.fixed_decimals(0) } else { drag.max_decimals(4) };
    if !prefix.is_empty() {
        drag = drag.prefix(prefix);
    }
    if suffix {
        drag = drag.suffix(unit_suffix(meta));
    }
    let original = ui.spacing().interact_size.x;
    if suffix && ui.available_width().is_finite() {
        ui.spacing_mut().interact_size.x = ui.available_width().max(1.);
    }
    let response = ui.add_enabled(!meta.read_only, drag);
    ui.spacing_mut().interact_size.x = original;
    if response.drag_stopped() || response.lost_focus() {
        cx.end = true;
    }
    // Deliberately entering the primary object's current value is also
    // meaningful for a mixed field, even when egui sees no numeric change.
    (!meta.read_only && accepted && (mixed || response.changed()))
        .then(|| (from_shown(meta, shown), response.dragged() || response.has_focus()))
}

const AXIS_LABELS: [&str; 4] = ["X", "Y", "Z", "W"];

/// A transform never contains runtime handles. Copy the three editable fields,
/// not an entire object, and keep a multi-selection paste atomic and undoable.
#[derive(Clone, Debug)]
struct TransformFields([Value; 3]);

impl TransformFields {
    const PATHS: [&'static str; 3] = ["transform.position", "transform.rotation", "transform.scale"];

    fn read(doc: &SceneDocument, id: &NodeId) -> Option<Self> {
        let object = &doc.world.scene[doc.object(id)?];
        let [position, rotation, scale] = Self::PATHS.map(|path| registry().get_prop(object, path));
        Some(Self([position.ok()?, rotation.ok()?, scale.ok()?]))
    }

    fn reset() -> Self {
        Self([Value::Vec3([0.0; 3]), Value::Vec3([0.0; 3]), Value::Vec3([1.0; 3])])
    }

    fn apply(&self, doc: &mut SceneDocument, selection: &[NodeId]) -> Result<(), String> {
        let mut edits = Vec::new();
        for node in selection {
            let previous = Self::read(doc, node).ok_or_else(|| t("shell.missing").to_owned())?;
            for ((path, value), old) in Self::PATHS.into_iter().zip(&self.0).zip(previous.0) {
                if old != *value {
                    edits.push(engine::Command::SetProperty { node: node.clone(), path: path.into(), value: value.clone() });
                }
            }
        }
        if !edits.is_empty() {
            doc.apply(engine::Command::Batch(edits))?;
        }
        Ok(())
    }
}

/// Preserve non-uniform proportions. A zero denominator has no unique ratio:
/// the per-axis editor remains usable until the zero axis has been repaired.
fn linked_scale<const N: usize>(values: [f32; N], i: usize, edited: f32) -> Option<[f32; N]> {
    if values[i].abs() < f32::EPSILON || edited.abs() < f32::EPSILON {
        return None;
    }
    let factor = edited / values[i];
    let mut result = values.map(|v| v * factor);
    result[i] = edited;
    result.iter().all(|v| v.is_finite()).then_some(result)
}

fn axis_min(ui: &egui::Ui, meta: &Meta, values: &[f32], badge: f32, padding: f32) -> f32 {
    let font = ui.style().drag_value_text_style.resolve(ui.style());
    values
        .iter()
        .map(|value| {
            let text = ui.style().number_formatter.format(to_shown(meta, f64::from(*value)), 4..=4);
            let width = ui.painter().layout_no_wrap(text, font.clone(), egui::Color32::WHITE).size().x;
            badge + 2.0 * padding + width + 2.0
        })
        .fold(60.0, f32::max)
}

/// Keep complete axis controls together on a narrow dock. The axis index is independent of its row.
fn vector<const N: usize>(ui: &mut egui::Ui, cx: &mut Cx, meta: &Meta, path: &str, a: [f32; N], wrap: fn([f32; N]) -> Value) {
    let available = ui.available_width();
    let compact = available < 280.0;
    let gap = if compact { 3.0 } else { ui.spacing().item_spacing.x };
    // Reserve the button's full height before drawing the first badge. A DragValue taller
    // than interact_size would otherwise grow the row after X and shift the remaining axes.
    let style = ui.style().drag_value_text_style.clone();
    let row_h = ui.spacing().interact_size.y.max(ui.text_style_height(&style) + 2.0 * ui.spacing().button_padding.y).ceil();
    let badge_w = if compact { 15.0 } else { 17.0 };
    let padding = if compact { 2.0 } else { ui.spacing().button_padding.x };
    // Measure the actual DragValue style at its maximum precision. A monospace estimate
    // wraps even ordinary negative directions with the editor's proportional buttons.
    let min_axis = axis_min(ui, meta, &a, badge_w, padding).max(cx.transform_axis);
    let linked = path == "transform.scale" && cx.link_scale;
    let columns = ((available + gap) / (min_axis + gap)).floor().clamp(1.0, N as f32) as usize;
    let width = ((available + gap) / columns as f32 - gap).max(badge_w + 1.0).floor();
    ui.vertical(|ui| {
        for start in (0..N).step_by(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.spacing_mut().button_padding.x = padding;
                for i in start..(start + columns).min(N) {
                    let picked = ui
                        .allocate_ui_with_layout(egui::vec2(width, row_h), Layout::left_to_right(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let can_reset = !meta.read_only
                                && matches!(path, "transform.position" | "transform.rotation" | "transform.scale" | "material.tiling");
                            let (badge, hit) = ui.allocate_exact_size(
                                egui::vec2(badge_w, row_h - 2.0),
                                if can_reset { egui::Sense::click() } else { egui::Sense::hover() },
                            );
                            if can_reset {
                                let reset = if matches!(path, "transform.scale" | "material.tiling") { 1.0 } else { 0.0 };
                                let mut apply = hit.double_clicked();
                                hit.context_menu(|ui| {
                                    if ui.button(t("shell.reset_axis")).clicked() {
                                        apply = true;
                                        ui.close();
                                    }
                                    if ui.button(t("inspect_ui.copy_property")).clicked() {
                                        ui.ctx().copy_text(format!("{path}.{}", AXIS_LABELS[i].to_lowercase()));
                                        ui.close();
                                    }
                                });
                                if apply && (a[i] != reset || cx.mixed.contains(&format!("{path}#{i}"))) {
                                    let mut out = a;
                                    out[i] = reset;
                                    cx.edits.push(Edit {
                                        path: path.to_string(),
                                        value: wrap(out),
                                        continuous: false,
                                        axis: Some((i, reset)),
                                    });
                                }
                                hit.on_hover_text(t("shell.axis_hint")).on_hover_cursor(egui::CursorIcon::PointingHand);
                            }
                            let cr = egui::CornerRadius { nw: theme::RADIUS, sw: theme::RADIUS, ne: 0, se: 0 };
                            ui.painter().rect_filled(badge, cr, theme::AXES[i]);
                            // Center the visible ink, not the font box: at fractional zoom the
                            // glyphs can have different ascenders after pixel snapping.
                            let ink = ui.painter().layout_no_wrap(
                                if path == "material.tiling" && i < 2 { ["U", "V"][i].to_owned() } else { AXIS_LABELS[i].to_owned() },
                                egui::FontId::proportional(12.),
                                theme::AXIS_INK,
                            );
                            let origin = badge.center() - ink.mesh_bounds.center().to_vec2();
                            ui.painter().galley(origin, ink, theme::AXIS_INK);
                            ui.spacing_mut().interact_size.x = ui.available_width().max(1.0);
                            number(ui, cx, meta, &format!("{path}#{i}"), false, f64::from(a[i]), "", false)
                        })
                        .inner;
                    if let Some((x, continuous)) = picked {
                        let mut out = a;
                        let clean = sanitize_zero(x) as f32;
                        out[i] = clean;
                        if linked {
                            if let Some(scale) = linked_scale(a, i, clean) {
                                cx.push(path, wrap(scale), continuous);
                            }
                        } else {
                            cx.edits.push(Edit { path: path.to_string(), value: wrap(out), continuous, axis: Some((i, clean)) });
                        }
                    }
                }
            });
        }
    });
}

fn variant_caption<'a>(salt: &str, name: &'a str) -> &'a str {
    if salt.starts_with("body.") || salt.starts_with("body2d.") {
        return physics::variant(salt, name).unwrap_or(name);
    }
    if salt != "mesh" {
        return name;
    }
    match name {
        "cube" => t("hierarchy.cube"),
        "box" => t("mesh_ui.box"),
        "plane" => t("hierarchy.plane"),
        "quad" => t("hierarchy.quad"),
        "sphere" => t("hierarchy.sphere"),
        "cylinder" => t("hierarchy.cylinder"),
        "triangles" => t("mesh_ui.triangles"),
        "asset" => t("mesh_ui.asset"),
        "asset_lod" => t("mesh_ui.lod"),
        "runtime" => t("mesh_ui.runtime"),
        _ => name,
    }
}

fn mesh_label(path: &str) -> Option<&'static str> {
    Some(match path {
        "size" => t("mesh_ui.size"),
        "width" => t("mesh_ui.width"),
        "height" => t("mesh_ui.height"),
        "depth" => t("mesh_ui.depth"),
        "radius" => t("mesh_ui.radius"),
        "segments" => t("mesh_ui.segments"),
        "tile" => t("mesh_ui.tile"),
        "cell" => t("mesh_ui.cell"),
        "surface" => t("mesh_ui.surface"),
        "points" => t("mesh_ui.points"),
        "asset" => t("mesh_ui.file"),
        "node" => t("mesh_ui.node"),
        "primitive" => t("mesh_ui.part"),
        "level" => t("mesh_ui.level"),
        _ => return None,
    })
}

fn mesh_matches(source: &MeshSource, term: &str) -> bool {
    let name = source.variant_name();
    name.contains(term)
        || variant_caption("mesh", name).to_lowercase().contains(term)
        || MeshSource::enum_info().variant(name).is_some_and(|v| {
            v.fields.iter().any(|f| f.name.contains(term) || mesh_label(f.name).is_some_and(|label| label.to_lowercase().contains(term)))
        })
}

/// A combo box over variant names. Returns the newly picked one.
fn variant_combo(
    ui: &mut egui::Ui,
    salt: &str,
    current: &str,
    names: impl Iterator<Item = &'static str>,
    enabled: bool,
) -> Option<&'static str> {
    let mut picked = None;
    ui.add_enabled_ui(enabled, |ui| {
        let caption = variant_caption(salt, current);
        let hint = if matches!(salt.split('.').next(), Some("body" | "body2d")) {
            format!("{caption}\n{salt}: {current}")
        } else {
            current.to_owned()
        };
        egui::ComboBox::from_id_salt(("inspector-combo", salt))
            .width(ui.available_width().clamp(36.0, 170.0))
            .selected_text(caption)
            .truncate()
            .show_ui(ui, |ui| {
                for name in names {
                    if ui.selectable_label(name == current, variant_caption(salt, name)).clicked() && name != current {
                        picked = Some(name);
                    }
                }
            })
            .response
            .on_hover_text(&hint)
            .on_disabled_hover_text(hint);
    });
    picked
}

/// Resolve an existing, project-local resource before opening it or mutating the scene.
/// The engine receives a portable relative path, not a canonical host path.
pub(crate) fn checked_file(root: &std::path::Path, relative: &str, extensions: &[&str]) -> Option<String> {
    let relative = relative.trim().replace('\\', "/");
    let path = std::path::Path::new(&relative);
    if relative.contains(':')
        || path.components().any(|c| !matches!(c, std::path::Component::Normal(_)))
        || !path.extension().is_some_and(|ext| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
    {
        return None;
    }
    let file = root.join(path).canonicalize().ok()?;
    (file.starts_with(root.canonicalize().ok()?) && file.is_file()).then_some(relative)
}

fn checked_script(root: &std::path::Path, path: &str) -> Result<String, String> {
    checked_file(root, path, &["luau", "lua"]).ok_or_else(|| t("inspect_ui.bad_script").to_owned())
}

/// Files of the project with one of the extensions, as game paths, sorted (generated and hidden folders left out).
fn project_files(root: &std::path::Path, exts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || matches!(name.as_str(), "dist" | "target" | "screenshots") {
                continue;
            }
            let Ok(kind) = e.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() && depth < 8 {
                dirs.push((p, depth + 1));
            } else if kind.is_file() && p.extension().is_some_and(|x| exts.iter().any(|w| x.eq_ignore_ascii_case(w))) {
                out.push(p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out.sort();
    out
}

/// The widget of a value that fits in one row. Types without an editor yet (lists, node references, assets) and
/// values that do not match their type are shown as text.
fn simple_widget(ui: &mut egui::Ui, cx: &mut Cx, ty: &FieldType, meta: &Meta, path: &str, value: &Value) {
    match (ty, value) {
        (FieldType::Bool, Value::Bool(b)) => {
            let mixed = cx.mixed.contains(path);
            let mut on = !mixed && *b;
            let response = ui.add_enabled(!meta.read_only, egui::Checkbox::without_text(&mut on).indeterminate(mixed));
            if response.changed() {
                cx.push(path, Value::Bool(on), false);
            }
        }
        (FieldType::Int, v) if as_f64(v).is_some() => {
            if let Some((x, continuous)) = number(ui, cx, meta, path, true, as_f64(v).unwrap_or_default(), "", true) {
                cx.push(path, Value::Int(x.round() as i64), continuous);
            }
        }
        (FieldType::Float, v) if as_f64(v).is_some() => {
            if let Some((x, continuous)) = number(ui, cx, meta, path, false, as_f64(v).unwrap_or_default(), "", true) {
                cx.push(path, Value::Float(x), continuous);
            }
        }
        (FieldType::Str, Value::Str(s)) => {
            let display = if cx.mixed.contains(path) { "" } else { s };
            if let Some(text) = text_field(ui, cx.text, path, display, !meta.read_only, f32::INFINITY) {
                cx.push(path, Value::Str(text), false);
            }
        }
        (FieldType::Vec2, Value::Vec2(a)) => vector(ui, cx, meta, path, *a, Value::Vec2),
        (FieldType::Vec3, Value::Vec3(a)) => vector(ui, cx, meta, path, *a, Value::Vec3),
        (FieldType::Vec4, Value::Vec4(a)) => vector(ui, cx, meta, path, *a, Value::Vec4),
        (FieldType::Color, Value::Color(a) | Value::Vec4(a)) => {
            let mut bytes = color_to_u8(*a);
            let response = ui.add_enabled_ui(!meta.read_only, |ui| ui.color_edit_button_srgba_unmultiplied(&mut bytes)).inner;
            if response.changed() {
                cx.push(path, Value::Color(color_from_u8(bytes)), true);
                *cx.color_dirty = true;
            }
        }
        (FieldType::Enum(info), v @ (Value::Enum { .. } | Value::Str(_))) => enum_combo(ui, cx, info(), meta, path, v),
        (_, v) => {
            ui.weak(value_text(v));
        }
    }
}

/// The variant combo of an enum field. Switching writes the new variant with default fields.
fn enum_combo(ui: &mut egui::Ui, cx: &mut Cx, info: &'static EnumInfo, meta: &Meta, path: &str, value: &Value) {
    if let Some(picked) = variant_combo(ui, path, variant_of(value), info.variant_names(), !meta.read_only)
        && !meta.read_only
    {
        let new = if is_unit_enum(info) { Some(Value::unit(picked)) } else { variant_default(info, picked) };
        if let Some(new) = new {
            cx.push(path, new, false);
        }
    }
}

/// True when the type needs more than one row (its own block of fields below the label).
fn has_fields(ty: &FieldType, value: &Value) -> bool {
    match ty {
        FieldType::Struct(_) => matches!(value, Value::Map(_)),
        FieldType::Enum(info) => info().variant(variant_of(value)).is_some_and(|v| !v.fields.is_empty()),
        FieldType::Option(inner) => has_fields(inner, value),
        _ => false,
    }
}

/// The rows below a struct / data enum value.
fn nested_fields(ui: &mut egui::Ui, cx: &mut Cx, ty: &FieldType, meta: &Meta, path: &str, value: &Value) {
    match ty {
        FieldType::Struct(info) => struct_fields(ui, cx, info(), path, value, meta.read_only),
        FieldType::Enum(info) => {
            if let Some(variant) = info().variant(variant_of(value)) {
                variant_fields(ui, cx, variant, path, value, meta.read_only);
            }
        }
        FieldType::Option(inner) => nested_fields(ui, cx, inner, meta, path, value),
        _ => {}
    }
}

/// Localize only the authored transform. Component paths, undo labels and script-defined
/// properties named "position" are separate contracts and must not be rewritten.
fn transform_label(field: &str) -> Option<&'static str> {
    match field {
        "position" => Some(t("inspector.position")),
        "rotation" => Some(t("inspector.rotation")),
        "scale" => Some(t("inspector.scale")),
        _ => None,
    }
}

/// Display-only translations. Keep the reflection path in the tooltip and in every edit.
fn field_label(path: &str, environment: bool) -> Option<&'static str> {
    if !environment {
        if path == "animator.initial" {
            return Some(t("shell.initial_clip"));
        }
        return path
            .strip_prefix("transform.")
            .and_then(transform_label)
            .or_else(|| path.strip_prefix("terrain.").and_then(terrain::label))
            .or_else(|| path.strip_prefix("material.").and_then(material::label))
            .or_else(|| physics::field(path));
    }
    Some(match path {
        "ambient" => t("inspector.env_ambient"),
        "background" => t("inspector.env_background"),
        "sun" => t("inspector.env_sun"),
        "sun.direction" => t("inspector.env_direction"),
        "sun.color" | "fog.color" => t("inspector.env_color"),
        "sun.intensity" => t("inspector.env_intensity"),
        "fog" => t("inspector.env_fog"),
        "fog.near" => t("inspector.env_near"),
        "fog.far" => t("inspector.env_far"),
        "sky" => t("inspector.env_sky"),
        "sky.top" => t("inspector.env_top"),
        "sky.bottom" => t("inspector.env_bottom"),
        "sky.blend" => t("inspector.env_blend"),
        "sky.lighting" => t("inspector.env_lighting"),
        _ => return None,
    })
}

/// A reset restores an identity vector, not a prefab's inherited value. The command is
/// applied to all displayed targets together and is reversible, just like typing the vector.
fn identity(path: &str) -> Option<Value> {
    match path {
        "transform.position" | "transform.rotation" => Some(Value::Vec3([0.0; 3])),
        "transform.scale" => Some(Value::Vec3([1.0; 3])),
        "material.tiling" => Some(Value::Vec2([1.0; 2])),
        _ => None,
    }
}

/// One field: its label row, plus an indented block for structs, data enums and options of them.
fn field_row(ui: &mut egui::Ui, cx: &mut Cx, f: &FieldInfo, read_only: bool, path: &str, value: &Value) {
    let mut meta = Meta::of(f, read_only);
    let translated = match cx.owner {
        FieldOwner::Mesh => {
            if matches!(path, "cell" | "tile") {
                meta.unit = Some(Unit::Meters);
            }
            mesh_label(path)
        }
        FieldOwner::Environment => field_label(path, true),
        FieldOwner::Component => field_label(path, false),
    };
    let (ty, meta) = (&f.ty, &meta);
    let label = translated.unwrap_or(f.name);
    let doc = if matches!(cx.owner, FieldOwner::Mesh) && matches!(path, "cell" | "tile" | "surface") {
        match path {
            "cell" => t("mesh_ui.cell_hint"),
            "tile" => t("mesh_ui.tile_hint"),
            _ => t("mesh_ui.surface_hint"),
        }
    } else if path == "material.tiling" {
        t("inspect_ui.axis_uv")
    } else if translated.is_some() || f.doc.contains("ADR ") || f.doc.contains('[') || f.doc.contains('`') || f.doc.contains("::") {
        path
    } else {
        f.doc
    };
    if cx.mixed.contains(path) && !matches!(ty, FieldType::Bool | FieldType::Float | FieldType::Int) {
        ui.label(RichText::new(t("inspect_ui.mixed")).small().color(theme::WARN));
    }
    // At 150% editor zoom a label beside Position can leave room for only one axis per row.
    // Give the vector the whole card width first; large values still wrap as complete controls.
    let axes = match ty {
        FieldType::Vec2 => 2,
        FieldType::Vec3 => 3,
        FieldType::Vec4 => 4,
        _ => 0,
    };
    let reset = identity(path);
    if axes > 0 && (reset.is_some() || ui.available_width() - label_width(ui) < 80.0 * axes as f32) {
        ui.push_id(("inspector-vector", path), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(3.0, 2.0);
            ui.spacing_mut().button_padding.x = 3.0;
            let hint = if doc.is_empty() {
                f.name.to_string()
            } else if translated.is_some() {
                doc.to_string()
            } else {
                format!("{}\n\n{doc}", f.name)
            };
            let caption = match path {
                "transform.position" => format!("{} · {}", label, t("inspect_ui.metres")),
                "transform.rotation" => format!("{label} · °"),
                _ => theme::pretty(label),
            };
            // horizontal() reserves the parent's interaction height *before* entering
            // its closure. Keep all three Transform vectors in a short dock by
            // tightening only the caption and its gap, not the draggable fields.
            let field_height = ui.spacing().interact_size.y;
            let mixed = (0..axes).any(|axis| cx.mixed.contains(&format!("{path}#{axis}")));
            let changed = reset.as_ref().is_some_and(|default| default != value || mixed);
            let tint = if changed { theme::TEXT } else { theme::TEXT_DIM };
            let short = path.starts_with("transform.") && ui.clip_rect().height() < 240.0;
            let variable = path == "transform.scale" && !meta.read_only;
            let can_link = variable && !mixed && matches!(value,Value::Vec3(a) if a.iter().all(|v|v.abs()>=f32::EPSILON));
            let lock_id = ui.make_persistent_id("scale-proportions");
            let mut linked = can_link && ui.data(|d| d.get_temp::<bool>(lock_id).unwrap_or_default());
            let saved = linked;
            let mut clear = false;
            let toggle = |ui: &mut egui::Ui, linked: &mut bool| {
                ui.add_enabled_ui(can_link, |ui| {
                    let glyph = if *linked { theme::icon::LOCK } else { theme::icon::LOCK_OPEN };
                    if theme::icon_button_sized(ui, glyph, *linked, if can_link { t("shell.link") } else { t("shell.no_link") }, 18.0)
                        .clicked()
                    {
                        *linked = !*linked;
                    }
                });
            };
            let tip =
                if matches!(path, "transform.scale" | "material.tiling") { t("inspect_ui.reset_one") } else { t("inspect_ui.reset_zero") };
            // Align X under X and the reset controls along the right edge. Use the same
            // text measurements as the actual DragValue; wide numbers fall back to rows.
            let caption_width = [
                format!("{} · {}", t("inspector.position"), t("inspect_ui.metres")),
                format!("{} · °", t("inspector.rotation")),
                t("inspector.scale").to_string(),
            ]
            .into_iter()
            .map(|name| ui.painter().layout_no_wrap(name, egui::FontId::proportional(12.0), tint).size().x)
            .fold(0.0, f32::max)
            .ceil()
                + 23.0;
            let inputs = ui.available_width() - caption_width - 3.0 - 21.0;
            let inline = path.starts_with("transform.")
                && matches!(value,Value::Vec3(a) if inputs>=3.0*axis_min(ui,meta,a,17.0,3.0).max(cx.transform_axis)+9.0);
            if inline {
                ui.horizontal(|ui| {
                    let cell =
                        ui.allocate_ui_with_layout(egui::vec2(caption_width, field_height), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_min_width(caption_width);
                            ui.add(egui::Label::new(RichText::new(&caption).size(12.0).color(tint)).truncate()).on_hover_text(&hint);
                            if variable {
                                toggle(ui, &mut linked);
                            }
                        });
                    property::Menu::offer(ui, cx, cell.response, f, meta, path, value);
                    cx.link_scale = linked;
                    ui.allocate_ui_with_layout(egui::vec2(inputs, field_height), Layout::top_down(Align::Min), |ui| {
                        ui.set_min_width(inputs);
                        simple_widget(ui, cx, ty, meta, path, value)
                    });
                    if changed && !meta.read_only {
                        clear = theme::icon_button_sized(ui, theme::icon::UNDO, false, tip, 18.0).clicked();
                    }
                });
            } else {
                if short {
                    let line = ui.text_style_height(&egui::TextStyle::Small).ceil();
                    ui.spacing_mut().interact_size.y = line.max(14.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                }
                let cell = ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = 14.0;
                    ui.label(RichText::new(&caption).size(if short { 11.0 } else { 12.0 }).color(tint)).on_hover_text(&hint);
                    if variable {
                        // This row may be only 14pt tall in a small split; preserve all three axes.
                        if short {
                            let glyph = if linked { theme::icon::LOCK } else { theme::icon::LOCK_OPEN };
                            if ui
                                .add_enabled_ui(can_link, |ui| {
                                    theme::icon_button_sized(
                                        ui,
                                        glyph,
                                        linked,
                                        if can_link { t("shell.link") } else { t("shell.no_link") },
                                        14.0,
                                    )
                                })
                                .inner
                                .clicked()
                            {
                                linked = !linked;
                            }
                        } else {
                            toggle(ui, &mut linked);
                        }
                    }
                    if changed && !meta.read_only {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            clear = theme::icon_button_sized(ui, theme::icon::UNDO, false, tip, if short { 14.0 } else { 18.0 }).clicked();
                        });
                    }
                });
                property::Menu::offer(ui, cx, cell.response, f, meta, path, value);
                cx.link_scale = linked;
                ui.spacing_mut().interact_size.y = field_height;
                simple_widget(ui, cx, ty, meta, path, value);
            }
            if saved != linked {
                ui.data_mut(|d| d.insert_temp(lock_id, linked));
            }
            if clear && let Some(default) = reset {
                cx.push(path, default, false);
            }
            cx.link_scale = false;
        });
        return;
    }
    let hit = row(ui, label, doc, |ui| match ty {
        FieldType::Option(inner) => {
            let mut set = *value != Value::None;
            let changed = if matches!(path, "body.mass" | "body2d.mass") {
                let caption = if set { t("physics_fields.manual") } else { t("physics_fields.auto") };
                let hint = if set { t("physics_fields.auto_mass") } else { t("physics_fields.custom_mass") };
                if ui.add_enabled(!meta.read_only, egui::Button::selectable(set, caption)).on_hover_text(hint).clicked() {
                    set = !set;
                    true
                } else {
                    false
                }
            } else {
                ui.add_enabled(!meta.read_only, egui::Checkbox::without_text(&mut set)).on_hover_text(t("inspector.option_set")).changed()
            };
            if changed {
                cx.push(path, if set { default_value(inner, meta) } else { Value::None }, false);
            }
            if *value != Value::None && !matches!(**inner, FieldType::Struct(_)) {
                simple_widget(ui, cx, inner, meta, path, value);
            }
        }
        FieldType::Struct(_) => {}
        _ => simple_widget(ui, cx, ty, meta, path, value),
    });
    property::Menu::offer(ui, cx, hit, f, meta, path, value);
    if has_fields(ty, value) {
        ui.indent(("inspector-nested", path), |ui| nested_fields(ui, cx, ty, meta, path, value));
    }
}

fn fields(ui: &mut egui::Ui, cx: &mut Cx, infos: &'static [FieldInfo], prefix: &str, value: &Value, read_only: bool) {
    let none = Value::None;
    for f in infos {
        if f.flags.contains(FieldFlags::HIDDEN) || f.flags.contains(FieldFlags::TRANSIENT) {
            continue;
        }
        let path = join_path(prefix, f.name);
        field_row(ui, cx, f, read_only, &path, value.field(f.name).unwrap_or(&none));
    }
}

fn struct_fields(ui: &mut egui::Ui, cx: &mut Cx, info: &'static TypeInfo, prefix: &str, value: &Value, read_only: bool) {
    fields(ui, cx, info.fields, prefix, value, read_only);
}

fn variant_fields(ui: &mut egui::Ui, cx: &mut Cx, variant: &'static VariantInfo, prefix: &str, value: &Value, read_only: bool) {
    fields(ui, cx, variant.fields, prefix, value, read_only);
}

const COLLIDERS: &str = "body.colliders";

enum ColliderAction {
    Add,
    Remove(usize),
}

fn part_prefix(i: usize) -> String {
    format!("{COLLIDERS}.{i}")
}

/// The list is the saved field and the unit of undo. Edits from one frame are validated on a copy before it replaces the list.
fn collider_edit(parts: &[ColliderPart], edits: Vec<(usize, Edit)>, action: Option<ColliderAction>) -> Result<Option<Edit>, String> {
    if edits.is_empty() && action.is_none() {
        return Ok(None);
    }
    let mut parts = parts.to_vec();
    let mut continuous = action.is_none();
    for (index, edit) in edits {
        let path =
            edit.path.strip_prefix(&format!("{}.", part_prefix(index))).ok_or_else(|| format!("unknown collider field '{}'", edit.path))?;
        let part = &mut parts[index];
        let value = if let Some((axis, x)) = edit.axis {
            let mut value = part.get(path).map_err(|e| format!("part {}: {e}", index + 1))?;
            let slot = match &mut value {
                Value::Vec2(a) => a.get_mut(axis),
                Value::Vec3(a) => a.get_mut(axis),
                Value::Vec4(a) => a.get_mut(axis),
                _ => None,
            };
            *slot.ok_or_else(|| format!("'{}' has no axis {axis}", edit.path))? = x;
            value
        } else {
            edit.value
        };
        part.set(path, value).map_err(|e| format!("part {}: {e}", index + 1))?;
        continuous &= edit.continuous;
    }
    match action {
        Some(ColliderAction::Add) => parts.push(ColliderPart::default()),
        Some(ColliderAction::Remove(i)) => {
            parts.remove(i);
        }
        None => {}
    }
    Ok(Some(Edit { path: COLLIDERS.into(), value: parts.to_val(), continuous, axis: None }))
}

fn collider_widgets(ui: &mut egui::Ui, cx: &mut Cx, field: &FieldInfo, parts: &[ColliderPart], editable: bool) -> Result<(), String> {
    let mut action = None;
    row(ui, physics::label(field.name).unwrap_or(field.name), COLLIDERS, |ui| {
        ui.weak(format!("[{}]", parts.len()));
        if editable && ui.small_button(t("inspector.collider_add")).clicked() {
            action = Some(ColliderAction::Add);
        } else if !editable {
            ui.label(t("inspector.collider_single"));
        }
    });
    let mut edits = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let prefix = part_prefix(i);
        let start = cx.edits.len();
        egui::CollapsingHeader::new(format!(
            "{} {}: {}",
            t("inspector.collider_part"),
            i + 1,
            variant_caption(COLLIDERS, part.shape.variant_name())
        ))
        .id_salt(&prefix)
        .show(ui, |ui| {
            struct_fields(ui, cx, ColliderPart::type_info(), &prefix, &part.to_value(), !editable);
            if editable && ui.small_button(t("inspector.collider_remove")).clicked() {
                action = Some(ColliderAction::Remove(i));
            }
        });
        if cx.menu.as_ref().is_some_and(|menu| menu.inside(&prefix)) {
            property::Menu::show(cx, None)?;
        }
        edits.extend(cx.edits.drain(start..).map(|edit| (i, edit)));
    }
    if action.is_some() && cx.text.as_ref().is_some_and(|(key, _)| key.starts_with(COLLIDERS)) {
        *cx.text = None;
    }
    if editable && let Some(edit) = collider_edit(parts, edits, action)? {
        cx.edits.push(edit);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// The panel

/// The Inspector panel. Holds only what must survive between frames of one interaction.
#[derive(Default)]
pub struct InspectorPanel {
    /// The text field being typed into.
    text: TextBuffer,
    /// A color was changed and the mouse button is still down.
    color_dirty: bool,
    /// The mesh recipe being dragged, not committed yet: `(node it was read from, recipe)`.
    mesh_pending: Option<(NodeId, MeshSource)>,
    /// The picker belongs to the displayed selection, never to the live hierarchy selection.
    picker: Option<picker::Picker>,
    reveal: Option<&'static str>,
    /// Component reaching the top edge of the scrolling viewport.
    current_section: Option<&'static str>,
    files: material::Files,
    terrain_files: material::Files,
    /// Reclaimed on a scene switch, even when node IDs are reused.
    scene: std::path::PathBuf,
    /// Keep a failed edit in context after the global toast disappears.
    last_error: Option<String>,
    /// Shows only the components whose name or field names contain this text.
    filter: String,
    /// Short docks keep the component editors visible and reveal metadata / filter on demand.
    compact_details: bool,
    compact_filter: bool,
    /// Compact metadata is separate from changing values; toggling it never edits the object.
    show_tags: bool,
    /// The local check follows a single displayed target, never a hidden selection.
    explaining: bool,
    /// Locked target node: stays inspected even when the scene selection changes.
    locked: Option<NodeId>,
    transform_buffer: Option<TransformFields>,
    /// Buffers from the previous node must never be applied to a newly selected node.
    displayed: Vec<NodeId>,
    /// Recently inspected nodes for Back / Forward navigation.
    history: Vec<NodeId>,
    /// Current cursor inside `history`.
    history_pos: Option<usize>,
}

/// Accept both display names and the canonical paths used by Spark's scene tools.
/// A component match reveals the whole section; a field match narrows it to the relevant rows.
fn property_term<'a>(component: &'static str, needle: &'a str) -> Option<&'a str> {
    if needle.is_empty() {
        return Some("");
    }
    let title = picker::describe(component).title.to_lowercase();
    let friendly = theme::pretty(component).to_lowercase();
    if let Some((owner, rest)) = needle.split_once('.') {
        let owner = owner.trim();
        return (component == owner || title == owner || friendly == owner).then_some(rest.trim());
    }
    if component.contains(needle) || title.contains(needle) || friendly.contains(needle) || physics::query(component, needle) {
        Some("")
    } else {
        Some(needle)
    }
}

fn matches_field(component: &str, f: &FieldInfo, term: &str) -> bool {
    if f.flags.contains(FieldFlags::HIDDEN) {
        return false;
    }
    let field = term.split('.').next().unwrap_or_default();
    if component == "material" {
        return material::matches(f.name, field);
    }
    !f.flags.contains(FieldFlags::TRANSIENT)
        && (field.is_empty()
            || f.name.to_lowercase().contains(field)
            || theme::pretty(f.name).to_lowercase().contains(field)
            || (matches!(component, "body" | "body2d") && physics::label(f.name).is_some_and(|s| s.to_lowercase().contains(field)))
            || (component == "terrain" && terrain::label(f.name).is_some_and(|s| s.to_lowercase().contains(field)))
            || (component == "transform" && transform_label(f.name).is_some_and(|s| s.to_lowercase().contains(field))))
}

pub fn component_matches(component: &ComponentInfo, filter: &str) -> bool {
    let needle = filter.trim().to_lowercase();
    let Some(term) = property_term(component.name, &needle) else {
        return false;
    };
    term.is_empty() || component.info().fields.iter().any(|f| matches_field(component.name, f, term))
}

fn script_prop_matches(value: &Value, term: &str) -> bool {
    let name = term.strip_prefix("props.").unwrap_or(term);
    matches!(value.field("props"),Some(Value::Map(props)) if props.iter().any(|(key,_)|key.to_lowercase().contains(name)))
}

/// Paths in the menu are the same paths the filter and scene commands accept, not labels
/// translated for display or snippets of implementation documentation.
fn property_paths(component: &ComponentInfo, value: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    for field in component.info().fields.iter().filter(|f| matches_field(component.name, f, "")) {
        if component.name == "script" && field.name == "props" {
            if let Some(Value::Map(props)) = value.field("props") {
                paths.extend(
                    props
                        .iter()
                        .filter(|(name, _)| !name.is_empty() && !name.contains('.'))
                        .map(|(name, _)| format!("script.props.{name}")),
                );
            }
        } else {
            paths.push(join_path(component.name, field.name));
        }
    }
    paths
}

fn property_menu(header: &egui::Response, component: &ComponentInfo, value: &Value, events: &mut Vec<SceneEvent>) -> bool {
    let mut focus = false;
    header.context_menu(|ui| {
        ui.set_width((ui.ctx().content_rect().width() - 56.0).clamp(124.0, 282.0));
        if ui.button(format!("{}  {}", theme::icon::SEARCH, t("inspect_ui.focus_component"))).clicked() {
            focus = true;
            ui.close();
        }
        let paths = property_paths(component, value);
        if paths.is_empty() {
            return;
        }
        ui.separator();
        ui.label(RichText::new(t("inspect_ui.copy_property")).small().color(theme::TEXT_DIM));
        egui::ScrollArea::vertical()
            .id_salt(("property-paths", component.name))
            .max_height((ui.ctx().content_rect().height() * 0.5).min(300.0))
            .show(ui, |ui| {
                for path in paths {
                    let button = egui::Button::selectable(false, RichText::new(format!("{}  {path}", theme::icon::COPY)).size(12.0))
                        .right_text("")
                        .truncate()
                        .min_size(egui::vec2(ui.available_width(), 24.0));
                    if ui.add(button).on_hover_text(&path).clicked() {
                        ui.ctx().copy_text(path.clone());
                        events.push(SceneEvent::Info(tf("inspect_ui.copied", &[("path", &path)])));
                        ui.close();
                    }
                }
            });
    });
    focus
}

/// A component section: a rounded card with the component's icon and name in its header.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::SURFACE.gamma_multiply(0.55))
        .stroke(egui::Stroke::new(1.0, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(theme::RADIUS + 2))
        .inner_margin(egui::Margin { left: 8, right: 8, top: 4, bottom: 6 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// One hit target across the whole header. The removal menu owns its own reserved area.
fn card_header(ui: &mut egui::Ui, open: bool, glyph: &str, color: egui::Color32, title: &str, doc: &str) -> egui::Response {
    let (row, response) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(1.0), 20.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, ui.is_enabled(), title));
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let paint = ui.painter_at(row);
    if response.hovered() {
        paint.rect_filled(row, theme::RADIUS, theme::RAISED);
    }
    let caret = if open { theme::icon::CARET_DOWN } else { theme::icon::CARET_RIGHT };
    theme::symbol(&paint, row.left_center() + egui::vec2(7.0, 0.0), caret, 12.0, theme::TEXT_DIM);
    let left = if row.width() >= 72.0 {
        theme::symbol(&paint, row.left_center() + egui::vec2(25.0, 0.0), glyph, 16.0, color);
        38.0
    } else {
        16.0
    };
    let mut job = egui::text::LayoutJob::default();
    RichText::new(title).strong().color(theme::TEXT).append_to(&mut job, ui.style(), egui::FontSelection::Default, Align::Center);
    job.wrap = egui::text::TextWrapping::truncate_at_width((row.width() - left - 3.0).max(1.0));
    let label = paint.layout_job(job);
    let clipped = label.elided;
    paint.galley(row.left_center() + egui::vec2(left, -label.size().y * 0.5), label, theme::TEXT);
    if response.has_focus() {
        theme::focus_ring(ui, row);
    }
    if clipped {
        response.on_hover_text(format!("{title}\n{doc}"))
    } else if doc.is_empty() {
        response
    } else {
        response.on_hover_text(doc)
    }
}

impl InspectorPanel {
    fn targets<'a>(&'a self, doc: &'a SceneDocument) -> &'a [NodeId] {
        self.locked.as_ref().map_or_else(|| doc.selection(), std::slice::from_ref)
    }

    /// Global selection commands must never edit an unrelated pinned inspector.
    pub(crate) fn pinned_to(&self, doc: &SceneDocument) -> bool {
        self.scene == doc.path() && self.locked.as_ref().is_some_and(|id| doc.object(id).is_some())
    }

    /// The inspector's own controls still act on the pinned target and name it in the picker.
    pub(crate) fn matches_selection(&self, doc: &SceneDocument) -> bool {
        let selection = doc.selection();
        !selection.is_empty()
            && self.targets(doc) == selection
            && (self.locked.is_none() || self.scene.as_os_str().is_empty() || self.scene == doc.path())
            && selection.iter().all(|id| doc.object(id).is_some())
    }

    fn record_history(&mut self, id: &NodeId) {
        if self.history_pos.and_then(|i| self.history.get(i)) == Some(id) {
            return;
        }
        if let Some(pos) = self.history_pos {
            self.history.truncate(pos + 1);
        }
        self.history.push(id.clone());
        if self.history.len() > 32 {
            self.history.remove(0);
        }
        self.history_pos = Some(self.history.len() - 1);
    }

    /// The node name doubles as a disclosure button. Editing still goes through the normal header
    /// below, after Back / Forward and Lock have resolved the actual write targets for this frame.
    fn compact_controls(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, target: Option<&NodeId>, check_space: f32) -> bool {
        let Some(id) = target else {
            let width = (ui.available_width() - 22.0).max(0.0);
            ui.add_sized([width, 20.0], egui::Label::new(t("inspector.environment")).truncate()).on_hover_text(format!(
                "{}\n{}",
                doc.game_path(),
                t("inspector.environment_hint")
            ));
            return false;
        };
        let caret = if self.compact_details { theme::icon::CARET_DOWN } else { theme::icon::CARET_RIGHT };
        let count = self.targets(doc).len();
        let name = doc.display_name(id);
        let caption = if count > 1 { tf("inspector.selected", &[("count", &count)]) } else { name.clone() };
        let parent = doc.parent(id).map(|p| doc.display_name(&p)).unwrap_or_else(|| doc.file_name());
        let hint = format!("{parent} / {name}  #{id}\n{} · {} · {}", t("hierarchy.rename"), t("inspector.visible"), t("inspector.tags"));
        let width = (ui.available_width() - 66. - check_space).max(0.);
        let details = ui
            .add_sized([width, 20.0], egui::Button::new(format!("{caret}  {caption}")).truncate().frame(false))
            .on_hover_text(hint)
            .clicked();
        if details {
            self.compact_details = !self.compact_details;
        }
        let filtering = self.compact_filter || !self.filter.is_empty();
        let search = theme::icon_button_sized(ui, theme::icon::SEARCH, filtering, t("inspector.filter"), 20.0).clicked();
        if search {
            self.compact_filter = !filtering;
            self.filter.clear();
        }
        details || search
    }

    fn prepare_scene(&mut self, doc: &SceneDocument) {
        if self.scene != doc.path() {
            *self = Self { scene: doc.path().to_owned(), ..Self::default() };
        }
        if self.locked.as_ref().is_some_and(|id| doc.object(id).is_none()) {
            self.locked = None;
        }
    }

    fn synchronize(&mut self, doc: &mut SceneDocument, selection: &[NodeId]) -> bool {
        if self.displayed == selection {
            return false;
        }
        doc.end_interaction();
        self.text = None;
        self.color_dirty = false;
        self.mesh_pending = None;
        self.picker = None;
        self.last_error = None;
        self.reveal = None;
        self.current_section = None;
        self.show_tags = false;
        self.explaining = false;
        self.files = material::Files::default();
        self.terrain_files = material::Files::default();
        selection.clone_into(&mut self.displayed);
        true
    }

    /// The toolbar, command palette and screenshot harness all enter the same non-mutating picker.
    pub(crate) fn open_components(&mut self, doc: &mut SceneDocument) {
        self.prepare_scene(doc);
        let selection = self.targets(doc).to_vec();
        self.synchronize(doc, &selection);
        if !selection.is_empty() {
            doc.end_interaction();
            self.picker = Some(picker::Picker::new(missing_components(doc, &selection), &self.filter));
        }
    }

    /// Populate the ordinary search field without choosing or attaching a component.
    pub(crate) fn filter_components(&mut self, query: &str) {
        if let Some(picker) = &mut self.picker {
            picker.filter(query);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        self.prepare_scene(doc);
        let event_start = events.len();
        if self.locked.is_none()
            && let Some(primary) = doc.primary().cloned()
            && doc.object(&primary).is_some()
        {
            self.record_history(&primary);
        }

        // Compact navigation bar: Back / Forward selection history + Lock toggle.
        let can_back = self.history_pos.is_some_and(|p| p > 0);
        let can_fwd = self.history_pos.is_some_and(|p| p + 1 < self.history.len());
        let compact = ui.available_height() < 240.0 && ui.available_width() >= 150.0;
        let mut reveal_header = false;
        let mut add = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_enabled_ui(can_back, |ui| {
                if theme::icon_button_sized(ui, theme::icon::ARROW_LEFT, false, t("editor_ui.inspector_back"), 20.0).clicked()
                    && let Some(pos) = self.history_pos
                {
                    let mut p = pos;
                    while p > 0 {
                        p -= 1;
                        if doc.object(&self.history[p]).is_some() {
                            self.history_pos = Some(p);
                            self.locked = None;
                            doc.select(self.history[p].clone());
                            break;
                        }
                    }
                }
            });
            ui.add_enabled_ui(can_fwd, |ui| {
                if theme::icon_button_sized(ui, theme::icon::ARROW_RIGHT, false, t("editor_ui.inspector_forward"), 20.0).clicked()
                    && let Some(pos) = self.history_pos
                {
                    let mut p = pos;
                    while p + 1 < self.history.len() {
                        p += 1;
                        if doc.object(&self.history[p]).is_some() {
                            self.history_pos = Some(p);
                            self.locked = None;
                            doc.select(self.history[p].clone());
                            break;
                        }
                    }
                }
            });
            let target = self.targets(doc).last().cloned().filter(|id| doc.object(id).is_some());
            let check_space = explain::space(ui.available_width(), self.targets(doc).len());
            if compact {
                reveal_header = self.compact_controls(ui, doc, target.as_ref(), check_space);
            } else if let Some(id) = &target {
                let targets = self.targets(doc);
                let name = if targets.len() > 1 { tf("inspector.selected", &[("count", &targets.len())]) } else { doc.display_name(id) };
                let parent = doc.parent(id).map(|p| doc.display_name(&p)).unwrap_or_else(|| doc.file_name());
                let pinned = if self.locked.is_some() { t("inspect_ui.edit_pinned") } else { t("inspect_ui.edit_object") };
                let hint = format!("{pinned}\n{parent} / {name}  #{id}");
                let reserve = check_space + if ui.available_width() > 430. { 258. } else { 82. };
                let width = (ui.available_width() - reserve).max(1.);
                let parent_width = if targets.len() == 1 && width >= 122. { (width * 0.40).floor() } else { 0. };
                let mut cell = |text, w| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 20.), egui::Sense::hover());
                    ui.place(rect, egui::Label::new(text).halign(Align::Min).truncate()).on_hover_text(&hint);
                };
                cell(RichText::new(name).strong().color(theme::TEXT), width - parent_width);
                if parent_width > 0. {
                    cell(RichText::new(format!("{} {parent}", theme::icon::ARROW_LEFT)).small().color(theme::TEXT_DIM), parent_width - 2.);
                }
            } else if ui.available_width() > 100. {
                ui.label(RichText::new(t("inspect_ui.edit_scene")).small().color(theme::TEXT_DIM));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let is_locked = self.locked.is_some();
                let glyph = if is_locked { theme::icon::LOCK } else { theme::icon::LOCK_OPEN };
                let can_lock = self.targets(doc).len() == 1;
                ui.add_enabled_ui(can_lock, |ui| {
                    if theme::icon_button_sized(ui, glyph, is_locked, t("editor_ui.inspector_lock"), 20.0).clicked() {
                        self.locked = if is_locked { None } else { target.clone() };
                    }
                })
                .response
                .on_disabled_hover_text(t("inspect_ui.pin_one"));
                if target.is_some() {
                    let caption = t("inspector.add_component");
                    add = if !compact && ui.available_width() > 226.0 {
                        ui.add(theme::primary_button(format!("{}  {caption}", theme::icon::PLUS)).truncate()).clicked()
                    } else {
                        theme::icon_button_sized(ui, theme::icon::PLUS, self.picker.is_some(), caption, 20.0).clicked()
                    };
                    if self.targets(doc).len() == 1 && explain::button(ui, check_space, self.explaining) {
                        self.explaining = !self.explaining;
                        reveal_header = true;
                    }
                    if !compact
                        && self.matches_selection(doc)
                        && theme::icon_button(ui, theme::icon::ASSISTANT, false, t("ai.ask_selection")).clicked()
                    {
                        crate::ai::panel::ask_selection(ui, doc);
                    }
                }
            });
        });

        // Navigation and locking above may have changed both the node and the write targets.
        let selection = self.targets(doc).to_vec();
        let target = selection.last().cloned().filter(|id| doc.object(id).is_some());
        reveal_header |= self.synchronize(doc, &selection);
        if let Some(error) = &self.last_error {
            let close = ui
                .horizontal(|ui| {
                    let width = (ui.available_width() - 30.0).max(1.0);
                    ui.add_sized(
                        [width, 20.0],
                        egui::Label::new(RichText::new(format!("{}  {error}", theme::icon::WARN)).color(theme::WARN)).truncate(),
                    )
                    .on_hover_text(error);
                    theme::icon_button_sized(ui, theme::icon::CLOSE, false, t("inspect_ui.close"), 20.0).clicked()
                })
                .inner;
            if close {
                self.last_error = None;
            }
        }
        let mut expand = None;
        if target.is_some() && (!compact || self.compact_filter || !self.filter.is_empty()) {
            ui.push_id(("inspector-search", &selection), |ui| {
                reveal_header |= self.filter_bar(ui, doc, &selection, &mut expand);
            });
        }
        let mut scroll = egui::ScrollArea::vertical().auto_shrink(false).min_scrolled_height(ui.spacing().interact_size.y);
        if reveal_header {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        if add && target.is_some() {
            self.open_components(doc);
        }
        scroll.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            // Keep focus, popups and pending drags private to the set of actual write targets.
            ui.push_id(("inspected", &selection), |ui| match target {
                Some(_) => self.node(ui, doc, &selection, events, compact, expand),
                None => self.environment(ui, doc, events, compact),
            });
        });
        if let Some(message) = events[event_start..].iter().rev().find_map(|e| match e {
            SceneEvent::Error(message) => Some(message),
            _ => None,
        }) {
            self.last_error = Some(message.clone());
            ui.ctx().request_repaint();
        }
        if let Some(picker) = &mut self.picker {
            match picker.show(ui, doc, &selection) {
                picker::Outcome::Waiting => {}
                picker::Outcome::Cancelled => self.picker = None,
                picker::Outcome::Attached(name) => {
                    self.picker = None;
                    self.last_error = None;
                    self.filter.clear();
                    self.compact_filter = false;
                    self.reveal = Some(name);
                    ui.ctx().request_repaint();
                }
            }
        }
    }

    /// Closes the undo step when a widget finished its interaction (or a color drag was released).
    fn finish_interaction(&mut self, ui: &egui::Ui, doc: &mut SceneDocument, mut end: bool) {
        if self.color_dirty && !ui.input(|i| i.pointer.any_down()) {
            self.color_dirty = false;
            end = true;
        }
        if end {
            doc.end_interaction();
        }
    }

    fn environment(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>, compact: bool) {
        if !compact {
            ui.horizontal(|ui| {
                ui.label(RichText::new(theme::icon::ENVIRONMENT).size(22.0).color(theme::INFO));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(RichText::new(t("inspector.environment")).strong().size(15.0).color(theme::TEXT));
                    ui.add(egui::Label::new(RichText::new(doc.game_path()).small().color(theme::TEXT_DIM)).truncate())
                        .on_hover_text(doc.game_path());
                });
            });
        }
        if !doc.edits_environment() {
            // A prefab file has no `[environment]`: sun / ambient / fog edits would be shown and silently discarded.
            ui.label(RichText::new(t("inspector.prefab_environment")).color(theme::TEXT_DIM).small());
            return;
        }
        if !compact {
            ui.label(RichText::new(t("inspector.environment_hint")).color(theme::TEXT_DIM).small());
            ui.add_space(4.0);
        }
        let value = Environment::of(&doc.world.scene).to_value();
        let mut cx = Cx::new(&mut self.text, &mut self.color_dirty);
        cx.owner = FieldOwner::Environment;
        card(ui, |ui| {
            // Leave room for three signed sun axes in a 260 pt dock. Keep four decimals
            // and let vector() wrap whole controls on a narrower dock or for larger values.
            if ui.available_width() < 280.0 {
                ui.spacing_mut().indent = 6.0;
            }
            if compact {
                ui.spacing_mut().item_spacing.y = 2.0;
            }
            struct_fields(ui, &mut cx, Environment::type_info(), "", &value, false);
        });
        if let Err(error) = property::Menu::show(&mut cx, None) {
            events.push(SceneEvent::Error(error));
        }
        let (edits, end) = cx.finish();
        for e in edits {
            if let Err(error) = doc.set_environment(&e.path, e.value, e.continuous) {
                events.push(SceneEvent::Error(error));
            }
        }
        self.finish_interaction(ui, doc, end);
    }

    /// Keep search and component navigation outside the scroll area so they
    /// always operate on the pinned target, even deep in a long material.
    fn filter_bar(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, selection: &[NodeId], expand: &mut Option<bool>) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            let menu_width = (ui.available_width() * 0.39).clamp(28., 146.);
            let width = (ui.available_width() - menu_width - 6.).max(40.);
            let search = theme::search_field(ui, &mut self.filter, t("inspect_ui.filter_fields"), width);
            changed = search.changed();
            if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.filter.clear();
                self.compact_filter = false;
                changed = true;
            }
            let title = self.current_section.map_or(t("inspect_ui.jump"), |name| picker::describe(name).title);
            let button = egui::Button::new(format!("{}  {title}", theme::icon::MENU)).truncate();
            let response = ui.add_sized([menu_width, 22.], button).on_hover_text(title);
            egui::Popup::menu(&response).show(|ui| {
                for (state, key) in [(true, t("inspect_ui.expand_all")), (false, t("inspect_ui.hide_all"))] {
                    if ui.button(key).clicked() {
                        *expand = Some(state);
                        self.filter.clear();
                        changed = true;
                        ui.close();
                    }
                }
                ui.separator();
                egui::ScrollArea::vertical().max_height(280.).show(ui, |ui| {
                    for component in registry().components {
                        if !component.required && !selection.iter().all(|id| has_component(doc, id, component)) {
                            continue;
                        }
                        let name = component.name;
                        let entry = format!("{}  {}", theme::component_icon(name), picker::describe(name).title);
                        if ui.selectable_label(self.current_section == Some(name), entry).clicked() {
                            self.reveal = Some(name);
                            self.filter.clear();
                            ui.close();
                        }
                    }
                });
            });
        });
        changed
    }

    fn node(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        selection: &[NodeId],
        events: &mut Vec<SceneEvent>,
        compact: bool,
        expand: Option<bool>,
    ) {
        let Some(id) = selection.last() else { return };
        let Some(oid) = doc.object(id) else { return };
        if self.explaining && selection.len() == 1 {
            ui.push_id("why", |ui| self.explain(ui, doc, id, events, compact));
        }
        // The text fields commit on focus loss. Render an active one for its final frame even if
        // the user just collapsed the disclosure button or shortened the dock.
        let editing_header = self.text.as_ref().is_some_and(|(key, _)| matches!(key.as_str(), "name" | "tags"));
        if !compact || self.compact_details || editing_header {
            self.header(ui, doc, id, selection, events);
        }

        let mut top = None;
        let filter = self.filter.clone();
        let needle = filter.trim().to_lowercase();
        let mut shown = 0;
        // A non-empty filter temporarily opens matching sections without changing saved folds.
        let reveal = self.reveal.take();
        // Keep related appearance controls next to the mesh and the script in reach, rather than
        // below an unbounded stack of parameters. New registry components still work automatically.
        let mut common: Vec<_> = registry()
            .components
            .iter()
            .filter_map(|c| {
                let show = component_matches(c, &filter)
                    || (c.name == "mesh"
                        && property_term("mesh", &needle).is_some_and(|term| {
                            doc.world.scene[oid].mesh.is_some_and(|m| mesh_matches(doc.world.assets.mesh_source(m), term))
                        }));
                if !show && c.name != "script" {
                    return None;
                }
                let value = (c.get)(&doc.world.scene[oid])?;
                if !show && !property_term("script", &needle).is_some_and(|term| script_prop_matches(&value, term)) {
                    return None;
                }
                Some((c, value))
            })
            .filter(|(c, _)| c.required || selection.iter().all(|other| other == id || has_component(doc, other, c)))
            .collect();
        common.sort_by_key(|(c, _)| match c.name {
            "transform" => 0,
            "script" => 1,
            "mesh" => 2,
            "material" => 4,
            _ => 3,
        });
        for (component, value) in common {
            shown += 1;
            let name = component.name;
            let info = picker::describe(name);
            let replaced = selection.len() == 1 && whole_replacement(doc, id, name);
            let mut remove = false;
            ui.push_id(("inspector-component", name), |ui| {
                let state_id = ui.make_persistent_id("section");
                let default_open =
                    name != "material" || selection.iter().all(|item| doc.object(item).is_some_and(|o| doc.world.scene[o].mesh.is_some()));
                let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), state_id, default_open);
                if let Some(open) = expand {
                    state.set_open(open);
                }
                if reveal == Some(name) {
                    state.set_open(true);
                }
                let searching = !needle.is_empty();
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let reserve = if component.required && name != "transform" { 0.0 } else { 28.0 };
                        let available = (ui.available_width() - reserve).max(1.0);
                        let title = if replaced { format!("{}  {}", info.title, theme::icon::PREFAB) } else { info.title.to_owned() };
                        let hint = if replaced {
                            format!("{}\n{}", info.summary, t("inspect_ui.replacement"))
                        } else {
                            format!("{}\n{name}", info.summary)
                        };
                        let hint = format!("{hint}\n{}", t("inspect_ui.right_click"));
                        let header = ui
                            .allocate_ui_with_layout(egui::vec2(available, 20.0), Layout::left_to_right(Align::Center), |ui| {
                                card_header(
                                    ui,
                                    searching || state.is_open(),
                                    theme::component_icon(name),
                                    theme::component_color(name),
                                    &title,
                                    &hint,
                                )
                            })
                            .inner;
                        if header.rect.top() <= ui.clip_rect().top() + 8. {
                            top = Some(name);
                        }
                        if property_menu(&header, component, &value, events) {
                            self.filter = name.to_owned();
                            self.reveal = Some(name);
                            self.compact_filter = compact;
                        }
                        if header.clicked() {
                            if searching {
                                self.filter.clear();
                                state.set_open(true);
                                self.reveal = Some(name);
                            } else {
                                state.toggle(ui);
                            }
                        }
                        if reveal == Some(name) {
                            header.scroll_to_me(Some(Align::Min));
                        }
                        if name == "transform" {
                            let more = theme::icon_button_sized(ui, theme::icon::MENU, false, t("shell.properties"), 22.0);
                            egui::Popup::menu(&more).show(|ui| {
                                let mut requested = None;
                                if ui.button(t("shell.reset_all")).clicked() {
                                    requested = Some(TransformFields::reset());
                                    ui.close();
                                }
                                if ui.add_enabled(selection.len() == 1, egui::Button::new(t("shell.copy_transform"))).clicked() {
                                    self.transform_buffer = TransformFields::read(doc, id);
                                    ui.close();
                                }
                                if ui.add_enabled(self.transform_buffer.is_some(), egui::Button::new(t("shell.paste_transform"))).clicked()
                                {
                                    requested = self.transform_buffer.clone();
                                    ui.close();
                                }
                                if let Some(values) = requested
                                    && let Err(error) = values.apply(doc, selection)
                                {
                                    events.push(SceneEvent::Error(error));
                                }
                            });
                        } else if !component.required {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let button = theme::icon_button_sized(ui, theme::icon::TRASH, false, t("inspector.remove_hint"), 22.0);
                                egui::Popup::menu(&button).width(230.0).show(|ui| {
                                    let subject = if selection.len() == 1 {
                                        doc.display_name(id)
                                    } else {
                                        tf("inspector.selected", &[("count", &selection.len())])
                                    };
                                    ui.label(tf("inspect_ui.confirm_remove", &[("component", &info.title), ("target", &subject)]));
                                    ui.horizontal(|ui| {
                                        if ui.button(t("inspect_ui.cancel")).clicked() {
                                            ui.close();
                                        }
                                        if ui.button(RichText::new(t("inspector.remove")).color(theme::WARN)).clicked() {
                                            remove = true;
                                            ui.close();
                                        }
                                    });
                                });
                            });
                        }
                    });
                    state.store(ui.ctx());
                    if searching || state.is_open() {
                        ui.add_space(2.0);
                        // The timeline follows selection, never an unrelated pinned inspector.
                        if name == "animator" && selection.len() == 1 && self.matches_selection(doc) {
                            let title = t("anim_track.title");
                            let caption =
                                if theme::command_width(ui, title) <= ui.available_width() { title } else { t("tab.animation_preview") };
                            let width = ui.available_width();
                            if theme::command_slot(ui, theme::icon::ANIMATOR, caption, false, title, width).clicked() {
                                events.push(SceneEvent::AnimationTimeline);
                            }
                        }
                        match name {
                            "mesh" => self.mesh_section(ui, doc, id, selection, events),
                            "script" => self.script_section(ui, doc, selection, &value, events),
                            _ => self.component_section(ui, doc, selection, component, &value, events),
                        }
                    }
                });
            });
            if remove {
                doc.end_interaction();
                if let Err(error) = doc.remove_component(selection, name) {
                    events.push(SceneEvent::Error(error));
                }
            }
        }
        if self.current_section != top {
            self.current_section = top;
            ui.ctx().request_repaint();
        }
        if shown == 0 {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(t("hierarchy.no_results")).color(theme::TEXT_DIM));
                if ui.button(t("inspect_ui.show_all")).clicked() {
                    self.filter.clear();
                }
            });
        }
        // Keep a full-size, named affordance at the end of long inspectors and in narrow docks.
        let add = theme::primary_button(format!("{}  {}", theme::icon::PLUS, t("inspector.add_component")))
            .min_size(egui::vec2(ui.available_width(), 26.0))
            .truncate();
        if ui.add(add).clicked() {
            self.open_components(doc);
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, id: &NodeId, selection: &[NodeId], events: &mut Vec<SceneEvent>) {
        let Some(oid) = doc.object(id) else {
            return;
        };
        let visible = |id: &NodeId| {
            doc.object(id).is_some_and(|o| registry().get_prop(&doc.world.scene[o], "visible").ok() != Some(Value::Bool(false)))
        };
        let all_visible = selection.iter().all(visible);
        let some_visible = !all_visible && selection.iter().any(visible);
        let (glyph, color) = super::hierarchy::kind_icon(doc, id);
        if selection.len() > 1 {
            ui.horizontal(|ui| {
                let mut show = all_visible;
                if ui.add(egui::Checkbox::new(&mut show, t("inspector.visible")).indeterminate(some_visible)).changed()
                    && let Err(error) = doc.set_property(selection, "visible", Value::Bool(show), false)
                {
                    events.push(SceneEvent::Error(error));
                }
                ui.add(
                    egui::Label::new(RichText::new(tf("inspector.selected", &[("count", &selection.len())])).color(theme::ACCENT))
                        .truncate(),
                );
            });
            ui.label(RichText::new(t("inspect_ui.multi")).small().color(theme::TEXT_DIM));
            return;
        }

        let name = doc.name(id);
        let tags = tags_text(&registry().get_prop(&doc.world.scene[oid], "tags").unwrap_or(Value::None));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            theme::symbol_label(ui, glyph, 18.0, color);
            let width = (ui.available_width() - 52.0).max(24.0);
            if let Some(new) = text_field(ui, &mut self.text, "name", &name, true, width)
                && let Err(error) = doc.rename(id, &new)
            {
                events.push(SceneEvent::Error(error));
            }
            let eye = if all_visible { theme::icon::EYE } else { theme::icon::EYE_SLASH };
            if theme::icon_button_sized(ui, eye, !all_visible, t("inspector.visible"), 22.0).clicked()
                && let Err(error) = doc.set_property(selection, "visible", Value::Bool(!all_visible), false)
            {
                events.push(SceneEvent::Error(error));
            }
            if theme::icon_button_sized(ui, theme::icon::FRAME, false, t("inspect_ui.locate"), 22.0).clicked() {
                events.push(SceneEvent::Focus(id.clone()));
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let width = (ui.available_width() - 34.0).max(18.0);
            let identifier = egui::Button::new(RichText::new(format!("{}  #{id}", theme::icon::COPY)).size(11.5).color(theme::TEXT_DIM))
                .right_text("")
                .truncate()
                .frame(false);
            if ui.add_sized([width, 20.0], identifier).on_hover_text(format!("{}: {id}", t("inspect_ui.copy_id"))).clicked() {
                ui.ctx().copy_text(id.to_string());
            }
            let tip = if tags.is_empty() { t("inspect_ui.show_tags").to_owned() } else { format!("{}: {tags}", t("inspector.tags")) };
            if theme::icon_button_sized(ui, theme::icon::TAG, self.show_tags, &tip, 20.0).clicked() {
                self.show_tags = !self.show_tags;
            }
        });
        if self.show_tags || self.text.as_ref().is_some_and(|(key, _)| key == "tags") {
            row(ui, t("inspector.tags"), t("inspector.tags_hint"), |ui| {
                if let Some(new) = text_field(ui, &mut self.text, "tags", &tags, true, f32::INFINITY)
                    && let Err(error) = doc.set_property(selection, "tags", tags_value(&parse_tags(&new)), false)
                {
                    events.push(SceneEvent::Error(error));
                }
            });
        }
        if let Some(root) = prefab_root(doc, id)
            && let Some(instance) = doc.world.prefab_instance(&root)
        {
            let path = &instance.path;
            let button = egui::Button::new(RichText::new(format!("{}  {path}", theme::icon::PREFAB)).color(theme::INFO))
                .right_text("")
                .truncate()
                .min_size(egui::vec2(ui.available_width(), 22.0));
            if ui.add(button).on_hover_text(format!("{path}\n{}", t("inspect_ui.prefab_hint"))).clicked() {
                if let Some(relative) = checked_file(doc.root(), path, &["prefab"]) {
                    events.push(SceneEvent::OpenFile(doc.root().join(relative)));
                } else {
                    events.push(SceneEvent::Error(format!("{}: {path}", t("inspect_ui.bad_asset"))));
                }
            }
            prefab_changes(ui, doc, &root, events);
        }
    }

    /// A section generated from the component's reflected fields.
    fn component_section(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        selection: &[NodeId],
        component: &'static ComponentInfo,
        value: &Value,
        events: &mut Vec<SceneEvent>,
    ) {
        let mut cx = Cx::new(&mut self.text, &mut self.color_dirty);
        if component.name == "transform" {
            // One wide coordinate may require stacking the label above the
            // values. Apply that choice to the whole card, not one row.
            for field in component.info().fields {
                if let Some(Value::Vec3(vector)) = value.field(field.name) {
                    let min = axis_min(ui, &Meta::of(field, false), vector, 17., 3.);
                    cx.transform_axis = cx.transform_axis.max(min);
                }
            }
        }
        for id in selection.iter().rev().skip(1) {
            if let Some(other) = doc.object(id).and_then(|o| (component.get)(&doc.world.scene[o])) {
                mixed_values(component.name, value, &other, &mut cx.mixed);
            }
        }
        let needle = self.filter.trim().to_lowercase();
        let term = property_term(component.name, &needle).unwrap_or_default();
        if matches!(component.name, "body" | "body2d") {
            if let Err(error) = physics::fields(ui, &mut cx, doc, selection, component, value, term) {
                events.push(SceneEvent::Error(error));
            }
        } else if component.name == "material" {
            let mode = material::lighting(doc, selection);
            if let Some(chosen) = material::fields(ui, &mut cx, component.info(), value, term.split('.').next().unwrap_or_default(), mode)
                && let Err(error) = material::set_mode(doc, selection, chosen)
            {
                events.push(SceneEvent::Error(error));
            }
        } else if term.is_empty() && component.name != "terrain" {
            struct_fields(ui, &mut cx, component.info(), component.name, value, false);
        } else {
            for field in component.info().fields.iter().filter(|f| matches_field(component.name, f, term)) {
                if component.name == "terrain" && field.name == "heightmap" {
                    continue;
                }
                field_row(
                    ui,
                    &mut cx,
                    field,
                    false,
                    &join_path(component.name, field.name),
                    value.field(field.name).unwrap_or(&Value::None),
                );
            }
        }
        if let Err(error) = property::Menu::show(&mut cx, Some((doc, selection))) {
            events.push(SceneEvent::Error(error));
        }
        let (edits, end) = cx.finish();
        if component.name == "material" {
            self.material_assets(ui, doc, selection, events, term.split('.').next().unwrap_or_default());
        }
        self.apply(ui, doc, selection, edits, end, events);
        if component.name == "transform"
            && let [id] = selection
            && let Some(parent) = doc.parent(id)
            && let Some(oid) = doc.object(id)
        {
            let p = doc.world.scene.world_position(oid);
            let world = format!("{}: {:.3} · {:.3} · {:.3} {}", t("scene.world_position"), p.x, p.y, p.z, t("inspect_ui.metres"));
            let local = tf("inspect_ui.local_parent", &[("name", &doc.display_name(&parent))]);
            ui.add(egui::Label::new(RichText::new(&world).small().color(theme::TEXT_DIM)).wrap())
                .on_hover_text(format!("{world}\n{local}"));
        }
        if component.name == "terrain" && component.info().fields.iter().any(|f| f.name == "heightmap" && matches_field("terrain", f, term))
        {
            self.terrain_asset(ui, doc, events);
        }
    }

    fn apply(
        &mut self,
        ui: &egui::Ui,
        doc: &mut SceneDocument,
        selection: &[NodeId],
        edits: Vec<Edit>,
        end: bool,
        events: &mut Vec<SceneEvent>,
    ) {
        for e in edits {
            let result = match e.axis {
                Some((axis, x)) => doc.set_axis(selection, &e.path, axis, x, e.continuous),
                None => doc.set_property(selection, &e.path, e.value, e.continuous),
            };
            if let Err(error) = result {
                events.push(SceneEvent::Error(error));
            }
        }
        self.finish_interaction(ui, doc, end);
    }

    /// The mesh recipe. Edits go to a pending copy; it becomes one `set_mesh` when the interaction ends.
    fn mesh_section(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        id: &NodeId,
        selection: &[NodeId],
        events: &mut Vec<SceneEvent>,
    ) {
        let Some(current) = doc.mesh_source(id) else { return };
        if selection.iter().any(|other| other != id && doc.mesh_source(other).is_none_or(|s| s != current)) {
            ui.label(RichText::new(t("inspect_ui.single_mesh")).small().color(theme::TEXT_DIM));
            return;
        }
        if self.mesh_pending.as_ref().is_some_and(|(node, _)| node != id) {
            self.mesh_pending = None;
        }
        let source = self.mesh_pending.as_ref().map_or(current, |(_, s)| s.clone());
        let info = MeshSource::enum_info();
        let mut value = source.to_value();
        let mut changed = false;
        let mut commit = false;

        row(ui, t("inspector.mesh_kind"), t("inspect_ui.about_mesh"), |ui| {
            let picked = variant_combo(ui, "mesh", source.variant_name(), MESH_PRIMITIVES.iter().copied(), true);
            if let Some(new) = picked.and_then(|p| variant_default(info, p)) {
                value = new;
                changed = true;
                commit = true;
            }
        });
        let editable = MESH_PRIMITIVES.contains(&variant_of(&value));
        let mut color_dirty = false;
        let mut cx = Cx::new(&mut self.text, &mut color_dirty);
        if let Some(variant) = info.variant(variant_of(&value)) {
            cx.owner = FieldOwner::Mesh;
            variant_fields(ui, &mut cx, variant, "", &value, !editable);
        }
        if let Err(error) = property::Menu::show(&mut cx, None) {
            events.push(SceneEvent::Error(error));
        }
        let (edits, end) = cx.finish();
        for e in edits {
            changed |= set_variant_field(&mut value, &e.path, e.value);
            commit |= !e.continuous;
        }
        commit |= end;

        if changed {
            match MeshSource::from_value(&value) {
                Ok(source) => self.mesh_pending = Some((id.clone(), source)),
                Err(error) => events.push(SceneEvent::Error(error.to_string())),
            }
        }
        if commit && let Some((_, source)) = self.mesh_pending.take() {
            // Only the nodes that already have a mesh: editing a recipe must not give meshes to lights and cameras.
            let targets: Vec<NodeId> = selection.iter().filter(|n| doc.mesh_source(n).is_some()).cloned().collect();
            if let Err(error) = doc.set_mesh(&targets, &source) {
                events.push(SceneEvent::Error(error));
            }
        }
    }

    /// The script: its path (with a button to open the file) and the props it has values for.
    fn script_section(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        selection: &[NodeId],
        value: &Value,
        events: &mut Vec<SceneEvent>,
    ) {
        if selection.len() != 1 {
            ui.label(RichText::new(t("inspect_ui.single_script")).small().color(theme::TEXT_DIM));
            return;
        }
        let path = match value.field("path") {
            Some(Value::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let mut cx = Cx::new(&mut self.text, &mut self.color_dirty);
        ui.horizontal(|ui| {
            ui.label(RichText::new(t("inspector.script_path")).small().color(theme::TEXT_DIM))
                .on_hover_text(t("inspector.script_path_hint"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(format!("{}  {}", theme::icon::CODE, t("inspector.open_script"))).clicked() {
                    events.push(crate::scene::open_script(doc.root(), &path));
                }
            });
        });
        if let Some(new) = text_field(ui, cx.text, "script.path", &path, true, f32::INFINITY) {
            match checked_script(doc.root(), &new) {
                Ok(new) => cx.push("script.path", Value::Str(new), false),
                Err(message) => events.push(SceneEvent::Error(message)),
            }
        }
        if let Some(Value::Map(props)) = value.field("props") {
            let needle = self.filter.trim().to_lowercase();
            let term = property_term("script", &needle).unwrap_or_default();
            let field = term.strip_prefix("props.").unwrap_or(term);
            for (name, prop) in props {
                if !term.is_empty() && term != "props" && !name.to_lowercase().contains(field) {
                    continue;
                }
                let prop_path = format!("script.props.{name}");
                row(ui, name, "", |ui| match prop_type(prop) {
                    Some(ty) => simple_widget(ui, &mut cx, &ty, &Meta::PLAIN, &prop_path, prop),
                    None => {
                        ui.weak(value_text(prop));
                    }
                });
            }
        }
        let (edits, end) = cx.finish();
        self.apply(ui, doc, selection, edits, end, events);
    }
}

fn has_component(doc: &SceneDocument, id: &NodeId, component: &ComponentInfo) -> bool {
    doc.object(id).is_some_and(|o| (component.get)(&doc.world.scene[o]).is_some())
}

fn missing_components(doc: &SceneDocument, selection: &[NodeId]) -> Vec<&'static str> {
    registry().components.iter().filter(|c| !c.required && selection.iter().any(|id| !has_component(doc, id, c))).map(|c| c.name).collect()
}

/// Render actual field values, not just the list length or enum variant. Only visible rows need text.
fn prefab_value(v: &Value) -> String {
    let fields = |pairs: &[(String, Value)]| {
        pairs.iter().map(|(key, value)| format!("{key}: {}", prefab_value(value))).collect::<Vec<_>>().join(", ")
    };
    match v {
        Value::Str(s) => format!("{s:?}"),
        Value::Color(rgba) => {
            let [r, g, b, a] = color_to_u8(*rgba);
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        }
        Value::List(items) => format!("[{}]", items.iter().map(prefab_value).collect::<Vec<_>>().join(", ")),
        Value::Map(pairs) => format!("{{{}}}", fields(pairs)),
        Value::Enum { variant, fields: pairs } if !pairs.is_empty() => format!("{variant}({})", fields(pairs)),
        _ => value_text(v),
    }
}

fn prefab_changes(ui: &mut egui::Ui, doc: &mut SceneDocument, root: &NodeId, events: &mut Vec<SceneEvent>) {
    let id = ui.make_persistent_id(("prefab_changes", root));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    if card_header(ui, state.is_open(), theme::icon::LIST, theme::INFO, t("prefab_diff.title"), t("prefab_diff.hint")).clicked() {
        state.toggle(ui);
    }
    state.store(ui.ctx());
    if !state.is_open() {
        return;
    }
    let instance = doc.display_name(root);
    let revision = doc.revision();
    let report = match doc.prefab_diff(root) {
        Ok(report) => report,
        Err(message) => {
            ui.colored_label(theme::WARN, message);
            return;
        }
    };
    let summary = tf("prefab_diff.summary", &[("count", &report.rows.len()), ("id", root), ("name", &instance)]);
    ui.add(egui::Label::new(RichText::new(&summary).small().color(theme::TEXT_DIM)).truncate()).on_hover_text(&summary);
    for warning in &report.warnings {
        ui.add(egui::Label::new(RichText::new(warning).small().color(theme::WARN)).truncate()).on_hover_text(warning);
    }
    if report.rows.is_empty() {
        if report.warnings.is_empty() {
            ui.weak(t("prefab_diff.empty"));
        }
        return;
    }
    let mut revert = None;
    let top = ui.spacing().interact_size.y.max(21.0);
    let line = ui.text_style_height(&egui::TextStyle::Small).ceil().max(15.0);
    let height = top + 3.0 * (line + 1.0);
    egui::ScrollArea::vertical().id_salt(id).max_height(3.5 * height).auto_shrink([false, true]).show_rows(
        ui,
        height,
        report.rows.len(),
        |ui, range| {
            for row in &report.rows[range] {
                ui.push_id((&row.key, revision), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let (member, field) = row.key.rsplit_once('/').expect("canonical prefab key");
                    let target = format!("{}\n#{}", row.key, row.node);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let action = (ui.available_width() * 0.43).clamp(1.0, 72.0);
                        let width = (ui.available_width() - action - 4.0).max(1.0);
                        ui.add_sized([width, top], egui::Label::new(RichText::new(member).small().color(theme::INFO)).truncate())
                            .on_hover_text(&target);
                        if row.property().is_some() {
                            let button = egui::Button::new(RichText::new(t("prefab_diff.revert")).small()).truncate();
                            if ui.add_sized([action, top], button).on_hover_text(t("prefab_diff.revert_hint")).clicked() {
                                revert = Some(row.clone());
                            }
                        } else {
                            let label = RichText::new(t("prefab_diff.whole")).small().color(theme::TEXT_DIM);
                            ui.add_sized([action, top], egui::Label::new(label).truncate()).on_hover_text(t("prefab_diff.whole_hint"));
                        }
                    });
                    let width = ui.available_width();
                    ui.add_sized([width, line], egui::Label::new(RichText::new(field).small().strong()).truncate()).on_hover_text(target);
                    for (label, value, color) in
                        [(t("prefab_diff.source"), &row.inherited, theme::TEXT_DIM), (t("prefab_diff.local"), &row.local, theme::TEXT)]
                    {
                        let text = format!("{label}: {}", prefab_value(value));
                        ui.add_sized([width, line], egui::Label::new(RichText::new(&text).small().color(color)).truncate())
                            .on_hover_text(text);
                    }
                });
            }
        },
    );
    if let Some(row) = revert {
        if let Err(message) = doc.revert_override(root, &row) {
            events.push(SceneEvent::Error(message));
        }
        ui.ctx().request_repaint();
    }
}

fn prefab_root(doc: &SceneDocument, id: &NodeId) -> Option<NodeId> {
    use super::document::PrefabRole;
    match doc.prefab_role(id)? {
        PrefabRole::Root(_) => Some(id.clone()),
        PrefabRole::Member(root) => Some(root),
    }
}

/// A whole-component replacement is different from a per-field instance override.
/// Never infer one from a non-default numeric value.
fn whole_replacement(doc: &SceneDocument, id: &NodeId, name: &str) -> bool {
    prefab_root(doc, id)
        .and_then(|root| doc.world.prefab_instance(&root))
        .and_then(|inst| inst.replaced_components.get(id))
        .is_some_and(|items| items.iter().any(|item| item == name))
}

/// Read from the same primary *inspected* node to which edits will be written, even when locked.
fn inspected_object(doc: &SceneDocument, selection: &[NodeId]) -> Option<engine::ObjectId> {
    selection.last().and_then(|id| doc.object(id))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use eframe::egui;
    use engine::anim_graph::{AnimMachine, AnimMarker, BlendSample, BlendSpace, EventArg, MachineState, MachineTransition};
    use engine::{Fog, Shape, Vec3};

    use super::super::document::NewNode;
    use super::*;

    /// A document in a temp folder that is never written to.
    fn document() -> SceneDocument {
        let root: PathBuf = std::env::temp_dir().join("spark-editor-inspector-tests");
        SceneDocument::new_scene(&root, &root.join("a.scene"))
    }

    fn prop(doc: &SceneDocument, id: &NodeId, path: &str) -> Value {
        registry().get_prop(&doc.world.scene[doc.object(id).unwrap()], path).unwrap()
    }

    #[test]
    fn the_property_filter_matches_components_by_name_or_field() {
        let transform = registry().component("transform").unwrap();
        for label in [
            "transform",
            "position",
            "rotation",
            "scale",
            t("inspector.transform"),
            t("inspector.position"),
            t("inspector.rotation"),
            t("inspector.scale"),
        ] {
            assert!(component_matches(transform, label), "cannot find transform by {label}");
        }
        let material = registry().component("material").unwrap();
        let body = registry().component("body").unwrap();
        assert!(component_matches(material, ""), "no filter shows everything");
        assert!(component_matches(material, "MAT"), "by the component, any case");
        assert!(component_matches(material, "rough"), "by a field: roughness");
        assert!(component_matches(material, "cast shadow"), "by a field as it is shown: cast_shadow");
        let planar = registry().component("body2d").unwrap();
        for alias in ["коллайдер", "колайдер", "collider", "rigidbody", "collision", "триггер"] {
            assert!(component_matches(body, alias), "{alias}");
            assert!(component_matches(planar, alias), "{alias}");
        }
        assert!(component_matches(body, "тело 3d"));
        assert!(!component_matches(planar, "тело 3d"));
        assert!(!component_matches(body, "trigger 2d"));
        assert!(!component_matches(body, "rough"));
        assert!(component_matches(material, "material.roughness"));
        assert!(component_matches(material, "material.normal_map"));
        assert!(component_matches(transform, "transform.position.x"));
        assert!(!component_matches(body, "transform.position.x"));
        assert!(!component_matches(material, "foo.roughness"));
        for component in registry().components {
            for path in property_paths(component, &Value::None) {
                assert!(component_matches(component, &path), "cannot find a path offered by the inspector: {path}");
            }
        }
    }

    #[test]
    fn paths_are_joined_with_dots() {
        assert_eq!(join_path("body", "mass"), "body.mass");
        assert_eq!(join_path("", "ambient"), "ambient");
        assert_eq!(join_path("body.shape", "radius"), "body.shape.radius");
    }

    #[test]
    fn tags_are_parsed_trimmed_and_deduplicated() {
        assert_eq!(parse_tags(" enemy, boss ,,enemy , "), vec!["enemy".to_string(), "boss".to_string()]);
        assert!(parse_tags("  ").is_empty());
        let value = tags_value(&parse_tags("a, b"));
        assert_eq!(value, Value::List(vec![Value::Str("a".into()), Value::Str("b".into())]));
        assert_eq!(tags_text(&value), "a, b");
        assert_eq!(tags_text(&Value::None), "");
    }

    #[test]
    fn colors_round_trip_through_bytes() {
        assert_eq!(color_to_u8([1.0, 0.0, 0.5, 2.0]), [255, 0, 128, 255]);
        for bytes in [[0, 1, 127, 255], [200, 100, 50, 0]] {
            assert_eq!(color_to_u8(color_from_u8(bytes)), bytes);
        }
    }

    #[test]
    fn negative_zero_is_sanitized() {
        let z = to_shown(&Meta::PLAIN, -0.0);
        assert_eq!(z, 0.0);
        assert!(z.is_sign_positive(), "plain -0.0 becomes +0.0");
        let deg = Meta { unit: Some(Unit::Radians), ..Meta::PLAIN };
        let r = to_shown(&deg, -1.0e-12);
        assert_eq!(r, 0.0);
        assert!(r.is_sign_positive(), "tiny negative radian becomes +0.0 degrees");
    }

    #[test]
    fn radians_are_shown_as_degrees() {
        let rad = Meta { unit: Some(Unit::Radians), range: Some((1f64.to_radians(), 179f64.to_radians())), ..Meta::PLAIN };
        assert_eq!(to_shown(&rad, f64::from(45f32.to_radians())), 45.0);
        assert!((from_shown(&rad, 90.0) - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        let (lo, hi) = shown_range(&rad);
        assert!((lo - 1.0).abs() < 1e-9 && (hi - 179.0).abs() < 1e-9);
        assert_eq!(unit_suffix(&rad), " deg");
        let meters = Meta { unit: Some(Unit::Meters), ..Meta::PLAIN };
        assert_eq!(to_shown(&meters, 2.5), 2.5);
        assert_eq!(from_shown(&meters, 2.5), 2.5);
        assert_eq!(unit_suffix(&meters), " m");
        assert_eq!(unit_suffix(&Meta::PLAIN), "");
    }

    #[test]
    fn huge_bounds_are_unbounded() {
        let m = Meta { range: Some((0.0, f64::from(f32::MAX))), ..Meta::PLAIN };
        assert_eq!(shown_range(&m), (0.0, f64::INFINITY));
        assert_eq!(shown_range(&Meta::PLAIN), (f64::NEG_INFINITY, f64::INFINITY));
        let both = Meta { range: Some((f64::from(f32::MIN), f64::from(f32::MAX))), ..Meta::PLAIN };
        assert_eq!(shown_range(&both), (f64::NEG_INFINITY, f64::INFINITY));
    }

    #[test]
    fn drag_speed_prefers_the_field_step() {
        assert_eq!(drag_speed(false, &Meta { step: Some(0.25), ..Meta::PLAIN }), 0.25);
        assert_eq!(drag_speed(true, &Meta::PLAIN), 0.1);
        assert_eq!(drag_speed(false, &Meta::PLAIN), 0.02);
        assert_eq!(drag_speed(false, &Meta { range: Some((0.0, 1.0)), ..Meta::PLAIN }), 0.005);
        assert_eq!(drag_speed(false, &Meta { unit: Some(Unit::Radians), ..Meta::PLAIN }), 0.5);
        let rad_step = drag_speed(false, &Meta { unit: Some(Unit::Radians), step: Some(std::f64::consts::PI), ..Meta::PLAIN });
        assert!((rad_step - 180.0).abs() < 1e-9);
    }

    #[test]
    fn variant_defaults_decode_for_every_shape_and_primitive() {
        let shapes = Shape::enum_info();
        assert!(!is_unit_enum(shapes));
        for name in shapes.variant_names() {
            let v = variant_default(shapes, name).unwrap();
            assert_eq!(Shape::from_value(&v).unwrap().variant_name(), name);
        }
        assert_eq!(
            variant_default(shapes, "sphere"),
            Some(Value::Enum { variant: "sphere".into(), fields: vec![("radius".into(), Value::Float(0.5))] })
        );
        assert_eq!(variant_default(shapes, "nope"), None);
        let meshes = MeshSource::enum_info();
        for name in MESH_PRIMITIVES {
            let v = variant_default(meshes, name).unwrap();
            let source = MeshSource::from_value(&v).unwrap();
            assert_eq!(source.variant_name(), name);
            assert!(source.is_primitive(), "{name}");
        }
    }

    #[test]
    fn option_defaults_are_sensible() {
        let mass = Meta { range: Some((1e-6, f64::from(f32::MAX))), ..Meta::PLAIN };
        assert_eq!(default_value(&FieldType::Option(&FieldType::Float), &mass), Value::Float(1.0));
        assert_eq!(default_value(&FieldType::Float, &Meta { range: Some((2.0, 3.0)), ..Meta::PLAIN }), Value::Float(2.0));
        assert_eq!(default_value(&FieldType::Int, &Meta { range: Some((3.0, 256.0)), ..Meta::PLAIN }), Value::Int(3));
        assert_eq!(default_value(&FieldType::Color, &Meta::PLAIN), Value::Color([1.0; 4]));
        // A struct of defaults is the type's own `Default`.
        assert_eq!(default_value(&FieldType::Struct(Fog::type_info), &Meta::PLAIN), Fog::default().to_value());
        let first = default_value(&FieldType::Enum(Shape::enum_info), &Meta::PLAIN);
        assert_eq!(variant_of(&first), Shape::enum_info().variants[0].name);
    }

    #[test]
    fn prop_editors_follow_the_value_kind() {
        assert!(matches!(prop_type(&Value::Bool(true)), Some(FieldType::Bool)));
        assert!(matches!(prop_type(&Value::Int(1)), Some(FieldType::Int)));
        assert!(matches!(prop_type(&Value::Float(1.0)), Some(FieldType::Float)));
        assert!(matches!(prop_type(&Value::Str("a".into())), Some(FieldType::Str)));
        assert!(matches!(prop_type(&Value::Vec3([0.0; 3])), Some(FieldType::Vec3)));
        assert!(matches!(prop_type(&Value::Color([0.0; 4])), Some(FieldType::Color)));
        assert!(prop_type(&Value::List(Vec::new())).is_none());
        assert_eq!(value_text(&Value::List(vec![Value::Int(1)])), "[1]");
        assert_eq!(value_text(&Value::Asset("a.png".into())), "a.png");
        assert_eq!(value_text(&Value::None), "-");
    }

    #[test]
    fn a_pending_recipe_is_edited_in_place() {
        let mut v = variant_default(MeshSource::enum_info(), "cylinder").unwrap();
        assert!(set_variant_field(&mut v, "radius", Value::Float(2.0)));
        assert!(!set_variant_field(&mut v, "nope", Value::Float(2.0)));
        assert!(!set_variant_field(&mut Value::None, "radius", Value::Float(2.0)));
        assert_eq!(MeshSource::from_value(&v).unwrap(), MeshSource::Cylinder { radius: 2.0, height: 1.0, segments: 24 });
    }

    #[test]
    fn what_the_widgets_write_is_accepted_by_the_document() {
        let mut doc = document();
        let id = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let sel = [id.clone()];
        doc.add_component(&sel, "body", None).unwrap();
        doc.add_component(&sel, "light", None).unwrap();

        // Option on / off.
        let body = registry().component("body").unwrap().info();
        let mass = body.field("mass").unwrap();
        let FieldType::Option(inner) = mass.ty else { panic!("mass is optional") };
        doc.set_property(&sel, "body.mass", default_value(inner, &Meta::of(mass, false)), false).unwrap();
        assert_eq!(prop(&doc, &id, "body.mass"), Value::Float(1.0));
        doc.set_property(&sel, "body.mass", Value::None, false).unwrap();
        assert_eq!(prop(&doc, &id, "body.mass"), Value::None);

        // Switching a data enum, then editing a field of the variant.
        doc.set_property(&sel, "body.shape", variant_default(Shape::enum_info(), "capsule").unwrap(), false).unwrap();
        doc.set_property(&sel, "body.shape.radius", Value::Float(0.25), true).unwrap();
        doc.end_interaction();
        assert_eq!(prop(&doc, &id, "body.shape.radius"), Value::Float(0.25));

        // A spot angle typed in degrees is stored in radians.
        let light = registry().component("light").unwrap().info();
        let FieldType::Enum(kinds) = light.field("kind").unwrap().ty else { panic!("light.kind is an enum") };
        doc.set_property(&sel, "light.kind", variant_default(kinds(), "spot").unwrap(), false).unwrap();
        let angle = Meta::of(kinds().variant("spot").unwrap().fields.iter().find(|f| f.name == "angle").unwrap(), false);
        doc.set_property(&sel, "light.kind.angle", Value::Float(from_shown(&angle, 60.0)), false).unwrap();
        let Value::Float(stored) = prop(&doc, &id, "light.kind.angle") else { panic!("angle is a float") };
        assert_eq!(to_shown(&angle, stored), 60.0);

        // Unit enum, tags, colors.
        doc.set_property(&sel, "body.kind", Value::unit("static"), false).unwrap();
        doc.set_property(&sel, "tags", tags_value(&parse_tags("a, b")), false).unwrap();
        assert_eq!(tags_text(&prop(&doc, &id, "tags")), "a, b");
        doc.set_property(&sel, "material.color", Value::Color(color_from_u8([255, 0, 0, 255])), true).unwrap();
        doc.end_interaction();
        assert_eq!(prop(&doc, &id, "material.color"), Value::Color([1.0, 0.0, 0.0, 1.0]));

        // Environment: an optional struct turned on, edited, turned off.
        let env = Environment::type_info();
        let fog = env.field("fog").unwrap();
        let FieldType::Option(fog_ty) = fog.ty else { panic!("fog is optional") };
        doc.set_environment("fog", default_value(fog_ty, &Meta::of(fog, false)), false).unwrap();
        assert_eq!(doc.world.scene.fog, Some(Fog::default()));
        doc.set_environment("fog.near", Value::Float(3.0), false).unwrap();
        assert_eq!(doc.world.scene.fog.map(|f| f.near), Some(3.0));
        doc.set_environment("fog", Value::None, false).unwrap();
        assert_eq!(doc.world.scene.fog, None);
    }

    #[test]
    fn picker_fills_only_missing_components_and_keeps_mixed_transforms_undoable() {
        let mut doc = document();
        let cube = doc.create(&NewNode::cube(), None, Vec3::new(1.0, 2.0, 3.0)).unwrap();
        let light = doc.create(&NewNode::PointLight, None, Vec3::new(4.0, 5.0, 6.0)).unwrap();
        doc.set_property(std::slice::from_ref(&light), "light.intensity", Value::Float(3.0), false).unwrap();
        let targets = [cube.clone(), light.clone()];
        doc.set_selection(targets.to_vec());
        let mut panel = InspectorPanel::default();
        panel.open_components(&mut doc);
        assert!(missing_components(&doc, &targets).contains(&"light"), "the primary already has a light");
        picker::attach(&mut doc, &targets, "light", "").unwrap();
        assert!(!missing_components(&doc, &targets).contains(&"light"));
        assert_eq!(prop(&doc, &light, "light.intensity"), Value::Float(3.0));
        doc.set_axis(&targets, "transform.position", 0, 10.0, false).unwrap();
        assert_eq!(prop(&doc, &cube, "transform.position"), Value::Vec3([10.0, 2.0, 3.0]));
        assert_eq!(prop(&doc, &light, "transform.position"), Value::Vec3([10.0, 5.0, 6.0]));
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert!(missing_components(&doc, &targets).contains(&"light"));
        assert_eq!(prop(&doc, &light, "light.intensity"), Value::Float(3.0));
        assert_eq!(prop(&doc, &cube, "transform.position"), Value::Vec3([1.0, 2.0, 3.0]));
        doc.redo().unwrap();
        doc.redo().unwrap();
        assert!(!missing_components(&doc, &targets).contains(&"light"));
        assert_eq!(prop(&doc, &light, "transform.position"), Value::Vec3([10.0, 5.0, 6.0]));
        // Same primary, different target set: an open picker must never survive that transition.
        doc.select(light.clone());
        assert!(panel.synchronize(&mut doc, std::slice::from_ref(&light)));
        assert!(panel.picker.is_none());
        assert!(panel.matches_selection(&doc));
        panel.locked = Some(cube.clone());
        assert!(!panel.matches_selection(&doc));
        doc.select(cube);
        assert!(panel.matches_selection(&doc));
        doc.clear_selection();
        assert!(!panel.matches_selection(&doc));
    }

    #[test]
    fn material_shading_preserves_dormant_data_and_undoes_the_group_once() {
        use material::{Shading, lighting, set_mode};
        let mut doc = document();
        let a = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let b = doc.create(&NewNode::cube(), None, Vec3::X).unwrap();
        let selection = [a.clone(), b.clone()];
        set_mode(&mut doc, &selection, Shading::Pbr).unwrap();
        doc.set_property(std::slice::from_ref(&a), "material.roughness", Value::Float(0.375), false).unwrap();
        set_mode(&mut doc, std::slice::from_ref(&a), Shading::Unlit).unwrap();
        assert_eq!(prop(&doc, &a, "material.pbr"), Value::Bool(true));
        set_mode(&mut doc, std::slice::from_ref(&b), Shading::Lit).unwrap();
        assert_eq!(lighting(&doc, &selection).mode, None);
        set_mode(&mut doc, &selection, Shading::Pbr).unwrap();
        assert_eq!(lighting(&doc, &selection).mode, Some(Shading::Pbr));
        assert_eq!(prop(&doc, &a, "material.roughness"), Value::Float(0.375));
        set_mode(&mut doc, &selection, Shading::Pbr).unwrap();
        doc.undo().unwrap();
        assert_eq!(lighting(&doc, &selection[..1]).mode, Some(Shading::Unlit));
        assert_eq!(lighting(&doc, &selection[1..]).mode, Some(Shading::Lit));
        assert_eq!(prop(&doc, &a, "material.roughness"), Value::Float(0.375));
    }

    #[test]
    fn paste_local_transform_keeps_unrelated_fields_and_can_be_reversed_once() {
        assert_eq!(linked_scale([2.0, 4.0, 3.0], 1, 6.0), Some([3.0, 6.0, 4.5]));
        assert!(linked_scale([0.0, 1.0, 1.0], 0, 2.0).is_none());
        let mut doc = document();
        let a = doc.create(&NewNode::cube(), None, engine::Vec3::new(1.0, 2.0, 3.0)).unwrap();
        let b = doc.create(&NewNode::cube(), None, engine::Vec3::ZERO).unwrap();
        doc.set_property(std::slice::from_ref(&a), "transform.scale", Value::Vec3([2.0, 4.0, 3.0]), false).unwrap();
        let source = TransformFields::read(&doc, &a).unwrap();
        let before = TransformFields::read(&doc, &b).unwrap();
        let name = doc.name(&b);
        source.apply(&mut doc, std::slice::from_ref(&b)).unwrap();
        assert_eq!(TransformFields::read(&doc, &b).unwrap().0, source.0);
        assert_eq!(doc.name(&b), name);
        doc.undo().unwrap();
        assert_eq!(TransformFields::read(&doc, &b).unwrap().0, before.0);
        doc.redo().unwrap();
        assert_eq!(TransformFields::read(&doc, &b).unwrap().0, source.0);
    }

    #[test]
    fn opening_the_property_menu_does_not_edit_and_reset_is_one_undo() {
        use egui::{Event, PointerButton};
        let mut doc = document();
        let node = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let one = std::slice::from_ref(&node);
        material::set_mode(&mut doc, one, material::Shading::Pbr).unwrap();
        let key = "material.roughness";
        let initial = prop(&doc, &node, key);
        let edited = Value::Float(0.375);
        doc.set_property(one, key, edited.clone(), false).unwrap();
        doc.select(node.clone());
        let mut panel = InspectorPanel::default();
        panel.prepare_scene(&doc);
        panel.filter = key.into();
        let mut events = Vec::new();
        let ctx = egui::Context::default();
        let mut frame = |doc: &mut SceneDocument, input| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 680.))),
                events: input,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| panel.ui(ui, doc, &mut events));
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|s| {
                    let egui::Shape::Text(text) = s.shape else { return None };
                    let pos = text.visual_bounding_rect().center();
                    s.clip_rect.contains(pos).then(|| (text.galley.text().to_owned(), pos))
                })
                .collect::<Vec<_>>()
        };
        let pos = |text: &str, labels: &[(String, egui::Pos2)]| {
            labels.iter().find(|(s, _)| s.eq_ignore_ascii_case(text)).unwrap_or_else(|| panic!("missing {text}: {labels:?}")).1
        };
        let click =
            |p, button| [true, false].map(|pressed| Event::PointerButton { pos: p, pressed, button, modifiers: Default::default() });
        frame(&mut doc, vec![]);
        let field = pos(t("inspect_ui.roughness"), &frame(&mut doc, vec![]));
        let [down, up] = click(field, PointerButton::Secondary);
        frame(&mut doc, vec![Event::PointerMoved(field), down]);
        frame(&mut doc, vec![up]);
        let reset = pos(t("inspect_ui.reset_value"), &frame(&mut doc, vec![]));
        assert_eq!(prop(&doc, &node, key), edited);
        let [down, up] = click(reset, PointerButton::Primary);
        frame(&mut doc, vec![Event::PointerMoved(reset), down]);
        frame(&mut doc, vec![up]);
        assert!(events.is_empty());
        assert_eq!(prop(&doc, &node, key), initial);
        doc.undo().unwrap();
        assert_eq!(prop(&doc, &node, key), edited);
    }

    #[test]
    fn pinned_target_and_filter_stay_in_view_and_transform_columns_align() {
        let mut doc = document();
        let parent = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let target = doc.create(&NewNode::cube(), Some(&parent), Vec3::new(-12345.625, 0., 0.)).unwrap();
        doc.rename(&parent, "Root").unwrap();
        doc.rename(&target, "Hull").unwrap();
        doc.select(parent);
        let mut panel = InspectorPanel::default();
        panel.prepare_scene(&doc);
        panel.locked = Some(target);
        let mut events = Vec::new();
        for width in [320., 380., 440.] {
            let ctx = egui::Context::default();
            theme::apply(&ctx, 1.);
            let mut draw = |panel: &mut InspectorPanel| {
                let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 458.));
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
                    child.set_clip_rect(dock);
                    panel.ui(&mut child, &mut doc, &mut events);
                });
                out.textures_delta.clear();
                out.shapes
                    .into_iter()
                    .filter_map(|shape| {
                        let egui::Shape::Text(text) = shape.shape else { return None };
                        let pos = text.visual_bounding_rect().center();
                        shape.clip_rect.intersect(dock).contains(pos).then(|| (text.galley.text().to_owned(), pos))
                    })
                    .collect::<Vec<_>>()
            };
            let first = draw(&mut panel);
            let xs: Vec<_> = first.iter().filter(|(s, _)| s == "X").take(3).map(|(_, pos)| pos.x).collect();
            assert_eq!(xs.len(), 3, "missing transform axis at {width}: {xs:?}");
            assert!(xs.iter().all(|x| (x - xs[0]).abs() <= 1.), "misaligned at {width}: {xs:?}");
            panel.reveal = Some("material");
            // Scroll targets are applied at the end of the frame.
            draw(&mut panel);
            let after = draw(&mut panel);
            for (name, y) in [("Hull", 30.), ("Root", 30.), (t("inspect_ui.filter_fields"), 70.)] {
                assert!(after.iter().any(|(s, p)| s.contains(name) && p.y < y), "lost {name} at {width}: {after:?}");
            }
        }
        assert!(events.is_empty());
    }

    #[test]
    fn short_inspector_shows_the_first_transform_field_without_scrolling() {
        let mut doc = document();
        let id = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.select(id);
        let mut panel = InspectorPanel::default();
        let mut events = Vec::new();
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        // Logical dock size in a 1366 × 768 window at 150% editor zoom. No system DPI change.
        for (size, rows) in [(egui::vec2(258.0, 110.0), 1), (egui::vec2(270.0, 196.0), 3)] {
            let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
                child.set_clip_rect(dock);
                panel.ui(&mut child, &mut doc, &mut events);
            });
            out.textures_delta.clear();
            for label in [t("inspector.transform"), t("inspector.position"), "X", "Y", "Z"] {
                let axis = matches!(label, "X" | "Y" | "Z");
                let visible = out
                    .shapes
                    .iter()
                    .filter(|shape| {
                        let egui::Shape::Text(text) = &shape.shape else {
                            return false;
                        };
                        let matches = if axis { text.galley.text() == label } else { text.galley.text().contains(label) };
                        matches && shape.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect())
                    })
                    .count();
                let needed = if axis { rows } else { 1 };
                assert!(visible >= needed, "{label}: {visible} of {needed} visible in {size:?}");
            }
        }
        assert!(events.is_empty());
    }

    #[test]
    fn mesh_captions_and_search_keep_the_raw_recipe_keys() {
        let plane = MeshSource::Plane { width: 4.0, depth: 6.0, tile: None, cell: None, surface: false };
        assert_eq!(variant_caption("mesh", plane.variant_name()), t("hierarchy.plane"));
        assert_eq!(variant_caption("body.shape", "plane"), "plane");
        assert_eq!(field_label("width", false), None);
        assert!(mesh_matches(&plane, &t("mesh_ui.width").to_lowercase()));
        assert!(mesh_matches(&plane, "depth"));
        assert!(!mesh_matches(&plane, "radius"));
        for variant in MeshSource::enum_info().variants {
            for field in variant.fields {
                assert!(mesh_label(field.name).is_some(), "unlabelled mesh field {}", field.name);
            }
        }
        let mut recipe = plane.to_value();
        assert!(set_variant_field(&mut recipe, "depth", Value::Float(7.5)));
        let Ok(MeshSource::Plane { depth, .. }) = MeshSource::from_value(&recipe) else { panic!("recipe kind changed") };
        assert_eq!(depth, 7.5);
    }

    #[test]
    fn environment_labels_are_scoped_to_the_scene_not_node_or_recipe_fields() {
        for path in ["ambient", "background", "sun", "sun.direction", "sun.color", "sun.intensity", "fog.near", "fog.far", "sky.lighting"] {
            assert!(field_label(path, true).is_some(), "{path} has no scene label");
            assert_eq!(field_label(path, false), None);
        }
        assert_eq!(field_label("custom.direction", true), None);
        assert_eq!(field_label("transform.position", true), None);
        assert_eq!(field_label("script.props.ambient", false), None);
    }

    #[test]
    fn sun_direction_fits_the_short_dock_and_wraps_in_a_narrow_one() {
        for (width, height) in [(260.0, 154.0), (270.0, 154.0), (180.0, 225.0)] {
            let ctx = egui::Context::default();
            theme::apply(&ctx, 1.5);
            let mut doc = document();
            let direction = Vec3::new(-0.5512, -0.75, -0.25);
            doc.world.scene.sun.direction = direction;
            let mut panel = InspectorPanel::default();
            let mut events = Vec::new();
            let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
                child.set_clip_rect(dock);
                panel.ui(&mut child, &mut doc, &mut events);
            });
            out.textures_delta.clear();
            let visible = |label: &str| {
                out.shapes
                    .iter()
                    .find_map(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape
                            && text.galley.text().trim_start_matches(['-', '−']) == label
                            && shape.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect())
                        {
                            return Some(text.visual_bounding_rect().center().y);
                        }
                        None
                    })
                    .unwrap_or_else(|| panic!("{label} is clipped in a {width} pt dock"))
            };
            let [x, y, z] = ["X", "Y", "Z"].map(visible);
            for value in ["0.5512", "0.75", "0.25"] {
                visible(value);
            }
            if width >= 260.0 {
                assert!((x - y).abs() < 1.0 && (x - z).abs() < 1.0, "wrapped axes at {width} pt: {x}, {y}, {z}");
            } else {
                assert!(z > x, "axes squeezed onto one row at {width} pt");
            }
            assert_eq!(doc.world.scene.sun.direction, direction);
            assert!(events.is_empty());
        }
    }

    #[test]
    fn narrow_vector_editor_wraps_instead_of_losing_the_last_axis() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(140.0);
            let mut buffer = None;
            let mut dirty = false;
            let mut cx = Cx::new(&mut buffer, &mut dirty);
            let rect = ui
                .horizontal(|ui| {
                    vector(ui, &mut cx, &Meta::PLAIN, "material.data", [-123.4567, 0.0, 0.5, -12.345], Value::Vec4);
                })
                .response
                .rect;
            assert!(rect.width() <= 141.0, "last axis exceeds the dock: {rect:?}");
            assert!(rect.height() >= 2.0 * ui.spacing().interact_size.y, "all axes forced onto one line");
            assert!(cx.edits.is_empty());
        });
        out.textures_delta.clear();
    }

    #[test]
    fn locked_inspector_keeps_the_pinned_nodes_colliders_and_undo() {
        let mut doc = document();
        let a = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let b = doc.create(&NewNode::cube(), None, Vec3::X).unwrap();
        for (id, parts) in [(&a, 2), (&b, 1)] {
            let sel = std::slice::from_ref(id);
            doc.add_component(sel, "body", None).unwrap();
            let value = vec![ColliderPart::default(); parts].to_val();
            doc.set_property(sel, COLLIDERS, value, false).unwrap();
        }
        let panel = InspectorPanel { locked: Some(a.clone()), ..Default::default() };
        doc.select(b.clone());
        let targets = panel.targets(&doc).to_vec();
        assert_eq!(doc.primary(), Some(&b));
        let oid = inspected_object(&doc, &targets).unwrap();
        assert_eq!(Some(oid), doc.object(&a));
        let before_a = prop(&doc, &a, COLLIDERS);
        let before_b = prop(&doc, &b, COLLIDERS);
        let parts = &doc.world.scene[oid].body.as_ref().unwrap().colliders;
        let edit = Edit {
            path: join_path(&part_prefix(0), "position"),
            value: Value::Vec3([3.0, 0.0, 0.0]),
            continuous: false,
            axis: Some((0, 3.0)),
        };
        let result = collider_edit(parts, vec![(0, edit)], None).unwrap().unwrap();
        doc.set_property(&targets, &result.path, result.value, false).unwrap();
        let after = Vec::<ColliderPart>::from_val(&prop(&doc, &a, COLLIDERS)).unwrap();
        assert_eq!(after.len(), 2);
        assert_eq!(after[0].position, Vec3::new(3.0, 0.0, 0.0));
        assert_eq!(after[1], ColliderPart::default());
        assert_eq!(prop(&doc, &b, COLLIDERS), before_b);
        doc.undo().unwrap();
        assert_eq!(prop(&doc, &a, COLLIDERS), before_a);
        assert_eq!(prop(&doc, &b, COLLIDERS), before_b);
    }

    #[test]
    fn editing_collider_parts_round_trips_through_one_undo_per_interaction() {
        let mut doc = document();
        let id = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let sel = std::slice::from_ref(&id);
        doc.add_component(sel, "body", None).unwrap();
        let legacy = variant_default(Shape::enum_info(), "cylinder").unwrap();
        doc.set_property(sel, "body.shape", legacy.clone(), false).unwrap();
        doc.set_property(sel, "body.friction", Value::Float(0.25), false).unwrap();

        let read = |doc: &SceneDocument| Vec::<ColliderPart>::from_val(&prop(doc, &id, COLLIDERS)).unwrap();
        let apply = |doc: &mut SceneDocument, edits, action| {
            let e = collider_edit(&read(doc), edits, action).unwrap().unwrap();
            assert_eq!(e.path, COLLIDERS);
            assert_eq!(e.axis, None);
            doc.set_property(sel, &e.path, e.value, e.continuous).unwrap();
        };
        apply(&mut doc, Vec::new(), Some(ColliderAction::Add));
        assert_eq!(read(&doc), [ColliderPart::default()]);
        apply(&mut doc, Vec::new(), Some(ColliderAction::Add));
        let field =
            |index, name, value, continuous, axis| (index, Edit { path: join_path(&part_prefix(index), name), value, continuous, axis });
        let capsule = variant_default(Shape::enum_info(), "capsule").unwrap();
        apply(&mut doc, vec![field(0, "shape", capsule, false, None)], None);
        let before = read(&doc);
        for radius in [1.25, 1.75] {
            apply(&mut doc, vec![field(0, "shape.radius", Value::Float(radius), true, None)], None);
        }
        doc.end_interaction();
        assert!(matches!(read(&doc)[0].shape, Shape::Capsule { radius: 1.75, .. }));
        doc.undo().unwrap();
        assert_eq!(read(&doc), before, "both drag updates were one command");
        doc.redo().unwrap();
        apply(
            &mut doc,
            vec![
                field(1, "position", Value::Vec3([2.0, 0.0, 0.0]), true, Some((0, 2.0))),
                field(1, "position", Value::Vec3([0.0, -1.0, 0.0]), true, Some((1, -1.0))),
                field(1, "shape.size", Value::Vec3([1.0, 1.0, 4.0]), true, Some((2, 4.0))),
            ],
            None,
        );
        doc.end_interaction();
        let edited = read(&doc);
        assert_eq!(edited[1].position, Vec3::new(2.0, -1.0, 0.0));
        assert_eq!(edited[1].shape, Shape::Box { size: Vec3::new(1.0, 1.0, 4.0) });
        doc.undo().unwrap();
        assert_eq!(read(&doc)[1], ColliderPart::default());
        doc.redo().unwrap();
        assert_eq!(read(&doc), edited);

        apply(&mut doc, Vec::new(), Some(ColliderAction::Remove(0)));
        assert_eq!(read(&doc), [edited[1].clone()]);
        apply(&mut doc, Vec::new(), Some(ColliderAction::Remove(0)));
        assert!(read(&doc).is_empty());
        assert_eq!(prop(&doc, &id, "body.shape"), legacy);
        assert_eq!(prop(&doc, &id, "body.friction"), Value::Float(0.25));
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(read(&doc), edited);
        doc.redo().unwrap();
        doc.redo().unwrap();
        assert!(read(&doc).is_empty());
    }

    /// Every field the panel generates a widget for has a value of a shape the widget understands (no field falls
    /// back to the read-only text by mistake).
    #[test]
    fn every_visible_field_of_every_component_has_an_editor() {
        fn check(ty: &FieldType, v: &Value, path: &str) {
            match (ty, v) {
                (FieldType::Option(_), Value::None) => {}
                (FieldType::Option(inner), v) => check(inner, v, path),
                (FieldType::Struct(info), Value::Map(_)) => check_fields(info().fields, v, path),
                (FieldType::Enum(info), Value::Enum { variant, .. }) => {
                    check_fields(info().variant(variant).unwrap_or_else(|| panic!("{path}: variant {variant}")).fields, v, path)
                }
                // A list is shown by its items: a state, a blend-space sample and a marker payload are values of
                // their own, so the panel must have an editor for every field of them too.
                (FieldType::List(inner), Value::List(items)) => {
                    for (i, item) in items.iter().enumerate() {
                        check(inner, item, &format!("{path}[{i}]"));
                    }
                }
                (FieldType::List(_) | FieldType::NodeRef | FieldType::Asset(_), _) => {}
                (FieldType::Bool, Value::Bool(_))
                | (FieldType::Int, Value::Int(_))
                | (FieldType::Float, Value::Float(_))
                | (FieldType::Str, Value::Str(_))
                | (FieldType::Vec2, Value::Vec2(_))
                | (FieldType::Vec3, Value::Vec3(_))
                | (FieldType::Vec4, Value::Vec4(_))
                | (FieldType::Color, Value::Color(_)) => {}
                (ty, v) => panic!("{path}: no editor for {ty:?} holding {v:?}"),
            }
        }
        fn check_fields(infos: &'static [FieldInfo], value: &Value, prefix: &str) {
            for f in infos.iter().filter(|f| !f.flags.contains(FieldFlags::HIDDEN) && !f.flags.contains(FieldFlags::TRANSIENT)) {
                let path = join_path(prefix, f.name);
                check(&f.ty, value.field(f.name).unwrap_or_else(|| panic!("{path}: missing")), &path);
            }
        }

        let mut doc = document();
        let id = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        for name in [
            "body",
            "light",
            "camera",
            "particles",
            "animator",
            "vehicle",
            "cloth",
            "trail",
            "spline",
            "decal",
            "reflection_probe",
            "camera_rig",
            "destructible",
            "terrain",
            "nav_agent",
            "nav_obstacle",
        ] {
            doc.add_component(std::slice::from_ref(&id), name, None).unwrap();
        }
        let planar = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.add_component(std::slice::from_ref(&planar), "body2d", None).unwrap();
        for c in registry().components.iter().filter(|c| c.name != "script") {
            let owner = if c.name == "body2d" { &planar } else { &id };
            let o = &doc.world.scene[doc.object(owner).unwrap()];
            let value = (c.get)(o).unwrap_or_else(|| panic!("{} is present", c.name));
            check_fields(c.info().fields, &value, c.name);
        }
        // The animator is a component like particles: the panel reads a state, its blend space and a marker payload.
        let animated = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let machine = AnimMachine {
            initial: "idle".into(),
            states: vec![MachineState {
                name: "idle".into(),
                blend_space: Some(BlendSpace {
                    x: "speed".into(),
                    y: Some("strafe".into()),
                    samples: vec![BlendSample { x: 0.0, y: 1.0, clip: "walk".into() }],
                }),
                ..MachineState::default()
            }],
            transitions: vec![MachineTransition { to: "idle".into(), when: vec!["speed > 0.1".into()], ..MachineTransition::default() }],
            triggers: vec!["jump".into()],
            events: vec![AnimMarker {
                clip: "walk".into(),
                time: 0.5,
                name: "footstep".into(),
                payload: vec![EventArg { name: "damage".into(), number: Some(10.0), ..EventArg::default() }],
            }],
        };
        let animator = registry().component("animator").expect("the animator component is in the registry");
        doc.add_component(std::slice::from_ref(&animated), "animator", Some(machine.to_value())).unwrap();
        let object = doc.object(&animated).unwrap();
        let value = (animator.get)(&doc.world.scene[object]).expect("the object carries the animator");
        check_fields(animator.info().fields, &value, "animator");
        // A state and its blend space are values of their own, not text: every field of them has a widget.
        let FieldType::List(states) = &animator.info().field("states").expect("the animator has states").ty else {
            panic!("animator.states is a list of states")
        };
        assert!(matches!(value.field("states"), Some(Value::List(items)) if !items.is_empty()), "the machine has a state to show");
        let FieldType::Struct(state) = &**states else { panic!("a state is a struct") };
        assert!(state().field("clip").is_some() && state().field("blend_space").is_some(), "a state shows its clip or blend space");
        check_fields(MachineState::type_info().fields, &machine.states[0].to_value(), "animator.states[0]");
        let blend = machine.states[0].blend_space.clone().unwrap();
        check_fields(BlendSpace::type_info().fields, &blend.to_value(), "animator.states[0].blend_space");
        assert!(animator.info().field("events").is_some(), "and the marker payloads are fields of the component");
        check_fields(Environment::type_info().fields, &Environment::of(&doc.world.scene).to_value(), "");
    }

    /// The panel draws without a window: the environment, then a node with every component.
    #[test]
    fn the_panel_draws_the_environment_and_a_full_node() {
        let mut doc = document();
        let mut panel = InspectorPanel::default();
        let mut events = Vec::new();
        let ctx = egui::Context::default();
        let frame = |doc: &mut SceneDocument, panel: &mut InspectorPanel, events: &mut Vec<SceneEvent>| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| panel.ui(ui, doc, events));
            // No renderer in a test: the font atlas upload is dropped on purpose.
            out.textures_delta.clear();
        };
        frame(&mut doc, &mut panel, &mut events);

        let id = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        let sel = [id.clone()];
        for name in [
            "body",
            "light",
            "camera",
            "particles",
            "animator",
            "vehicle",
            "cloth",
            "trail",
            "spline",
            "decal",
            "reflection_probe",
            "camera_rig",
            "destructible",
            "terrain",
            "nav_agent",
            "nav_obstacle",
        ] {
            doc.add_component(&sel, name, None).unwrap();
        }
        let script = Value::Map(vec![
            ("path".to_string(), Value::Str("src/door.luau".into())),
            ("props".to_string(), Value::Map(vec![("speed".to_string(), Value::Float(2.0)), ("open".to_string(), Value::Bool(false))])),
        ]);
        doc.add_component(&sel, "script", Some(script)).unwrap();
        doc.set_property(&sel, "body.shape", variant_default(Shape::enum_info(), "capsule").unwrap(), false).unwrap();
        doc.set_selection(sel.to_vec());
        let revision = doc.revision();
        frame(&mut doc, &mut panel, &mut events);
        frame(&mut doc, &mut panel, &mut events);
        assert_eq!(events, Vec::new(), "drawing reports nothing");
        assert_eq!(doc.revision(), revision, "drawing changes nothing");
    }
}

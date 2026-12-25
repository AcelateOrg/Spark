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
use spark_reflect::{
    AssetKind, EnumInfo, FieldFlags, FieldInfo, FieldType, Reflect, ReflectEnum, ReflectField, TypeInfo, Unit, Value, VariantInfo,
};

use super::SceneEvent;
use super::document::SceneDocument;
use crate::i18n::{t, tf};
use crate::theme;

mod captions;
pub(crate) mod curves;
mod explain;
mod favorites;
mod lists;
pub(crate) mod material;
mod math;
mod physics;
mod picker;
mod property;
mod terrain;

pub use terrain::TerrainTarget;

/// The name of a component in the user's language.
pub(crate) fn component_title(name: &str) -> String {
    registry().component(name).map_or_else(|| theme::pretty(name), |c| picker::describe(c.name).title.to_owned())
}

/// The name of a property in the user's language, by its full path.
pub(crate) fn property_title(path: &str, environment: bool) -> String {
    if let Some((_, prop)) = path.strip_prefix("script:").and_then(|rest| rest.split_once('#')) {
        return theme::pretty(prop);
    }
    match path {
        "visible" => return t("inspector.visible").to_owned(),
        "tags" => return t("inspector.tags").to_owned(),
        "script.path" => return t("inspector.script_path").to_owned(),
        _ if !path.contains('.') && !environment => return component_title(path),
        _ => {}
    }
    field_label(path, environment).map_or_else(|| theme::pretty(path.rsplit('.').next().unwrap_or(path)), str::to_owned)
}

/// Width of the label column: a share of the panel, within limits.
fn label_width(ui: &egui::Ui) -> f32 {
    let fraction = ui.data(|d| d.get_temp::<f32>(egui::Id::new("property-label-share"))).unwrap_or(0.35);
    (ui.available_width() * fraction).clamp(78., (ui.available_width() - 85.).clamp(78., 280.))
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
        Some(Unit::Radians | Unit::Degrees) => "°".into(),
        Some(u) => format!(" {}", unit_symbol(u)),
    }
}

/// The unit as people write it in the language of the editor.
fn unit_symbol(unit: Unit) -> &'static str {
    match unit {
        Unit::Meters => t("units.m"),
        Unit::Seconds => t("units.s"),
        Unit::Kilograms => t("units.kg"),
        Unit::MetersPerSecond => t("units.m_s"),
        Unit::MetersPerSecondSquared => t("units.m_s2"),
        Unit::RadiansPerSecond => t("units.rad_s"),
        Unit::Hertz => t("units.hz"),
        Unit::Radians | Unit::Degrees | Unit::Percent => unit.symbol(),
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

/// Writes a value somewhere inside another one: `on` or `kind.radius`. False when there is no such place.
fn set_inside(v: &mut Value, path: &str, value: Value) -> bool {
    let (name, rest) = path.split_once('.').map_or((path, None), |(name, rest)| (name, Some(rest)));
    let slot = match v {
        Value::Map(fields) | Value::Enum { fields, .. } => fields.iter_mut().find(|(k, _)| k == name).map(|(_, v)| v),
        Value::List(items) => name.parse::<usize>().ok().and_then(|i| items.get_mut(i)),
        _ => None,
    };
    match (slot, rest) {
        (Some(slot), Some(rest)) => set_inside(slot, rest, value),
        (Some(slot), None) => {
            *slot = value;
            true
        }
        (None, _) => false,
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
    /// `+=5` typed over several objects: each one changes its own value.
    change: Option<(char, f64)>,
}

mod input;
use input::{TextBuffer, number, text_field};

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
    /// An open picker holds an uncommitted color for this selection.
    color_dirty: &'a mut bool,
    /// Mixed values across the selection: the property path or a specific vector axis.
    mixed: HashSet<String>,
    colors: Colors,
    affected: String,
    overrides: std::collections::HashMap<String, (String, String)>,
    revert: Option<String>,
    link_scale: bool,
    multiple: bool,
    /// The selection is locked: values can be read and copied, not changed.
    read_only: bool,
    highlight: Option<usize>,
    menu: Option<property::Menu>,
    /// Folder of the project, for fields that name a file of it.
    root: Option<std::path::PathBuf>,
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
            colors: Default::default(),
            affected: String::new(),
            overrides: Default::default(),
            revert: None,
            link_scale: false,
            multiple: false,
            read_only: false,
            highlight: None,
            menu: None,
            root: None,
        }
    }

    fn push(&mut self, path: &str, value: Value, continuous: bool) {
        self.edits.push(Edit { path: path.to_string(), value, continuous, axis: None, change: None });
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
        let width = label_width(ui);
        let full_width = ui.available_width();
        let shown = theme::pretty(label);
        let mut job = egui::text::LayoutJob::simple_singleline(shown.clone(), egui::TextStyle::Body.resolve(ui.style()), theme::TEXT_DIM);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width - 3.);
        job.wrap.max_rows = if doc.starts_with("script.props.") { 3 } else { 2 };
        job.wrap.break_anywhere = false;
        let galley = ui.painter().layout_job(job);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, ui.spacing().interact_size.y.max(galley.size().y)), egui::Sense::hover());
        if full_width >= 205. {
            let divider = egui::Rect::from_center_size(rect.right_center() + egui::vec2(2., 0.), egui::vec2(6., rect.height()));
            let response = ui
                .interact(divider, ui.next_auto_id().with("resize-caption"), egui::Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            let id = egui::Id::new("property-label-share");
            if response.double_clicked() {
                ui.data_mut(|d| d.remove::<f32>(id));
            } else if response.dragged()
                && let Some(pos) = response.interact_pointer_pos()
            {
                ui.data_mut(|d| d.insert_temp(id, ((pos.x - rect.left()) / full_width).clamp(0.24, 0.65)));
            }
            if response.hovered() || response.dragged() {
                ui.painter().vline(divider.center().x, divider.y_range(), (2., theme::ACCENT));
            }
        }
        let whole = egui::Rect::from_min_size(rect.min, egui::vec2(full_width, rect.height()));
        if ui.rect_contains_pointer(whole) {
            ui.painter().rect_filled(whole, 3., egui::Color32::from_white_alpha(8));
            ui.painter().vline(rect.left() - 2., rect.shrink(3.).y_range(), (2., theme::ACCENT));
        }
        let clipped = galley.elided;
        ui.painter_at(rect).galley(rect.left_center() - egui::vec2(0., galley.size().y * 0.5), galley, theme::TEXT_DIM);
        let copy = doc.starts_with("script.props.") || doc.starts_with("body") || doc.starts_with("camera.");
        let response = ui.interact(
            rect.shrink2(egui::vec2(2., 0.)),
            ui.next_auto_id().with("property-name"),
            if copy { egui::Sense::click() } else { egui::Sense::hover() },
        );
        if copy && response.clicked() {
            ui.ctx().copy_text(doc.to_owned());
        }
        let tip = match (doc.is_empty(), shown == label) {
            (true, true) => String::new(),
            (true, false) => label.to_string(),
            (false, _) => format!("{label}\n\n{doc}"),
        };
        if clipped || !tip.is_empty() {
            response.on_hover_text(if clipped && shown != label {
                format!("{shown}\n{tip}")
            } else if tip.is_empty() {
                shown
            } else {
                tip
            });
        }
        add(ui)
    })
    .response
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
    let badge_w = if compact { 16. } else { 18. };
    let padding = if compact { 2.0 } else { ui.spacing().button_padding.x };
    // Measure the actual DragValue style at its maximum precision. A monospace estimate
    // wraps even ordinary negative directions with the editor's proportional buttons.
    let min_axis = if path.starts_with("transform.") { 52. } else { axis_min(ui, meta, &a, badge_w, padding) };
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
                                egui::vec2(badge_w, row_h),
                                if can_reset { egui::Sense::click() } else { egui::Sense::hover() },
                            );
                            if can_reset {
                                let reset = if matches!(path, "transform.scale" | "material.tiling") { 1.0 } else { 0.0 };
                                let mut apply = hit.double_clicked();
                                hit.context_menu(|ui| {
                                    if ui.button(format!("{} · {}", t("shell.reset_axis"), AXIS_LABELS[i])).clicked() {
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
                                        change: None,
                                    });
                                }
                                hit.clone().on_hover_text(t("shell.axis_hint")).on_hover_cursor(egui::CursorIcon::PointingHand);
                            }
                            let cr = egui::CornerRadius { nw: theme::RADIUS, sw: theme::RADIUS, ne: 0, se: 0 };
                            hit.clone().widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    can_reset,
                                    input::accessible_name(&format!("{path}#{i}")),
                                )
                            });
                            let highlighted = cx.highlight == Some(i);
                            let bg = if highlighted {
                                theme::AXES[i]
                            } else if hit.hovered() {
                                theme::RAISED
                            } else {
                                theme::INPUT_BG
                            };
                            ui.painter().rect_filled(badge, cr, bg);
                            if !highlighted && !hit.hovered() {
                                ui.painter().rect_filled(badge, cr, theme::AXES[i].gamma_multiply(0.10));
                            }
                            // Center the visible ink, not the font box: at fractional zoom the
                            // glyphs can have different ascenders after pixel snapping.
                            let ink = ui.painter().layout_no_wrap(
                                if path == "material.tiling" && i < 2 { ["U", "V"][i].to_owned() } else { AXIS_LABELS[i].to_owned() },
                                egui::FontId::proportional(12.),
                                if highlighted { theme::AXIS_INK } else { theme::AXES[i] },
                            );
                            let origin = badge.center() - ink.mesh_bounds.center().to_vec2();
                            ui.painter().galley(origin, ink, if highlighted { theme::AXIS_INK } else { theme::AXES[i] });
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
                            cx.edits.push(Edit {
                                path: path.to_string(),
                                value: wrap(out),
                                continuous,
                                axis: Some((i, clean)),
                                change: None,
                            });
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
    if salt == "particles.blend" {
        match name {
            "alpha" => return t("mat_studio.blend_alpha"),
            "add" | "additive" => return t("property.additive"),
            _ => {}
        }
    }
    if salt != "mesh" {
        return captions::caption(name).unwrap_or(name);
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
            .width(ui.available_width().max(36.))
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
/// Whether a file has this extension; one with a point (`graph.toml`) counts too.
fn ends_with(path: &str, extension: &str) -> bool {
    path.to_ascii_lowercase().strip_suffix(extension).is_some_and(|name| name.ends_with('.'))
}

pub(crate) fn checked_file(root: &std::path::Path, relative: &str, extensions: &[&str]) -> Option<String> {
    let relative = relative.trim().replace('\\', "/");
    let path = std::path::Path::new(&relative);
    if relative.contains(':')
        || path.components().any(|c| !matches!(c, std::path::Component::Normal(_)))
        || !extensions.iter().any(|e| ends_with(&relative, e))
    {
        return None;
    }
    let file = root.join(path).canonicalize().ok()?;
    (file.starts_with(root.canonicalize().ok()?) && file.is_file()).then_some(relative)
}

fn checked_script(root: &std::path::Path, path: &str) -> Result<String, String> {
    checked_file(root, path, &["luau", "lua"]).ok_or_else(|| t("inspect_ui.bad_script").to_owned())
}

/// Filter the shared project snapshot once per query. Never truncate a long list.
#[derive(Default)]
struct ProjectFiles {
    root: std::path::PathBuf,
    extensions: Vec<String>,
    source: std::sync::Arc<Vec<String>>,
    query: String,
    matches: Vec<usize>,
}
impl ProjectFiles {
    fn start(root: &std::path::Path, exts: &[&str]) -> Self {
        Self { root: root.to_owned(), extensions: exts.iter().map(|x| x.to_string()).collect(), ..Default::default() }
    }
    fn choose(&mut self, ui: &mut egui::Ui, needle: &str, height: f32, glyph: &str, accept_first: bool) -> Option<String> {
        let Some(snapshot) = crate::project_index::Snapshot::read(ui.ctx(), &self.root) else {
            ui.spinner();
            ui.weak(t("studio.scan"));
            return None;
        };
        if snapshot.incomplete {
            ui.colored_label(theme::WARN, t("explorer.index_incomplete"));
        }
        let needle = needle.trim().to_lowercase().replace('\\', "/");
        if !std::sync::Arc::ptr_eq(&self.source, &snapshot.paths) || needle != self.query {
            self.source = snapshot.paths;
            self.query = needle;
            let (kind, text) = crate::project_index::parts(&self.query);
            let text = text.trim_start_matches("./");
            self.matches = self
                .source
                .iter()
                .enumerate()
                .filter_map(|(n, path)| {
                    (self.extensions.iter().any(|e| ends_with(path, e))
                        && kind.is_none_or(|k| crate::workspace::file_kind(std::path::Path::new(path)) == k)
                        && path.to_lowercase().contains(text))
                    .then_some(n)
                })
                .collect();
            if !text.is_empty() {
                self.matches.sort_by_cached_key(|&n| crate::project_index::priority(&self.source[n].to_lowercase(), text));
            }
        }
        let mut picked = None;
        ui.small(format!("{}  ·  {}", self.extensions.join(", "), self.matches.len()));
        if self.matches.is_empty() {
            ui.weak(t("inspect_ui.empty_search"));
            return None;
        }
        if accept_first
            && let Some(&first) = self.matches.first()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            return Some(self.source[first].clone());
        }
        egui::ScrollArea::vertical()
            .id_salt(("picker", &self.query))
            .max_height((height - 21.).max(26.))
            .min_scrolled_height(26.)
            .show_rows(ui, 39. + ui.spacing().item_spacing.y, self.matches.len(), |ui, range| {
                for n in range {
                    let path = &self.source[self.matches[n]];
                    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                    let button = egui::Button::selectable(false, format!("{glyph}  {name}")).right_text("").truncate();
                    if ui.add_sized([ui.available_width(), 23.], button).on_hover_text(path).clicked() {
                        picked = Some(path.clone());
                    }
                    ui.add_sized(
                        [ui.available_width(), 16.],
                        egui::Label::new(RichText::new(folder).small().color(theme::TEXT_DIM)).truncate(),
                    )
                    .on_hover_text(path);
                }
            });
        picked
    }
}

/// The widget of a value that fits in one row. Types without an editor yet (lists, node references, assets) and
/// values that do not match their type are shown as text.
fn simple_widget(ui: &mut egui::Ui, cx: &mut Cx, ty: &FieldType, meta: &Meta, path: &str, value: &Value) {
    match (ty, value) {
        (FieldType::Bool, Value::Bool(b)) => {
            let mixed = cx.mixed.contains(path);
            let mut on = !mixed && *b;
            let response = ui.add_enabled_ui(!meta.read_only, |ui| theme::switch(ui, &mut on, mixed, "", path)).inner;
            if response.changed() {
                cx.push(path, Value::Bool(on), false);
            }
        }
        (FieldType::Int, Value::Int(mask)) if input::is_layer_mask(path) => input::layer_mask(ui, cx, path, *mask),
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
        (FieldType::Asset(kind), Value::Asset(s) | Value::Str(s)) if !meta.read_only && file_types(*kind).is_some() => {
            file_field(ui, cx, *kind, path, s);
        }
        (FieldType::Vec2, Value::Vec2(a)) => vector(ui, cx, meta, path, *a, Value::Vec2),
        (FieldType::Vec3, Value::Vec3(a)) => vector(ui, cx, meta, path, *a, Value::Vec3),
        (FieldType::Vec4, Value::Vec4(a)) => vector(ui, cx, meta, path, *a, Value::Vec4),
        (FieldType::Color, Value::Color(a) | Value::Vec4(a)) => {
            let (response, pending, chosen) = input::color_field(ui, path, color_to_u8(*a), !meta.read_only, &cx.affected);
            *cx.color_dirty |= pending;
            if !pending && cx.mixed.contains(path) {
                let rect = response.rect.shrink(2.);
                let [r, g, b, a] = cx.colors.get(path).copied().unwrap_or([72, 76, 83, 255]);
                let color = egui::Color32::from_rgba_unmultiplied(r, g, b, a);
                ui.painter().add(egui::Shape::convex_polygon(
                    vec![rect.right_top(), rect.right_bottom(), rect.left_bottom()],
                    color,
                    egui::Stroke::NONE,
                ));
                ui.painter().line_segment([rect.right_top(), rect.left_bottom()], egui::Stroke::new(1.5, theme::TEXT));
                response.clone().on_hover_text(format!("{}\n{}", t("inspect_ui.mixed"), cx.affected));
            }
            if let Some(bytes) = chosen {
                cx.push(path, Value::Color(color_from_u8(bytes)), false);
            }
        }
        (FieldType::Enum(info), v @ (Value::Enum { .. } | Value::Str(_))) => enum_combo(ui, cx, info(), meta, path, v),
        (_, v) => {
            ui.weak(value_text(v));
        }
    }
}

/// Extensions of files a field of this kind takes; `None` = its section has a widget of its own.
fn file_types(kind: AssetKind) -> Option<&'static [&'static str]> {
    match kind {
        AssetKind::Texture => Some(engine::ImageData::SOURCE_EXTENSIONS),
        AssetKind::Sound => Some(&["wav", "ogg", "mp3", "flac"]),
        _ => None,
    }
}

/// The path of a project file: typed, or picked from the files that fit.
fn file_field(ui: &mut egui::Ui, cx: &mut Cx, kind: AssetKind, path: &str, current: &str) {
    let extensions = file_types(kind).unwrap_or_default();
    let shown = if cx.mixed.contains(path) { "" } else { current };
    ui.spacing_mut().item_spacing.x = 4.0;
    let mut wanted = text_field(ui, cx.text, path, shown, !cx.read_only, (ui.available_width() - 32.0).max(16.0));
    let Some(root) = cx.root.clone().filter(|_| !cx.read_only) else { return };
    let id = ui.id().with(("files", path));
    let menu = ui.menu_button(theme::icon::FOLDER_OPEN, |ui| {
        let state = ui.data_mut(|d| {
            let new = || std::sync::Arc::new(std::sync::Mutex::new((ProjectFiles::start(&root, extensions), String::new())));
            d.get_temp_mut_or_insert_with(id, new).clone()
        });
        let Ok(mut state) = state.lock() else { return };
        let (files, search) = &mut *state;
        let size = ui.ctx().content_rect().size();
        ui.set_width((size.x - 56.0).clamp(110.0, 320.0));
        let field = theme::search_field(ui, search, t("inspect_ui.browse"), ui.available_width());
        if ui.is_sizing_pass() {
            field.request_focus();
        }
        let glyph = if kind == AssetKind::Sound { theme::icon::SOUND } else { theme::icon::IMAGE };
        if !current.is_empty() && ui.button(t("inspect_ui.clear_asset")).clicked() {
            wanted = Some(String::new());
            ui.close();
        }
        if let Some(file) = files.choose(ui, search, (size.y * 0.45).min(270.0), glyph, field.has_focus() || field.lost_focus()) {
            wanted = Some(file);
            ui.close();
        }
    });
    menu.response.on_hover_text(t("inspect_ui.browse"));
    if menu.inner.is_none() {
        ui.data_mut(|d| d.remove::<std::sync::Arc<std::sync::Mutex<(ProjectFiles, String)>>>(id));
    }
    let Some(file) = wanted.filter(|f| f != current) else { return };
    if file.trim().is_empty() {
        cx.push(path, Value::Asset(String::new()), false);
    } else if let Some(file) = checked_file(&root, &file, extensions) {
        cx.push(path, Value::Asset(file), false);
    } else {
        input::reject(ui, cx.text, path, file, t("inspect_ui.bad_asset"));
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

/// A property path as people read it: the component and the field.
pub(crate) fn place_label(path: &str) -> String {
    let (owner, field) = path.split_once('.').unwrap_or((path, ""));
    let title = registry().components.iter().find(|c| c.name == owner).map(|c| picker::describe(c.name).title);
    let field = if field.is_empty() { "" } else { field_label(path, owner == "environment").unwrap_or(field) };
    match (title, field) {
        (Some(title), "") => title.to_string(),
        (Some(title), field) => format!("{title}: {field}"),
        (None, _) => path.to_string(),
    }
}

/// Display-only translations. Keep the reflection path in the tooltip and in every edit.
fn field_label(path: &str, environment: bool) -> Option<&'static str> {
    if !environment {
        if let Some(label) = lists::title(path) {
            return Some(label);
        }
        if let Some(field) = path.strip_prefix("camera.") {
            return Some(t(match field {
                "fov" => "studio.camera_fov",
                "active" => "studio.camera_active",
                "near" => "studio.camera_near",
                "far" => "studio.camera_far",
                "ortho" => "studio.camera_ortho",
                "layers" => "property.layers",
                _ => return None,
            }));
        }
        if path == "animator.initial" {
            return Some(t("shell.initial_clip"));
        }
        return path
            .strip_prefix("transform.")
            .and_then(transform_label)
            .or_else(|| path.strip_prefix("terrain.").and_then(terrain::label))
            .or_else(|| path.strip_prefix("material.").and_then(material::label))
            .or_else(|| physics::field(path))
            .or_else(|| {
                let (owner, _) = path.split_once('.')?;
                if owner == "script" || !registry().components.iter().any(|component| component.name == owner) {
                    return None;
                }
                if path.starts_with("particles.forces") && path.ends_with(".strength") {
                    return Some(t("property.power"));
                }
                captions::caption(path.rsplit('.').next()?)
            });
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
        "sky.cubemap" => t("property.cubemap"),
        "sun.layers" => t("property.layers"),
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
    let mut meta = Meta::of(f, read_only || cx.read_only);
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
    if let (FieldType::List(inner), Value::List(items)) = (ty, value)
        && let Some(title) = lists::title(path)
    {
        lists::draw(ui, cx, path, title, inner, items, meta);
        return;
    }
    let label = translated.unwrap_or(f.name);
    if matches!(cx.owner, FieldOwner::Component) && curves::is_curve(path) {
        curves::curve(ui, cx, path, label, value, meta);
        return;
    }
    if matches!(cx.owner, FieldOwner::Component) && curves::is_gradient(path) {
        curves::colors(ui, cx, path, label, value, meta);
        return;
    }
    if let Some((source, local)) = cx.overrides.get(path) {
        ui.horizontal(|ui| {
            let width = ui.available_width();
            let button = (width * 0.42).min(108.);
            let detail = format!("{} · {source}\n{} · {local}", t("prefab_diff.source"), t("prefab_diff.local"));
            let title = format!("{} · {label} · {source}", theme::icon::PREFAB);
            ui.add_sized(
                [(width - button - ui.spacing().item_spacing.x).max(1.), 24.],
                egui::Label::new(RichText::new(title).color(theme::INFO)).truncate(),
            )
            .on_hover_text(&detail);
            if ui
                .add_sized([button, 24.], egui::Button::new(t("prefab_diff.revert")).truncate())
                .on_hover_text(format!("{}\n{detail}", t("prefab_diff.revert_hint")))
                .clicked()
            {
                cx.revert = Some(path.to_owned());
            }
        });
    }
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
            let action_size = if short { 16. } else { 20. };
            let toggle = |ui: &mut egui::Ui, linked: &mut bool| {
                ui.add_enabled_ui(can_link, |ui| {
                    let glyph = if *linked { theme::icon::LOCK } else { theme::icon::LOCK_OPEN };
                    if theme::icon_button_sized(
                        ui,
                        glyph,
                        *linked,
                        if can_link { t("shell.link") } else { t("shell.no_link") },
                        action_size,
                    )
                    .clicked()
                    {
                        *linked = !*linked;
                    }
                });
            };
            let reset_hint =
                if matches!(path, "transform.scale" | "material.tiling") { t("inspect_ui.reset_one") } else { t("inspect_ui.reset_zero") };
            let tip = &format!("{caption} · {reset_hint}");
            // Reserve the same trailing reset slot even for unchanged axes.
            let caption_width = (label_width(ui) + 3.).min((ui.available_width() - 188.).max(82.));
            let inputs = ui.available_width() - caption_width - 6.0 - action_size;
            let inline = path.starts_with("transform.") && inputs >= 162.;
            if inline {
                ui.horizontal(|ui| {
                    let cell =
                        ui.allocate_ui_with_layout(egui::vec2(caption_width, field_height), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_min_width(caption_width);
                            let w = caption_width - if variable { action_size + 3. } else { 0. };
                            let (rect, hit) = ui.allocate_exact_size(egui::vec2(w, field_height), egui::Sense::hover());
                            ui.painter_at(rect).text(
                                rect.left_center(),
                                egui::Align2::LEFT_CENTER,
                                &caption,
                                egui::FontId::proportional(12.),
                                tint,
                            );
                            if changed {
                                ui.painter().vline(rect.left() - 4., rect.shrink(6.).y_range(), (2., theme::ACCENT));
                            }
                            hit.on_hover_text(&hint);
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
                        clear = theme::icon_button_sized(ui, theme::icon::UNDO, false, tip, action_size).clicked();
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
                            clear = theme::icon_button_sized(ui, theme::icon::UNDO, false, tip, if short { 14.0 } else { action_size })
                                .clicked();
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
                ui.add_enabled_ui(!meta.read_only, |ui| theme::switch(ui, &mut set, false, "", path))
                    .inner
                    .on_hover_text(t("inspector.option_set"))
                    .changed()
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
    Ok(Some(Edit { path: COLLIDERS.into(), value: parts.to_val(), continuous, axis: None, change: None }))
}

fn collider_widgets(ui: &mut egui::Ui, cx: &mut Cx, field: &FieldInfo, parts: &[ColliderPart], editable: bool) -> Result<(), String> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(physics::label(field.name).unwrap_or(field.name));
        ui.weak(format!("[{}]", parts.len()));
        if editable
            && ui
                .add(egui::Button::new(t("inspector.collider_short")).min_size(egui::vec2(0., 24.)))
                .on_hover_text(t("inspector.collider_add"))
                .clicked()
        {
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
            if editable && ui.add(egui::Button::new(t("inspector.collider_remove")).min_size(egui::vec2(0., 24.))).clicked() {
                action = Some(ColliderAction::Remove(i));
            }
        });
        if cx.menu.as_ref().is_some_and(|menu| menu.inside(&prefix)) {
            property::Menu::show(cx, None)?;
        }
        edits.extend(cx.edits.drain(start..).map(|edit| (i, edit)));
    }
    if action.is_some() {
        cx.text.retain(|key, _| !key.starts_with(COLLIDERS));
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
    shared: Shared,
    /// The text field being typed into.
    text: TextBuffer,
    /// An open color picker has uncommitted changes.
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
    script_files: material::Files,
    /// Pinned properties, in display order. The workspace keeps them with the project.
    pub(crate) favorites: Vec<String>,
    favorite_text: TextBuffer,
    show: favorites::Show,
    copied: Option<favorites::CopiedComponent>,
    /// Folded sections, by component.
    pub(crate) folded: std::collections::BTreeSet<String>,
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
    world_mode: bool,
    transform_buffer: Option<TransformFields>,
    /// Buffers from the previous node must never be applied to a newly selected node.
    displayed: Vec<NodeId>,
    /// Recently inspected nodes for Back / Forward navigation.
    history: Vec<NodeId>,
    /// Current cursor inside `history`.
    history_pos: Option<usize>,
}

/// Accept both display names and the canonical paths used by Spark's scene tools.
fn section_order(name: &str) -> u8 {
    match name {
        "transform" => 0,
        "script" => 1,
        "mesh" => 2,
        "material" => 4,
        _ => 3,
    }
}

/// A component match reveals the whole section; a field match narrows it to the relevant rows.
fn property_term<'a>(component: &'static str, needle: &'a str) -> Option<&'a str> {
    if needle.is_empty() {
        return Some("");
    }
    let title = picker::describe(component).title.to_lowercase();
    let friendly = theme::pretty(component).to_lowercase();
    if let Some((owner, rest)) = needle.split_once('.') {
        let owner = owner.trim();
        if component == "transform" && axis_index(rest).is_some() {
            return Some(needle);
        }
        return (component == owner || title == owner || friendly == owner).then_some(rest.trim());
    }
    if component.contains(needle) || title.contains(needle) || friendly.contains(needle) || physics::query(component, needle) {
        Some("")
    } else {
        Some(needle)
    }
}

fn axis_index(s: &str) -> Option<usize> {
    AXIS_LABELS.iter().position(|a| a.eq_ignore_ascii_case(s.trim()))
}

fn matches_field(component: &str, f: &FieldInfo, term: &str) -> bool {
    if f.flags.contains(FieldFlags::HIDDEN) {
        return false;
    }
    let field = term.split('.').next().unwrap_or_default();
    if let Some((_, tail)) = term.split_once('.') {
        let n = match f.ty {
            FieldType::Vec2 => 2,
            FieldType::Vec3 => 3,
            FieldType::Vec4 => 4,
            _ => 0,
        };
        if n > 0 {
            return (f.name == field || field_label(&join_path(component, f.name), false).is_some_and(|s| s.to_lowercase() == field))
                && axis_index(tail).is_some_and(|a| a < n);
        }
        if !matches!(f.ty, FieldType::Struct(_) | FieldType::Enum(_) | FieldType::List(_) | FieldType::Option(_)) {
            return false;
        }
    }
    if component == "material" {
        return material::matches(f.name, field);
    }
    !f.flags.contains(FieldFlags::TRANSIENT)
        && (field.is_empty()
            || f.name.to_lowercase().contains(field)
            || field_label(&join_path(component, f.name), false).is_some_and(|s| s.to_lowercase().contains(field))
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

/// What the menu of a section header asks for.
enum Request {
    Focus,
    Copy,
    /// Values only, or (`true`) also add the component where it is missing.
    Paste(bool),
}

fn property_menu(
    header: &egui::Response,
    component: &ComponentInfo,
    value: &Value,
    copied: Option<&'static str>,
    events: &mut Vec<SceneEvent>,
) -> Option<Request> {
    let mut request = None;
    header.context_menu(|ui| {
        ui.set_width((ui.ctx().content_rect().width() - 56.0).clamp(124.0, 282.0));
        if ui.button(format!("{}  {}", theme::icon::SEARCH, t("inspect_ui.focus_component"))).clicked() {
            request = Some(Request::Focus);
            ui.close();
        }
        favorites::menu_line(ui, component.name);
        ui.separator();
        if ui.button(format!("{}  {}", theme::icon::COPY, t("inspect_ui.copy_component"))).clicked() {
            request = Some(Request::Copy);
            ui.close();
        }
        let same = copied == Some(component.name);
        let paste = egui::Button::new(format!("{}  {}", theme::icon::IMPORT, t("inspect_ui.paste_component_values")));
        if ui.add_enabled(same, paste).on_disabled_hover_text(t("inspect_ui.other_component")).clicked() {
            request = Some(Request::Paste(false));
            ui.close();
        }
        if let Some(name) = copied.filter(|name| *name != component.name) {
            let label = tf("inspect_ui.paste_component", &[("name", &component_title(name))]);
            if ui.button(format!("{}  {label}", theme::icon::IMPORT)).clicked() {
                request = Some(Request::Paste(true));
                ui.close();
            }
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
    request
}

/// Shared property surface beneath a full-width header.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::PANEL)
        .inner_margin(egui::Margin { left: 6, right: 6, top: 0, bottom: 4 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.;
            ui.spacing_mut().indent = 10.;
            let visuals = ui.visuals_mut();
            visuals.widgets.inactive.weak_bg_fill = theme::INPUT_BG;
            visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1., theme::INPUT_BORDER);
            add(ui)
        })
        .inner
}

/// One hit target across the whole header. The removal menu owns its own reserved area.
fn card_header(ui: &mut egui::Ui, open: bool, glyph: &str, color: egui::Color32, title: &str, doc: &str) -> egui::Response {
    let (row, response) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(1.0), 26.0), egui::Sense::click());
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
    RichText::new(title).size(13.0).strong().color(theme::TEXT).append_to(
        &mut job,
        ui.style(),
        egui::FontSelection::Default,
        Align::Center,
    );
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
        if self.world_mode { &[] } else { self.locked.as_ref().map_or_else(|| doc.selection(), std::slice::from_ref) }
    }

    pub(crate) fn pinned_name(&self, doc: &SceneDocument) -> Option<String> {
        self.locked.as_ref().map(|id| doc.display_name(id))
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

    pub(crate) fn editing(&self) -> bool {
        self.color_dirty || !self.text.is_empty() || !self.favorite_text.is_empty()
    }

    fn prepare_scene(&mut self, doc: &SceneDocument) {
        if self.scene != doc.path() {
            *self = Self {
                scene: doc.path().to_owned(),
                favorites: std::mem::take(&mut self.favorites),
                folded: std::mem::take(&mut self.folded),
                copied: self.copied.take(),
                ..Self::default()
            };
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
        self.text.clear();
        self.favorite_text.clear();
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
        self.script_files = Default::default();
        self.filter.clear();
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

    /// Show a component in the screenshot session without writing the scene.
    pub(crate) fn preview_section(&mut self, doc: &mut SceneDocument, section: &str) {
        self.prepare_scene(doc);
        let ids = self.targets(doc).to_vec();
        self.synchronize(doc, &ids);
        if let Err(error) = doc.add_component(&ids, section, None) {
            log::warn!("{error}");
        }
        self.filter = section.into();
    }

    /// Populate the ordinary search field without choosing or attaching a component.
    pub(crate) fn filter_components(&mut self, query: &str) {
        if let Some(picker) = &mut self.picker {
            picker.filter(query);
        }
    }

    /// `more` adds the sections of extensions below the components.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        events: &mut Vec<SceneEvent>,
        more: &mut dyn FnMut(&mut egui::Ui, &mut SceneDocument),
    ) {
        self.prepare_scene(doc);
        self.publish_favorites(ui.ctx());
        let panel = ui.max_rect();
        self.offer_drop(ui, panel, doc);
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
        if compact {
            ui.spacing_mut().item_spacing.y = 2.;
            ui.spacing_mut().interact_size.y = 20.;
            ui.spacing_mut().button_padding.y = 1.;
        }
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
                            self.world_mode = false;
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
                            self.world_mode = false;
                            doc.select(self.history[p].clone());
                            break;
                        }
                    }
                }
            });
            if (self.world_mode || !compact || ui.available_width() > 188.)
                && theme::icon_button_sized(ui, theme::icon::WORLD, self.world_mode, t("inspector.environment"), 24.).clicked()
            {
                self.world_mode = !self.world_mode;
            }
            let target = self.targets(doc).last().cloned().filter(|id| doc.object(id).is_some());
            let check_space = if compact { 22. } else { explain::space(ui.available_width(), self.targets(doc).len()) };
            if compact {
                reveal_header = self.compact_controls(ui, doc, target.as_ref(), check_space);
            } else if let Some(id) = &self.locked
                && !self.world_mode
            {
                let selected = doc.primary().map(|n| doc.display_name(n)).unwrap_or_else(|| "—".into());
                let pair = format!("{}  /  {selected}", doc.display_name(id));
                let hint = format!("{} · {}\n{} · {selected}", t("studio.target"), doc.display_name(id), t("studio.scene"));
                let width = (ui.available_width() - 54.).max(1.);
                ui.add_sized([width, 26.], egui::Label::new(RichText::new(pair).color(theme::WARN)).truncate()).on_hover_text(hint);
                add = theme::icon_button_sized(ui, theme::icon::PLUS, false, t("inspector.add_component"), 22.).clicked();
            } else {
                if target.is_some() && ui.available_width() > 116. {
                    let w = (ui.available_width() - 32.).max(1.);
                    let title = if w > 169. { t("inspector.add_component") } else { t("inspector.add") };
                    let button = egui::Button::new(RichText::new(format!("{}  {title}", theme::icon::PLUS)).color(theme::TEXT))
                        .fill(theme::SURFACE)
                        .truncate();
                    add = ui.add_sized([w, 26.], button).on_hover_text(t("inspector.add_component")).clicked();
                } else if target.is_some() {
                    add = theme::icon_button_sized(ui, theme::icon::PLUS, false, t("inspector.add_component"), 22.).clicked();
                }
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
                if compact && target.is_some() {
                    add = theme::icon_button_sized(ui, theme::icon::PLUS, false, t("inspector.add_component"), 20.).clicked();
                    if self.targets(doc).len() == 1 && explain::button(ui, check_space, self.explaining) {
                        self.explaining = !self.explaining;
                    }
                }
            });
        });

        // Finish a focus-loss frame against the original nodes even when Hierarchy ran first.
        let mut selection = self.targets(doc).to_vec();
        let defer = selection != self.displayed && self.editing() && self.displayed.iter().all(|id| doc.object(id).is_some());
        if defer {
            selection.clone_from(&self.displayed);
            if !self.text.values().chain(self.favorite_text.values()).any(input::needs_correction) {
                super::set_finish_edit(ui.ctx(), true);
                ui.ctx().request_repaint();
            }
        }
        let target = selection.last().cloned().filter(|id| doc.object(id).is_some());
        reveal_header |= self.synchronize(doc, &selection);
        // Only a picker actually shown this frame can still hold an edit.
        self.color_dirty = false;
        let mut expand = None;
        let pinned = !compact && self.locked.is_some() && target.is_some();
        if pinned {
            ui.push_id(("inspector-search", &selection), |ui| {
                reveal_header |= self.filter_bar(ui, doc, &selection, &mut expand);
            });
        }
        if let Some(id) = &target
            && !compact
        {
            ui.push_id(("inspector-identity", &selection), |ui| self.header(ui, doc, id, &selection, events));
        }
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
        if !pinned && target.is_some() && (!compact || self.compact_filter || !self.filter.is_empty()) {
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
            ui.spacing_mut().item_spacing.y = if compact { 2. } else { 7. };
            // Keep focus, popups and pending drags private to the set of actual write targets.
            ui.push_id(("inspected", &selection), |ui| match target {
                Some(_) => {
                    self.node(ui, doc, &selection, events, compact, expand);
                    if self.filter.is_empty() && doc.selection() == selection {
                        more(ui, doc);
                    }
                }
                None => self.environment(ui, doc, events, compact),
            });
        });
        if defer {
            super::set_finish_edit(ui.ctx(), false);
        }
        self.collect_favorite(ui.ctx());
        self.take_drop(ui, panel, doc, events);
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
                picker::Outcome::Attached(name) | picker::Outcome::Inspect(name) => {
                    self.picker = None;
                    self.last_error = None;
                    self.filter.clear();
                    self.compact_filter = false;
                    self.reveal = Some(name);
                    ui.memory_mut(|m| m.stop_text_input());
                    ui.ctx().request_repaint();
                }
            }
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
            let response = theme::search_field(ui, &mut self.filter, t("inspect_ui.filter_fields"), ui.available_width());
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.filter.clear();
            }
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
            let query = self.filter.trim().to_lowercase();
            if compact {
                struct_fields(ui, &mut cx, Environment::type_info(), "", &value, false);
            } else if query.is_empty() {
                for (air, glyph, label) in
                    [(false, theme::icon::POINT_LIGHT, t("sections.lighting")), (true, theme::icon::WORLD, t("sections.air"))]
                {
                    if air {
                        ui.add_space(5.);
                    }
                    theme::panel_header(ui, glyph, label, "", if air { theme::INFO } else { theme::WARN });
                    for field in Environment::type_info().fields {
                        if matches!(field.name, "sky" | "fog") == air {
                            fields(ui, &mut cx, std::slice::from_ref(field), "", &value, false);
                        }
                    }
                }
            } else {
                let mut found = false;
                for field in Environment::type_info().fields {
                    if field.flags.contains(FieldFlags::HIDDEN) || field.flags.contains(FieldFlags::TRANSIENT) {
                        continue;
                    }
                    let matches =
                        |path: &str| path.contains(&query) || field_label(path, true).is_some_and(|s| s.to_lowercase().contains(&query));
                    let children: &[&str] = match field.name {
                        "sun" => &["sun.direction", "sun.color", "sun.intensity"],
                        "fog" => &["fog.near", "fog.far", "fog.color"],
                        "sky" => &["sky.top", "sky.bottom", "sky.blend", "sky.lighting"],
                        _ => &[],
                    };
                    if matches(field.name) || children.iter().any(|name| matches(name)) {
                        field_row(ui, &mut cx, field, false, field.name, value.field(field.name).unwrap_or(&Value::None));
                        found = true;
                    }
                }
                if !found {
                    ui.weak(t("hierarchy.no_results"));
                }
            }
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
        if end {
            doc.end_interaction();
        }
    }

    /// Keep search and component navigation outside the scroll area so they
    /// always operate on the pinned target, even deep in a long material.
    fn filter_bar(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, selection: &[NodeId], expand: &mut Option<bool>) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            let menu_width = 28.;
            let width = (ui.available_width() - menu_width - 6.).max(40.);
            let search = theme::search_field(
                ui,
                &mut self.filter,
                if width < 260. { t("sections.filter") } else { t("inspect_ui.filter_fields") },
                width,
            );
            changed = search.changed();
            if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.filter.clear();
                self.compact_filter = false;
                changed = true;
            }
            let label = theme::icon::LIST;
            let filtered = self.show != favorites::Show::All;
            let response = theme::icon_button_sized(ui, label, filtered, t("studio.jump"), 26.);
            egui::Popup::menu(&response).show(|ui| {
                ui.set_min_width(210.);
                theme::subsection(ui, t("studio.jump"));
                for (state, key) in [(true, t("inspect_ui.expand_all")), (false, t("inspect_ui.hide_all"))] {
                    if theme::menu_action(ui, if state { theme::icon::CARET_DOWN } else { theme::icon::CARET_RIGHT }, key, "", true)
                        .clicked()
                    {
                        *expand = Some(state);
                        self.filter.clear();
                        changed = true;
                        ui.close();
                    }
                }
                ui.separator();
                for (mode, label) in [
                    (favorites::Show::All, t("inspect_ui.show_all_fields")),
                    (favorites::Show::Changed, t("inspect_ui.show_changed")),
                    (favorites::Show::Favorites, t("inspect_ui.show_favorites")),
                ] {
                    if ui.selectable_label(self.show == mode, label).clicked() {
                        self.show = mode;
                        changed = true;
                        ui.close();
                    }
                }
                ui.separator();
                egui::ScrollArea::vertical().max_height(280.).show(ui, |ui| {
                    let mut sections: Vec<_> = registry().components.iter().collect();
                    sections.sort_by_key(|c| section_order(c.name));
                    for component in sections {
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
            // Keep the property rows still while inspecting a diagnostic. In a narrow
            // window use the existing scroll area so the report cannot cover the form.
            let bounds = ui.ctx().content_rect();
            let dock = ui.clip_rect();
            let left = dock.left() - bounds.left();
            let right = bounds.right() - dock.right();
            if left.max(right) >= 372. && bounds.height() >= 260. {
                let x = if left >= right { dock.left() - 362. } else { dock.right() + 8. };
                let y = (dock.top() + 52.).min(bounds.bottom() - 240.);
                egui::Area::new(ui.id().with("why")).fixed_pos(egui::pos2(x, y)).order(egui::Order::Middle).show(ui.ctx(), |ui| {
                    ui.set_width(350.);
                    egui::ScrollArea::vertical().max_height(bounds.bottom() - y - 16.).show(ui, |ui| {
                        self.explain(ui, doc, id, events, compact);
                    });
                });
            } else {
                ui.push_id("why", |ui| self.explain(ui, doc, id, events, compact));
            }
        }
        // The text fields commit on focus loss. Render an active one for its final frame even if
        // the user just collapsed the disclosure button or shortened the dock.
        let editing_header = self.text.contains_key("name") || self.text.contains_key("tags");
        if compact && (self.compact_details || editing_header) {
            self.header(ui, doc, id, selection, events);
        }

        let locked = selection.iter().filter(|id| doc.is_locked(id)).count();
        if locked > 0 {
            ui.horizontal(|ui| {
                let text = if selection.len() == 1 {
                    t("lock.locked").to_owned()
                } else {
                    tf("lock.some", &[("n", &locked), ("all", &selection.len())])
                };
                let width = (ui.available_width() - 118.).max(60.);
                let text = RichText::new(format!("{}  {text}", theme::icon::LOCK)).color(theme::WARN);
                ui.allocate_ui_with_layout(egui::vec2(width, 24.), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_min_width(width);
                    ui.add(egui::Label::new(text).truncate()).on_hover_text(t("lock.hint"));
                });
                if ui.button(t("lock.unlock")).clicked() {
                    for id in selection {
                        doc.locked.remove(id);
                    }
                }
            });
        }
        if self.filter.trim().is_empty() {
            ui.push_id("favorites", |ui| self.favorites_section(ui, doc, selection, events));
        }

        let mut top = None;
        let filter = self.filter.clone();
        let needle = filter.trim().to_lowercase();
        let mut shown = 0;
        // A non-empty filter temporarily opens matching sections without changing saved folds.
        let reveal = self.reveal.take();
        // Keep related appearance controls next to the mesh and the script in reach, rather than
        // below an unbounded stack of parameters. New registry components still work automatically.
        let mut shared = std::mem::take(&mut self.shared);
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
            .filter(|(c, _)| c.required || shared.count(doc, selection, c) == selection.len())
            .filter(|(c, value)| {
                if !needle.is_empty() {
                    return true;
                }
                // A camera or a light has nothing the material could be seen on.
                let bare = |id: &NodeId| {
                    doc.object(id).is_some_and(|o| {
                        let node = &doc.world.scene[o];
                        node.mesh.is_none() && node.terrain_spec.is_none() && node.child_ids().is_empty()
                    })
                };
                let idle = c.name == "material" && selection.iter().all(bare);
                // The mesh of a solid is made from its faces.
                let made = c.name == "mesh" && doc.world.scene[oid].solid.is_some();
                !idle && !made && !self.pinned_whole(c.name) && self.passes(c, value)
            })
            .collect();
        common.sort_by_key(|(c, _)| section_order(c.name));
        if selection.len() > 1 {
            let partial = registry()
                .components
                .iter()
                .filter(|c| !c.required && component_matches(c, &filter))
                .filter_map(|c| {
                    let count = shared.count(doc, selection, c);
                    (count > 0 && count < selection.len()).then_some((c, count))
                })
                .collect::<Vec<_>>();
            if !partial.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().interact_size.y = 15.;
                    ui.label(RichText::new(t("studio.partial")).small().color(theme::WARN));
                    for (c, count) in partial {
                        let group = format!("{}  {count}/{}", picker::describe(c.name).title, selection.len());
                        if ui.link(RichText::new(group).small()).on_hover_text(t("studio.select_group")).clicked() {
                            doc.set_selection(selection.iter().filter(|id| has_component(doc, id, c)).cloned().collect());
                        }
                    }
                });
            }
        }
        self.shared = shared;
        for (component, value) in common {
            shown += 1;
            let name = component.name;
            let info = picker::describe(name);
            let replaced = selection.len() == 1 && whole_replacement(doc, id, name);
            let mut remove = false;
            ui.push_id(("inspector-component", name), |ui| {
                let state_id = egui::Id::new(("inspector-section", doc.path(), name));
                let default_open = !self.folded.contains(name)
                    && (name != "material"
                        || selection.iter().all(|item| doc.object(item).is_some_and(|o| doc.world.scene[o].mesh.is_some())));
                let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), state_id, default_open);
                if let Some(open) = expand {
                    state.set_open(open);
                }
                if reveal == Some(name) {
                    state.set_open(true);
                }
                let searching = !needle.is_empty();
                card(ui, |ui| {
                    let band = egui::Rect::from_min_size(
                        ui.next_widget_position() - egui::vec2(6., 0.),
                        egui::vec2(ui.available_width() + 12., 26.),
                    );
                    ui.painter().rect_filled(band, 0., theme::SURFACE);
                    ui.painter().hline(band.x_range(), band.top(), (1., theme::BG));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let reserve = if component.required && name != "transform" { 0.0 } else { 28.0 };
                        let workshop = name == "material"
                            && selection.len() == 1
                            && doc.world.scene[oid].mesh.is_some()
                            && self.matches_selection(doc);
                        let available = (ui.available_width() - reserve - if workshop { 28. } else { 0. }).max(1.0);
                        let title = if replaced {
                            format!("{}  {}", info.title, theme::icon::PREFAB)
                        } else if name == "transform" && doc.parent(id).is_some() {
                            format!("{} · {}", info.title, t("studio.local"))
                        } else {
                            info.title.to_owned()
                        };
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
                        match property_menu(&header, component, &value, self.copied.as_ref().map(|c| c.name), events) {
                            Some(Request::Focus) => {
                                self.filter = name.to_owned();
                                self.reveal = Some(name);
                                self.compact_filter = compact;
                            }
                            Some(Request::Copy) => self.copied = favorites::CopiedComponent::take(doc, id, component),
                            Some(Request::Paste(add)) => {
                                if let Some(copied) = &self.copied
                                    && let Err(error) = copied.paste(doc, selection, add)
                                {
                                    events.push(SceneEvent::Error(error));
                                }
                            }
                            None => {}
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
                        if workshop && theme::icon_button_sized(ui, theme::icon::MATERIAL, false, t("surface_study.open"), 24.).clicked() {
                            events.push(SceneEvent::MaterialWorkbench);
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
                                let button = theme::icon_button_sized(ui, theme::icon::MENU, false, t("inspector.remove_hint"), 22.0);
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
                    if state.is_open() {
                        self.folded.remove(name);
                    } else {
                        self.folded.insert(name.to_owned());
                    }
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
            let (tile, _) = ui.allocate_exact_size(egui::vec2(24., 24.), egui::Sense::hover());
            ui.painter().rect_filled(tile, 3., color.gamma_multiply(0.12));
            theme::symbol(ui.painter(), tile.center(), glyph, 17., color);
            let width = (ui.available_width() - 52.0).max(24.0);
            if let Some(new) = text_field(ui, &mut self.text, "name", &name, !doc.is_locked(id), width)
                && let Err(error) = doc.rename(id, &new)
            {
                events.push(SceneEvent::Error(error));
            }
            let eye = if all_visible { theme::icon::EYE } else { theme::icon::EYE_SLASH };
            if theme::icon_button_sized(ui, eye, !all_visible, t("studio.visibility"), 22.0).clicked()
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
            let check_space = explain::space(ui.available_width(), 1);
            let width = (ui.available_width() - check_space - 35.).max(16.);
            let identifier = egui::Button::new(RichText::new(format!("{}  #{id}", theme::icon::COPY)).size(12.).color(theme::TEXT_DIM))
                .right_text("")
                .truncate()
                .frame(false);
            if ui.add_sized([width, 20.], identifier).on_hover_text(t("inspect_ui.copy_id")).clicked() {
                ui.ctx().copy_text(id.to_string());
            }
            if explain::button(ui, check_space, self.explaining) {
                self.explaining = !self.explaining;
            }
            let more = theme::icon_button_sized(ui, theme::icon::MENU, self.show_tags, t("shell.properties"), 20.);
            egui::Popup::menu(&more).show(|ui| {
                if ui
                    .selectable_label(self.show_tags, format!("{}  {}", theme::icon::TAG, t("inspector.tags")))
                    .on_hover_text(&tags)
                    .clicked()
                {
                    self.show_tags = !self.show_tags;
                    ui.close();
                }
                if self.matches_selection(doc) && ui.button(format!("{}  {}", theme::icon::ASSISTANT, t("ai.ask_selection"))).clicked() {
                    crate::ai::panel::ask_selection(ui, doc);
                    ui.close();
                }
            });
        });
        if self.show_tags || self.text.contains_key("tags") {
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
        let wanted: Vec<_> = component.info().fields.iter().filter(|f| self.field_passes(component.name, f, value)).collect();
        let mut cx = Cx::new(&mut self.text, &mut self.color_dirty);
        cx.root = Some(doc.root().to_owned());
        cx.multiple = selection.len() > 1;
        cx.read_only = selection.iter().all(|id| doc.is_locked(id));
        if let [id] = selection
            && let Some(root) = prefab_root(doc, id)
            && let Ok(diff) = doc.prefab_diff(&root)
        {
            for change in &diff.rows {
                if change.node == *id
                    && let Some(path) = change.property()
                    && path.split('.').next() == Some(component.name)
                {
                    cx.overrides.insert(path.into(), (prefab_value(&change.inherited), prefab_value(&change.local)));
                }
            }
        }
        if cx.multiple && component.name == "material" {
            cx.affected = selection.iter().take(12).map(|id| doc.display_name(id)).collect::<Vec<_>>().join(", ");
            if selection.len() > 12 {
                cx.affected.push_str(" …");
            }
        }
        cx.highlight = self.filter.trim().rsplit_once('.').and_then(|(_, axis)| axis_index(axis));
        if cx.multiple {
            (cx.mixed, cx.colors) = self.shared.differences(doc, selection, component, value);
        }
        let needle = self.filter.trim().to_lowercase();
        let term = property_term(component.name, &needle).unwrap_or_default();
        if self.show != favorites::Show::All && term.is_empty() {
            for field in wanted {
                let path = join_path(component.name, field.name);
                field_row(ui, &mut cx, field, false, &path, value.field(field.name).unwrap_or(&Value::None));
            }
        } else if matches!(component.name, "body" | "body2d") {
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
        } else if term.is_empty() && matches!(component.name, "particles" | "camera" | "trail") {
            let headings: &[&str] = if component.name == "camera" {
                &["sections.optics", "sections.clip"]
            } else {
                &["sections.emit", "sections.travel", "sections.appearance", "sections.simulation"]
            };
            let section = |name: &str| match (component.name, name) {
                ("camera", "near" | "far") => 1,
                ("camera", _) => 0,
                (_, "rate" | "life" | "shape" | "duration" | "length_seconds" | "min_distance") => 0,
                (_, "speed" | "direction" | "spread" | "gravity" | "drag" | "local" | "forces" | "collide") => 1,
                (_, "max" | "seed") => 3,
                _ => 2,
            };
            for (index, title) in headings.iter().enumerate() {
                let group = component.info().fields.iter().filter(|f| {
                    section(f.name) == index && !f.flags.contains(FieldFlags::HIDDEN) && !f.flags.contains(FieldFlags::TRANSIENT)
                });
                let mut first = true;
                for field in group {
                    if first {
                        if index > 0 {
                            ui.add_space(4.);
                        }
                        if !theme::property_group(ui, (component.name, index), t(title), false) {
                            break;
                        }
                        first = false;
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
        let revert = cx.revert.take();
        let (mut edits, end) = cx.finish();
        if let Some(path) = revert
            && let [id] = selection
            && let Some(root) = prefab_root(doc, id)
            && let Ok(diff) = doc.prefab_diff(&root)
            && let Some(row) = diff.rows.iter().find(|row| row.node == *id && row.property() == Some(path.as_str())).cloned()
        {
            // The same click may also blur a number field. Do not replay its
            // pending text on top of the explicit prefab restore.
            edits.retain(|edit| edit.path != path);
            if let Err(message) = doc.revert_override(&root, &row) {
                events.push(SceneEvent::Error(message));
            }
            ui.ctx().request_repaint();
        }
        if component.name == "material" {
            self.material_assets(ui, doc, selection, events, term.split('.').next().unwrap_or_default());
        }
        self.apply(doc, selection, edits, end, events);
        if component.name == "transform"
            && let [id] = selection
            && let Some(parent) = doc.parent(id)
            && let Some(oid) = doc.object(id)
        {
            let p = doc.world.scene.world_position(oid);
            let world = format!("{}: {:.3} · {:.3} · {:.3} {}", t("scene.world_position"), p.x, p.y, p.z, t("inspect_ui.metres"));
            let local = tf("inspect_ui.local_parent", &[("name", &doc.display_name(&parent))]);
            ui.add(egui::Label::new(RichText::new(local).small().color(theme::TEXT_DIM)).wrap());
            ui.add(egui::Label::new(RichText::new(world).small().color(theme::TEXT_DIM)).wrap());
        }
        if component.name == "terrain" && component.info().fields.iter().any(|f| f.name == "heightmap" && matches_field("terrain", f, term))
        {
            self.terrain_asset(ui, doc, events);
        }
    }

    fn apply(&mut self, doc: &mut SceneDocument, selection: &[NodeId], edits: Vec<Edit>, end: bool, events: &mut Vec<SceneEvent>) {
        for e in edits {
            if let Some((op, by)) = e.change {
                if let Err(error) = change_each(doc, selection, &e.path, e.axis.map(|(axis, _)| axis), op, by) {
                    events.push(SceneEvent::Error(error));
                }
                continue;
            }
            let result = match e.axis {
                Some((axis, x)) => doc.set_axis(selection, &e.path, axis, x, e.continuous),
                None => doc.set_property(selection, &e.path, e.value, e.continuous),
            };
            if let Err(error) = result {
                events.push(SceneEvent::Error(error));
            }
        }
        if end {
            doc.end_interaction();
        }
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

        let slot = row(ui, t("inspector.mesh_kind"), t("inspect_ui.about_mesh"), |ui| {
            let picked = variant_combo(ui, "mesh", source.variant_name(), MESH_PRIMITIVES.iter().copied(), true);
            if let Some(new) = picked.and_then(|p| variant_default(info, p)) {
                value = new;
                changed = true;
                commit = true;
            }
        });
        if let Some(file) = favorites::file_slot(ui, &slot, doc, t("inspector.mesh_kind"), &["glb", "gltf", "fbx", "blend"]) {
            match doc.model_mesh(&file) {
                Ok((source, parts)) => {
                    if parts > 1 {
                        events.push(SceneEvent::Info(tf("drop.first_part", &[("n", &parts)])));
                    }
                    if let Err(error) = doc.set_mesh(selection, &source) {
                        events.push(SceneEvent::Error(error));
                    }
                }
                Err(error) => events.push(SceneEvent::Error(error)),
            }
            return;
        }
        let editable = !doc.is_locked(id) && MESH_PRIMITIVES.contains(&variant_of(&value));
        let mut color_dirty = false;
        let mut cx = Cx::new(&mut self.text, &mut color_dirty);
        if let Some(variant) = info.variant(variant_of(&value)) {
            cx.owner = FieldOwner::Mesh;
            let needle = self.filter.trim().to_lowercase();
            let term = property_term("mesh", &needle).unwrap_or_default();
            if term.is_empty() || source.variant_name().contains(term) {
                variant_fields(ui, &mut cx, variant, "", &value, !editable);
            } else {
                for f in variant
                    .fields
                    .iter()
                    .filter(|f| f.name.contains(term) || mesh_label(f.name).is_some_and(|s| s.to_lowercase().contains(term)))
                {
                    field_row(ui, &mut cx, f, !editable, f.name, value.field(f.name).unwrap_or(&Value::None));
                }
            }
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
        cx.read_only = selection.iter().all(|id| doc.is_locked(id));
        let mut selected = None;
        let mut browsing = false;
        let slot = row(ui, t("inspector.script_path"), t("inspector.script_path_hint"), |ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            selected = text_field(ui, cx.text, "script.path", &path, true, (ui.available_width() - 68.).max(20.));
            if theme::icon_button_sized(
                ui,
                theme::icon::CODE,
                false,
                &format!("{}\n{}", t("inspector.open_script"), t("references.locate")),
                22.,
            )
            .clicked()
            {
                if ui.input(|i| i.modifiers.command) {
                    events.push(SceneEvent::Locate(doc.root().join(&path)));
                } else {
                    events.push(crate::scene::open_script(doc.root(), &path));
                }
            }
            ui.menu_button(theme::icon::FOLDER_OPEN, |ui| {
                browsing = true;
                if let Some(file) = self.script_files.choose(ui, doc, "script.path", &["luau", "lua"]) {
                    selected = Some(file);
                }
            })
            .response
            .on_hover_text(t("inspect_ui.browse"));
        });
        if let Some(file) = favorites::file_slot(ui, &slot, doc, t("inspector.script_path"), &["luau", "lua"]) {
            selected = Some(file);
        }
        if !browsing {
            self.script_files = Default::default();
        }
        if let Some(new) = selected {
            match checked_script(doc.root(), &new) {
                Ok(new) => cx.push("script.path", Value::Str(new), false),
                Err(message) => {
                    input::reject(ui, cx.text, "script.path", new, &message);
                    events.push(SceneEvent::Error(message));
                }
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
                favorites::script_prop(ui, &mut cx, doc, &path, name, prop, events);
            }
        }
        let (edits, end) = cx.finish();
        self.apply(doc, selection, edits, end, events);
    }
}

/// `*=2` over a selection: every object multiplies its own value, all in one undo step.
fn change_each(doc: &mut SceneDocument, ids: &[NodeId], path: &str, axis: Option<usize>, op: char, by: f64) -> Result<(), String> {
    if op == '/' && by == 0. {
        return Err(t("studio.invalid_number").into());
    }
    let mut commands = Vec::new();
    for id in ids.iter().filter(|id| !doc.is_locked(id)) {
        let Some(oid) = doc.object(id) else { continue };
        let Ok(mut value) = registry().get_prop(&doc.world.scene[oid], path) else { continue };
        let slot = |values: &mut [f32]| {
            if let Some(x) = axis.and_then(|axis| values.get_mut(axis)) {
                *x = math::change(op, f64::from(*x), by) as f32;
            }
        };
        match &mut value {
            Value::Float(x) => *x = math::change(op, *x, by),
            Value::Int(x) => *x = math::change(op, *x as f64, by).round() as i64,
            Value::Vec2(a) => slot(a),
            Value::Vec3(a) => slot(a),
            Value::Vec4(a) => slot(a),
            _ => continue,
        }
        commands.push(engine::Command::SetProperty { node: id.clone(), path: path.to_owned(), value });
    }
    if commands.is_empty() {
        return Ok(());
    }
    doc.apply(engine::Command::Batch(commands)).map(|_| ())
}

impl InspectorPanel {
    /// What a file dropped anywhere on the panel would do to the inspected nodes. Its fields say more when they are hit.
    fn offer_drop(&self, ui: &egui::Ui, panel: egui::Rect, doc: &SceneDocument) {
        use super::view::AssetKind;
        let Some(drag) = egui::DragAndDrop::payload::<super::AssetDrag>(ui.ctx()) else { return };
        if !ui.rect_contains_pointer(panel) {
            return;
        }
        let targets = self.targets(doc);
        let kind = AssetKind::of(&drag.0);
        let name = targets.last().map(|id| doc.display_name(id)).unwrap_or_default();
        let (verb, text) = match kind {
            _ if targets.is_empty() => (crate::dnd::Verb::No, t("inspector.no_selection").to_owned()),
            AssetKind::Script => (crate::dnd::Verb::Assign, tf("drop.script_to", &[("name", &name)])),
            AssetKind::Image => (crate::dnd::Verb::Assign, tf("drop.texture_to", &[("name", &name)])),
            AssetKind::Shader => (crate::dnd::Verb::Assign, tf("drop.shader_to", &[("name", &name)])),
            _ => (crate::dnd::Verb::No, super::view::refusal(kind).to_owned()),
        };
        crate::dnd::hint(ui.ctx(), verb, text);
    }

    fn take_drop(&self, ui: &egui::Ui, panel: egui::Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        use super::view::{AssetKind, assign, attach_script, game_file};
        if !ui.input(|i| i.pointer.any_released()) || !ui.rect_contains_pointer(panel) {
            return;
        }
        let Some(drag) = egui::DragAndDrop::take_payload::<super::AssetDrag>(ui.ctx()) else { return };
        let kind = AssetKind::of(&drag.0);
        let ids = self.targets(doc).to_vec();
        if ids.is_empty() || !matches!(kind, AssetKind::Script | AssetKind::Image | AssetKind::Shader) {
            return;
        }
        let Some(file) = game_file(doc, &drag.0) else {
            events.push(SceneEvent::Error(t("inspect_ui.bad_asset").to_owned()));
            return;
        };
        let result = if kind == AssetKind::Script {
            attach_script(doc, &ids, &file, false).map(|done| {
                if !done {
                    events.push(SceneEvent::ReplaceScript(ids, file));
                }
            })
        } else {
            assign(doc, &ids, &file, kind)
        };
        if let Err(error) = result {
            events.push(SceneEvent::Error(error));
        }
    }
}

type Colors = std::collections::HashMap<String, [u8; 4]>;

/// What the selected nodes have in common. Read once per change: with ten thousand of them it is too slow for every frame.
#[derive(Default)]
struct Shared {
    scene: std::path::PathBuf,
    revision: u64,
    selection: Vec<NodeId>,
    counts: std::collections::HashMap<&'static str, usize>,
    differences: std::collections::HashMap<&'static str, (HashSet<String>, Colors)>,
}

impl Shared {
    fn refresh(&mut self, doc: &SceneDocument, selection: &[NodeId]) {
        if self.revision != doc.revision() || self.scene != doc.path() || self.selection != selection {
            *self = Self { scene: doc.path().into(), revision: doc.revision(), selection: selection.to_vec(), ..Default::default() };
        }
    }

    fn count(&mut self, doc: &SceneDocument, selection: &[NodeId], component: &ComponentInfo) -> usize {
        self.refresh(doc, selection);
        *self.counts.entry(component.name).or_insert_with(|| selection.iter().filter(|id| has_component(doc, id, component)).count())
    }

    /// The properties that differ from `value` (the primary node's), and one other color of each that is a color.
    fn differences(
        &mut self,
        doc: &SceneDocument,
        selection: &[NodeId],
        component: &ComponentInfo,
        value: &Value,
    ) -> (HashSet<String>, Colors) {
        self.refresh(doc, selection);
        let read = || {
            let (mut mixed, mut colors) = (HashSet::new(), Colors::new());
            for id in selection.iter().rev().skip(1) {
                let Some(other) = doc.object(id).and_then(|o| (component.get)(&doc.world.scene[o])) else { continue };
                mixed_values(component.name, value, &other, &mut mixed);
                let Value::Map(fields) = &other else { continue };
                for (field, color) in fields {
                    if let Value::Color(rgba) = color
                        && value.field(field) != Some(color)
                    {
                        colors.entry(join_path(component.name, field)).or_insert_with(|| color_to_u8(*rgba));
                    }
                }
            }
            (mixed, colors)
        };
        self.differences.entry(component.name).or_insert_with(read).clone()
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
    let id = ui.make_persistent_id(("prefab_changes", doc.path(), root));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    let title = doc
        .prefab_diff(root)
        .map_or_else(|_| t("prefab_diff.title").to_string(), |report| format!("{} · {}", t("prefab_diff.title"), report.rows.len()));
    if card_header(ui, state.is_open(), theme::icon::LIST, theme::INFO, &title, t("prefab_diff.hint")).clicked() {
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
    let search = id.with("filter");
    let mut query = ui.data(|d| d.get_temp::<String>(search).unwrap_or_default());
    if (report.rows.len() > 5 || !query.is_empty())
        && theme::search_field(ui, &mut query, t("studio.diff_search"), ui.available_width()).changed()
    {
        ui.data_mut(|d| d.insert_temp(search, query.clone()));
    }
    let needle = query.trim().to_lowercase();
    for row in &report.rows {
        if !needle.is_empty() && !row.key.to_lowercase().contains(&needle) && !row.node.to_string().to_lowercase().contains(&needle) {
            continue;
        }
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
                if row.can_revert() {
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
                ui.add_sized([width, line], egui::Label::new(RichText::new(&text).small().color(color)).truncate()).on_hover_text(text);
            }
        });
    }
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

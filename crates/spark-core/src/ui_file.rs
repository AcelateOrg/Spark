//! Interfaces kept in files (`*.ui.toml`): the widget tree of `ui.mount`, its named styles, and what a visual editor
//! has to know about every field.
//!
//! ```toml
//! size = [1280, 720]            # the screen it was laid out for
//!
//! [styles.title]
//! text_size = 40
//!
//! [root]
//! kind = "overlay"
//!
//! [[root.children]]
//! kind = "button"
//! id = "play"
//! text_key = "menu.play"
//! anchor = { x0 = 0.5, x1 = 0.5, y0 = 0.5, y1 = 0.5, left = -100, right = -100, top = -20, bottom = -20 }
//! ```

use spark_reflect::Value;

/// End of the name of an interface file.
pub const SUFFIX: &str = ".ui.toml";
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 4096;

pub type Fields = Vec<(String, Value)>;

/// One widget or container.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiNode {
    pub kind: String,
    /// Everything but the kind, the style and the children, in the order of [`FIELDS`].
    pub fields: Fields,
    /// Style fields; `name` is a named style they are laid over.
    pub style: Fields,
    pub children: Vec<UiNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiFile {
    /// Screen it was laid out for, virtual pixels.
    pub size: [f32; 2],
    pub styles: Vec<(String, Fields)>,
    pub root: UiNode,
}

impl Default for UiFile {
    fn default() -> Self {
        Self { size: [1280.0, 720.0], styles: Vec::new(), root: UiNode { kind: "overlay".into(), ..Default::default() } }
    }
}

/// How a field is edited.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldKind {
    Text,
    Number {
        min: f32,
        max: f32,
        step: f32,
    },
    Switch,
    Color,
    /// File of a picture.
    Texture,
    Choice(&'static [&'static str]),
    /// One number, or four: the sides or corners.
    Four,
    /// Pixels or a share: `40`, `"*"`, `"2*"`.
    Size,
    /// A list of [`FieldKind::Size`].
    Sizes,
    /// A list of texts.
    Texts,
    /// The value of a control: a switch, a number or a text, by its kind.
    Value,
    /// A named style of the file.
    Style,
    /// `anchor`: edited in the preview and as numbers.
    Anchor,
    /// Left to the text of the file.
    Raw,
}

/// A field of a node or of a style.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    pub kind: FieldKind,
    /// Kinds of nodes that have it; empty = all.
    pub on: &'static [&'static str],
}

pub const KINDS: [&str; 16] = [
    "overlay",
    "row",
    "column",
    "grid",
    "scroll",
    "panel",
    "label",
    "rich_text",
    "image",
    "progress",
    "button",
    "checkbox",
    "slider",
    "text_field",
    "text_area",
    "dropdown",
];

/// Kinds that lay out children.
pub const CONTAINERS: [&str; 6] = ["overlay", "row", "column", "grid", "scroll", "panel"];
/// Kinds that need an `id`: their events and values are found by it.
pub const CONTROLS: [&str; 7] = ["button", "checkbox", "slider", "text_field", "text_area", "dropdown", "scroll"];

const PIXELS: FieldKind = FieldKind::Number { min: 0.0, max: 100_000.0, step: 1.0 };
const WEIGHT: FieldKind = FieldKind::Number { min: 0.0, max: 1000.0, step: 0.1 };
const ANY: FieldKind = FieldKind::Number { min: -1.0e9, max: 1.0e9, step: 0.1 };

macro_rules! fields {
    ($($name:literal: $kind:expr $(, [$($on:literal),*])?;)*) => {
        &[$(Field { name: $name, kind: $kind, on: &[$($($on),*)?] }),*]
    };
}

pub const FIELDS: &[Field] = fields! {
    "id": FieldKind::Text;
    "text": FieldKind::Text, ["label", "button", "text_field", "text_area", "dropdown"];
    "text_key": FieldKind::Text, ["label", "button", "text_field", "text_area", "dropdown"];
    "text_align": FieldKind::Choice(&["left", "center", "right"]), ["label", "rich_text"];
    "text_valign": FieldKind::Choice(&["top", "middle", "bottom"]), ["label", "rich_text"];
    "spans": FieldKind::Raw, ["rich_text"];
    "texture": FieldKind::Texture, ["image"];
    "tint": FieldKind::Color, ["image", "progress"];
    "options": FieldKind::Texts, ["dropdown"];
    "value": FieldKind::Value, ["label", "checkbox", "slider", "progress", "text_field", "text_area", "dropdown"];
    "min": ANY, ["slider"];
    "max": ANY, ["slider", "text_field", "text_area"];
    "columns": FieldKind::Sizes, ["grid"];
    "rows": FieldKind::Sizes, ["grid"];
    "visible": FieldKind::Switch;
    "label": FieldKind::Text;
    "tooltip": FieldKind::Text;
    "anchor": FieldKind::Anchor;
    "size": FieldKind::Size;
    "grow": WEIGHT;
    "shrink": WEIGHT;
    "basis": FieldKind::Size;
    "min_size": PIXELS;
    "max_size": PIXELS;
    "cross": PIXELS;
};

pub const STYLE_FIELDS: &[Field] = fields! {
    "name": FieldKind::Style;
    "background": FieldKind::Color;
    "hover": FieldKind::Color;
    "pressed": FieldKind::Color;
    "gradient": FieldKind::Color;
    "border": FieldKind::Color;
    "border_width": PIXELS;
    "radius": FieldKind::Four;
    "shadow": FieldKind::Switch;
    "blur": FieldKind::Number { min: 0.0, max: 64.0, step: 1.0 };
    "image": FieldKind::Texture;
    "image_border": FieldKind::Four;
    "image_scale": FieldKind::Number { min: 0.01, max: 100.0, step: 0.1 };
    "image_tile": FieldKind::Switch;
    "text": FieldKind::Color;
    "text_size": FieldKind::Number { min: 1.0, max: 512.0, step: 1.0 };
    "outline": PIXELS;
    "outline_color": FieldKind::Color;
    "glow": PIXELS;
    "glow_color": FieldKind::Color;
    "transition": FieldKind::Number { min: 0.0, max: 60.0, step: 0.05 };
    "pad": PIXELS;
    "gap": PIXELS;
    "align": FieldKind::Choice(&["start", "center", "end", "stretch"]), ["row", "column"];
    "justify": FieldKind::Choice(&["start", "center", "end"]), ["row", "column"];
    "wrap": FieldKind::Switch, ["row", "column"];
};

pub fn field(list: &[Field], name: &str) -> Option<Field> {
    list.iter().find(|f| f.name == name).copied()
}

pub fn get<'a>(fields: &'a Fields, name: &str) -> Option<&'a Value> {
    fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

/// Sets a field, or removes it (`None`), and keeps the order of `list`.
pub fn set(fields: &mut Fields, list: &[Field], name: &str, value: Option<Value>) {
    fields.retain(|(n, _)| n != name);
    if let Some(value) = value {
        fields.push((name.to_string(), value));
        sort(fields, list);
    }
}

fn sort(fields: &mut Fields, list: &[Field]) {
    fields.sort_by_key(|(name, _)| list.iter().position(|f| f.name == name).unwrap_or(usize::MAX));
}

impl UiNode {
    pub fn new(kind: &str) -> Self {
        Self { kind: kind.into(), ..Default::default() }
    }

    pub fn id(&self) -> Option<&str> {
        match get(&self.fields, "id") {
            Some(Value::Str(id)) => Some(id),
            _ => None,
        }
    }

    pub fn is_container(&self) -> bool {
        CONTAINERS.contains(&self.kind.as_str())
    }

    /// The node at a path of child positions; the empty path is this node.
    pub fn at(&self, path: &[usize]) -> Option<&Self> {
        path.iter().try_fold(self, |node, &i| node.children.get(i))
    }

    pub fn at_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        path.iter().try_fold(self, |node, &i| node.children.get_mut(i))
    }

    /// This node and everything in it, parents first.
    pub fn walk(&self, path: &mut Vec<usize>, visit: &mut dyn FnMut(&[usize], &Self)) {
        visit(path, self);
        for (i, child) in self.children.iter().enumerate() {
            path.push(i);
            child.walk(path, visit);
            path.pop();
        }
    }
}

impl UiFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self::default();
        let mut root = None;
        for (key, value) in crate::surface::values(text)? {
            match (key.as_str(), value) {
                ("size", Value::List(size)) => {
                    let side = |i: usize| size.get(i).and_then(number).filter(|s| (1.0..=16384.0).contains(s));
                    out.size = [side(0), side(1)].map(|s| s.unwrap_or(0.0));
                    if size.len() != 2 || out.size.contains(&0.0) {
                        return Err("size: expected [width, height]".into());
                    }
                }
                ("styles", Value::Map(styles)) => {
                    for (name, style) in styles {
                        let Value::Map(fields) = style else { return Err(format!("styles.{name}: expected a table")) };
                        let what = format!("styles.{name}");
                        for (key, _) in &fields {
                            if key != "extends" {
                                known(STYLE_FIELDS, key, &what)?;
                            }
                        }
                        out.styles.push((name, fields));
                    }
                }
                ("root", value) => root = Some(value),
                (key, _) => return Err(format!("unknown or wrong '{key}' (allowed: size, styles, root)")),
            }
        }
        let mut count = 0;
        out.root = node(root.ok_or("no [root]: the outermost container")?, "root", 1, &mut count)?;
        Ok(out)
    }

    /// The text of the file.
    pub fn write(&self) -> String {
        let mut out = format!("size = [{}, {}]\n", self.size[0], self.size[1]);
        for (name, fields) in &self.styles {
            out.push_str(&format!("\n[styles.{}]\n", key(name)));
            for (name, value) in fields {
                out.push_str(&format!("{} = {}\n", key(name), inline(value)));
            }
        }
        out.push_str("\n[root]\n");
        write_node(&self.root, "root", &mut out);
        out
    }
}

fn known(list: &[Field], name: &str, what: &str) -> Result<(), String> {
    if field(list, name).is_some() {
        return Ok(());
    }
    let names: Vec<&str> = list.iter().map(|f| f.name).collect();
    Err(format!("{what}: unknown field '{name}' (allowed: {})", names.join(", ")))
}

fn node(value: Value, what: &str, depth: usize, count: &mut usize) -> Result<UiNode, String> {
    let Value::Map(fields) = value else { return Err(format!("{what}: expected a table")) };
    *count += 1;
    if depth > MAX_DEPTH || *count > MAX_NODES {
        return Err(format!("{what}: more than {MAX_DEPTH} levels or {MAX_NODES} nodes"));
    }
    let mut out = UiNode::default();
    for (name, value) in fields {
        match (name.as_str(), value) {
            ("kind", Value::Str(kind)) if KINDS.contains(&kind.as_str()) => out.kind = kind,
            ("kind", _) => return Err(format!("{what}: kind is one of {}", KINDS.join(", "))),
            ("style", Value::Str(name)) => out.style = vec![("name".into(), Value::Str(name))],
            ("style", Value::Map(style)) => {
                for (key, _) in &style {
                    known(STYLE_FIELDS, key, &format!("{what}.style"))?;
                }
                out.style = style;
            }
            ("children", Value::List(children)) => {
                for (i, child) in children.into_iter().enumerate() {
                    out.children.push(node(child, &format!("{what}.children[{}]", i + 1), depth + 1, count)?);
                }
            }
            (_, value) => {
                known(FIELDS, &name, what)?;
                out.fields.push((name, value));
            }
        }
    }
    if out.kind.is_empty() {
        return Err(format!("{what}: no kind ({})", KINDS.join(", ")));
    }
    sort(&mut out.fields, FIELDS);
    sort(&mut out.style, STYLE_FIELDS);
    Ok(out)
}

fn write_node(node: &UiNode, path: &str, out: &mut String) {
    out.push_str(&format!("kind = {}\n", quoted(&node.kind)));
    for (name, value) in &node.fields {
        out.push_str(&format!("{name} = {}\n", inline(value)));
    }
    match node.style.as_slice() {
        [] => {}
        [(name, Value::Str(style))] if name == "name" => out.push_str(&format!("style = {}\n", quoted(style))),
        style => out.push_str(&format!("style = {}\n", inline(&Value::Map(style.to_vec())))),
    }
    let path = format!("{path}.children");
    for child in &node.children {
        out.push_str(&format!("\n[[{path}]]\n"));
        write_node(child, &path, out);
    }
}

pub(crate) fn number(v: &Value) -> Option<f32> {
    match v {
        Value::Float(f) => Some(*f as f32),
        Value::Int(i) => Some(*i as f32),
        _ => None,
    }
}

pub(crate) fn key(name: &str) -> String {
    let bare = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare { name.to_string() } else { quoted(name) }
}

pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out + "\""
}

pub(crate) fn inline(value: &Value) -> String {
    let list = |items: &mut dyn Iterator<Item = String>| format!("[{}]", items.collect::<Vec<_>>().join(", "));
    let float = |f: f64| {
        // As short as an f32 can be told: 0.1 and not 0.10000000149.
        let short = f as f32;
        let text = if f64::from(short) == f { short.to_string() } else { f.to_string() };
        if text.contains(['.', 'n', 'i']) { text } else { text + ".0" }
    };
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.fract() == 0.0 && f.abs() < 1.0e15 => format!("{}", *f as i64),
        Value::Float(f) => float(*f),
        Value::Str(s) | Value::Asset(s) | Value::NodeRef(s) => quoted(s),
        Value::Vec2(v) => list(&mut v.iter().map(|f| float(f64::from(*f)))),
        Value::Vec3(v) => list(&mut v.iter().map(|f| float(f64::from(*f)))),
        Value::Vec4(v) | Value::Color(v) => list(&mut v.iter().map(|f| float(f64::from(*f)))),
        Value::Enum { variant, .. } => quoted(variant),
        Value::List(items) => list(&mut items.iter().map(inline)),
        Value::Map(fields) => {
            let fields: Vec<String> = fields.iter().map(|(name, value)| format!("{} = {}", key(name), inline(value))).collect();
            if fields.is_empty() { "{}".into() } else { format!("{{ {} }}", fields.join(", ")) }
        }
        Value::None => "\"\"".into(),
    }
}

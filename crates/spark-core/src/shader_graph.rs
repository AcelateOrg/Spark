//! Material graphs (`*.graph.toml`): a surface shader put together from boxes and wires instead of code. The engine turns
//! the file into WGSL when it loads it, so a graph is used, reloaded and given parameters like any other shader.
//!
//! ```toml
//! [params.speed]
//! value = 0.2
//!
//! [[nodes]]
//! id = "flow"
//! kind = "noise"
//! at = [-240, 0]
//! uv = "scroll.uv"      # a wire from the output `uv` of the node `scroll`
//! scale = 6.0           # a socket without a wire holds a value
//!
//! [[nodes]]
//! id = "surface"
//! kind = "surface"
//! color = "flow.value"
//! ```

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use spark_reflect::Value;

use crate::ui_file::{get, inline, key, quoted};

/// The end of the name of every graph.
pub const EXTENSION: &str = ".graph.toml";
pub const MAX_NODES: usize = 1024;
/// Longest way from a value to the surface.
const MAX_ROW: usize = 128;

pub fn is_graph_file(path: &std::path::Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().ends_with(EXTENSION))
}

/// How many numbers go through a socket. `Any` takes as many as the widest wire of the node brings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Any,
    Of(usize),
}

use Width::{Any, Of};

pub struct Socket {
    pub name: &'static str,
    pub width: Width,
    /// What it holds without a wire and without a value of its own.
    pub default: &'static [f32],
    /// Code used instead of the default: the texture coordinates of the surface, for example.
    pub from: Option<&'static str>,
    pub color: bool,
}

pub struct Output {
    pub name: &'static str,
    pub width: Width,
    /// WGSL with the sockets in braces.
    code: &'static str,
}

/// A setting that is not a number and takes no wire.
pub struct Setting {
    pub name: &'static str,
    pub kind: SettingKind,
    pub default: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingKind {
    /// A parameter of the graph.
    Param,
    /// One of these.
    Choice(&'static [&'static str]),
    Code,
    Switch,
}

pub struct Kind {
    pub name: &'static str,
    pub group: &'static str,
    pub inputs: &'static [Socket],
    pub outputs: &'static [Output],
    pub settings: &'static [Setting],
    /// Works only where pixels are drawn: not for moving vertices.
    pub pixel: bool,
}

const fn any(name: &'static str, default: &'static [f32]) -> Socket {
    Socket { name, width: Any, default, from: None, color: false }
}

const fn of(name: &'static str, width: usize, default: &'static [f32]) -> Socket {
    Socket { name, width: Of(width), default, from: None, color: false }
}

const fn color(name: &'static str, default: &'static [f32]) -> Socket {
    Socket { name, width: Of(3), default, from: None, color: true }
}

const fn from(name: &'static str, width: usize, code: &'static str) -> Socket {
    Socket { name, width: Of(width), default: &[], from: Some(code), color: false }
}

const UV: Socket = from("uv", 2, "g_uv");

const fn out(name: &'static str, width: Width, code: &'static str) -> Output {
    Output { name, width, code }
}

const fn node(name: &'static str, group: &'static str, inputs: &'static [Socket], outputs: &'static [Output]) -> Kind {
    Kind { name, group, inputs, outputs, settings: &[], pixel: false }
}

macro_rules! math {
    ($name:literal, $code:literal; $($socket:literal = $default:expr),+) => {
        node($name, "math", &[$(any($socket, &[$default])),+], &[out("value", Any, $code)])
    };
}

const ONE: Socket = any("x", &[0.0]);

/// Every kind of node, in the order menus show them.
pub static KINDS: &[Kind] = &[
    Kind {
        name: "surface",
        group: "output",
        inputs: &[
            color("color", &[0.8, 0.8, 0.8]),
            of("metallic", 1, &[0.0]),
            of("roughness", 1, &[0.6]),
            color("emissive", &[0.0, 0.0, 0.0]),
            of("opacity", 1, &[1.0]),
            of("occlusion", 1, &[1.0]),
            from("normal", 3, "g_normal"),
            of("offset", 3, &[0.0, 0.0, 0.0]),
        ],
        outputs: &[],
        settings: &[Setting { name: "unlit", kind: SettingKind::Switch, default: "false" }],
        pixel: false,
    },
    // ---- inputs
    node("uv", "input", &[], &[out("uv", Of(2), "g_uv"), out("uv2", Of(2), "g_uv2")]),
    node(
        "position",
        "input",
        &[],
        &[out("world", Of(3), "g_pos"), out("local", Of(3), "(g_pos - object.model[3].xyz)"), out("object", Of(3), "object.model[3].xyz")],
    ),
    node("normal", "input", &[], &[out("normal", Of(3), "g_normal")]),
    node(
        "view",
        "input",
        &[],
        &[
            out("direction", Of(3), "normalize(frame.camera_pos.xyz - g_pos)"),
            out("distance", Of(1), "distance(frame.camera_pos.xyz, g_pos)"),
            out("screen", Of(2), "g_screen"),
        ],
    ),
    node(
        "time",
        "input",
        &[of("speed", 1, &[1.0])],
        &[out("time", Of(1), "frame.time.x * {speed}"), out("wave", Of(1), "sin(frame.time.x * {speed} * 6.2831853) * 0.5 + 0.5")],
    ),
    node("vertex_color", "input", &[], &[out("color", Of(3), "g_color.rgb"), out("alpha", Of(1), "g_color.a")]),
    node(
        "material",
        "input",
        &[],
        &[out("color", Of(3), "object.color.rgb"), out("alpha", Of(1), "object.color.a"), out("data", Of(4), "object.data")],
    ),
    Kind {
        name: "param",
        group: "input",
        inputs: &[],
        outputs: &[out("value", Any, "")],
        settings: &[Setting { name: "param", kind: SettingKind::Param, default: "" }],
        pixel: false,
    },
    node("number", "input", &[of("value", 1, &[0.5])], &[out("value", Of(1), "{value}")]),
    node("vector", "input", &[of("value", 3, &[0.0, 0.0, 0.0])], &[out("value", Of(3), "{value}")]),
    node("color", "input", &[color("value", &[1.0, 1.0, 1.0])], &[out("value", Of(3), "{value}")]),
    // ---- textures
    Kind {
        name: "texture",
        group: "texture",
        inputs: &[UV],
        outputs: &[
            out("color", Of(3), "{sample}.rgb"),
            out("alpha", Of(1), "{sample}.a"),
            out("r", Of(1), "{sample}.r"),
            out("g", Of(1), "{sample}.g"),
            out("b", Of(1), "{sample}.b"),
        ],
        settings: &[Setting {
            name: "map",
            kind: SettingKind::Choice(&["texture", "orm", "emissive", "texture1", "texture2"]),
            default: "texture",
        }],
        pixel: false,
    },
    Kind {
        name: "triplanar",
        group: "texture",
        inputs: &[from("position", 3, "g_pos"), of("scale", 1, &[1.0]), of("sharpness", 1, &[4.0])],
        outputs: &[out("color", Of(3), "{triplanar}.rgb"), out("alpha", Of(1), "{triplanar}.a")],
        settings: &[Setting {
            name: "map",
            kind: SettingKind::Choice(&["texture", "orm", "emissive", "texture1", "texture2"]),
            default: "texture",
        }],
        pixel: false,
    },
    Kind {
        name: "normal_map",
        group: "texture",
        inputs: &[UV, of("strength", 1, &[1.0])],
        outputs: &[out("normal", Of(3), "normalize(mix(g_normal, surface_normal(g_pos, g_normal, {uv}), {strength}))")],
        settings: &[],
        pixel: true,
    },
    Kind {
        name: "bump",
        group: "texture",
        inputs: &[of("height", 1, &[0.0]), of("strength", 1, &[0.05])],
        outputs: &[out("normal", Of(3), "spark_g_bump({height} * {strength}, g_pos, g_normal)")],
        settings: &[],
        pixel: true,
    },
    // ---- coordinates
    node(
        "tiling",
        "coordinates",
        &[UV, of("tile", 2, &[1.0, 1.0]), of("offset", 2, &[0.0, 0.0])],
        &[out("uv", Of(2), "({uv} * {tile} + {offset})")],
    ),
    node("scroll", "coordinates", &[UV, of("speed", 2, &[0.1, 0.0])], &[out("uv", Of(2), "({uv} + {speed} * frame.time.x)")]),
    node(
        "rotate",
        "coordinates",
        &[UV, of("center", 2, &[0.5, 0.5]), of("angle", 1, &[0.0])],
        &[out("uv", Of(2), "spark_g_rotate({uv}, {center}, radians({angle}))")],
    ),
    node(
        "polar",
        "coordinates",
        &[UV, of("center", 2, &[0.5, 0.5])],
        &[
            out("angle", Of(1), "(atan2({uv}.y - {center}.y, {uv}.x - {center}.x) / 6.2831853 + 0.5)"),
            out("radius", Of(1), "(distance({uv}, {center}) * 2.0)"),
        ],
    ),
    // ---- patterns
    node("noise", "pattern", &[UV, of("scale", 1, &[8.0])], &[out("value", Of(1), "spark_g_noise({uv} * {scale})")]),
    node(
        "clouds",
        "pattern",
        &[UV, of("scale", 1, &[4.0]), of("octaves", 1, &[5.0]), of("roughness", 1, &[0.5])],
        &[out("value", Of(1), "spark_g_fbm({uv} * {scale}, {octaves}, {roughness})")],
    ),
    node(
        "cells",
        "pattern",
        &[UV, of("scale", 1, &[6.0]), of("jitter", 1, &[1.0])],
        &[
            out("distance", Of(1), "spark_g_cells({uv} * {scale}, {jitter}).x"),
            out("border", Of(1), "spark_g_cells({uv} * {scale}, {jitter}).y"),
            out("random", Of(1), "spark_g_cells({uv} * {scale}, {jitter}).z"),
        ],
    ),
    node("checker", "pattern", &[UV, of("scale", 1, &[8.0])], &[out("value", Of(1), "spark_g_checker({uv} * {scale})")]),
    node(
        "bricks",
        "pattern",
        &[UV, of("tile", 2, &[4.0, 8.0]), of("gap", 1, &[0.08]), of("shift", 1, &[0.5])],
        &[
            out("value", Of(1), "spark_g_bricks({uv} * {tile}, {gap}, {shift}).x"),
            out("random", Of(1), "spark_g_bricks({uv} * {tile}, {gap}, {shift}).y"),
        ],
    ),
    // ---- light
    node(
        "fresnel",
        "light",
        &[from("normal", 3, "g_normal"), of("power", 1, &[5.0])],
        &[out("value", Of(1), "pow(clamp(1.0 - dot(normalize({normal}), normalize(frame.camera_pos.xyz - g_pos)), 0.0, 1.0), {power})")],
    ),
    Kind {
        name: "lighting",
        group: "light",
        inputs: &[from("normal", 3, "g_normal")],
        outputs: &[out("light", Of(3), "lighting(g_pos, {normal})")],
        settings: &[],
        pixel: true,
    },
    node("sun", "light", &[], &[out("direction", Of(3), "normalize(-frame.sun_dir.xyz)"), out("color", Of(3), "frame.sun_color.rgb")]),
    // ---- colors
    node(
        "gradient",
        "color",
        &[
            of("t", 1, &[0.5]),
            color("low", &[0.0, 0.0, 0.0]),
            color("middle", &[0.5, 0.5, 0.5]),
            color("high", &[1.0, 1.0, 1.0]),
            of("position", 1, &[0.5]),
        ],
        &[out(
            "color",
            Of(3),
            "mix(mix({low}, {middle}, clamp({t} / max({position}, 0.0001), 0.0, 1.0)), {high}, clamp(({t} - {position}) / max(1.0 - {position}, 0.0001), 0.0, 1.0))",
        )],
    ),
    node(
        "adjust",
        "color",
        &[
            color("color", &[1.0, 1.0, 1.0]),
            of("hue", 1, &[0.0]),
            of("saturation", 1, &[1.0]),
            of("brightness", 1, &[1.0]),
            of("contrast", 1, &[1.0]),
        ],
        &[out("color", Of(3), "spark_g_adjust({color}, {hue}, {saturation}, {brightness}, {contrast})")],
    ),
    node("gray", "color", &[color("color", &[1.0, 1.0, 1.0])], &[out("value", Of(1), "dot({color}, vec3<f32>(0.2126, 0.7152, 0.0722))")]),
    // ---- math
    math!("add", "({a} + {b})"; "a" = 0.0, "b" = 0.0),
    math!("subtract", "({a} - {b})"; "a" = 0.0, "b" = 0.0),
    math!("multiply", "({a} * {b})"; "a" = 1.0, "b" = 1.0),
    math!("divide", "spark_g_divide({a}, {b})"; "a" = 1.0, "b" = 1.0),
    math!("power", "pow(max({a}, {zero}), {b})"; "a" = 1.0, "b" = 2.0),
    math!("min", "min({a}, {b})"; "a" = 0.0, "b" = 1.0),
    math!("max", "max({a}, {b})"; "a" = 0.0, "b" = 1.0),
    math!("modulo", "({a} - {b} * floor(spark_g_divide({a}, {b})))"; "a" = 0.0, "b" = 1.0),
    math!("step", "step({edge}, {x})"; "edge" = 0.5, "x" = 0.0),
    math!("smoothstep", "spark_g_smooth({from}, {to}, {x})"; "from" = 0.0, "to" = 1.0, "x" = 0.0),
    math!("mix", "mix({a}, {b}, {t})"; "a" = 0.0, "b" = 1.0, "t" = 0.5),
    math!("clamp", "clamp({x}, {low}, {high})"; "x" = 0.0, "low" = 0.0, "high" = 1.0),
    math!("remap", "mix({to_low}, {to_high}, spark_g_divide({x} - {low}, {high} - {low}))"; "x" = 0.0, "low" = 0.0, "high" = 1.0, "to_low" = 0.0, "to_high" = 1.0),
    node("abs", "math", &[ONE], &[out("value", Any, "abs({x})")]),
    node("floor", "math", &[ONE], &[out("value", Any, "floor({x})")]),
    node("ceil", "math", &[ONE], &[out("value", Any, "ceil({x})")]),
    node("fract", "math", &[ONE], &[out("value", Any, "fract({x})")]),
    node("sqrt", "math", &[ONE], &[out("value", Any, "sqrt(max({x}, {zero}))")]),
    node("sin", "math", &[ONE], &[out("value", Any, "sin({x})")]),
    node("cos", "math", &[ONE], &[out("value", Any, "cos({x})")]),
    node("invert", "math", &[ONE], &[out("value", Any, "({zero} + 1.0 - {x})")]),
    // ---- vectors
    node(
        "split",
        "vector",
        &[of("vector", 4, &[0.0, 0.0, 0.0, 0.0])],
        &[out("x", Of(1), "{vector}.x"), out("y", Of(1), "{vector}.y"), out("z", Of(1), "{vector}.z"), out("w", Of(1), "{vector}.w")],
    ),
    node(
        "combine",
        "vector",
        &[of("x", 1, &[0.0]), of("y", 1, &[0.0]), of("z", 1, &[0.0]), of("w", 1, &[0.0])],
        &[
            out("xyz", Of(3), "vec3<f32>({x}, {y}, {z})"),
            out("xy", Of(2), "vec2<f32>({x}, {y})"),
            out("xyzw", Of(4), "vec4<f32>({x}, {y}, {z}, {w})"),
        ],
    ),
    node("dot", "vector", &[of("a", 3, &[0.0, 0.0, 1.0]), of("b", 3, &[0.0, 0.0, 1.0])], &[out("value", Of(1), "dot({a}, {b})")]),
    node("cross", "vector", &[of("a", 3, &[1.0, 0.0, 0.0]), of("b", 3, &[0.0, 1.0, 0.0])], &[out("value", Of(3), "cross({a}, {b})")]),
    node("normalize", "vector", &[of("vector", 3, &[0.0, 1.0, 0.0])], &[out("value", Of(3), "spark_g_unit({vector})")]),
    node("length", "vector", &[of("vector", 3, &[0.0, 0.0, 0.0])], &[out("value", Of(1), "length({vector})")]),
    node("distance", "vector", &[of("a", 3, &[0.0, 0.0, 0.0]), of("b", 3, &[0.0, 0.0, 0.0])], &[out("value", Of(1), "distance({a}, {b})")]),
    node(
        "reflect",
        "vector",
        &[from("direction", 3, "normalize(g_pos - frame.camera_pos.xyz)"), from("normal", 3, "g_normal")],
        &[out("value", Of(3), "reflect({direction}, {normal})")],
    ),
    // ---- code
    Kind {
        name: "code",
        group: "code",
        inputs: &[any("a", &[0.0]), any("b", &[0.0]), any("c", &[0.0]), any("d", &[0.0])],
        outputs: &[out("value", Any, "")],
        settings: &[
            Setting { name: "code", kind: SettingKind::Code, default: "a" },
            Setting { name: "width", kind: SettingKind::Choice(&["1", "2", "3", "4"]), default: "1" },
        ],
        pixel: false,
    },
];

pub fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.name == name)
}

#[derive(Clone, Debug, PartialEq)]
pub struct GraphParam {
    pub name: String,
    /// 1 to 4 numbers.
    pub value: Vec<f32>,
    /// Shown as a color; the numbers are linear.
    pub color: bool,
}

/// What a socket holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Value(Vec<f32>),
    Wire { node: String, output: String },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub id: String,
    pub kind: String,
    /// Where the editor draws it.
    pub at: [f32; 2],
    pub inputs: BTreeMap<String, Input>,
    pub settings: BTreeMap<String, String>,
}

impl Node {
    pub fn kind(&self) -> Option<&'static Kind> {
        kind(&self.kind)
    }

    pub fn setting(&self, name: &str) -> &str {
        let default = || self.kind().and_then(|k| k.settings.iter().find(|s| s.name == name)).map_or("", |s| s.default);
        self.settings.get(name).map_or_else(default, String::as_str)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub params: Vec<GraphParam>,
    pub nodes: Vec<Node>,
}

/// What is wrong, and with which node.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub node: Option<String>,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.node {
            Some(node) => write!(f, "node '{node}': {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// A name WGSL and the file can hold.
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 48
        && !name.starts_with("__")
}

// ---- the file ------------------------------------------------------------------------------

fn numbers(v: &Value) -> Option<Vec<f32>> {
    let one = |v: &Value| match v {
        Value::Int(i) => Some(*i as f32),
        Value::Float(f) => Some(*f as f32),
        _ => None,
    };
    match v {
        Value::List(items) if (1..=4).contains(&items.len()) => items.iter().map(one).collect(),
        v => one(v).map(|v| vec![v]),
    }
}

fn written(v: &[f32]) -> Value {
    // 0.1 and not 0.10000000149.
    let one = |v: &f32| Value::Float(format!("{v}").parse().unwrap_or(0.0));
    if let [v] = v { one(v) } else { Value::List(v.iter().map(one).collect()) }
}

impl Graph {
    /// What a new file starts with.
    pub fn starter() -> Self {
        let node = |id: &str, kind: &str, at, inputs: Vec<(&str, Input)>| Node {
            id: id.into(),
            kind: kind.into(),
            at,
            inputs: inputs.into_iter().map(|(name, input)| (name.to_string(), input)).collect(),
            settings: BTreeMap::new(),
        };
        let wire = |node: &str, output: &str| Input::Wire { node: node.into(), output: output.into() };
        let mut tint = node("tint", "param", [-220.0, -20.0], Vec::new());
        tint.settings.insert("param".into(), "tint".into());
        let surface = vec![("color", wire("tint", "value")), ("roughness", Input::Value(vec![0.5]))];
        Self {
            params: vec![GraphParam { name: "tint".into(), value: vec![0.9, 0.35, 0.1], color: true }],
            nodes: vec![tint, node("surface", "surface", [40.0, -20.0], surface)],
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let file = crate::surface::values(text)?;
        let mut graph = Self::default();
        for (name, value) in &file {
            match (name.as_str(), value) {
                ("params", Value::Map(params)) => {
                    for (name, value) in params {
                        let Value::Map(fields) = value else { return Err(format!("params.{name}: expected a table with 'value'")) };
                        let bad = || format!("params.{name}: 'value' is a number or a list of up to 4");
                        let color = matches!(get(fields, "color"), Some(Value::Bool(true)));
                        let value = numbers(get(fields, "value").ok_or_else(bad)?).ok_or_else(bad)?;
                        graph.params.push(GraphParam { name: name.clone(), value, color });
                    }
                }
                ("nodes", Value::List(nodes)) => {
                    if nodes.len() > MAX_NODES {
                        return Err(format!("a graph has at most {MAX_NODES} nodes"));
                    }
                    for (n, node) in nodes.iter().enumerate() {
                        let Value::Map(fields) = node else { return Err(format!("nodes[{n}]: expected a table")) };
                        graph.nodes.push(Self::read_node(n, fields)?);
                    }
                }
                _ => return Err(format!("unknown key '{name}' (a graph has [params] and [[nodes]])")),
            }
        }
        Ok(graph)
    }

    fn read_node(n: usize, fields: &crate::ui_file::Fields) -> Result<Node, String> {
        let text = |name: &str| match get(fields, name) {
            Some(Value::Str(s)) => Ok(s.clone()),
            _ => Err(format!("nodes[{n}]: '{name}' is missing")),
        };
        let mut node = Node { id: text("id")?, kind: text("kind")?, ..Default::default() };
        let what = format!("node '{}'", node.id);
        let Some(kind) = node.kind() else {
            return Err(format!(
                "{what}: unknown kind '{}' (one of {})",
                node.kind,
                KINDS.iter().map(|k| k.name).collect::<Vec<_>>().join(", ")
            ));
        };
        for (name, value) in fields {
            match name.as_str() {
                "id" | "kind" => {}
                "at" => match numbers(value).as_deref() {
                    Some([x, y]) => node.at = [*x, *y],
                    _ => return Err(format!("{what}: 'at' is two numbers")),
                },
                name if kind.settings.iter().any(|s| s.name == name) => {
                    let text = match value {
                        Value::Str(s) => s.clone(),
                        Value::Bool(b) => b.to_string(),
                        Value::Int(i) => i.to_string(),
                        _ => return Err(format!("{what}: '{name}' is a text")),
                    };
                    node.settings.insert(name.to_string(), text);
                }
                name if kind.inputs.iter().any(|s| s.name == name) => {
                    let input = match value {
                        Value::Str(s) => {
                            let (node, output) =
                                s.split_once('.').ok_or_else(|| format!("{what}: {name} = \"{s}\": a wire is \"node.output\""))?;
                            Input::Wire { node: node.into(), output: output.into() }
                        }
                        v => Input::Value(numbers(v).ok_or_else(|| format!("{what}: '{name}' is a number, a list of up to 4 or a wire"))?),
                    };
                    node.inputs.insert(name.to_string(), input);
                }
                name => {
                    let known: Vec<&str> = kind.inputs.iter().map(|s| s.name).chain(kind.settings.iter().map(|s| s.name)).collect();
                    return Err(format!("{what}: '{}' has no '{name}' (it has {})", node.kind, known.join(", ")));
                }
            }
        }
        Ok(node)
    }

    pub fn write(&self) -> String {
        let mut out = String::new();
        for p in &self.params {
            let _ = writeln!(out, "[params.{}]\nvalue = {}", key(&p.name), inline(&written(&p.value)));
            if p.color {
                out.push_str("color = true\n");
            }
            out.push('\n');
        }
        for node in &self.nodes {
            let _ =
                writeln!(out, "[[nodes]]\nid = {}\nkind = {}\nat = {}", quoted(&node.id), quoted(&node.kind), inline(&written(&node.at)));
            for (name, value) in &node.settings {
                let _ = writeln!(out, "{} = {}", key(name), quoted(value));
            }
            for (name, input) in &node.inputs {
                let value = match input {
                    Input::Value(v) => inline(&written(v)),
                    Input::Wire { node, output } => quoted(&format!("{node}.{output}")),
                };
                let _ = writeln!(out, "{} = {value}", key(name));
            }
            out.push('\n');
        }
        out.truncate(out.trim_end().len());
        out + "\n"
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Whether a wire from `from` into `to` would run in a circle.
    pub fn circles(&self, from: &str, to: &str) -> bool {
        let mut open = vec![from];
        let mut seen = HashSet::new();
        while let Some(id) = open.pop() {
            if id == to {
                return true;
            }
            if !seen.insert(id) {
                continue;
            }
            for input in self.node(id).iter().flat_map(|n| n.inputs.values()) {
                if let Input::Wire { node, .. } = input {
                    open.push(node);
                }
            }
        }
        false
    }

    // ---- the shader --------------------------------------------------------------------------

    /// The WGSL of the graph. `show` draws the first output of that node as a plain color instead: what the editor does
    /// to look into a graph.
    pub fn to_wgsl(&self, show: Option<&str>) -> Result<String, Problem> {
        let whole = |message: &str| Problem { node: None, message: message.into() };
        let mut ids = HashSet::new();
        for node in &self.nodes {
            let problem = |message: String| Problem { node: Some(node.id.clone()), message };
            if !valid_name(&node.id) {
                return Err(problem("an id has up to 48 letters, digits and '_', and starts with a letter".into()));
            }
            if !ids.insert(node.id.as_str()) {
                return Err(problem("two nodes have this id".into()));
            }
        }
        let mut names = HashSet::new();
        for p in &self.params {
            if !valid_name(&p.name) || p.name == "spark_unused" {
                return Err(whole(&format!("param '{}': a name has letters, digits and '_', and starts with a letter", p.name)));
            }
            if !names.insert(p.name.as_str()) || !(1..=4).contains(&p.value.len()) {
                return Err(whole(&format!("param '{}': it is there twice or has no value", p.name)));
            }
        }
        let mut surfaces = self.nodes.iter().filter(|n| n.kind == "surface");
        let surface = surfaces.next().ok_or_else(|| whole("the graph has no 'surface' node: what goes into it is what is drawn"))?;
        if let Some(second) = surfaces.next() {
            return Err(Problem { node: Some(second.id.clone()), message: "a graph has one 'surface' node".into() });
        }

        let mut code = String::from("// Made from a material graph.\n");
        if !self.params.is_empty() {
            code.push_str("struct Params {\n");
            for p in &self.params {
                let values: Vec<String> = p.value.iter().map(|v| number(*v)).collect();
                let _ = writeln!(code, "    {}: {}, // = {}", p.name, wgsl_type(p.value.len()), values.join(", "));
            }
            code.push_str("}\n");
        }

        let mut functions = String::new();
        let mut pixel =
            Writer { graph: self, vertex: false, lines: String::new(), done: HashMap::new(), open: Vec::new(), functions: &mut functions };
        let shown = show.and_then(|id| self.node(id)).filter(|n| n.kind != "surface");
        let end = if let Some(node) = shown {
            let first = node.kind().and_then(|k| k.outputs.first()).map_or("", |o| o.name);
            let (value, width) = pixel.output(node, first)?;
            let value = cast(&value, width, 3);
            format!("    return vec4<f32>(max({value}, vec3<f32>(0.0)), 1.0);\n")
        } else {
            let mut value = |name: &str| pixel.input(surface, name, None).map(|(code, _)| code);
            let (color, metallic, roughness) = (value("color")?, value("metallic")?, value("roughness")?);
            let (emissive, opacity, occlusion, normal) = (value("emissive")?, value("opacity")?, value("occlusion")?, value("normal")?);
            if surface.setting("unlit") == "true" {
                format!(
                    "    let g_out = vec4<f32>({color} + {emissive}, clamp({opacity}, 0.0, 1.0));\n\
                     \x20   if (g_out.a < object.emissive.a) {{ discard; }}\n\
                     \x20   return vec4<f32>(apply_fog(g_out.rgb, f.world_pos), g_out.a);\n"
                )
            } else {
                format!(
                    "    var s: SparkSurface;\n    s.color = vec4<f32>({color}, clamp({opacity}, 0.0, 1.0));\n    s.normal = spark_g_unit({normal});\n    \
                     s.metallic = clamp({metallic}, 0.0, 1.0);\n    s.roughness = clamp({roughness}, 0.02, 1.0);\n    \
                     s.occlusion = clamp({occlusion}, 0.0, 1.0);\n    s.emissive = {emissive};\n    return shade_surface(f, s);\n"
                )
            }
        };
        let lines = std::mem::take(&mut pixel.lines);
        code.push_str(
            "\nfn fragment(f: Fragment) -> vec4<f32> {\n    let g_uv = f.uv;\n    let g_uv2 = f.uv2;\n    let g_pos = f.world_pos;\n    \
             let g_normal = normalize(f.normal);\n    let g_color = f.vertex_color;\n    let g_screen = f.clip.xy / frame.screen.xy;\n",
        );
        code.push_str(&lines);
        code.push_str(&end);
        code.push_str("}\n");

        if matches!(surface.inputs.get("offset"), Some(Input::Wire { .. })) {
            let mut vertex = Writer {
                graph: self,
                vertex: true,
                lines: String::new(),
                done: HashMap::new(),
                open: Vec::new(),
                functions: &mut functions,
            };
            let (offset, _) = vertex.input(surface, "offset", None)?;
            let lines = std::mem::take(&mut vertex.lines);
            // The vertices are where they are drawn: spark_plain_depth keeps the early depth test.
            let _ = write!(
                code,
                "\n// spark_plain_depth\nfn vertex(v: VertexInput) -> Fragment {{\n    var f = default_vertex(v);\n    let g_uv = f.uv;\n    \
                 let g_uv2 = f.uv;\n    let g_pos = f.world_pos;\n    let g_normal = normalize(f.normal);\n    let g_color = v.color;\n    \
                 let g_screen = f.clip.xy / f.clip.w * vec2<f32>(0.5, -0.5) + 0.5;\n{lines}    f.world_pos = g_pos + {offset};\n    \
                 f.clip = frame.view_proj * vec4<f32>(f.world_pos, 1.0);\n    return f;\n}}\n"
            );
        }
        code.push_str(&functions);
        code.push_str(include_str!("shaders/graph.wgsl"));
        // WGSL has no overloads: one function for a width, and the calls carry the width in the name.
        for width in 1..=4 {
            code.push_str(&include_str!("shaders/graph_width.wgsl").replace("WIDTH", &width.to_string()).replace("TYPE", wgsl_type(width)));
        }
        Ok(code)
    }
}

fn number(v: f32) -> String {
    if v.is_finite() { format!("{v:?}") } else { "0.0".into() }
}

fn wgsl_type(width: usize) -> &'static str {
    ["f32", "vec2<f32>", "vec3<f32>", "vec4<f32>"][width.clamp(1, 4) - 1]
}

/// One number fills every place; a longer vector is cut, a shorter one is filled with 0 (and 1 for the fourth).
fn cast(code: &str, from: usize, to: usize) -> String {
    match (from, to) {
        (a, b) if a == b => code.to_string(),
        (1, _) => format!("{}({code})", wgsl_type(to)),
        (_, 1) => format!("({code}).x"),
        (a, 2) if a > 2 => format!("({code}).xy"),
        (4, 3) => format!("({code}).xyz"),
        (2, 3) => format!("vec3<f32>({code}, 0.0)"),
        (2, 4) => format!("vec4<f32>({code}, 0.0, 1.0)"),
        _ => format!("vec4<f32>({code}, 1.0)"),
    }
}

/// Writes one stage: every node once, after the ones it needs.
struct Writer<'a> {
    graph: &'a Graph,
    vertex: bool,
    lines: String,
    /// Variable and width of the outputs written so far.
    done: HashMap<(String, &'static str), (String, usize)>,
    open: Vec<String>,
    functions: &'a mut String,
}

impl Writer<'_> {
    /// The code of a socket and its width; `want` = the width it must have when the socket takes any.
    fn input(&mut self, node: &Node, name: &str, want: Option<usize>) -> Result<(String, usize), Problem> {
        let problem = |message: String| Problem { node: Some(node.id.clone()), message };
        let socket =
            node.kind().and_then(|k| k.inputs.iter().find(|s| s.name == name)).ok_or_else(|| problem(format!("no input '{name}'")))?;
        let (code, width) = match node.inputs.get(name) {
            Some(Input::Wire { node: from, output }) => {
                let source = self.graph.node(from).ok_or_else(|| problem(format!("{name}: there is no node '{from}'")))?;
                self.output(source, output)?
            }
            Some(Input::Value(v)) => (constant(v), v.len()),
            None => match socket.from {
                Some(code) => (code.to_string(), if let Of(w) = socket.width { w } else { 1 }),
                None => (constant(socket.default), socket.default.len()),
            },
        };
        let to = match socket.width {
            Of(w) => w,
            Any => want.unwrap_or(width),
        };
        Ok((cast(&code, width, to), to))
    }

    fn output(&mut self, node: &Node, name: &str) -> Result<(String, usize), Problem> {
        let problem = |message: String| Problem { node: Some(node.id.clone()), message };
        let kind = node.kind().ok_or_else(|| problem(format!("unknown kind '{}'", node.kind)))?;
        let output = kind.outputs.iter().find(|o| o.name == name).ok_or_else(|| {
            let known: Vec<&str> = kind.outputs.iter().map(|o| o.name).collect();
            problem(format!("no output '{name}' (it has {})", known.join(", ")))
        })?;
        if let Some(done) = self.done.get(&(node.id.clone(), output.name)) {
            return Ok(done.clone());
        }
        if self.vertex && kind.pixel {
            return Err(problem(format!("'{}' works on pixels only: it cannot go into 'offset'", kind.name)));
        }
        if self.open.len() >= MAX_ROW {
            return Err(problem(format!("more than {MAX_ROW} nodes stand one behind another")));
        }
        if self.open.contains(&node.id) {
            return Err(problem("the wires run in a circle".into()));
        }
        self.open.push(node.id.clone());

        let mut width = 1;
        let mut code = output.code.to_string();
        if kind.name == "param" {
            let param = self.graph.params.iter().find(|p| p.name == node.setting("param"));
            let param = param.ok_or_else(|| problem(format!("the graph has no param '{}'", node.setting("param"))))?;
            width = param.value.len();
            code = format!("params.{}", param.name);
        } else if kind.name == "code" {
            width = node.setting("width").parse().unwrap_or(1).clamp(1, 4);
            code = self.function(node, width)?;
        } else {
            // The widest wire says how wide the free sockets are.
            let mut inputs = Vec::new();
            for socket in kind.inputs {
                let (value, w) = self.input(node, socket.name, None)?;
                if socket.width == Any {
                    width = width.max(w);
                }
                inputs.push((socket, value, w));
            }
            for (socket, value, w) in inputs {
                let value = if socket.width == Any { cast(&value, w, width) } else { value };
                code = code.replace(&format!("{{{}}}", socket.name), &value);
            }
            code = code.replace("{zero}", &format!("{}(0.0)", wgsl_type(width)));
            for name in ["spark_g_divide", "spark_g_smooth"] {
                code = code.replace(&format!("{name}("), &format!("{name}{width}("));
            }
            code = self.sampled(node, code)?;
            if let Of(w) = output.width {
                width = w;
            }
        }
        self.open.pop();
        let name = format!("g_{}_{}", node.id, output.name);
        let _ = writeln!(self.lines, "    let {name} = {code}; // {}", node.id);
        self.done.insert((node.id.clone(), output.name), (name.clone(), width));
        Ok((name, width))
    }

    /// `{sample}` and `{triplanar}`: what the maps of the material say.
    fn sampled(&mut self, node: &Node, code: String) -> Result<String, Problem> {
        let map = match node.setting("map") {
            "orm" => "orm_texture",
            "emissive" => "emissive_texture",
            "texture1" => "texture1",
            "texture2" => "texture2",
            _ => "base_texture",
        };
        let vertex = self.vertex;
        // Vertices have no neighbours to choose a mip by.
        let read = |uv: &str| match vertex {
            true => format!("textureSampleLevel({map}, base_sampler, {uv}, 0.0)"),
            false => format!("textureSample({map}, base_sampler, {uv})"),
        };
        if code.contains("{sample}") {
            let (uv, _) = self.input(node, "uv", None)?;
            return Ok(code.replace("{sample}", &read(&uv)));
        }
        if !code.contains("{triplanar}") {
            return Ok(code);
        }
        let name = format!("g_{}_sides", node.id);
        if !self.done.contains_key(&(node.id.clone(), "")) {
            let (at, _) = self.input(node, "position", None)?;
            let (scale, _) = self.input(node, "scale", None)?;
            let (sharpness, _) = self.input(node, "sharpness", None)?;
            let p = format!("{name}_at");
            let _ = writeln!(self.lines, "    let {p} = {at} * {scale}; // {}", node.id);
            let _ = writeln!(self.lines, "    var {name}_k = pow(abs(g_normal), vec3<f32>(max({sharpness}, 0.1))); // {}", node.id);
            let _ = writeln!(self.lines, "    {name}_k = {name}_k / ({name}_k.x + {name}_k.y + {name}_k.z);");
            let _ = writeln!(
                self.lines,
                "    let {name} = {} * {name}_k.x + {} * {name}_k.y + {} * {name}_k.z; // {}",
                read(&format!("vec2<f32>({p}.z, -{p}.y)")),
                read(&format!("{p}.xz")),
                read(&format!("vec2<f32>({p}.x, -{p}.y)")),
                node.id
            );
            self.done.insert((node.id.clone(), ""), (name.clone(), 4));
        }
        Ok(code.replace("{triplanar}", &name))
    }

    /// A node with code of its own: an expression, or a body with `return`.
    fn function(&mut self, node: &Node, width: usize) -> Result<String, Problem> {
        let name = format!("spark_code_{}", node.id);
        let mut takes = Vec::new();
        let mut gives = Vec::new();
        for socket in ["a", "b", "c", "d"] {
            let (value, w) = self.input(node, socket, None)?;
            takes.push(format!("{socket}: {}", wgsl_type(w)));
            gives.push(value);
        }
        let text = node.setting("code").trim();
        let body = if text.contains("return") { text.to_string() } else { format!("return {}({text});", wgsl_type(width)) };
        let head = format!("\nfn {name}({}) -> {} {{ // {}\n", takes.join(", "), wgsl_type(width), node.id);
        // Both stages may use it.
        if !self.functions.contains(&head) {
            let _ = write!(self.functions, "{head}{body}\n}}\n");
        }
        Ok(format!("{name}({})", gives.join(", ")))
    }
}

fn constant(v: &[f32]) -> String {
    let values: Vec<String> = v.iter().map(|v| number(*v)).collect();
    match values.as_slice() {
        // Not an abstract number: some functions cannot take those.
        [one] => format!("{one}f"),
        many => format!("{}({})", wgsl_type(many.len()), many.join(", ")),
    }
}

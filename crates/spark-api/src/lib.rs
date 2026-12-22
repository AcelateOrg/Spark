//! The Luau API of Spark as data.
//!
//! `docs/spark.d.luau` is the single machine-readable description of the API: every global, namespace, class,
//! signature and the doc comment above it. This crate parses it into an [`Api`] registry and generates from it
//! `docs/API_REFERENCE.md`, `llms.txt` and `docs/api.json`, and answers `spark api search`.
//!
//! The component part of the file (`Object` fields, `SpawnProps`, `BodySpec`, `LightSpec`, `LightRef`) is generated
//! from the reflection registry between `-- @generated components begin/end` markers; see [`components`].
//!
//! The registry is checked against the running engine by `crates/spark-script/src/api_drift_tests.rs`: a function that exists
//! in the VM but not in the registry (or the other way round) fails CI. See `docs/dev/adr/0001-api-registry.md`.
#![forbid(unsafe_code)]

pub mod codes;
pub mod compat;
pub mod components;
pub mod guide;
mod parse;
mod render;

pub use codes::{SpkCode, Surface, codes, codes_json, lookup};
pub use components::{ComponentsJson, SpecField, api_json, components_json, spec_fields, spec_table_names};
pub use guide::{generated_pages, guide_markdown, page_of, pages};
pub use parse::{ParseError, parse};
pub use render::{Hit, Kind, llms_txt, markdown, search};

use serde::Serialize;

/// The API description shipped with this engine version (the file that games get as `docs/spark.d.luau`).
pub const D_LUAU: &str = include_str!("../../../docs/spark.d.luau");

/// The API of editor extensions (`*.editor.luau`), in the same form.
pub const EDITOR_D_LUAU: &str = include_str!("../../../docs/editor.d.luau");

/// The registry of [`EDITOR_D_LUAU`].
pub fn editor_api() -> Api {
    parse(EDITOR_D_LUAU).expect("docs/editor.d.luau must parse")
}

/// The registry of the shipped API.
pub fn api() -> Api {
    parse(D_LUAU).expect("docs/spark.d.luau must parse (tests check this)")
}

/// A `name: type` pair of a signature.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Param {
    pub name: String,
    /// Luau type text as written, e.g. `ColorLike?`.
    pub ty: String,
    /// `T?` or `...`: may be left out.
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Function {
    pub name: String,
    pub generics: String,
    pub params: Vec<Param>,
    /// Return type text, `()` when nothing is returned.
    pub ret: String,
    pub doc: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Field {
    pub name: String,
    pub ty: String,
    pub doc: String,
}

impl Field {
    /// The value may be `nil`.
    pub fn optional(&self) -> bool {
        self.ty.ends_with('?') || self.ty.contains("| nil") || self.ty == "any"
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Member {
    Function(Function),
    Field(Field),
}

impl Member {
    pub fn name(&self) -> &str {
        match self {
            Member::Function(f) => &f.name,
            Member::Field(f) => &f.name,
        }
    }
    pub fn doc(&self) -> &str {
        match self {
            Member::Function(f) => &f.doc,
            Member::Field(f) => &f.doc,
        }
    }
}

/// `declare Mesh: { cube: (...) -> Mesh, ... }`: a global table (or object) with members.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Namespace {
    pub name: String,
    pub members: Vec<Member>,
    pub doc: String,
}

/// `declare extern type Object with ... end`: values scripts receive, with fields and methods (`obj:method()`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Class {
    pub name: String,
    pub fields: Vec<Field>,
    pub methods: Vec<Function>,
    pub doc: String,
}

/// `type Ease = "linear" | ...`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alias {
    pub name: String,
    pub def: String,
    pub doc: String,
    /// For a table alias: its keys with the comment above each one as `doc` (units, ranges, defaults).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<Field>>,
}

impl Alias {
    /// For a table alias (`SpawnProps`, `BodySpec`, `ColliderPart`, ...): its keys with the Luau type text as written
    /// and the source comment (`Unit: m. Default vec3(0, 0, 0).`). `None` for a non-table alias such as `Ease`.
    pub fn fields(&self) -> Option<&[Field]> {
        self.fields.as_deref()
    }
}

/// `declare camera: Camera`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Value {
    pub name: String,
    pub ty: String,
    pub doc: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Api {
    pub aliases: Vec<Alias>,
    pub classes: Vec<Class>,
    pub namespaces: Vec<Namespace>,
    pub functions: Vec<Function>,
    pub values: Vec<Value>,
}

impl Api {
    pub fn function(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }
    pub fn namespace(&self, name: &str) -> Option<&Namespace> {
        self.namespaces.iter().find(|n| n.name == name)
    }
    pub fn class(&self, name: &str) -> Option<&Class> {
        self.classes.iter().find(|c| c.name == name)
    }
    /// Names of every global the API defines (functions, namespaces, values).
    pub fn global_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.functions.iter().map(|f| f.name.as_str()).collect();
        v.extend(self.namespaces.iter().map(|n| n.name.as_str()));
        v.extend(self.values.iter().map(|n| n.name.as_str()));
        v
    }
}

impl Function {
    /// `name(a: T, b: U?): R`; `prefix` is `"Mesh."`, `"object:"` or empty.
    pub fn signature(&self, prefix: &str) -> String {
        let params: Vec<String> =
            self.params.iter().map(|p| if p.name.is_empty() { p.ty.clone() } else { format!("{}: {}", p.name, p.ty) }).collect();
        let generics = if self.generics.is_empty() { String::new() } else { format!("<{}>", self.generics) };
        let ret = if self.ret == "()" || self.ret.is_empty() { String::new() } else { format!(" -> {}", self.ret) };
        format!("{prefix}{}{generics}({}){ret}", self.name, params.join(", "))
    }
}

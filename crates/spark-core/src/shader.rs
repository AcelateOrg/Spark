//! Custom WGSL shaders. The engine ships no looks: games write their own surface and post shaders.
//!
//! A shader file is plain WGSL. The engine appends a prelude (uniforms, helpers, entry points),
//! so a whole shader can be one function:
//!
//! ```wgsl
//! // Surface shader (materials): optional `vertex` and / or `fragment`.
//! fn fragment(f: Fragment) -> vec4<f32> {
//!     let c = default_fragment(f);
//!     return vec4<f32>(floor(c.rgb * 4.0) / 4.0, c.a);   // posterize
//! }
//!
//! // Post shader (full screen): `post`.
//! struct Params { strength: f32 }
//! fn post(p: PostInput) -> vec4<f32> {
//!     let c = input_color(p.uv);
//!     return vec4<f32>(mix(c.rgb, vec3<f32>(dot(c.rgb, vec3<f32>(0.3, 0.59, 0.11))), params.strength), 1.0);
//! }
//! ```
//!
//! An optional `struct Params { ... }` (f32 / i32 / u32 / vec2-4<f32> fields) becomes the
//! `params` uniform; games set its fields by name ([`ShaderData::set_param`]). Your code comes
//! first in the final source, so compile errors point at the lines of your file.

use naga::{ScalarKind, TypeInner, VectorSize};

use crate::assets::TextureId;

/// Handle to a shader in [`crate::Assets`].
pub use spark_types::ShaderId;

/// What a shader draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderKind {
    /// Meshes (materials): optional `fn vertex(v: VertexInput) -> Fragment` / `fn fragment(f: Fragment) -> vec4<f32>`.
    Surface,
    /// Full-screen pass: `fn post(p: PostInput) -> vec4<f32>`.
    Post,
    /// Work without a picture: `@compute @workgroup_size(...) fn compute(...)` (see [`crate::compute`]).
    Compute,
}

/// Type of one `Params` field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamType {
    F32,
    I32,
    U32,
    Vec2,
    Vec3,
    Vec4,
}

impl ParamType {
    /// Number of components.
    #[allow(clippy::len_without_is_empty)] // a parameter type is never empty; len is the component count
    pub fn len(self) -> usize {
        match self {
            Self::F32 | Self::I32 | Self::U32 => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 => 4,
        }
    }

    pub fn wgsl(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::Vec2 => "vec2<f32>",
            Self::Vec3 => "vec3<f32>",
            Self::Vec4 => "vec4<f32>",
        }
    }
}

/// One field of the shader's `Params` struct.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: ParamType,
    /// Byte offset in the uniform buffer.
    pub offset: u32,
}

/// Largest `Params` struct.
pub const MAX_PARAMS_SIZE: usize = 256;

const COMMON: &str = include_str!("shaders/common.wgsl");
/// The object record, its copies and what moves them: surface shaders and the shadow passes.
pub const OBJECT: &str = include_str!("shaders/object.wgsl");
const SURFACE: &str = include_str!("shaders/surface.wgsl");
const POST: &str = include_str!("shaders/post.wgsl");
const COMPUTE: &str = include_str!("shaders/compute.wgsl");
/// Sky bindings and helpers (`sky_color`, `ambient_light`): surface shaders and the skybox pass.
const SKY: &str = include_str!("shaders/sky.wgsl");
const SKYBOX: &str = include_str!("shaders/skybox.wgsl");
const CLOUDS_DENSITY: &str = include_str!("shaders/clouds_density.wgsl");
const CLOUDS_SHADOW: &str = include_str!("shaders/clouds_shadow.wgsl");
const CLOUDS: &str = include_str!("shaders/clouds.wgsl");

/// A compiled (validated) shader plus its parameter values.
#[derive(Clone, Debug)]
pub struct ShaderData {
    /// File name / label, used in error messages.
    pub name: String,
    pub kind: ShaderKind,
    /// The game's code.
    pub code: String,
    /// Full WGSL given to the GPU (code + prelude).
    pub source: String,
    pub params: Vec<Param>,
    /// `Params` uniform contents (std140-like WGSL uniform layout, at least 16 bytes).
    pub values: Vec<u8>,
    /// `texture1` / `texture2` (white when `None`).
    pub textures: [Option<TextureId>; 2],
    /// `buffer1` to `buffer4`; a surface or post shader sees the first two.
    pub buffers: [Option<crate::compute::BufferId>; crate::compute::SLOTS],
    /// The texture a compute shader writes.
    pub output: Option<TextureId>,
    /// `@workgroup_size` of a compute shader.
    pub workgroup: [u32; 3],
    /// Files the code took in with `#include`, to reload the shader when one of them changes.
    pub includes: Vec<std::path::PathBuf>,
    /// Bumped when the code changes (hot reload); the renderer rebuilds its pipeline.
    pub version: u64,
    /// Whether the code's own `fn vertex` is used (`set_vertex`). Off = the engine's vertex stage and
    /// plain rasterized depth, which keeps early depth testing.
    pub vertex: bool,
}

/// `code` with `// line` and `/* block */` comments replaced by spaces (line numbers kept).
fn strip_comments(code: &str) -> String {
    let b = code.as_bytes();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    let mut depth = 0usize; // WGSL block comments nest
    let mut line = false;
    let mut start = 0;
    while i < b.len() {
        if line {
            if b[i] == b'\n' {
                line = false;
                start = i; // the newline itself is kept
            }
            i += 1;
        } else if depth > 0 {
            if b[i..].starts_with(b"*/") {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    start = i;
                }
            } else if b[i..].starts_with(b"/*") {
                depth += 1;
                i += 2;
            } else {
                if b[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
        } else if b[i..].starts_with(b"//") {
            out.push_str(&code[start..i]);
            line = true;
            i += 2;
        } else if b[i..].starts_with(b"/*") {
            out.push_str(&code[start..i]);
            out.push(' ');
            depth = 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    if !line && depth == 0 {
        out.push_str(&code[start..]);
    }
    out
}

/// What the params start with: `speed: f32, // = 0.5` in `struct Params`.
fn defaults(code: &str) -> Vec<(String, Vec<f32>)> {
    let Some(at) = code.find("struct Params") else { return Vec::new() };
    let mut out = Vec::new();
    for line in code[at..].lines().skip(1).take_while(|l| !l.trim_start().starts_with('}')) {
        let Some((field, value)) = line.split_once("//") else { continue };
        let (Some((name, _)), Some(value)) = (field.split_once(':'), value.trim_start().strip_prefix('=')) else { continue };
        let numbers: Result<Vec<f32>, _> = value.split(',').map(|v| v.trim().parse()).collect();
        if let Ok(numbers) = numbers {
            out.push((name.trim().to_string(), numbers));
        }
    }
    out
}

/// `fn <name>(` somewhere in `code`, ignoring comments.
fn defines_fn(code: &str, name: &str) -> bool {
    let code = strip_comments(code);
    let mut rest = code.as_str();
    while let Some(i) = rest.find("fn") {
        let before_ok = i == 0 || !rest.as_bytes()[i - 1].is_ascii_alphanumeric() && rest.as_bytes()[i - 1] != b'_';
        let after = rest[i + 2..].trim_start();
        if before_ok
            && rest[i + 2..].starts_with(char::is_whitespace)
            && let Some(tail) = after.strip_prefix(name)
            && tail.trim_start().starts_with('(')
        {
            return true;
        }
        rest = &rest[i + 2..];
    }
    false
}

fn defines_struct(code: &str, name: &str) -> bool {
    let code = strip_comments(code);
    code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).collect::<Vec<_>>().windows(2).any(|w| w[0] == "struct" && w[1] == name)
        || code.contains(&format!("struct {name}{{"))
}

/// Full WGSL of the skybox pass (`sky_vs` / `sky_fs`). It shares `sky_color` with surface
/// shaders, so the sky behind objects matches their reflections.
pub fn skybox_source() -> String {
    format!("{COMMON}{SKY}{SKYBOX}")
}

const HAIR_STRAND: &str = include_str!("shaders/hair/strand.wgsl");
const HAIR_SHADOW: &str = include_str!("shaders/hair/shadow.wgsl");
const HAIR_MOTION: &str = include_str!("shaders/hair/motion.wgsl");
const HAIR_COLOR: &str = include_str!("shaders/hair/color.wgsl");
/// The compute pass that puts the strands of hair in place (`hair_pose`).
pub const HAIR_POSE: &str = include_str!("shaders/hair/pose.wgsl");

/// Full WGSL of the color pass of hair (`hair_vs`, `hair_fs`, `hair_flat_fs`).
pub fn hair_source() -> String {
    format!("{}{}{HAIR_COLOR}", compose("", ShaderKind::Surface), HAIR_STRAND.replace("HAIR_GROUP", "1"))
}

/// Full WGSL of the shadow pass of hair (`hair_shadow_vs`).
pub fn hair_shadow_source() -> String {
    format!("{}{HAIR_SHADOW}", HAIR_STRAND.replace("HAIR_GROUP", "0"))
}

/// Full WGSL that writes the motion of hair for temporal antialiasing (`hair_motion_vs`, `hair_motion_fs`). `taa` is the
/// source of that effect.
pub fn hair_motion_source(taa: &str) -> String {
    format!("{taa}{}{HAIR_MOTION}", HAIR_STRAND.replace("HAIR_GROUP", "2"))
}

/// The frame block and the sky of every shader, for passes that light the scene themselves.
pub fn sky_prelude() -> String {
    format!("{COMMON}{SKY}")
}

/// Full WGSL of the passes that draw the clouds (`cloud_fs`, `cloud_over_fs`).
pub fn clouds_source() -> String {
    format!("{COMMON}{SKY}{CLOUDS_DENSITY}{CLOUDS}")
}

/// Full WGSL of the shadow map of the clouds (`cloud_shadow_fs`). It uses nothing of the frame.
pub fn cloud_shadow_source() -> String {
    format!("{CLOUDS_DENSITY}{CLOUDS_SHADOW}")
}

/// Game code + engine prelude for `kind`.
pub fn compose(code: &str, kind: ShaderKind) -> String {
    compose_with(code, kind, true)
}

/// [`compose`]; `vertex = false` ignores the code's `fn vertex` (it stays in the source, unused).
pub fn compose_with(code: &str, kind: ShaderKind, vertex: bool) -> String {
    let mut s = String::with_capacity(code.len() + 8192);
    s.push_str(code);
    if kind != ShaderKind::Compute {
        s.push_str(COMMON);
    }
    if !defines_struct(code, "Params") {
        s.push_str("\nstruct Params { spark_unused: vec4<f32>, };\n");
    }
    match kind {
        ShaderKind::Surface => {
            let vs = if vertex && defines_fn(code, "vertex") { "vertex" } else { "default_vertex" };
            let fs = if defines_fn(code, "fragment") { "fragment" } else { "default_fragment" };
            s.push_str(SKY);
            s.push_str(OBJECT);
            let mut surface = SURFACE.replace("SPARK_VERTEX", vs).replace("SPARK_FRAGMENT", fs);
            // A shader whose vertices really are where they are drawn keeps the plain depth, and with it early depth tests.
            if vs == "vertex" && !code.contains("spark_plain_depth") {
                surface = surface.replace("fn spark_fs(", "fn spark_fs_raster(").replace("fn spark_fs_stable(", "fn spark_fs(");
            }
            s.push_str(&surface);
        }
        ShaderKind::Post => s.push_str(POST),
        ShaderKind::Compute => s.push_str(COMPUTE),
    }
    s
}

impl ShaderData {
    /// Validates `code` and builds the shader. `kind` is detected: `fn post(` = post shader,
    /// `fn compute(` = compute shader, anything else = surface shader. Errors are human readable, with line numbers of `code`.
    pub fn compile(name: &str, code: &str) -> Result<Self, String> {
        let post = defines_fn(code, "post");
        if post && (defines_fn(code, "vertex") || defines_fn(code, "fragment")) {
            return Err(format!(
                "{name}: a shader is either a post shader (fn post) or a surface shader (fn vertex / fn fragment), not both"
            ));
        }
        let compute = defines_fn(code, "compute");
        if compute && (post || defines_fn(code, "vertex") || defines_fn(code, "fragment")) {
            return Err(format!(
                "{name}: a compute shader (fn compute) draws nothing: keep fn post, fn vertex and fn fragment in other files"
            ));
        }
        let kind = if compute {
            ShaderKind::Compute
        } else if post {
            ShaderKind::Post
        } else {
            ShaderKind::Surface
        };
        let source = compose(code, kind);
        let module = naga::front::wgsl::parse_str(&source).map_err(|e| {
            let line = e.location(&source).map(|l| l.line_number);
            in_included_file(ascii(e.emit_to_string_with_path(&source, name)), &source, name, line)
        })?;
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::default()).validate(&module).map_err(
            |e| {
                let line = e.location(&source).map(|l| l.line_number);
                in_included_file(ascii(e.emit_to_string_with_path(&source, name)), &source, name, line)
            },
        )?;
        let entry = module.entry_points.iter().find(|e| e.stage == naga::ShaderStage::Compute && e.name == "compute");
        if compute && entry.is_none() {
            return Err(format!(
                "{name}: write the compute function as `@compute @workgroup_size(64) fn compute(@builtin(global_invocation_id) id: vec3<u32>)`"
            ));
        }
        let workgroup = entry.map_or([1; 3], |e| e.workgroup_size);
        let (params, size) = params_layout(&module).map_err(|e| format!("{name}: {e}"))?;
        let mut data = Self {
            name: name.to_string(),
            kind,
            code: code.to_string(),
            source,
            params,
            values: vec![0; size.max(16)],
            textures: [None, None],
            buffers: [None; crate::compute::SLOTS],
            output: None,
            workgroup,
            includes: Vec::new(),
            version: 0,
            vertex: true,
        };
        for (param, value) in defaults(code) {
            data.set_param(&param, &value).map_err(|e| format!("{e} (after `// =` in struct Params)"))?;
        }
        Ok(data)
    }

    /// Turns the code's `fn vertex` on / off (a surface shader's PS1 snapping, wobble, ...). With it on, the
    /// engine also writes a corrected depth per pixel, which costs early depth testing: off is faster.
    pub fn set_vertex(&mut self, on: bool) {
        if on == self.vertex {
            return;
        }
        self.vertex = on;
        self.source = compose_with(&self.code, self.kind, on);
        self.version += 1;
    }

    /// Replaces the code (hot reload). Keeps values of params that still exist with the same type.
    pub fn recompile(&mut self, code: &str) -> Result<(), String> {
        let mut new = Self::compile(&self.name, code)?;
        // A value nobody changed follows the default the code has now.
        let before = defaults(&self.code);
        for p in &self.params {
            let value = self.param(&p.name);
            let old = before.iter().find(|(name, _)| *name == p.name).map_or_else(|| vec![0.0; p.ty.len()], |(_, v)| v.clone());
            if value.as_ref() == Some(&old) {
                continue;
            }
            if new.params.iter().any(|q| q.name == p.name && q.ty == p.ty)
                && let Some(v) = value
            {
                let _ = new.set_param(&p.name, &v);
            }
        }
        new.textures = self.textures;
        new.buffers = self.buffers;
        new.output = self.output;
        new.set_vertex(self.vertex);
        new.version = self.version + 1;
        *self = new;
        Ok(())
    }

    pub fn find_param(&self, name: &str) -> Option<&Param> {
        self.params.iter().find(|p| p.name == name)
    }

    /// Sets a `Params` field. `value` must have exactly the field's component count, except that a
    /// vec4 accepts 3 values (alpha = 1) and a vec3 accepts 4 (alpha dropped), so colors fit both.
    pub fn set_param(&mut self, name: &str, value: &[f32]) -> Result<(), String> {
        let Some(p) = self.find_param(name).cloned() else {
            let names: Vec<&str> = self.params.iter().map(|p| p.name.as_str()).collect();
            return Err(if names.is_empty() {
                format!("{}: no param '{name}' (the shader has no `struct Params`)", self.name)
            } else {
                format!("{}: no param '{name}' (params: {})", self.name, names.join(", "))
            });
        };
        let n = p.ty.len();
        let mut v = [0.0f32, 0.0, 0.0, 1.0];
        let ok = value.len() == n || (n == 4 && value.len() == 3) || (n == 3 && value.len() == 4);
        if !ok {
            return Err(format!("{}: param '{name}' is {}, got {} number(s)", self.name, p.ty.wgsl(), value.len()));
        }
        for (i, x) in value.iter().take(n).enumerate() {
            v[i] = *x;
        }
        let at = p.offset as usize;
        for (i, x) in v.iter().take(n).enumerate() {
            let bytes = match p.ty {
                ParamType::I32 => (*x as i32).to_le_bytes(),
                ParamType::U32 => (x.max(0.0) as u32).to_le_bytes(),
                _ => x.to_le_bytes(),
            };
            self.values[at + i * 4..at + i * 4 + 4].copy_from_slice(&bytes);
        }
        Ok(())
    }

    /// Current value of a `Params` field.
    pub fn param(&self, name: &str) -> Option<Vec<f32>> {
        let p = self.find_param(name)?;
        let at = p.offset as usize;
        Some(
            (0..p.ty.len())
                .map(|i| {
                    let b: [u8; 4] = self.values.get(at + i * 4..at + i * 4 + 4).and_then(|s| s.try_into().ok()).unwrap_or([0; 4]);
                    match p.ty {
                        ParamType::I32 => i32::from_le_bytes(b) as f32,
                        ParamType::U32 => u32::from_le_bytes(b) as f32,
                        _ => f32::from_le_bytes(b),
                    }
                })
                .collect(),
        )
    }
}

/// First words of the line that starts an included file in the joined code.
const FILE_MARK: &str = "// spark include: ";

/// Finds a file named in another one: where it is and its text.
pub type ReadInclude<'a> = &'a mut dyn FnMut(&str, &std::path::Path) -> Result<(std::path::PathBuf, String), String>;

/// Joins a shader with the files its `#include "other.wgsl"` lines name. Every file is taken once, however often it is
/// named, and goes behind the code: declarations in WGSL need no order, and the lines of the shader keep their numbers.
/// `read(name, from)` finds a file named in the file `from` and returns where it is and its text; `show` is how
/// messages name a file.
pub fn join_includes(
    path: &std::path::Path,
    code: &str,
    read: ReadInclude<'_>,
    show: &dyn Fn(&std::path::Path) -> String,
) -> Result<(String, Vec<std::path::PathBuf>), String> {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut out = String::with_capacity(code.len());
    let mut queue = std::collections::VecDeque::from([(path.to_path_buf(), code.to_string())]);
    while let Some((from, text)) = queue.pop_front() {
        for (n, line) in text.lines().enumerate() {
            let Some(rest) = line.trim_start().strip_prefix("#include") else {
                out.push_str(line);
                out.push('\n');
                continue;
            };
            let name = rest.trim().strip_prefix('"').and_then(|r| r.split_once('"')).map(|(name, _)| name).filter(|n| !n.is_empty());
            let at = || format!("{}:{}", show(&from), n + 1);
            let Some(name) = name else {
                return Err(format!("{}: write #include \"file.wgsl\"", at()));
            };
            let (full, text) = read(name, &from).map_err(|e| format!("{}: #include \"{name}\": {e}", at()))?;
            // The line stays, empty, so the ones after it keep their numbers.
            out.push('\n');
            if full != path && !files.contains(&full) {
                files.push(full.clone());
                queue.push_back((full, text));
            }
        }
        if let Some((next, _)) = queue.front() {
            out.push_str(&format!("{FILE_MARK}{}\n", show(next)));
        }
    }
    Ok((out, files))
}

/// Points a compiler message at the included file and its own line numbers when the error is in one.
fn in_included_file(message: String, source: &str, name: &str, line: Option<u32>) -> String {
    let Some(line) = line else { return message };
    let mark = source.lines().take(line as usize).enumerate().filter_map(|(i, l)| Some((i as u32 + 1, l.strip_prefix(FILE_MARK)?))).last();
    let Some((start, file)) = mark else { return message };
    let own = line - start;
    message.replacen(&format!("{name}:{line}:"), &format!("{file}:{own}:"), 1).replacen(&format!("{line} |"), &format!("{own} |"), 1)
}

/// Compiler messages use box-drawing characters; game fonts may not have them.
fn ascii(msg: String) -> String {
    msg.replace("┌─", "-->").replace('│', "|").replace(['─', '·'], "-").trim_end().to_string()
}

/// Fields of `struct Params` (if the game declared one) and the uniform size.
fn params_layout(module: &naga::Module) -> Result<(Vec<Param>, usize), String> {
    for (_, ty) in module.types.iter() {
        if ty.name.as_deref() != Some("Params") {
            continue;
        }
        let TypeInner::Struct { members, span } = &ty.inner else { continue };
        if *span as usize > MAX_PARAMS_SIZE {
            return Err(format!("struct Params is {span} bytes, the limit is {MAX_PARAMS_SIZE}"));
        }
        let mut out = Vec::new();
        for m in members {
            let name = m.name.clone().unwrap_or_default();
            if name == "spark_unused" {
                continue; // placeholder added by `compose` when the game declares no Params
            }
            let pt = match &module.types[m.ty].inner {
                TypeInner::Scalar(s) if s.width == 4 => match s.kind {
                    ScalarKind::Float => Some(ParamType::F32),
                    ScalarKind::Sint => Some(ParamType::I32),
                    ScalarKind::Uint => Some(ParamType::U32),
                    _ => None,
                },
                TypeInner::Vector { size, scalar } if scalar.kind == ScalarKind::Float && scalar.width == 4 => Some(match size {
                    VectorSize::Bi => ParamType::Vec2,
                    VectorSize::Tri => ParamType::Vec3,
                    VectorSize::Quad => ParamType::Vec4,
                }),
                _ => None,
            };
            let Some(ty) = pt else {
                return Err(format!("Params.{name}: only f32, i32, u32, vec2<f32>, vec3<f32>, vec4<f32> are supported"));
            };
            out.push(Param { name, ty, offset: m.offset });
        }
        return Ok((out, (*span as usize).div_ceil(16) * 16));
    }
    Ok((Vec::new(), 16))
}

/// Built-in passthrough post shader (used when the game sets no post passes).
pub const COPY_POST: &str = "fn post(p: PostInput) -> vec4<f32> { return input_color(p.uv); }\n";

// ── Built-in post-processing effect shaders ───────────────────────────────────
// Each is plain WGSL code (user part only); the engine appends the prelude via `compose`.

/// ACES / Reinhard / Hejl filmic tonemapping.
pub const TONEMAP_POST: &str = include_str!("shaders/postfx/tonemap.wgsl");
/// Single-pass bloom (bright pass + 13-tap blur).
pub const BLOOM_POST: &str = include_str!("shaders/postfx/bloom.wgsl");
/// Screen-space ambient occlusion.
pub const SSAO_POST: &str = include_str!("shaders/postfx/ssao.wgsl");
/// Camera motion blur (reprojection with the previous frame camera).
pub const MOTION_BLUR_POST: &str = include_str!("shaders/postfx/motion_blur.wgsl");
/// Depth of field (bokeh blur).
pub const DOF_POST: &str = include_str!("shaders/postfx/dof.wgsl");
/// Color grading (exposure, contrast, saturation, temperature, lift/gamma/gain).
pub const COLOR_GRADE_POST: &str = include_str!("shaders/postfx/color_grade.wgsl");
/// Automatic exposure: multiplies the linear scene by the metered `2^EV` (`frame.fog_height.z`).
pub const AUTO_EXPOSURE_POST: &str = include_str!("shaders/postfx/auto_exposure.wgsl");
/// FXAA antialiasing (Lottes console variant).
pub const FXAA_POST: &str = include_str!("shaders/postfx/fxaa.wgsl");
/// Chromatic aberration (RGB channel offset).
pub const CHROMATIC_ABERRATION_POST: &str = include_str!("shaders/postfx/chromatic_aberration.wgsl");
/// Film grain (procedural noise).
pub const FILM_GRAIN_POST: &str = include_str!("shaders/postfx/film_grain.wgsl");
/// Vignette (corner darkening).
pub const VIGNETTE_POST: &str = include_str!("shaders/postfx/vignette.wgsl");

/// Temporal antialiasing (needs the renderer's history image as `texture1`).
pub const TAA_POST: &str = include_str!("shaders/postfx/taa.wgsl");

/// Color table (`texture1`).
pub const LUT_POST: &str = include_str!("shaders/postfx/lut.wgsl");
/// Lens flare: ghosts and halo of the bright parts.
pub const LENS_FLARE_POST: &str = include_str!("shaders/postfx/lens_flare.wgsl");

/// Spatial upscale of the finished image (`graphics.upscale = "fsr"`).
pub const UPSCALE_POST: &str = include_str!("shaders/postfx/upscale.wgsl");

/// All built-in post effect shader sources, indexed by [`PostFxKind`].
pub const ALL_POSTFX: [(&str, &str); PostFxKind::COUNT] = [
    ("spark tonemap", TONEMAP_POST),
    ("spark bloom", BLOOM_POST),
    ("spark ssao", SSAO_POST),
    ("spark motion blur", MOTION_BLUR_POST),
    ("spark dof", DOF_POST),
    ("spark color grade", COLOR_GRADE_POST),
    ("spark fxaa", FXAA_POST),
    ("spark chromatic aberration", CHROMATIC_ABERRATION_POST),
    ("spark film grain", FILM_GRAIN_POST),
    ("spark vignette", VIGNETTE_POST),
    ("spark taa", TAA_POST),
    ("spark auto exposure", AUTO_EXPOSURE_POST),
    ("spark lut", LUT_POST),
    ("spark lens flare", LENS_FLARE_POST),
    ("spark upscale fsr", UPSCALE_POST),
];

/// Identifies a built-in post-processing effect.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum PostFxKind {
    Tonemap = 0,
    Bloom = 1,
    Ssao = 2,
    MotionBlur = 3,
    Dof = 4,
    ColorGrade = 5,
    Fxaa = 6,
    ChromaticAberration = 7,
    FilmGrain = 8,
    Vignette = 9,
    Taa = 10,
    AutoExposure = 11,
    Lut = 12,
    LensFlare = 13,
    /// Not an effect of its own: the last stage of the chain with `graphics.upscale = "fsr"`.
    Upscale = 14,
}

impl PostFxKind {
    pub const COUNT: usize = 15;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Tonemap,
        Self::Bloom,
        Self::Ssao,
        Self::MotionBlur,
        Self::Dof,
        Self::ColorGrade,
        Self::Fxaa,
        Self::ChromaticAberration,
        Self::FilmGrain,
        Self::Vignette,
        Self::Taa,
        Self::AutoExposure,
        Self::Lut,
        Self::LensFlare,
        Self::Upscale,
    ];

    pub fn shader_source(self) -> &'static str {
        ALL_POSTFX[self as usize].1
    }

    pub fn name(self) -> &'static str {
        ALL_POSTFX[self as usize].0
    }
}

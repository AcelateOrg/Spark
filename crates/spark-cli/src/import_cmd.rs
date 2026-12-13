//! Offline asset preparation for use by both directory projects and packed builds.
//!
//! `spark import .` writes texture mip chains and prepared glTF models into `spark-import/`. Model rules in
//! `spark.import.toml` override `--lod` per file. Textures are block-compressed when the flags ask for it, by role:
//!
//! | flags | colour textures | normal maps |
//! |---|---|---|
//! | (none) | uncompressed | uncompressed |
//! | `--bc3` | BC3 | BC5 |
//! | `--bc7` | BC7 | BC5 |
//! | `--bc5` | uncompressed | BC5 |
//! | `--bc3 --no-bc5` or `--bc7 --no-bc5` | BC3 / BC7 | uncompressed |
//!
//! A project may assign exact paths in `spark.import.toml`. Without a rule a file is a normal map when its stem ends in
//! `normal`, `nrm`, `norm` or `n` after a `_`, `-` or `.` separator, compared case-insensitively (`Rock_Normal.png`
//! and `rock.normal.png` count, `normal.png` does not); every other texture is colour. BC5 keeps the normal's x and y,
//! with z rebuilt in the shader. BC3, BC5 and BC7 all use 16-byte tiles. `--check` checks the effective codec.
//!
//! A block codec covers whole 4x4 texel tiles, so a texture whose width or height is not a multiple of 4 imports
//! uncompressed: the report prints `(none: size not a multiple of 4)` and `--json` adds the `fallback` reason.

use std::io::Write;
use std::path::{Path, PathBuf};

use engine::model_import::{self, Simplifier};
use engine::texture_import::{self, BlockEncoder, Format};
use serde_json::json;
use spark_project::assets::Entry;
use spark_project::import_profile::{self, ImportProfile, ModelRule, TextureRole as Role, TextureRule};

use crate::util::{EXIT_FAILED, EXIT_OK, EXIT_USAGE, print_json, take_flag, take_value};

const USAGE: &str = "usage: spark import [path/to/game] [--asset PATH] [--bc3 | --bc7] [--bc5 | --no-bc5] [--lod] [--force | --check] [--json]\n\
     --asset selects one game-relative texture or glTF path (exact case). Other caches are left untouched.\n\
     Colour textures: BC3 with --bc3, BC7 with --bc7 (both uncompressed without). Normal maps (the file name ends in\n\
     _normal, -normal, .normal, _nrm, _norm or _n): BC5 whenever the import compresses, unless --no-bc5; --bc5\n\
     compresses them on their own. --lod simplifies meshes, --check writes nothing, --force rebuilds, --json one object.\n\
     Optional spark.import.toml next to game.toml (paths from spark assets, exact case):\n\
       format_version = 1\n\
       require_on_export = false\n\
       [textures]\n\
       \"art/hull.png\" = { role = \"normal\", codec = \"bc5\" }\n\
       \"ui/map_n.png\" = { role = \"color\", codec = \"none\" }\n\
       [models]\n\
       \"art/bridge.glb\" = { lod = true }\n\
     lod = true or false overrides --lod for this model only. Omit the rule to follow --lod.\n\
     Role replaces suffix detection. Omit codec to inherit the flags, or pin none, bc3/bc7 (color) or bc5 (normal).\n\
     --no-bc5 conflicts with pinned bc5. Set require_on_export = true to require pinned caches when building.";

/// The codec each role imports as: the import settings of one `spark import` run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Codecs {
    /// Colour textures (sRGB): Format::None unless `--bc3` or `--bc7` asked for one.
    color: Format,
    /// Normal maps (linear, two channels): Format::None unless the import compresses them as BC5.
    normals: Format,
}

impl Codecs {
    /// The codecs the flags ask for; a contradictory pair is an error the caller reports as a usage error.
    ///
    /// Colour compresses only when `--bc3`/`--bc7` asks for it. Normal maps follow BC5 whenever anything compresses
    /// (the sensible default for a normal map), which `--bc5` asks for on its own and `--no-bc5` opts out of.
    fn from_flags(bc3: bool, bc7: bool, bc5: bool, no_bc5: bool) -> Result<Self, &'static str> {
        if bc3 && bc7 {
            return Err("--bc3 and --bc7 cannot be combined");
        }
        if bc5 && no_bc5 {
            return Err("--bc5 and --no-bc5 cannot be combined");
        }
        let color = if bc7 {
            Format::Bc7
        } else if bc3 {
            Format::Bc3
        } else {
            Format::None
        };
        let normals = if no_bc5 {
            Format::None
        } else if bc5 || color != Format::None {
            Format::Bc5
        } else {
            Format::None
        };
        Ok(Self { color, normals })
    }

    /// A pinned texture ignores group defaults, even when it deliberately opts out of compression.
    fn requested(self, rule: TextureRule) -> Format {
        rule.codec.unwrap_or(match rule.role {
            Role::Color => self.color,
            Role::Normal => self.normals,
        })
    }
}

/// What a texture import really wrote: the codec, and why an asked-for codec could not be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Outcome {
    /// The codec in the cache; Format::None means the uncompressed chain only.
    format: Format,
    /// Why the requested codec was not written (the report prints it after the format).
    fallback: Option<&'static str>,
}

impl Outcome {
    /// The format a texture of this size is stored as: a block codec needs whole 4x4 tiles.
    fn new(requested: Format, width: u32, height: u32) -> Self {
        let format = requested.effective(width, height);
        let fallback = (format != requested).then_some("size not a multiple of 4");
        Self { format, fallback }
    }

    /// `bc5`, or `none: size not a multiple of 4` when a codec could not cover the image.
    fn label(self) -> String {
        match self.fallback {
            Some(reason) => format!("{}: {reason}", self.format.label()),
            None => self.format.label().to_owned(),
        }
    }
}

/// One level of BC3 blocks with texpresso (the same 16-byte 4x4 tiles as BC5 and BC7).
fn bc3(data: &[u8], width: u32, height: u32, out: &mut Vec<u8>) {
    blocks(texpresso::Format::Bc3, data, width, height, out);
}

/// One level of BC5 blocks with texpresso: the two channels a normal map keeps.
fn bc5(data: &[u8], width: u32, height: u32, out: &mut Vec<u8>) {
    blocks(texpresso::Format::Bc5, data, width, height, out);
}

fn blocks(format: texpresso::Format, data: &[u8], width: u32, height: u32, out: &mut Vec<u8>) {
    let (w, h) = (width as usize, height as usize);
    let start = out.len();
    out.resize(start + format.compressed_size(w, h), 0);
    format.compress(data, w, h, texpresso::Params::default(), &mut out[start..]);
}

/// The encoder a format appends its blocks with; None for Format::None (the uncompressed chain only).
fn encoder(format: Format) -> Option<BlockEncoder> {
    match format {
        Format::None => None,
        Format::Bc3 => Some(bc3 as BlockEncoder),
        Format::Bc5 => Some(bc5 as BlockEncoder),
        Format::Bc7 => Some(engine::bc7::encode as BlockEncoder),
    }
}

fn simplify(mesh: &engine::MeshData, target: usize, error: f32) -> Vec<u32> {
    let Ok(data) = meshopt::VertexDataAdapter::new(bytemuck::cast_slice(&mesh.vertices), size_of::<engine::Vertex>(), 0) else {
        return mesh.indices.clone();
    };
    meshopt::simplify(&mesh.indices, &data, target, error, meshopt::SimplifyOptions::LockBorder, None)
}

/// The `import` object of a model in `--json`: counts, available animations (seconds) and dependencies.
fn model_details(path: &Path, contents: &[u8], artifact: &[u8]) -> serde_json::Value {
    let Some(prepared) = model_import::decode_with_streams(path, None, contents, artifact) else {
        return serde_json::Value::Null;
    };
    let info = prepared.import_info();
    json!({
        "nodes": info.nodes, "clips": info.clips, "triangles": info.base_triangles, "lod_levels": info.lod_levels,
        "animations": prepared.prepared().model.clips.iter().map(|clip| json!({
            "name": clip.name, "duration": clip.duration
        })).collect::<Vec<_>>(),
        "dependencies": info.dependencies.iter().map(|(path, hash)| json!({
            "path": path, "sha256": engine::sha256::hex(hash)
        })).collect::<Vec<_>>(),
    })
}

/// The `import` object of a texture in `--json`: size, mip levels and the bytes the block chain takes.
fn texture_details(width: u32, height: u32, block_bytes: usize) -> serde_json::Value {
    json!({
        "width": width, "height": height,
        "mip_levels": texture_import::levels(width, height).count(),
        "block_bytes": block_bytes,
    })
}

fn write_cache(root: &Path, path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("cache path has no parent")?;
    // Refuse existing symlinks before creating anything below them.
    let mut at = root.to_path_buf();
    for segment in parent.strip_prefix(root).map_err(|e| e.to_string())?.components() {
        at.push(segment);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_dir() && !meta.is_symlink() => {}
            Ok(_) => return Err(format!("'{}' is not a cache directory", at.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&at).map_err(|e| format!("cannot create '{}': {e}", at.display()))?;
            }
            Err(error) => return Err(format!("cannot inspect '{}': {error}", at.display())),
        }
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let written = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

/// Only explicit paths get provenance; legacy JSON stays unchanged.
enum Pin {
    Texture(TextureRule, Format),
    Model(ModelRule),
}

/// One asset of the import report: the line text mode prints and the object `--json` adds.
struct Report {
    path: String,
    kind: &'static str,
    sha256: String,
    status: &'static str,
    /// Cache bytes, when an artifact was written or found.
    bytes: Option<u64>,
    /// The codec a texture is stored as; None for a model.
    outcome: Option<Outcome>,
    profile: Option<Pin>,
    /// The `import` object of `--json`: dimensions and mip levels, or nodes and clips.
    details: Option<serde_json::Value>,
    /// Why the asset failed; status is "error" then.
    error: Option<String>,
}

impl Report {
    fn new(entry: &Entry, status: &'static str) -> Self {
        Self {
            path: entry.path.clone(),
            kind: entry.kind,
            sha256: entry.sha256.clone(),
            status,
            bytes: None,
            outcome: None,
            profile: None,
            details: None,
            error: None,
        }
    }

    /// The line text mode prints: `assets/wall.png: imported (bc3)`, `assets/x.png: current (bc5)`.
    fn text(&self) -> String {
        let line = match &self.error {
            Some(error) => format!("{}: error ({error})", self.path),
            None => match self.outcome {
                Some(outcome) => format!("{}: {} ({})", self.path, self.status, outcome.label()),
                None => format!("{}: {}", self.path, self.status),
            },
        };
        match &self.profile {
            Some(Pin::Texture(rule, requested)) => {
                format!("{line} [{}: {} requested {}]", import_profile::FILE, rule.role.label(), requested.label())
            }
            Some(Pin::Model(rule)) => format!("{line} [{}: lod = {}]", import_profile::FILE, rule.lod),
            None => line,
        }
    }

    /// The object one asset adds to `--json`: the codec and its fallback reason beside status and bytes.
    fn json(&self, require_on_export: bool) -> serde_json::Value {
        let mut report = json!({"path": self.path, "kind": self.kind, "sha256": self.sha256, "status": self.status});
        match &self.profile {
            Some(Pin::Texture(rule, requested)) => {
                report["role"] = rule.role.label().into();
                report["role_source"] = import_profile::FILE.into();
                report["requested_format"] = requested.label().into();
                let source = if rule.codec.is_some() { import_profile::FILE } else { "flags" };
                report["codec_source"] = source.into();
                report["required_on_export"] = (require_on_export && rule.codec.is_some()).into();
            }
            Some(Pin::Model(rule)) => {
                report["requested_lod"] = rule.lod.into();
                report["lod_source"] = import_profile::FILE.into();
                report["required_on_export"] = require_on_export.into();
            }
            None => {}
        }
        if let Some(bytes) = self.bytes {
            report["bytes"] = bytes.into();
        }
        if let Some(outcome) = self.outcome {
            report["format"] = outcome.format.label().into();
            if let Some(reason) = outcome.fallback {
                report["fallback"] = reason.into();
            }
        }
        if let Some(details) = &self.details {
            report["import"] = details.clone();
        }
        if let Some(error) = &self.error {
            report["error"] = error.clone().into();
        }
        report
    }
}

/// One `spark import` run: the game folder and the settings every asset of it is prepared with.
struct Import<'a> {
    root: &'a Path,
    profile: ImportProfile,
    codecs: Codecs,
    lod: bool,
    force: bool,
    check: bool,
    json: bool,
}

impl Import<'_> {
    /// Everything the report says about one file of the game.
    fn report(&self, entry: &Entry) -> Report {
        let source = self.root.join(&entry.path);
        let failed = |error| Report { error: Some(error), ..Report::new(entry, "error") };
        if model_import::supported(&source) {
            let rule = self.profile.model(&entry.path);
            let lod = rule.map_or(self.lod, |rule| rule.lod);
            let mut report = self.model(entry, &source, lod).unwrap_or_else(failed);
            report.profile = rule.map(Pin::Model);
            return report;
        }
        let rule = self.profile.resolve(&entry.path);
        let requested = self.codecs.requested(rule);
        let mut report = self.texture(entry, &source, requested).unwrap_or_else(failed);
        report.profile = self.profile.get(&entry.path).map(|rule| Pin::Texture(rule, requested));
        report
    }

    /// Bake and check the same effective option, regardless of how it was selected.
    fn model(&self, entry: &Entry, source: &Path, lod: bool) -> Result<Report, String> {
        let cache = model_import::cache_path(self.root, source).ok_or("invalid cache path")?;
        let contents = engine::vfs::read(source)?;
        if !self.force
            && let Ok(cached) = engine::vfs::read(&cache)
            && model_import::is_current(source, &contents, &cached, lod)
        {
            let details = self.json.then(|| model_details(source, &contents, &cached));
            return Ok(Report { bytes: Some(cached.len() as u64), details, ..Report::new(entry, "current") });
        }
        if self.check {
            return Err("cache is missing, stale or imported with different options".to_owned());
        }
        let artifact = model_import::compile(source, &contents, lod.then_some(simplify as Simplifier))?;
        write_cache(self.root, &cache, &artifact)?;
        let details = self.json.then(|| model_details(source, &contents, &artifact));
        Ok(Report { bytes: Some(artifact.len() as u64), details, ..Report::new(entry, "imported") })
    }

    /// A texture: the codec its role asks for (BC5 for a normal map, BC3 or BC7 for colour), uncompressed when none.
    fn texture(&self, entry: &Entry, source: &Path, requested: Format) -> Result<Report, String> {
        let cache = texture_import::cache_path(self.root, source).ok_or("invalid cache path")?;
        let contents = engine::vfs::read(source)?;
        // The cache is decoded once: its codec is only known from the header, so `is_current` (which decodes the same
        // file to compare the same field) would do this work twice, and the report needs the format anyway.
        let cached = engine::vfs::read(&cache)
            .ok()
            .and_then(|bytes| texture_import::decode(&bytes, &contents).map(|(image, mips)| (bytes.len() as u64, image, mips)));
        if let Some((bytes, image, mips)) = cached
            && !self.force
            && mips.format == requested.effective(image.width, image.height)
        {
            let outcome = Outcome::new(requested, image.width, image.height);
            let details = self.json.then(|| texture_details(image.width, image.height, mips.blocks.len()));
            return Ok(Report { bytes: Some(bytes), outcome: Some(outcome), details, ..Report::new(entry, "current") });
        }
        if self.check {
            return Err("cache is missing, stale or imported with different options".to_owned());
        }
        let image = engine::ImageData::decode(&contents)?;
        let outcome = Outcome::new(requested, image.width, image.height);
        let artifact = texture_import::compile(&contents, image, outcome.format, encoder(outcome.format));
        write_cache(self.root, &cache, &artifact)?;
        // The report round-trips its own artifact: the codec and block bytes come from the cache the game will load.
        let details = self.json.then(|| cached_details(&artifact, &contents));
        Ok(Report { bytes: Some(artifact.len() as u64), outcome: Some(outcome), details, ..Report::new(entry, "imported") })
    }
}

/// The `import` object of a freshly written texture cache, read back from the artifact.
fn cached_details(artifact: &[u8], contents: &[u8]) -> serde_json::Value {
    match texture_import::decode(artifact, contents) {
        Some((image, mips)) => texture_details(image.width, image.height, mips.blocks.len()),
        None => serde_json::Value::Null,
    }
}

fn plan(root: &Path, selected: Option<&str>, no_bc5: bool) -> Result<(ImportProfile, Vec<Entry>), String> {
    let profile = ImportProfile::load(root)?;
    let entries = profile.import_entries(root, selected)?;
    if no_bc5 && let Some((path, _)) = profile.textures().find(|(_, rule)| rule.codec == Some(Format::Bc5)) {
        return Err(import_profile::invalid(format_args!("{path:?} pins bc5; remove --no-bc5 or change its codec to none")));
    }
    Ok((profile, entries))
}

fn fail(json_output: bool, code: i32, error: &str) -> i32 {
    if json_output {
        let mut report = crate::util::json_error("import", error);
        report["exit_code"] = code.into();
        report["assets"] = json!([]);
        if report["code"] == import_profile::INVALID_PROFILE_CODE {
            report["file"] = import_profile::FILE.into();
            report["fix"] = spark_api::SpkCode::AssetImportProfile.fix().into();
        }
        print_json(&report);
    } else {
        eprintln!("spark import: {error}");
    }
    code
}

pub fn run(mut args: Vec<String>) -> i32 {
    if args.iter().any(|arg| matches!(arg.as_str(), "-h" | "--help")) {
        println!("{USAGE}");
        return EXIT_OK;
    }
    let json_output = take_flag(&mut args, "--json");
    let selected = match take_value(&mut args, "--asset") {
        Ok(Some(key)) if key.is_empty() || key.starts_with('-') => {
            return fail(json_output, EXIT_USAGE, "--asset needs a game-relative path; prefix a leading dash with ./");
        }
        Ok(key) => key.map(|s| s.replace('\\', "/")),
        Err(error) => return fail(json_output, EXIT_USAGE, &error),
    };
    let selected = selected.as_deref().map(|s| s.strip_prefix("./").unwrap_or(s));
    let (bc3, bc7) = (take_flag(&mut args, "--bc3"), take_flag(&mut args, "--bc7"));
    let (bc5, no_bc5) = (take_flag(&mut args, "--bc5"), take_flag(&mut args, "--no-bc5"));
    let lod = take_flag(&mut args, "--lod");
    let force = take_flag(&mut args, "--force");
    let check = take_flag(&mut args, "--check");
    let codecs = match Codecs::from_flags(bc3, bc7, bc5, no_bc5) {
        Ok(codecs) => codecs,
        Err(message) => return fail(json_output, EXIT_USAGE, message),
    };
    if args.len() > 1 || args.first().is_some_and(|arg| arg.starts_with('-')) || (force && check) {
        return fail(json_output, EXIT_USAGE, USAGE);
    }
    let path = args.first().map_or_else(|| PathBuf::from("."), PathBuf::from);
    let root =
        match path.canonicalize().and_then(|p| if p.is_dir() { Ok(p) } else { Err(std::io::Error::other("expected a game directory")) }) {
            Ok(root) => root,
            Err(error) => return fail(json_output, EXIT_FAILED, &format!("{}: {error}", path.display())),
        };
    let (profile, entries) = match plan(&root, selected, no_bc5) {
        Ok(plan) => plan,
        Err(error) => return fail(json_output, EXIT_FAILED, &error),
    };
    let settings = Import { root: &root, profile, codecs, lod, force, check, json: json_output };
    let mut results = Vec::new();
    let mut ok = true;
    for entry in &entries {
        let report = settings.report(entry);
        if report.error.is_some() {
            ok = false;
        }
        if !json_output {
            println!("{}", report.text());
        }
        results.push(report.json(settings.profile.require_on_export()));
    }
    if json_output {
        print_json(&json!({
            "command": "import", "ok": ok, "cache_format": 2,
            "import_profile": {"format_version": import_profile::FORMAT_VERSION, "require_on_export": settings.profile.require_on_export()},
            "color": codecs.color.label(), "normals": codecs.normals.label(), "lod": lod,
            "assets": results,
        }));
    }
    if ok { EXIT_OK } else { EXIT_FAILED }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The documented roles: the endings that make a normal map, and the codec each flag set picks.
    #[test]
    fn names_and_flags_choose_the_codec() {
        let normal = |name: &str| Role::infer(Path::new(name)) == Role::Normal;
        for name in ["rock_normal.png", "rock-NORMAL.png", "rock_nrm.png", "rock_norm.png", "brick_n.png", "a.normal.png"] {
            assert!(normal(name), "{name} is a normal map");
        }
        for name in ["wall.png", "normal.png", "rock_normal_map.png", "rocking.png", "rock_nx.png"] {
            assert!(!normal(name), "{name} is colour");
        }
        assert_eq!(Codecs::from_flags(false, false, false, false).unwrap(), Codecs { color: Format::None, normals: Format::None });
        assert_eq!(Codecs::from_flags(true, false, false, false).unwrap(), Codecs { color: Format::Bc3, normals: Format::Bc5 });
        assert_eq!(Codecs::from_flags(false, true, false, false).unwrap(), Codecs { color: Format::Bc7, normals: Format::Bc5 });
        assert_eq!(Codecs::from_flags(false, false, true, false).unwrap(), Codecs { color: Format::None, normals: Format::Bc5 });
        assert_eq!(Codecs::from_flags(true, false, false, true).unwrap(), Codecs { color: Format::Bc3, normals: Format::None });
        assert_eq!(Codecs::from_flags(true, true, false, false), Err("--bc3 and --bc7 cannot be combined"));
        assert_eq!(Codecs::from_flags(false, false, true, true), Err("--bc5 and --no-bc5 cannot be combined"));
        assert_eq!(Outcome::new(Format::Bc7, 64, 32).label(), "bc7");
        assert_eq!(Outcome::new(Format::Bc7, 30, 32).label(), "none: size not a multiple of 4");
    }

    #[test]
    fn project_profile_preflights_every_path_and_checks_the_actual_texture_cache() {
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("spark-import-profile-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let config = root.join(import_profile::FILE);
        for (name, width) in [("hull.png", 4), ("sign_n.png", 4), ("odd.png", 6), ("deck.png", 4)] {
            image::RgbaImage::from_pixel(width, 4, image::Rgba([128, 128, 255, 255])).save(root.join(name)).unwrap();
        }
        let import = |extra: &[&str]| {
            let mut args = vec![root.to_string_lossy().into_owned(), "--bc3".into(), "--json".into()];
            args.extend(extra.iter().map(|arg| (*arg).to_owned()));
            run(args)
        };
        let cache = |path: &str| texture_import::cache_path(&root, &root.join(path)).unwrap();
        let source = fs::read(root.join("hull.png")).unwrap();
        let rules = "format_version = 1\nrequire_on_export = true\n[textures]\n\
                     'hull.png' = { role = 'normal', codec = 'bc5' }\n\
                     'sign_n.png' = { role = 'color', codec = 'bc7' }\n\
                     'odd.png' = { role = 'normal', codec = 'bc5' }\n\
                     'deck.png' = { role = 'normal' }";
        fs::write(&config, rules.replace("sign_n.png", "Sign_n.png")).unwrap();
        assert_eq!(import(&[]), EXIT_FAILED, "case drift is a configuration error, even on Windows");
        assert_eq!(import(&["--asset", "hull.png"]), EXIT_FAILED, "selection must not bypass preflight");
        fs::write(&config, rules).unwrap();
        assert_eq!(import(&["--no-bc5"]), EXIT_FAILED);
        assert!(!root.join(texture_import::DIRECTORY).exists(), "no partial cache on invalid settings");
        assert_eq!(import(&["--asset", "Hull.png"]), EXIT_FAILED);
        assert_eq!(import(&["--asset", "../hull.png"]), EXIT_FAILED);
        assert_eq!(import(&["--asset"]), EXIT_USAGE);
        assert_eq!(import(&["--asset", "./hull.png"]), EXIT_OK);
        assert!(cache("hull.png").is_file() && !cache("sign_n.png").exists());
        assert_eq!(import(&["--asset", "hull.png", "--check"]), EXIT_OK);
        assert_eq!(import(&["--asset", "sign_n.png", "--check"]), EXIT_FAILED);
        assert_eq!(import(&[]), EXIT_OK);
        assert_eq!(import(&["--check"]), EXIT_OK);
        let before = fs::read(cache("hull.png")).unwrap();
        assert!(texture_import::is_current(&before, &source, Format::Bc5));
        let settings = Import {
            root: &root,
            profile: ImportProfile::load(&root).unwrap(),
            codecs: Codecs::from_flags(true, false, false, false).unwrap(),
            lod: false,
            force: false,
            check: true,
            json: true,
        };
        let entries = spark_project::assets::scan(&root).unwrap();
        let row = |name: &str| settings.report(entries.iter().find(|e| e.path == name).unwrap()).json(settings.profile.require_on_export());
        assert_eq!(row("sign_n.png")["format"], "bc7");
        assert_eq!(row("deck.png")["codec_source"], "flags");
        assert_eq!(row("sign_n.png")["required_on_export"].as_bool(), Some(true));
        assert_eq!(row("deck.png")["required_on_export"].as_bool(), Some(false));
        assert_eq!(row("deck.png")["format"], "bc5");
        let odd = row("odd.png");
        assert_eq!(odd["role"], "normal");
        assert_eq!(odd["requested_format"], "bc5");
        assert_eq!(odd["format"], "none");
        assert_eq!(odd["fallback"], "size not a multiple of 4");
        fs::write(&config, rules.replacen("codec = 'bc5'", "codec = 'none'", 1)).unwrap();
        assert_eq!(import(&["--check"]), EXIT_FAILED);
        assert_eq!(fs::read(cache("hull.png")).unwrap(), before, "--check never repairs stale entries");
        assert_eq!(import(&[]), EXIT_OK);
        assert!(texture_import::is_current(&fs::read(cache("hull.png")).unwrap(), &source, Format::None));
        fs::remove_dir_all(&root).unwrap();
    }
}

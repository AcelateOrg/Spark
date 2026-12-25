//! The engine a browser downloads: `spark_web.js` (the glue `wasm-bindgen` writes) and `spark_web_bg.wasm.gz`.
//!
//! A release of Spark carries it in a `web` folder, so an export takes seconds and needs no tools. Without that folder it
//! is compiled: `cargo rustc -p spark-web --target wasm32-unknown-unknown` links the engine and its Luau VM into one
//! module (Luau is C++, compiled by Emscripten's clang), then `wasm-bindgen` writes the glue. The module is stored
//! compressed and the page unpacks it: many sites serve `.wasm` as it is, and it shrinks about four times.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::util;

/// The `wasm-bindgen` release the bindings are built for. Its CLI must match the crate the engine depends on.
const WASM_BINDGEN_VERSION: &str = "0.2.129";

/// Initial linear memory: V8 stalls when a module this size grows its heap after startup on some drivers, so the
/// export reserves enough for a small game up front. See the memory notes in `crates/spark-web/src/lib.rs`.
const INITIAL_MEMORY: usize = 256 * 1024 * 1024;

const GLUE: &str = "spark_web.js";
const MODULE: &str = "spark_web_bg.wasm.gz";
/// Which Spark the folder belongs to: the glue, the module and the exporter's page change together.
const STAMP: &str = "engine.json";

/// Where the engine of an export comes from.
pub enum Source {
    Ready(PathBuf),
    Compile,
}

impl Source {
    /// Fails right away when there is neither a ready engine nor everything it takes to compile one.
    pub fn find() -> Result<Self, String> {
        if let Some(folder) = ready_folders().into_iter().find(|f| is_ours(f)) {
            return Ok(Self::Ready(folder));
        }
        source_root()?;
        emsdk()?;
        wasm_bindgen()?;
        Ok(Self::Compile)
    }

    /// Puts the engine into the export and returns how many bytes a player downloads for it.
    pub fn write_to(&self, folder: &Path) -> Result<u64, String> {
        let Self::Ready(from) = self else { return compile(folder) };
        let mut bytes = 0;
        for name in [GLUE, MODULE, STAMP] {
            bytes += std::fs::copy(from.join(name), folder.join(name)).map_err(|e| format!("cannot copy the engine's '{name}': {e}"))?;
        }
        Ok(bytes)
    }
}

/// `SPARK_WEB_ENGINE`, then the places the packages of Spark put it: next to the program (Windows, archives),
/// `lib/spark` (Linux packages) and `Resources` (macOS).
fn ready_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("SPARK_WEB_ENGINE").map(PathBuf::from).into_iter().collect();
    let program = std::env::current_exe().and_then(|p| p.canonicalize()).ok();
    if let Some(bin) = program.as_deref().and_then(Path::parent) {
        folders.extend(["web", "../lib/spark/web", "../Resources/web"].map(|place| bin.join(place)));
    }
    folders
}

fn stamp() -> serde_json::Value {
    serde_json::json!({ "version": engine::VERSION, "revision": engine::BUILD_REVISION })
}

fn is_ours(folder: &Path) -> bool {
    let read = std::fs::read(folder.join(STAMP)).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    read == Some(stamp()) && [GLUE, MODULE].iter().all(|name| folder.join(name).is_file())
}

/// Compiles the engine into `folder` and returns how many bytes a player downloads for it.
pub fn compile(folder: &Path) -> Result<u64, String> {
    let (root, sdk, bindgen) = (source_root()?, emsdk()?, wasm_bindgen()?);
    eprintln!("spark build --web: compiling the engine for browsers (the first time takes several minutes)");
    let wasm = cargo(&root, &sdk)?;
    let work = wasm.with_file_name("spark-web-engine");
    let status = Command::new(&bindgen)
        .args(["--target", "web", "--no-typescript", "--out-name", "spark_web", "--out-dir"])
        .arg(&work)
        .arg(&wasm)
        .status()
        .map_err(|e| format!("cannot run '{}': {e}", bindgen.display()))?;
    if !status.success() {
        return Err(format!("wasm-bindgen failed ({status})"));
    }
    let module = shrink(&sdk, &work.join("spark_web_bg.wasm"));
    let raw = std::fs::read(&module).map_err(|e| format!("cannot read '{}': {e}", module.display()))?;
    let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    packed.write_all(&raw).map_err(|e| format!("cannot compress the engine: {e}"))?;
    let packed = packed.finish().map_err(|e| format!("cannot compress the engine: {e}"))?;
    let glue = std::fs::read(work.join(GLUE)).map_err(|e| format!("cannot read the engine's '{GLUE}': {e}"))?;
    let write = |name: &str, bytes: &[u8]| std::fs::write(folder.join(name), bytes).map_err(|e| format!("cannot write '{name}': {e}"));
    write(MODULE, &packed)?;
    write(GLUE, &glue)?;
    write(STAMP, stamp().to_string().as_bytes())?;
    Ok((packed.len() + glue.len()) as u64)
}

/// What the compiler already uses and every browser with WebGPU has. Not `--all-features`: the optimizer would write a
/// module with features that browsers are still trying out.
const FEATURES: [&str; 9] = [
    "--enable-exception-handling",
    "--enable-reference-types",
    "--enable-multivalue",
    "--enable-bulk-memory",
    "--enable-bulk-memory-opt",
    "--enable-call-indirect-overlong",
    "--enable-sign-ext",
    "--enable-mutable-globals",
    "--enable-nontrapping-float-to-int",
];

/// The module after Emscripten's `wasm-opt`, or as it was when that tool is missing or refuses it.
fn shrink(sdk: &Path, wasm: &Path) -> PathBuf {
    let tool = sdk.join("upstream/bin/wasm-opt").with_extension(std::env::consts::EXE_EXTENSION);
    let small = wasm.with_file_name("spark_web_small.wasm");
    let mut run = Command::new(&tool);
    run.args(["-O2", "--strip-debug", "--strip-producers", "--mvp-features"]).args(FEATURES).arg(wasm).arg("-o").arg(&small);
    match run.status() {
        Ok(status) if status.success() => small,
        Ok(status) => {
            eprintln!("spark build --web: warning: wasm-opt failed ({status}); the engine is larger than it could be");
            wasm.to_path_buf()
        }
        Err(e) => {
            eprintln!("spark build --web: warning: no '{}' ({e}); the engine is larger than it could be", tool.display());
            wasm.to_path_buf()
        }
    }
}

/// The repository these sources belong to: `cargo` runs there. `SPARK_SOURCE_DIR` overrides the search.
fn source_root() -> Result<PathBuf, String> {
    let from_sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let candidates = std::env::var_os("SPARK_SOURCE_DIR").map(PathBuf::from).into_iter().chain([from_sources]);
    for root in candidates {
        let Ok(root) = root.canonicalize() else { continue };
        if root.join("crates/spark-web/Cargo.toml").is_file() {
            return Ok(root);
        }
    }
    Err("SPK-1406: this Spark has no engine for browsers: there is no `web` folder of the same version next to it, and no \
         Spark sources to compile it from. Install a release of Spark, or set SPARK_SOURCE_DIR to the sources"
        .into())
}

/// The Emscripten SDK: `SPARK_EMSDK`, `EMSDK`, or `~/.spark-agents/emsdk`.
fn emsdk() -> Result<PathBuf, String> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    let candidates = std::env::var_os("SPARK_EMSDK")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::var_os("EMSDK").map(PathBuf::from))
        .chain(home.map(|h| h.join(".spark-agents/emsdk")));
    for candidate in candidates {
        let Ok(sdk) = candidate.canonicalize() else { continue };
        if sdk.join("upstream/emscripten").join(emxx()).is_file() {
            return Ok(sdk);
        }
    }
    Err("SPK-1407: the Emscripten SDK was not found (it compiles Luau for wasm); \
         install it and set SPARK_EMSDK to the SDK root"
        .into())
}

/// `wasm-bindgen` 0.2.129: `SPARK_WASM_BINDGEN`, `PATH`, or the copy in `target/tmp/wbg`.
fn wasm_bindgen() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("SPARK_WASM_BINDGEN").map(PathBuf::from) {
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("SPK-1408: SPARK_WASM_BINDGEN points to '{}', which is not a file", path.display()));
    }
    if let Ok(probe) = Command::new("wasm-bindgen").arg("--version").output()
        && probe.status.success()
    {
        let version = String::from_utf8_lossy(&probe.stdout);
        if version.contains(WASM_BINDGEN_VERSION) {
            return Ok(PathBuf::from("wasm-bindgen"));
        }
        return Err(format!(
            "SPK-1408: the wasm-bindgen on PATH is '{}', but the engine needs {WASM_BINDGEN_VERSION};\n\
             install it with `cargo install wasm-bindgen-cli --version {WASM_BINDGEN_VERSION}` or set SPARK_WASM_BINDGEN",
            version.trim()
        ));
    }
    let wbg = source_root()?.join("target/tmp/wbg");
    if let Ok(entries) = std::fs::read_dir(&wbg) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("wasm-bindgen").with_extension(std::env::consts::EXE_EXTENSION);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "SPK-1408: wasm-bindgen {WASM_BINDGEN_VERSION} was not found; install it with \
         `cargo install wasm-bindgen-cli --version {WASM_BINDGEN_VERSION}` or set SPARK_WASM_BINDGEN"
    ))
}

/// Cargo runs from the source checkout, which need not be the caller's game directory.
fn web_target_dir(root: &Path, configured: Option<PathBuf>) -> PathBuf {
    root.join(configured.unwrap_or_else(|| PathBuf::from("target/web")))
}

/// Trust an artifact reported by this invocation (including a Cargo cache hit), not an old
/// module that happens to exist. JSON mode also moves rustc's diagnostics to stdout.
fn web_build_output(root: &Path, stdout: &[u8]) -> (Option<PathBuf>, String) {
    let mut wasm = None;
    let mut diagnostics = String::new();
    for line in stdout.split(|&b| b == b'\n') {
        let Ok(message) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
        if let Some(rendered) = message["message"]["rendered"].as_str() {
            diagnostics.push_str(rendered);
        }
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == "spark_web"
            && let Some(files) = message["filenames"].as_array()
            && let Some(path) = files.iter().filter_map(|f| f.as_str()).find(|name| name.ends_with(".wasm"))
        {
            wasm = Some(root.join(path));
        }
    }
    (wasm, diagnostics)
}

/// Builds `spark-web` for `wasm32-unknown-unknown` and returns the module path. Luau is C++ with exceptions, so
/// Emscripten's clang compiles it and the Emscripten sysroot supplies the C/C++ runtime; `CRATE_CC_NO_DEFAULTS`
/// stops the `cc` crate from adding flags the bare wasm target rejects.
fn cargo(root: &Path, emsdk: &Path) -> Result<PathBuf, String> {
    let emscripten = emsdk.join("upstream/emscripten");
    let target_dir = web_target_dir(root, std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from));
    let sysroot = emscripten.join("cache/sysroot/lib/wasm32-emscripten");
    let mut cxxflags = String::from("-std=c++17 -fexceptions -fwasm-exceptions -O2");
    let mut rust_flags = Vec::new();
    for (path, name) in private_paths(root) {
        let path = path.display().to_string();
        // `cc` splits its flags at spaces.
        if !path.contains(char::is_whitespace) {
            cxxflags.push_str(&format!(" -ffile-prefix-map={path}={name}"));
        }
        rust_flags.push(format!("--remap-path-prefix={path}={name}"));
    }
    // Joined with the flags of `.cargo/config.toml`; the environment variable would replace them.
    let rust_flags = format!("target.wasm32-unknown-unknown.rustflags={}", serde_json::json!(rust_flags));
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .args(["rustc", "--locked", "--message-format=json", "-p", "spark-web", "--profile", "web", "--target", "wasm32-unknown-unknown"])
        .args(["--config", &rust_flags])
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CC_wasm32_unknown_unknown", emscripten.join(emxx()))
        .env("CXX_wasm32_unknown_unknown", emscripten.join(emxx()))
        .env("AR_wasm32_unknown_unknown", emscripten.join(emar()))
        .env("CXXSTDLIB_wasm32_unknown_unknown", "c++-legacyexcept")
        .env("CRATE_CC_NO_DEFAULTS", "1")
        .env("CFLAGS_wasm32_unknown_unknown", &cxxflags)
        .env("CXXFLAGS_wasm32_unknown_unknown", &cxxflags)
        .arg("--")
        .arg("-C")
        .arg(format!("link-arg=--initial-memory={INITIAL_MEMORY}"))
        .arg(format!("-Lnative={}", sysroot.display()))
        .args(["-lstatic=c", "-lstatic=c++abi-legacyexcept", "-lstatic=unwind-legacyexcept"]);
    let output = cmd.output().map_err(|e| format!("cannot run cargo: {e}"))?;
    let (wasm, diagnostics) = web_build_output(root, &output.stdout);
    if !output.status.success() {
        let detail = format!("{}\n{diagnostics}", String::from_utf8_lossy(&output.stderr));
        return Err(format!("the engine did not compile ({})\n{}", output.status, util::tail(&detail, 40)));
    }
    let wasm = wasm.ok_or("cargo finished without reporting the spark-web WebAssembly module")?;
    if !wasm.is_file() {
        return Err(format!("cargo finished but '{}' is missing", wasm.display()));
    }
    Ok(wasm)
}

/// Folders whose names must not end up in a module that is shipped (error messages name source files), and what is written
/// instead. Of several that match, compilers take the last.
fn private_paths(root: &Path) -> Vec<(PathBuf, &'static str)> {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let home = folder("USERPROFILE").or_else(|| folder("HOME"));
    let cargo = folder("CARGO_HOME").or_else(|| home.as_ref().map(|h| h.join(".cargo")));
    // `root` may be the long form of a Windows path, which is another text.
    let plain = PathBuf::from(util::plain_path(root));
    let named = [(home, "/home"), (cargo, "/cargo"), (Some(root.to_path_buf()), "/spark"), (Some(plain), "/spark")];
    named.into_iter().filter_map(|(path, name)| Some((path?, name))).collect()
}

fn emxx() -> &'static str {
    if cfg!(windows) { "em++.exe" } else { "em++" }
}

fn emar() -> &'static str {
    if cfg!(windows) { "emar.exe" } else { "emar" }
}

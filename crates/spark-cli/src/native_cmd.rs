//! `spark native new | build | trust | list`: modules of a game written in C, C++ or Rust.

use std::path::{Path, PathBuf};
use std::process::Command;

use engine::native::{Libraries, file_name, folder};

use crate::util::{EXIT_FAILED, EXIT_OK, EXIT_USAGE, take_flag, take_value};

pub const USAGE: &str = "usage:
  spark native new <name> [--rust | --cpp | --c] [--game DIR]   start a module in native/<name>/ (default: --rust)
  spark native new --wwise [--game DIR]                         the bridge to Wwise, to build against your SDK
  spark native build [name] [--debug] [--game DIR]              build it, or all of them, into native/bin/<system>/
  spark native trust [--game DIR]                               allow the libraries that somebody else built
  spark native list [--game DIR]                                what is there for this system";

pub fn run(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let (rust, cpp, c, debug) =
        (take_flag(&mut args, "--rust"), take_flag(&mut args, "--cpp"), take_flag(&mut args, "--c"), take_flag(&mut args, "--debug"));
    let wwise = take_flag(&mut args, "--wwise");
    let game = match take_value(&mut args, "--game") {
        Ok(game) => PathBuf::from(game.unwrap_or_else(|| ".".into())),
        Err(e) => return usage(&e),
    };
    if !game.join("main.luau").is_file() {
        return usage(&format!("'{}' has no main.luau: run it in the folder of a game or pass --game", game.display()));
    }
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let language = if wwise {
        Language::Wwise
    } else if cpp {
        Language::Cpp
    } else if c {
        Language::C
    } else {
        Language::Rust
    };
    if [rust, cpp, c, wwise].iter().filter(|v| **v).count() > 1 || (words.first() != Some(&"new") && (rust || cpp || c || wwise)) {
        return usage("one language, and only for `new`");
    }
    let result = match words.as_slice() {
        ["new"] if wwise => new(&game, "spark_wwise", language),
        ["new", name] if !wwise => new(&game, name, language),
        ["build"] => build(&game, None, debug),
        ["build", name] => build(&game, Some(name), debug),
        ["trust"] => trust(&game),
        ["list"] => list(&game),
        _ => return usage("what to do?"),
    };
    match result {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("spark native: {e}");
            EXIT_FAILED
        }
    }
}

fn usage(why: &str) -> i32 {
    eprintln!("spark native: {why}\n{USAGE}");
    EXIT_USAGE
}

#[derive(Clone, Copy, PartialEq)]
enum Language {
    Rust,
    Cpp,
    C,
    /// C++ of ours for the SDK of Audiokinetic.
    Wwise,
}

fn valid(name: &str) -> Result<(), String> {
    let good = name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        && name.starts_with(|c: char| c.is_ascii_lowercase());
    if good && name != "bin" { Ok(()) } else { Err(format!("'{name}': a name has small letters, digits, - and _, and is not 'bin'")) }
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| format!("cannot create '{}': {e}", folder.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write '{}': {e}", path.display()))
}

fn new(game: &Path, name: &str, language: Language) -> Result<(), String> {
    valid(name)?;
    let dir = game.join("native").join(name);
    if dir.exists() {
        return Err(format!("'{}' is there already", dir.display()));
    }
    match language {
        Language::Rust => {
            write(
                &dir.join("Cargo.toml"),
                &format!(
                    "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n\
                     [profile.dev]\nopt-level = 1\n\n# A project of its own, also inside another one.\n[workspace]\n"
                ),
            )?;
            write(&dir.join("src/spark_native.rs"), spark_native::RUST)?;
            write(&dir.join("src/lib.rs"), RUST_START)?;
            write(&dir.join(".gitignore"), "target/\n")?;
        }
        Language::Cpp | Language::C => {
            write(&dir.join("spark_native.h"), spark_native::HEADER)?;
            let file = if language == Language::C { "module.c" } else { "module.cpp" };
            write(&dir.join(file), C_START)?;
        }
        Language::Wwise => {
            write(&dir.join("spark_wwise.h"), spark_middleware::WWISE_HEADER)?;
            write(&dir.join("spark_wwise.cpp"), spark_middleware::WWISE_SOURCE)?;
            for (system, flags) in WWISE_FLAGS {
                write(&dir.join(flags_file(system)), flags)?;
            }
            println!("spark native: {}", dir.display());
            println!("next: set WWISESDK to the SDK folder of your Wwise, look through {}, then spark native build", flags_file(OS));
            return Ok(());
        }
    }
    println!("spark native: {}", dir.display());
    println!(
        "next: spark native build, then in a script\n    local {0} = native.load(\"{name}\")\n    print({0}.add(2, 3))",
        name.replace('-', "_")
    );
    Ok(())
}

const RUST_START: &str = r#"mod spark_native;

use spark_native::{Call, Module};

/// `add(a, b)`
fn add(call: &mut Call) -> Result<(), String> {
    let sum = call.number(0) + call.number(1);
    call.give(sum);
    Ok(())
}

spark_native::module!(|m: &mut Module| {
    m.add("add", "nn", add);
});
"#;

const C_START: &str = r#"#include "spark_native.h"

/* add(a, b) */
static void add(spark_call *call, const spark_value *args, uint32_t count, void *user);

SPARK_MODULE(module) {
    spark->add(module, "add", "nn", add, 0);
}

static void add(spark_call *call, const spark_value *args, uint32_t count, void *user) {
    (void)count, (void)user;
    spark->give_number(call, args[0].as.number + args[1].as.number);
}
"#;

const OS: &str = std::env::consts::OS;

/// More arguments for the compiler, one in a line; `${NAME}` is a variable of the environment.
fn flags_file(system: &str) -> String {
    format!("flags-{system}.txt")
}

const WWISE_FLAGS: [(&str, &str); 3] = [
    (
        "windows",
        "# What the compiler needs to find Wwise. x64_vc170 is Visual Studio 2022.\n\
         /DNOMINMAX\n\
         /I${WWISESDK}/include\n\
         /I${WWISESDK}/samples/SoundEngine/Win32\n\
         /I${WWISESDK}/samples/SoundEngine/Common\n\
         ${WWISESDK}/samples/SoundEngine/Win32/AkDefaultIOHookDeferred.cpp\n\
         ${WWISESDK}/samples/SoundEngine/Common/AkFileLocationBase.cpp\n\
         ${WWISESDK}/samples/SoundEngine/Common/AkMultipleFileLocation.cpp\n\
         ${WWISESDK}/samples/SoundEngine/Common/AkGeneratedSoundBanksResolver.cpp\n\
         ${WWISESDK}/x64_vc170/Release/lib/AkSoundEngine.lib\n\
         ${WWISESDK}/x64_vc170/Release/lib/AkMemoryMgr.lib\n\
         ${WWISESDK}/x64_vc170/Release/lib/AkStreamMgr.lib\n\
         ${WWISESDK}/x64_vc170/Release/lib/AkMusicEngine.lib\n\
         ${WWISESDK}/x64_vc170/Release/lib/AkVorbisDecoder.lib\n\
         ole32.lib\nuser32.lib\nadvapi32.lib\ndxguid.lib\n",
    ),
    ("linux", UNIX_FLAGS_LINUX),
    ("macos", UNIX_FLAGS_MACOS),
];

const UNIX_FLAGS_LINUX: &str = "# What the compiler needs to find Wwise.\n\
    -I${WWISESDK}/include\n\
    -I${WWISESDK}/samples/SoundEngine/POSIX\n\
    -I${WWISESDK}/samples/SoundEngine/Common\n\
    ${WWISESDK}/samples/SoundEngine/POSIX/AkDefaultIOHookDeferred.cpp\n\
    ${WWISESDK}/samples/SoundEngine/Common/AkFileLocationBase.cpp\n\
    ${WWISESDK}/samples/SoundEngine/Common/AkMultipleFileLocation.cpp\n\
    ${WWISESDK}/samples/SoundEngine/Common/AkGeneratedSoundBanksResolver.cpp\n\
    -L${WWISESDK}/Linux_x64/Release/lib\n\
    -lAkMusicEngine\n-lAkSoundEngine\n-lAkStreamMgr\n-lAkVorbisDecoder\n-lAkMemoryMgr\n-lpthread\n-ldl\n";

const UNIX_FLAGS_MACOS: &str = "# What the compiler needs to find Wwise.\n\
    -I${WWISESDK}/include\n\
    -I${WWISESDK}/samples/SoundEngine/POSIX\n\
    -I${WWISESDK}/samples/SoundEngine/Common\n\
    ${WWISESDK}/samples/SoundEngine/POSIX/AkDefaultIOHookDeferred.cpp\n\
    ${WWISESDK}/samples/SoundEngine/Common/AkFileLocationBase.cpp\n\
    ${WWISESDK}/samples/SoundEngine/Common/AkMultipleFileLocation.cpp\n\
    ${WWISESDK}/samples/SoundEngine/Common/AkGeneratedSoundBanksResolver.cpp\n\
    -L${WWISESDK}/Mac/Release/lib\n\
    -lAkMusicEngine\n-lAkSoundEngine\n-lAkStreamMgr\n-lAkVorbisDecoder\n-lAkMemoryMgr\n\
    -framework\nCoreAudio\n-framework\nAudioToolbox\n-framework\nAudioUnit\n-framework\nAVFoundation\n-framework\nFoundation\n";

/// The arguments of [`flags_file`]; none when there is no such file.
fn flags(dir: &Path) -> Result<Vec<String>, String> {
    let file = dir.join(flags_file(OS));
    let Ok(text) = std::fs::read_to_string(&file) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (mut rest, mut flag) = (line, String::new());
        while let Some((before, after)) = rest.split_once("${") {
            let (name, tail) = after.split_once('}').ok_or_else(|| format!("'{}': no '}}' in '{line}'", file.display()))?;
            let value = std::env::var(name).map_err(|_| format!("'{}': the environment has no variable {name}", file.display()))?;
            flag.push_str(before);
            flag.push_str(value.trim_end_matches(['/', '\\']));
            rest = tail;
        }
        flag.push_str(rest);
        out.push(flag);
    }
    Ok(out)
}

fn build(game: &Path, only: Option<&str>, debug: bool) -> Result<(), String> {
    let native = game.join("native");
    let mut names: Vec<String> = std::fs::read_dir(&native)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "bin" && !n.starts_with('.') && only.is_none_or(|o| o == n))
        .collect();
    names.sort();
    if names.is_empty() {
        return Err(match only {
            Some(name) => format!("no folder 'native/{name}'"),
            None => "no modules in 'native/': start one with `spark native new <name>`".into(),
        });
    }
    // What somebody else built stays untrusted when only a part is new.
    let before = Libraries::read(game)?;
    let known = before.trusted() || before.names().next().is_none();
    let out = game.join(folder());
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create '{}': {e}", out.display()))?;
    for name in &names {
        let dir = native.join(name);
        let made = if dir.join("Cargo.toml").is_file() { cargo(&dir, name, debug)? } else { compile(&dir, name, debug)? };
        let target = out.join(file_name(name));
        std::fs::copy(&made, &target).map_err(|e| format!("cannot write '{}': {e}", target.display()))?;
        println!("spark native: {}", target.display());
    }
    let after = Libraries::read(game)?;
    let own = after.names().all(|f| names.iter().any(|n| file_name(n) == f));
    if known || own {
        return after.trust();
    }
    println!("spark native: other libraries in '{}' were not built here; `spark native trust` allows them", folder());
    Ok(())
}

fn ran(mut command: Command, what: &str) -> Result<(), String> {
    match command.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{what} failed ({s})")),
        Err(e) => Err(format!("cannot start {what}: {e}")),
    }
}

fn cargo(dir: &Path, name: &str, debug: bool) -> Result<PathBuf, String> {
    let target = dir.join("target");
    let mut command = Command::new("cargo");
    command.arg("build").current_dir(dir).arg("--target-dir").arg("target");
    if !debug {
        command.arg("--release");
    }
    ran(command, "cargo (https://rustup.rs)")?;
    let made = target.join(if debug { "debug" } else { "release" }).join(file_name(&name.replace('-', "_")));
    if made.is_file() {
        Ok(made)
    } else {
        Err(format!("cargo made no '{}': the package has to be named '{name}', with crate-type cdylib", made.display()))
    }
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read '{}': {e}", dir.display()))?;
    for path in entries.flatten().map(|e| e.path()) {
        let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) || path.ends_with("build");
        if path.is_dir() && !hidden {
            sources(&path, out)?;
        } else if path.extension().is_some_and(|e| ["c", "cc", "cpp", "cxx"].iter().any(|k| e.eq_ignore_ascii_case(k))) {
            out.push(path);
        }
    }
    out.sort();
    Ok(())
}

/// All C and C++ files of the folder in one go. Larger projects bring their own build and put the library into the folder.
fn compile(dir: &Path, name: &str, debug: bool) -> Result<PathBuf, String> {
    let dir = &std::path::absolute(dir).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    sources(dir, &mut files)?;
    if files.is_empty() {
        return Err(format!("'{}' has neither Cargo.toml nor C or C++ files", dir.display()));
    }
    let more = flags(dir)?;
    let work = dir.join("build");
    std::fs::create_dir_all(&work).map_err(|e| format!("cannot create '{}': {e}", work.display()))?;
    let made = work.join(file_name(name));
    let cpp = files.iter().any(|f| !f.extension().is_some_and(|e| e.eq_ignore_ascii_case("c")));
    #[cfg(windows)]
    if std::env::var_os("CXX").is_none() {
        let mut cl = find_msvc_tools::find(std::env::consts::ARCH, "cl.exe")
            .ok_or("no C++ compiler: install the Visual Studio Build Tools with \"Desktop development with C++\", or set CXX")?;
        cl.current_dir(&work).args(["/nologo", "/LD", "/W3", "/EHsc", "/utf-8", "/DUNICODE"]);
        cl.args(if debug { ["/Od", "/Zi", "/MDd"] } else { ["/O2", "/Zi", "/MD"] });
        cl.args(files.iter().filter(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("c"))));
        if cpp {
            cl.arg("/std:c++20").args(files.iter().filter(|f| !f.extension().is_some_and(|e| e.eq_ignore_ascii_case("c"))));
        }
        cl.arg("/I").arg(dir).arg(format!("/Fe:{}", made.display())).args(&more);
        ran(cl, "cl.exe")?;
        return Ok(made);
    }
    let (variable, usual) = if cpp { ("CXX", "c++") } else { ("CC", "cc") };
    let compiler = std::env::var_os(variable).unwrap_or_else(|| usual.into());
    let mut command = Command::new(&compiler);
    command.current_dir(&work).args(["-shared", "-fPIC", "-fvisibility=hidden", "-Wall", "-g"]).arg(if debug { "-O0" } else { "-O2" });
    if cpp {
        command.arg("-std=c++20");
    }
    command.arg("-I").arg(dir).args(&files).args(&more).arg("-o").arg(&made);
    ran(command, &compiler.to_string_lossy())?;
    Ok(made)
}

fn trust(game: &Path) -> Result<(), String> {
    let libraries = Libraries::read(game)?;
    let names: Vec<&str> = libraries.names().collect();
    if names.is_empty() {
        return Err(format!("no libraries in '{}'", folder()));
    }
    libraries.trust()?;
    println!("spark native: allowed on this computer until they change: {}", names.join(", "));
    Ok(())
}

fn list(game: &Path) -> Result<(), String> {
    let libraries = Libraries::read(game)?;
    for name in libraries.names() {
        println!("{name}");
    }
    println!("{}: {}", folder(), if libraries.trusted() { "allowed" } else { "not built here and not allowed (`spark native trust`)" });
    Ok(())
}

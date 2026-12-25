//! Generates `THIRD_PARTY_LICENSES.md`: a compact notice for everything that is compiled into the shipped binaries
//! (`spark`, `spark-editor`, the engine for browsers, and with them every game made by `spark build`).
//!
//! The file has to ship with the binaries: MIT, BSD, Apache-2.0 and the font licenses ask for their notices in every copy.
//! To keep it short, crates with the same source, license and holders share a line, a text that several components
//! use is printed once, and licenses that do not ask for their text ([`LINKED_TEXTS`]) are links.
//!
//! Package selection: the normal (non-dev, non-build) dependency graph of the packages in [`ROOTS`] from
//! `cargo metadata`, all target platforms and the default feature set the workspace builds with, minus the
//! workspace's own crates. Dev-dependencies and build-scripts-only dependencies are not shipped and are left out,
//! except the crates in `LINKED_BUILD_DEPENDENCIES`, whose code is compiled and linked into the binaries.
//!
//! `cargo run -p licenses` writes the file; `cargo test -p licenses` fails when the committed file is stale.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// Workspace packages whose dependency graph is shipped.
const ROOTS: &[&str] = &["spark-cli", "spark-editor", "spark-web"];
/// Build dependencies whose compiled output is linked into the binaries. `luau0-src` builds the Luau runtime that
/// `mlua` links, so the Luau license ships even though cargo classifies the crate as a build dependency.
const LINKED_BUILD_DEPENDENCIES: &[&str] = &["luau0-src"];
/// Bundled non-crate material: (name, version, license, source, text file relative to the repo root).
const ASSETS: &[(&str, &str, &str, &str, &str)] = &[
    (
        "Noto Sans (font, crates/spark-ui/assets/fonts/NotoSans-Regular.ttf)",
        "",
        "OFL-1.1",
        "https://fonts.google.com/noto/specimen/Noto+Sans",
        "crates/spark-ui/assets/fonts/OFL.txt",
    ),
    (
        "AMD FidelityFX Super Resolution 1 (shader, crates/spark-core/src/shaders/postfx/upscale.wgsl)",
        "1.0",
        "MIT",
        "https://github.com/GPUOpen-Effects/FidelityFX-FSR",
        "crates/spark-core/src/shaders/postfx/upscale.LICENSE.txt",
    ),
];
/// Linked by the toolchains, so no package lists them: (name, license, source, holders).
/// The LLVM runtimes in the engine for browsers need no notice: their exception to Apache-2.0 waives it for compiled code.
const RUNTIMES: &[(&str, &str, &str, &[&str])] = &[
    ("Rust standard library", "MIT OR Apache-2.0", "https://github.com/rust-lang/rust", &["The Rust Project Contributors"]),
    (
        "Emscripten system libraries (engine for browsers)",
        "MIT",
        "https://github.com/emscripten-core/emscripten",
        &["2010-2014 Emscripten authors"],
    ),
    (
        "musl libc (engine for browsers)",
        "MIT AND BSD-2-Clause",
        "https://musl.libc.org",
        &[
            "2005-2020 Rich Felker, et al.",
            "2001-2008 Ville Laurikari",
            "1993, 2004 Sun Microsystems",
            "2003-2011 David Schultz",
            "2003-2009 Steven G. Kargl",
            "2003-2009 Bruce D. Evans",
            "2008 Stephen L. Moshier",
            "2011 Lynn Ochs",
            "1999-2019 Arm Limited",
        ],
    ),
];
/// Licenses that ask for a pointer to their text and to the source (MPL-2.0) or for nothing (CC0-1.0): (SPDX id, title, link).
const LINKED_TEXTS: &[(&str, &str, &str)] = &[
    ("MPL-2.0", "Mozilla Public License 2.0", "https://www.mozilla.org/MPL/2.0/"),
    ("CC0-1.0", "CC0 1.0 Universal", "https://creativecommons.org/publicdomain/zero/1.0/legalcode"),
];
/// Used instead of the copyright line in the canonical texts below.
const PLACEHOLDER: &str = "Copyright notices: see the list above.";
/// Upstream texts that are not interchangeable with a generic license template.
const COMPONENT_NOTICES: &[(&str, &[&str])] = &[
    ("epaint_default_fonts", &["fonts/Hack-Regular.txt", "fonts/OFL.txt", "fonts/UFL.txt", "fonts/emoji-icon-font-mit-license.txt"]),
    ("gilrs", &["SDL_GameControllerDB/LICENSE"]),
    ("luau0-src", &["LICENSE"]),
    ("regex-syntax", &["src/unicode_tables/LICENSE-UNICODE"]),
    ("rfd", &["src/backend/xdg_desktop_portal/window_identifier/LICENSE"]),
    (
        "ring",
        &[
            "LICENSE",
            "LICENSE-BoringSSL",
            "LICENSE-other-bits",
            "src/polyfill/once_cell/LICENSE-APACHE",
            "src/polyfill/once_cell/LICENSE-MIT",
            "third_party/fiat/LICENSE",
        ],
    ),
    ("tracing-core", &["src/spin/LICENSE"]),
    ("wayland-protocols", &["protocols/COPYING"]),
];

/// The upstream package carries generic OFL and Ubuntu terms separately from these TTF notice fields.
const DEFAULT_FONT_NOTICES: &[(&str, &str)] = &[
    ("NotoEmoji-Regular.ttf", "Copyright 2013 Google Inc. All Rights Reserved."),
    ("Ubuntu-Light.ttf", "Copyright 2011 Canonical Ltd.  Licensed under the Ubuntu Font Licence 1.0"),
];

const MIT: &str = "Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated \
documentation files (the \"Software\"), to deal in the Software without restriction, including without limitation the rights to use, \
copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is \
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF \
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE \
FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION \
WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.";

const BSD_DISCLAIMER: &str = "THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS \"AS IS\" AND ANY EXPRESS OR IMPLIED \
WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE \
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, \
OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR \
BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING \
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.";

const ISC: &str = "Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby \
granted, provided that the above copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED \"AS IS\" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES \
OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR \
ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS \
ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.";

const ZLIB: &str = "This software is provided 'as-is', without any express or implied warranty. In no event will the authors be held \
liable for any damages arising from the use of this software.

Permission is granted to anyone to use this software for any purpose, including commercial applications, and to alter it and \
redistribute it freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim that you wrote the original software. If you use this \
software in a product, an acknowledgment in the product documentation would be appreciated but is not required.
2. Altered source versions must be plainly marked as such, and must not be misrepresented as being the original software.
3. This notice may not be removed or altered from any source distribution.";

const BSL: &str = "Permission is hereby granted, free of charge, to any person or organization obtaining a copy of the software and \
accompanying documentation covered by this license (the \"Software\") to use, reproduce, display, distribute, execute, and transmit the \
Software, and to prepare derivative works of the Software, and to permit third-parties to whom the Software is furnished to do so, all \
subject to the following:

The copyright notices in the Software and this entire statement, including the above license grant, this restriction and the following \
disclaimer, must be included in all copies of the Software, in whole or in part, and all derivative works of the Software, unless such \
copies or derivative works are solely in the form of machine-executable object code generated by a source language processor.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF \
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE, TITLE AND NON-INFRINGEMENT. IN NO EVENT SHALL THE COPYRIGHT HOLDERS OR ANYONE \
DISTRIBUTING THE SOFTWARE BE LIABLE FOR ANY DAMAGES OR OTHER LIABILITY, WHETHER IN CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR \
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.";

/// Canonical texts embedded here (short, identical everywhere): (SPDX id, title, text).
fn templates() -> Vec<(&'static str, &'static str, String)> {
    vec![
        ("MIT", "MIT License", format!("MIT License\n\n{PLACEHOLDER}\n\n{MIT}")),
        ("ISC", "ISC License", format!("ISC License\n\n{PLACEHOLDER}\n\n{ISC}")),
        ("Zlib", "zlib License", format!("zlib License\n\n{PLACEHOLDER}\n\n{ZLIB}")),
        ("BSL-1.0", "Boost Software License 1.0", format!("Boost Software License - Version 1.0 - August 17th, 2003\n\n{BSL}")),
        (
            "BSD-2-Clause",
            "BSD 2-Clause License",
            format!(
                "BSD 2-Clause License\n\n{PLACEHOLDER}\n\nRedistribution and use in source and binary forms, with or without modification, are permitted \
                 provided that the following conditions are met:\n\n\
                 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.\n\n\
                 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer \
                 in the documentation and/or other materials provided with the distribution.\n\n{BSD_DISCLAIMER}"
            ),
        ),
        (
            "BSD-3-Clause",
            "BSD 3-Clause License",
            format!(
                "BSD 3-Clause License\n\n{PLACEHOLDER}\n\nRedistribution and use in source and binary forms, with or without modification, are permitted \
                 provided that the following conditions are met:\n\n\
                 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.\n\n\
                 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer \
                 in the documentation and/or other materials provided with the distribution.\n\n\
                 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived \
                 from this software without specific prior written permission.\n\n{BSD_DISCLAIMER}"
            ),
        ),
    ]
}

/// Licenses whose full text is taken from a package that ships it: (SPDX id, title, marker that identifies the text).
const SHIPPED: &[(&str, &str, &str)] = &[
    ("Apache-2.0", "Apache License 2.0", "Version 2.0, January 2004"),
    ("Unicode-3.0", "Unicode License v3", "UNICODE LICENSE V3"),
    ("OFL-1.1", "SIL Open Font License 1.1", "SIL OPEN FONT LICENSE Version 1.1"),
    ("Ubuntu-font-1.0", "Ubuntu Font License 1.0", "UBUNTU FONT LICENCE"),
    (
        "CDLA-Permissive-2.0",
        "Community Data License Agreement – Permissive – Version 2.0",
        "Community Data License Agreement - Permissive - Version 2.0",
    ),
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Entry {
    name: String,
    version: String,
    license: String,
    repository: String,
    authors: Vec<String>,
    /// License files of the package: (file name, text).
    files: Vec<(String, String)>,
    /// Original package-specific attribution not covered by the shared license text.
    notices: Vec<(String, String)>,
}

fn metadata(root: &Path) -> Result<Value, String> {
    let out = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--locked", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: bad JSON: {e}"))
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// License/notice files of a package.
fn license_files(dir: &Path, license_file: Option<&str>) -> Vec<(String, String)> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let l = name.to_ascii_lowercase();
            if e.path().is_file() && ["license", "licence", "copying", "notice"].iter().any(|p| l.starts_with(p)) {
                names.insert(name);
            }
        }
    }
    // Bundled fonts (epaint_default_fonts) carry their licenses next to the font files.
    if let Ok(rd) = std::fs::read_dir(dir.join("fonts")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".txt") {
                names.insert(format!("fonts/{name}"));
            }
        }
    }
    if let Some(f) = license_file
        && dir.join(f).is_file()
    {
        names.insert(f.to_string());
    }
    let mut out = Vec::new();
    for n in names {
        let Ok(bytes) = std::fs::read(dir.join(&n)) else { continue };
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").trim().to_string();
        if !text.is_empty() {
            out.push((n, text));
        }
    }
    out
}

fn component_notices(dir: &Path, name: &str) -> Result<Vec<(String, String)>, String> {
    let mut names: BTreeSet<String> =
        COMPONENT_NOTICES.iter().filter(|(pkg, _)| *pkg == name).flat_map(|(_, paths)| paths.iter().map(|p| (*p).to_string())).collect();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("cannot list license files for {name}: {e}"))? {
        let entry = entry.map_err(|e| format!("cannot read license file name for {name}: {e}"))?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let lower = file.to_ascii_lowercase();
        if entry.path().is_file() && ["notice", "copyright", "acknowledg"].iter().any(|prefix| lower.starts_with(prefix)) {
            names.insert(file);
        }
    }

    let mut notices = Vec::new();
    for file in names {
        let path = dir.join(&file);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read license notice '{}': {e}", path.display()))?;
        if text.trim().is_empty() {
            return Err(format!("license notice '{}' is empty", path.display()));
        }
        notices.push((file, text));
    }
    if name == "meshopt" {
        let file = "vendor/src/meshoptimizer.h";
        let header = std::fs::read_to_string(dir.join(file)).map_err(|e| format!("cannot read meshoptimizer notice: {e}"))?;
        let license = header.rsplit_once("/**").map(|(_, block)| block.trim_end().trim_end_matches("*/"));
        let Some(license) = license.filter(|s| s.contains("Copyright") && s.contains("Permission is hereby granted")) else {
            return Err("the vendored meshoptimizer license at the end of its header needs review".into());
        };
        let text = license.lines().map(|line| line.trim_start().trim_start_matches('*').trim_start()).collect::<Vec<_>>().join("\n");
        notices.push((format!("{file} (license comment)"), text.trim().to_string()));
    }
    if name == "epaint_default_fonts" {
        for (file, notice) in DEFAULT_FONT_NOTICES {
            // Validate the notice against the original information in the font, including UTF-16BE encodings.
            let bytes = std::fs::read(dir.join("fonts").join(file)).map_err(|e| format!("cannot read bundled font {file}: {e}"))?;
            let utf16: Vec<u8> = notice.encode_utf16().flat_map(u16::to_be_bytes).collect();
            if !bytes.windows(utf16.len()).any(|p| p == utf16) && !bytes.windows(notice.len()).any(|p| p == notice.as_bytes()) {
                return Err(format!("copyright for bundled font {file} changed; review its notice"));
            }
            notices.push((format!("fonts/{file} (copyright metadata)"), (*notice).to_string()));
        }
    }
    Ok(notices)
}

fn clean_notice(text: &str) -> String {
    text.trim_end().lines().map(str::trim_end).collect::<Vec<_>>().join("\n")
}

/// The words of a license without its title and copyright lines, to find copies that differ only in layout and holder.
/// The holders of such a copy are in the component index.
fn wording(text: &str) -> String {
    let kept: Vec<String> = text
        .lines()
        .map(|line| line.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").to_lowercase())
        .filter(|line| !line.starts_with("copyright ") || line.starts_with("copyright notice") || line.starts_with("copyright holder"))
        .filter(|line| !matches!(line.as_str(), "" | "all rights reserved" | "mit license" | "the mit license" | "the mit license mit"))
        .collect();
    kept.join(" ")
}

const APACHE_END: &str = "END OF TERMS AND CONDITIONS";

/// What a notice says beyond the shared license texts, or `None` when it only repeats one of them.
fn own_part(text: &str, common: &BTreeSet<String>) -> Option<String> {
    if common.contains(&wording(text)) {
        return None;
    }
    // Apache-2.0 is followed by an optional appendix on how to apply it, and in some files by terms of other parts.
    if let Some((terms, rest)) = text.split_once(APACHE_END)
        && common.contains(&wording(terms))
    {
        let rest = rest.trim();
        let last = "limitations under the License.";
        let rest = if rest.starts_with("APPENDIX: How to apply") { rest.split_once(last).map_or(rest, |(_, r)| r.trim()) } else { rest };
        return (!rest.is_empty()).then(|| format!("Apache License 2.0 (see the shared text above), and:\n\n{rest}"));
    }
    Some(text.to_string())
}

fn fenced_text(out: &mut String, text: &str) {
    let longest_ticks = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_ticks.max(2) + 1);
    out.push_str(&format!("{fence}text\n{text}\n{fence}\n"));
}

/// The `Copyright ...` lines of a license text, without the word and the `(c)` sign.
fn copyright_lines(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.lines() {
        let t = line.trim().trim_start_matches(['*', '#', '/', '-', ' ']).trim();
        if t.len() < 9 || !t.is_char_boundary(9) || !t[..9].eq_ignore_ascii_case("copyright") {
            continue;
        }
        let rest = t[9..].trim_start_matches(|c: char| c == ':' || c.is_whitespace());
        let rest =
            rest.strip_prefix("(c)").or_else(|| rest.strip_prefix("(C)")).or_else(|| rest.strip_prefix('\u{a9}')).unwrap_or(rest).trim();
        let low = rest.to_ascii_lowercase();
        let boilerplate = ["notice", "and ", "holder", "owner", "license", "statement", "in ", "of ", "or "];
        // `Copyright {yyyy} {name of copyright owner}` is the unfilled appendix of the Apache text, not a holder.
        if rest.len() < 3
            || !rest.starts_with(char::is_alphanumeric)
            || rest.contains(['[', '{'])
            || boilerplate.iter().any(|b| low.starts_with(b))
        {
            continue;
        }
        found.push(rest.to_string());
    }
    found
}

/// Whether a license text carries the unfilled `Copyright {yyyy} {name of copyright owner}` appendix of Apache-2.0.
fn has_placeholder(files: &[(String, String)]) -> bool {
    files.iter().any(|(_, text)| {
        text.lines().any(|line| {
            let t = line.trim().trim_start_matches(['*', '#', '/', '-', ' ']).trim();
            t.len() >= 9 && t.is_char_boundary(9) && t[..9].eq_ignore_ascii_case("copyright") && t.contains('{')
        })
    })
}

/// Keep the original copyright content, including distinct holders and years.
fn holders(entry: &Entry) -> Vec<String> {
    let mut found = Vec::new();
    for line in entry.files.iter().chain(&entry.notices).flat_map(|(_, t)| copyright_lines(t)) {
        if !found.contains(&line) {
            found.push(line);
        }
    }
    found
}

// ---- SPDX expressions -------------------------------------------------------------------------------------------

/// How much we like a license when an `OR` offers a choice: lower is better. MIT, then Apache-2.0, then other
/// permissive licenses, then weak copyleft; exceptions (`WITH`) and anything else last.
fn rank(id: &str) -> u32 {
    match id {
        "MIT" => 0,
        "Apache-2.0" => 1,
        "Zlib" | "BSD-2-Clause" | "BSD-3-Clause" | "ISC" | "0BSD" | "BSL-1.0" => 2,
        "Unlicense" | "CC0-1.0" => 3,
        "MPL-2.0" => 4,
        _ if id.contains(" WITH ") => 50,
        _ => 99,
    }
}

struct Parser {
    tokens: Vec<String>,
    pos: usize,
}

impl Parser {
    fn new(expr: &str) -> Self {
        let spaced = expr.replace('(', " ( ").replace(')', " ) ").replace('/', " OR ");
        Parser { tokens: spaced.split_whitespace().map(String::from).collect(), pos: 0 }
    }
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }
    /// `a OR b OR c`: the alternative with the best (lowest) worst-ranked license wins, the first one on a tie.
    fn or_expr(&mut self) -> Vec<String> {
        let mut best = self.and_expr();
        while self.peek() == Some("OR") {
            self.pos += 1;
            let alt = self.and_expr();
            let score = |v: &[String]| v.iter().map(|i| rank(i)).max().unwrap_or(99);
            if score(&alt) < score(&best) {
                best = alt;
            }
        }
        best
    }
    fn and_expr(&mut self) -> Vec<String> {
        let mut all = self.atom();
        while self.peek() == Some("AND") {
            self.pos += 1;
            all.extend(self.atom());
        }
        all
    }
    fn atom(&mut self) -> Vec<String> {
        let Some(t) = self.peek().map(String::from) else { return Vec::new() };
        self.pos += 1;
        if t == "(" {
            let inner = self.or_expr();
            if self.peek() == Some(")") {
                self.pos += 1;
            }
            return inner;
        }
        if self.peek() == Some("WITH") {
            self.pos += 1;
            let exc = self.peek().unwrap_or_default().to_string();
            self.pos += 1;
            return vec![format!("{t} WITH {exc}")];
        }
        vec![t]
    }
}

/// The licenses we comply with for an SPDX expression (see [`rank`] for the rule applied to `OR`).
fn chosen_licenses(expr: &str) -> Vec<String> {
    let mut ids = Parser::new(expr).or_expr();
    ids.sort();
    ids.dedup();
    ids
}

// ---- Generation -------------------------------------------------------------------------------------------------

/// Collects the shipped packages and renders the document. Problems go to `warnings`.
fn generate(root: &Path, warnings: &mut Vec<String>) -> Result<String, String> {
    let meta = metadata(root)?;
    let packages: HashMap<String, &Value> = meta["packages"].as_array().ok_or("no packages")?.iter().map(|p| (s(p, "id"), p)).collect();
    let members: BTreeSet<String> =
        meta["workspace_members"].as_array().ok_or("no workspace_members")?.iter().filter_map(|m| m.as_str().map(String::from)).collect();
    let nodes: HashMap<String, &Value> = meta["resolve"]["nodes"].as_array().ok_or("no resolve")?.iter().map(|n| (s(n, "id"), n)).collect();

    let mut stack: Vec<String> =
        members.iter().filter(|id| packages.get(*id).is_some_and(|p| ROOTS.contains(&s(p, "name").as_str()))).cloned().collect();
    if stack.len() != ROOTS.len() {
        return Err(format!("expected workspace packages {ROOTS:?}"));
    }
    let mut seen: BTreeSet<String> = stack.iter().cloned().collect();
    while let Some(id) = stack.pop() {
        let Some(node) = nodes.get(&id) else { continue };
        for dep in node["deps"].as_array().into_iter().flatten() {
            // Only normal dependencies (`"kind": null`); dev and build dependencies are not linked into the binaries.
            let normal = dep["dep_kinds"].as_array().is_some_and(|k| k.iter().any(|k| k["kind"].is_null()));
            let did = s(dep, "pkg");
            if normal && seen.insert(did.clone()) {
                stack.push(did);
            }
        }
    }

    for name in LINKED_BUILD_DEPENDENCIES {
        let Some(p) = packages.values().find(|p| s(p, "name").as_str() == *name) else {
            return Err(format!("linked build dependency {name} is missing from Cargo.lock"));
        };
        seen.insert(s(p, "id"));
    }

    let mut entries: Vec<Entry> = Vec::new();
    for id in seen.iter().filter(|id| !members.contains(*id)) {
        let Some(p) = packages.get(id) else { continue };
        let dir = Path::new(&s(p, "manifest_path")).parent().map(Path::to_path_buf).unwrap_or_default();
        entries.push(Entry {
            name: s(p, "name"),
            version: s(p, "version"),
            license: s(p, "license"),
            repository: s(p, "repository"),
            authors: p["authors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str())
                .map(|a| a.split(" <").next().unwrap_or(a).trim().to_string())
                .filter(|a| !a.is_empty())
                .collect(),
            files: license_files(&dir, p["license_file"].as_str()),
            notices: component_notices(&dir, &s(p, "name"))?,
        });
    }
    for (name, version, license, repo, file) in ASSETS {
        let text = std::fs::read_to_string(root.join(file)).map_err(|e| format!("cannot read {file}: {e}"))?;
        entries.push(Entry {
            name: name.to_string(),
            version: version.to_string(),
            license: license.to_string(),
            repository: repo.to_string(),
            authors: Vec::new(),
            files: vec![(file.to_string(), text.trim().to_string())],
            notices: vec![(file.to_string(), text)],
        });
    }
    for (name, license, source, holders) in RUNTIMES {
        entries.push(Entry {
            name: name.to_string(),
            version: String::new(),
            license: license.to_string(),
            repository: source.to_string(),
            authors: holders.iter().map(|h| h.to_string()).collect(),
            files: Vec::new(),
            notices: Vec::new(),
        });
    }
    entries.sort_by(|a, b| (a.name.to_lowercase(), &a.version).cmp(&(b.name.to_lowercase(), &b.version)));

    // Copyright holders per entry; a crate published without license files borrows from a sibling of the same repository.
    let repo_key = |r: &str| r.trim().trim_end_matches('/').trim_end_matches(".git").to_ascii_lowercase();
    let own: Vec<Vec<String>> = entries.iter().map(holders).collect();
    let mut by_repo: HashMap<String, Vec<String>> = HashMap::new();
    for (e, c) in entries.iter().zip(&own) {
        if !c.is_empty() && !e.repository.is_empty() {
            by_repo.entry(repo_key(&e.repository)).or_insert_with(|| c.clone());
        }
    }
    let copyrights: Vec<Vec<String>> = entries
        .iter()
        .zip(&own)
        .map(|(e, c)| {
            if !c.is_empty() {
                return c.clone();
            }
            // A file that only carries the unfilled Apache appendix names no holder, so borrowing from a sibling
            // repository would attribute another crate's copyright; the crate's own `authors` are correct.
            if !has_placeholder(&e.files)
                && let Some(sibling) = by_repo.get(&repo_key(&e.repository)).filter(|s| !s.is_empty())
            {
                return sibling.clone();
            }
            e.authors.clone()
        })
        .collect();

    // Group versions of one crate into one line.
    struct Line {
        name: String,
        versions: Vec<String>,
        licenses: Vec<String>,
        repository: String,
        copyright: Vec<String>,
    }
    let mut lines: Vec<Line> = Vec::new();
    for (e, c) in entries.iter().zip(&copyrights) {
        if let Some(l) = lines.last_mut().filter(|l| l.name == e.name) {
            if !e.version.is_empty() {
                l.versions.push(e.version.clone());
            }
            if !l.licenses.contains(&e.license) {
                l.licenses.push(e.license.clone());
            }
            for holder in c {
                if !l.copyright.contains(holder) {
                    l.copyright.push(holder.clone());
                }
            }
            continue;
        }
        lines.push(Line {
            name: e.name.clone(),
            versions: if e.version.is_empty() { Vec::new() } else { vec![e.version.clone()] },
            licenses: vec![e.license.clone()],
            repository: if e.repository.is_empty() { format!("https://crates.io/crates/{}", e.name) } else { e.repository.clone() },
            copyright: c.clone(),
        });
    }

    // The distinct licenses that apply, with their texts.
    let mut used: BTreeSet<String> = BTreeSet::new();
    for e in &entries {
        let chosen = chosen_licenses(&e.license);
        if e.license.trim().is_empty() || chosen.is_empty() {
            warnings.push(format!("{} {}: no SPDX license expression", e.name, e.version));
        }
        used.extend(chosen);
    }
    let templates = templates();
    let mut texts: Vec<(String, String, String)> = Vec::new();
    for id in &used {
        if LINKED_TEXTS.iter().any(|(i, _, _)| i == id) {
            continue;
        }
        if let Some((_, title, text)) = templates.iter().find(|(i, _, _)| i == id) {
            texts.push((id.clone(), title.to_string(), text.clone()));
        } else if let Some((_, title, marker)) = SHIPPED.iter().find(|(i, _, _)| i == id) {
            // The shortest shipped file carrying the license is the cleanest copy.
            let best = entries
                .iter()
                .flat_map(|e| e.files.iter())
                .map(|(_, t)| t)
                .filter(|t| t.contains(marker))
                .min_by(|a, b| (a.len(), *a).cmp(&(b.len(), *b)));
            match best {
                Some(t) => texts.push((id.clone(), title.to_string(), t.clone())),
                None => warnings.push(format!("{id}: no package ships the text")),
            }
        } else {
            warnings.push(format!("{id}: no license text available (add it to the generator)"));
        }
    }

    // Crates of one source with the same license and holders share a line.
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for l in &lines {
        let name = if l.versions.is_empty() { l.name.clone() } else { format!("{} {}", l.name, l.versions.join(", ")) };
        let mut terms = format!(" \u{2014} {} \u{2014} {}", l.licenses.join(", "), l.repository);
        if !l.copyright.is_empty() {
            terms.push_str(&format!(" \u{2014} \u{a9} {}", l.copyright.join("; ")));
        }
        match groups.iter_mut().find(|(t, _)| *t == terms) {
            Some((_, names)) => names.push(name),
            None => groups.push((terms, vec![name])),
        }
    }

    let mut out = String::new();
    out.push_str("<!-- Generated by `cargo run -p licenses`; do not edit. -->\n");
    out.push_str("# Third-party licenses and notices\n\n");
    out.push_str(
        "Spark is licensed under the [Mozilla Public License 2.0](https://www.mozilla.org/MPL/2.0/). Its source code is at \
         https://github.com/AcelateOrg/Spark. The libraries and fonts in Spark, Spark Editor and the games made with them keep \
         their own terms, listed here: the [components](#components), the [license texts](#license-texts) they share and the \
         [notices of single components](#component-specific-notices). Not every component is in every program. The files of a \
         game are not covered.\n\nWhere a component offers a choice of licenses, the text of one of them is included.\n\n",
    );
    out.push_str(&format!("## Components\n\n{} components.\n\n", lines.len()));
    for (terms, names) in &groups {
        out.push_str(&format!("- {}{terms}\n", names.join("; ")));
    }
    out.push_str("\n## License texts\n\n");
    for (id, title, link) in LINKED_TEXTS.iter().filter(|(id, _, _)| used.contains(*id)) {
        out.push_str(&format!("- [{title}]({link}) ({id})\n"));
    }
    for (id, title, text) in &texts {
        out.push_str(&format!("\n### {title} ({id})\n\n"));
        fenced_text(&mut out, text);
    }

    // Shared upstream files occupy one block with every applicable package and path next to it.
    let common: BTreeSet<_> = texts
        .iter()
        .map(|(_, _, text)| {
            let text = text.replace(PLACEHOLDER, "");
            wording(text.split(APACHE_END).next().unwrap_or(&text))
        })
        .collect();
    let mut extras: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in &entries {
        for (file, content) in &e.notices {
            let Some(text) = own_part(&clean_notice(content), &common) else { continue };
            let label = if e.version.is_empty() { format!("{}, `{file}`", e.name) } else { format!("{} {}, `{file}`", e.name, e.version) };
            extras.entry(text).or_default().push(label);
        }
    }
    let mut extras: Vec<_> = extras.into_iter().collect();
    extras.sort_by(|(_, a), (_, b)| a.cmp(b));
    out.push_str("\n## Component-specific notices\n\n");
    out.push_str("These upstream notices supplement the shared license texts above.\n");
    for (text, sources) in extras {
        out.push_str(&format!("\n**{}**\n\n", sources.join("; ")));
        fenced_text(&mut out, &text);
    }
    Ok(out)
}

fn main() {
    let root = repo_root();
    let mut warnings = Vec::new();
    match generate(&root, &mut warnings) {
        Ok(doc) => {
            for w in &warnings {
                eprintln!("warning: {w}");
            }
            let path = root.join("THIRD_PARTY_LICENSES.md");
            if let Err(e) = std::fs::write(&path, &doc) {
                eprintln!("error: cannot write {}: {e}", path.display());
                std::process::exit(1);
            }
            println!("wrote {} ({} KB)", path.display(), doc.len() / 1024);
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

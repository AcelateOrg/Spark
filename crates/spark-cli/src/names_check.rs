//! Static check of API names in every script, reachable or not (`SPK-1102`).
//!
//! Running a game only finds a wrong name on the path that executes. This reads the tokens of each `.luau` file and
//! compares them with the API registry:
//! - `Namespace.member` where `Namespace` is an engine namespace (`physics`, `Mesh`, ...) and not a local of that file:
//!   an unknown member is an error, with the closest real name when there is one;
//! - `obj:method(` where the method exists in no class, no builtin string method and is defined nowhere in the game,
//!   but is one typo away from a real method.
//!
//! It is deliberately conservative (no type inference): a name it cannot judge is left to `--types` and to the run.

use std::collections::HashSet;

use spark_api::{Api, Member};

use crate::check::Problem;

const STRING_METHODS: &[&str] = &[
    "byte", "char", "find", "format", "gmatch", "gsub", "len", "lower", "match", "rep", "reverse", "split", "sub", "upper", "pack",
    "packsize", "unpack",
];

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Punct(char),
    /// A decimal number literal (its sign is a separate `-`).
    Num(f64),
    /// `==`, `~=`, `<=`, `>=` and other tokens that must not read as an assignment.
    Other,
}

struct Token {
    tok: Tok,
    line: u32,
}

fn lex(src: &str) -> Vec<Token> {
    let c: Vec<char> = src.chars().collect();
    let (mut i, mut line) = (0usize, 1u32);
    let mut out = Vec::new();
    // `[[`, `[=[` ...: the number of `=` of a long bracket opening at `i`, if there is one.
    let long_open = |i: usize| -> Option<usize> {
        if c.get(i) != Some(&'[') {
            return None;
        }
        let n = c[i + 1..].iter().take_while(|&&x| x == '=').count();
        (c.get(i + 1 + n) == Some(&'[')).then_some(n)
    };
    let skip_long = |mut i: usize, n: usize, line: &mut u32| -> usize {
        i += n + 2;
        while i < c.len() {
            if c[i] == '\n' {
                *line += 1;
            }
            if c[i] == ']' && c[i + 1..].iter().take_while(|&&x| x == '=').count() == n && c.get(i + 1 + n) == Some(&']') {
                return i + n + 2;
            }
            i += 1;
        }
        i
    };
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\n' => {
                line += 1;
                i += 1;
            }
            ch if ch.is_whitespace() => i += 1,
            '-' if c.get(i + 1) == Some(&'-') => {
                i += 2;
                if let Some(n) = long_open(i) {
                    i = skip_long(i, n, &mut line);
                } else {
                    while i < c.len() && c[i] != '\n' {
                        i += 1;
                    }
                }
            }
            '"' | '\'' | '`' => {
                i += 1;
                while i < c.len() && c[i] != ch && c[i] != '\n' {
                    i += if c[i] == '\\' { 2 } else { 1 };
                }
                i += 1;
                out.push(Token { tok: Tok::Other, line });
            }
            '[' if long_open(i).is_some() => {
                let start = line;
                i = skip_long(i, long_open(i).unwrap_or(0), &mut line);
                out.push(Token { tok: Tok::Other, line: start });
            }
            ch if ch.is_alphabetic() || ch == '_' => {
                let start = i;
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
                out.push(Token { tok: Tok::Ident(c[start..i].iter().collect()), line });
            }
            ch if ch.is_ascii_digit() => {
                let start = i;
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '.' && c.get(i + 1) != Some(&'.')) {
                    i += 1;
                }
                let text: String = c[start..i].iter().filter(|&&x| x != '_').collect();
                out.push(Token { tok: text.parse::<f64>().map_or(Tok::Other, Tok::Num), line });
            }
            '=' | '~' | '<' | '>' if c.get(i + 1) == Some(&'=') => {
                i += 2;
                out.push(Token { tok: Tok::Other, line });
            }
            '.' if c.get(i + 1) == Some(&'.') => {
                i += if c.get(i + 2) == Some(&'.') || c.get(i + 2) == Some(&'=') { 3 } else { 2 };
                out.push(Token { tok: Tok::Other, line });
            }
            ':' if c.get(i + 1) == Some(&':') => {
                i += 2;
                out.push(Token { tok: Tok::Other, line });
            }
            _ => {
                out.push(Token { tok: Tok::Punct(ch), line });
                i += 1;
            }
        }
    }
    out
}

fn ident(t: &Token) -> Option<&str> {
    match &t.tok {
        Tok::Ident(s) => Some(s),
        _ => None,
    }
}

fn is(t: Option<&Token>, ch: char) -> bool {
    t.is_some_and(|t| t.tok == Tok::Punct(ch))
}

/// Names a file declares itself (locals, parameters, loop variables): they hide an engine namespace of the same name.
fn declared(tokens: &[Token]) -> HashSet<String> {
    let mut set = HashSet::new();
    let mut i = 0;
    while i < tokens.len() {
        match ident(&tokens[i]) {
            Some("local") => {
                let mut j = i + 1;
                if ident(&tokens[j.min(tokens.len() - 1)]) == Some("function") {
                    j += 1;
                }
                // `local a, b: T, c = ...`: names separated by commas (type annotations are skipped).
                while let Some(name) = tokens.get(j).and_then(ident) {
                    set.insert(name.to_string());
                    j += 1;
                    if is(tokens.get(j), ':') {
                        while tokens.get(j).is_some_and(|t| !matches!(t.tok, Tok::Punct(',')) && !matches!(t.tok, Tok::Punct('='))) {
                            if ident(&tokens[j]).is_some() && tokens.get(j + 1).is_some_and(|t| t.line != tokens[j].line) {
                                break;
                            }
                            j += 1;
                        }
                    }
                    if is(tokens.get(j), ',') {
                        j += 1;
                    } else {
                        break;
                    }
                }
            }
            Some("function") => {
                // Parameters: every identifier up to the closing parenthesis of the first `( ... )`.
                let mut j = i + 1;
                while tokens.get(j).is_some_and(|t| !matches!(t.tok, Tok::Punct('('))) && j < i + 8 {
                    j += 1;
                }
                if is(tokens.get(j), '(') {
                    let mut depth = 0;
                    while let Some(t) = tokens.get(j) {
                        match &t.tok {
                            Tok::Punct('(') => depth += 1,
                            Tok::Punct(')') => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            Tok::Ident(n) => {
                                set.insert(n.clone());
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                }
            }
            Some("for") => {
                let mut j = i + 1;
                while let Some(t) = tokens.get(j) {
                    match &t.tok {
                        Tok::Ident(n) if n == "in" => break,
                        Tok::Ident(n) => {
                            set.insert(n.clone());
                        }
                        Tok::Punct('=') => break,
                        _ => {}
                    }
                    j += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    set
}

/// Identifiers a game uses outside of `:method(` calls: the names it defines or reads itself.
fn own_names(tokens: &[Token]) -> HashSet<String> {
    let mut set = HashSet::new();
    for (i, t) in tokens.iter().enumerate() {
        let Some(name) = ident(t) else { continue };
        // `function W:name(` defines the method; only a call elsewhere does not.
        let defining = i >= 3 && ident(&tokens[i - 3]) == Some("function");
        let called = i > 0 && is(tokens.get(i - 1), ':') && is(tokens.get(i + 1), '(') && !defining;
        if !called {
            set.insert(name.to_string());
        }
    }
    set
}

fn problem(file: &str, line: u32, message: String) -> Problem {
    Problem { file: file.to_string(), line: Some(line), code: "SPK-1102", message, node: None }
}

/// The number literals of an argument list starting at `from` (just after `(`), up to `)`; `None` for an argument that
/// is anything but a (negated) number. Stops at the first non-literal argument.
fn literal_args(tokens: &[Token], from: usize) -> Vec<Option<f64>> {
    let mut out = Vec::new();
    let mut j = from;
    loop {
        let neg = is(tokens.get(j), '-');
        if neg {
            j += 1;
        }
        let Some(Tok::Num(v)) = tokens.get(j).map(|t| &t.tok) else {
            out.push(None);
            return out;
        };
        out.push(Some(if neg { -v } else { *v }));
        j += 1;
        if is(tokens.get(j), ',') {
            j += 1;
        } else {
            return out;
        }
    }
}

/// Hints that are not errors: an angle written in degrees where radians are expected (`SPK` notes of `spark check`).
pub fn notes(files: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (file, src) in files {
        let tokens = lex(src);
        let hidden = declared(&tokens);
        for (i, t) in tokens.iter().enumerate() {
            let Some(name) = ident(t) else { continue };
            // `o.rotation = vec3(0, 90, 0)` and `o:rotate_y(90)`
            let args =
                if name == "rotation" && is(tokens.get(i + 1), '=') && ident_is(tokens.get(i + 2), "vec3") && is(tokens.get(i + 3), '(') {
                    literal_args(&tokens, i + 4)
                } else if matches!(name, "rotate_x" | "rotate_y" | "rotate_z")
                    && i > 0
                    && is(tokens.get(i - 1), ':')
                    && is(tokens.get(i + 1), '(')
                {
                    literal_args(&tokens, i + 2)
                } else {
                    continue;
                };
            if hidden.contains("vec3") {
                continue;
            }
            if let Some(big) = args.into_iter().flatten().find(|v| v.abs() > std::f64::consts::TAU + 0.01) {
                out.push(format!("{file}:{}: {name} takes radians, {big} looks like degrees (use math.rad({big}))", t.line));
            }
        }
    }
    out
}

fn ident_is(t: Option<&Token>, name: &str) -> bool {
    t.and_then(ident) == Some(name)
}

/// Checks the scripts `(name, source)` of one game.
pub fn check(api: &Api, files: &[(String, String)]) -> Vec<Problem> {
    let lexed: Vec<(&String, Vec<Token>)> = files.iter().map(|(n, s)| (n, lex(s))).collect();
    let mut defined: HashSet<String> = HashSet::new();
    for (_, t) in &lexed {
        defined.extend(own_names(t));
    }
    let mut methods: Vec<&str> = api.classes.iter().flat_map(|c| c.methods.iter().map(|m| m.name.as_str())).collect();
    methods.extend(STRING_METHODS);
    let known_methods: HashSet<&str> = methods.iter().copied().collect();

    let mut out = Vec::new();
    for (file, tokens) in &lexed {
        let hidden = declared(tokens);
        for (i, t) in tokens.iter().enumerate() {
            let Some(name) = ident(t) else { continue };
            let after_dot = i > 0 && (is(tokens.get(i - 1), '.') || is(tokens.get(i - 1), ':'));
            // `Namespace.member`
            if !after_dot
                && !hidden.contains(name)
                && is(tokens.get(i + 1), '.')
                && let Some(ns) = api.namespace(name)
                && let Some(member) = tokens.get(i + 2).and_then(ident)
            {
                let known = ns.members.iter().any(|m| m.name() == member);
                let assigned = is(tokens.get(i + 3), '=');
                let near = engine::names::closest(member, ns.members.iter().map(Member::name));
                // Setting a new key on a namespace is only reported when it looks like a typo of a real one.
                if !known && !(assigned && near.is_none()) {
                    let hint = near.map(|n| format!(" (did you mean '{n}'?)")).unwrap_or_default();
                    out.push(problem(file, tokens[i + 2].line, format!("'{name}.{member}' is not part of the Spark API{hint}")));
                }
            }
            // `Color.rgb(255, 0, 0)`: channels are 0..1 and larger values are clipped silently.
            if name == "Color"
                && !after_dot
                && !hidden.contains(name)
                && is(tokens.get(i + 1), '.')
                && matches!(tokens.get(i + 2).and_then(ident), Some("rgb" | "rgba"))
                && is(tokens.get(i + 3), '(')
                && let Some(big) = literal_args(tokens, i + 4).into_iter().flatten().find(|v| v.abs() > 1.0)
            {
                out.push(problem(
                    file,
                    t.line,
                    format!("Color channels are 0..1, got {big}: use Color.hex(\"#rrggbb\") or divide by 255 (brighter than 1 only through `emissive`)"),
                ));
            }
            // `function on_collision(`: a global with the name of an object-script callback is never called.
            if name == "function"
                && let Some(cb @ ("on_collision" | "on_destroy" | "on_reload")) = tokens.get(i + 1).and_then(ident)
                && is(tokens.get(i + 2), '(')
            {
                out.push(problem(
                    file,
                    t.line,
                    format!("a global '{cb}' is never called: it is a callback of object scripts (`function Script:{cb}(...)` in a module returned by an attached script); game scripts use start, update, fixed_update, late_update and render"),
                ));
            }
            // `value:method(`
            if i > 0
                && is(tokens.get(i - 1), ':')
                && is(tokens.get(i + 1), '(')
                && !known_methods.contains(name)
                && !defined.contains(name)
                && let Some(near) = engine::names::closest(name, methods.iter().copied())
            {
                out.push(problem(file, t.line, format!("unknown method ':{name}()' (did you mean ':{near}()'?)")));
            }
        }
    }
    out
}

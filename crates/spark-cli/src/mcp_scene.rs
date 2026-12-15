//! MCP tools that read and edit scenes and drive a live game (ADR 0006): `scene_read`, `scene_apply`, `attach`,
//! `game_control`, `detach`.
//!
//! * Offline (`path` is a `.scene` file): load it into a headless `World`, apply the commands through `World::apply`,
//!   save the world back (the file is only written when every command applied).
//! * Live (no `path`, a game attached): the same commands go over devtools protocol 4 to the running game.
//!
//! Commands are the JSON form of `spark_devtools::command_json`. A rejected command answers
//! `{"ok":false,"code":"SPK-17xx","error":{"code","message","path","suggestions"}}`, where the top-level `code` is the
//! registered MCP class and `error.code` stays the specific devtools reason; an accepted one answers `inverse`, a
//! single command that undoes the whole call (send it back as the only entry of `commands`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Proc, Stdio};
use std::time::{Duration, Instant};

use engine::file_tx::{self, Revision, SaveError};
use engine::{Applied, Command, World};
use serde_json::{Value, json};
use spark_devtools::command_json::{command_from_json, command_to_json, widen_ints};
use spark_devtools::{CommandErrorInfo, EditorCommand, GameHello, GameLink, GameMessage, Server, ServerEvent, Stats};
use spark_scene::{FsLoader, load_scene, save_scene_as};

pub fn tools() -> Vec<Value> {
    let tool = |name: &str, description: &str, props: Value, required: &[&str]| json!({ "name": name, "description": description, "inputSchema": { "type": "object", "properties": props, "required": required } });
    vec![
        tool(
            "scene_read",
            "Read a .scene file (path given: text, revision and node count) or, with no path, the live scene of the attached game as a \
             snapshot {frame, camera, objects:[{id,node_id,name,parent,position,...}]}.",
            json!({ "path": { "type": "string", "description": ".scene file; omit to read the attached game" } }),
            &[],
        ),
        tool(
            "scene_apply",
            "Apply commands to a .scene file (path given; saved only if all apply) or to the attached game (no path). All-or-nothing. Commands: \
             {\"op\":\"spawn\",\"node\":{\"id\":\"crate1\",\"name\":\"Crate\",\"components\":{\"transform\":{\"position\":[0,1,0]},\"mesh\":{\"primitive\":\"box\",\"size\":[1,1,1]},\"material\":{\"color\":\"#d8a45a\"},\"body\":{\"kind\":\"dynamic\"}}},\"parent\":null} | \
             {\"op\":\"set\",\"node\":\"crate1\",\"path\":\"transform.position\",\"value\":[0,2,0]} | {\"op\":\"delete\",\"node\":ID} | \
             {\"op\":\"reparent\",\"node\":ID,\"parent\":ID_or_null} | {\"op\":\"add_component\",\"node\":ID,\"component\":\"light\",\"value\":{...}} | \
             {\"op\":\"remove_component\",\"node\":ID,\"component\":\"light\"} | {\"op\":\"batch\",\"commands\":[...]}. \
             Set paths are relative to the object: name, visible, tags, material.color. To override one prefab member, \
             use its id from spark_map, not the prefab-local node or the instance root. \
             Values take the forms scene_read shows: vectors [x,y,z], colours \"#rrggbb\" or [r,g,b,a] (0..1), a mesh {\"primitive\":\"cube\"|\"box\"|\"sphere\"|\"cylinder\"|\"plane\",...fields} \
             or {\"box\":{\"size\":[1,1,1]}}; an error names the field and the accepted variants. Pass the file's last read `revision` as \
             `expected_revision` to reject stale edits. Success returns `inverse` (the undo command) and the file revision. \
             On `changed_on_disk`, review the current file before retrying.",
            json!({
                "path": { "type": "string", "description": ".scene file; omit to edit the attached game" },
                "root": { "type": "string", "description": "game folder for prefabs and assets (default: the game the scene lies in)" },
                "commands": { "type": "array", "items": { "type": "object" }, "minItems": 1 },
                "dry_run": { "type": "boolean", "description": "offline only: check and return the inverse, do not write the file" },
                "expected_revision": { "type": "string", "pattern": "^[0-9a-fA-F]{64}$", "description": "offline only: revision returned by scene_read or the last scene_apply" }
            }),
            &["commands"],
        ),
        tool(
            "attach",
            "Start a game window with devtools and connect to it (path = game folder), or with listen=true only open the \
             authenticated loopback port and return {addr, token}: start the game yourself with SPARK_DEVTOOLS_TOKEN=<token> \
             spark <game> --devtools <addr>. One game at a time.",
            json!({
                "path": { "type": "string", "description": "game folder (with main.luau) to launch" },
                "listen": { "type": "boolean" },
                "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 120000 }
            }),
            &[],
        ),
        tool(
            "game_control",
            "Drive the attached game: status, pause, resume, step (frames, while paused), reload (restart the scripts), overlay \
             (on), stats.",
            json!({
                "action": { "type": "string", "enum": ["status", "pause", "resume", "step", "reload", "overlay", "stats"] },
                "frames": { "type": "integer", "minimum": 1 },
                "on": { "type": "boolean" }
            }),
            &["action"],
        ),
        tool(
            "game_screenshot",
            "A picture (PNG) of the attached game's window as it is now, paused or running. Commands sent before it are visible.",
            json!({}),
            &[],
        ),
        tool("detach", "Close the attached game (asks it to quit, then stops a launched process) and forget the session.", json!({}), &[]),
    ]
}

/// Result of a tool: the JSON text and whether it is an error.
pub type ToolOut = (String, bool);

/// These tools share the same serial worker: their session, undo tokens and pending image are thread-local.
pub fn owns(name: &str) -> bool {
    matches!(name, "scene_read" | "scene_apply" | "attach" | "game_control" | "game_screenshot" | "detach")
}

fn interrupted() -> bool {
    crate::util::child_budget().is_some_and(|budget| budget.interrupted())
}

pub fn call(name: &str, a: &Value) -> Option<Result<ToolOut, String>> {
    let r = match name {
        "scene_read" => scene_read(a),
        "scene_apply" => scene_apply(a),
        "attach" => attach(a),
        "game_control" => game_control(a),
        "game_screenshot" => game_screenshot(),
        "detach" => detach(),
        _ => return None,
    };
    Some(r.map(|v| {
        let bad = v.get("ok") == Some(&Value::Bool(false));
        (v.to_string(), bad)
    }))
}

fn error_json(e: &CommandErrorInfo) -> Value {
    json!({ "ok": false, "code": scene_code(&e.code), "error": { "code": e.code, "message": e.message, "path": e.path, "suggestions": e.suggestions } })
}

fn fail(code: &str, message: impl Into<String>) -> Value {
    json!({ "ok": false, "code": scene_code(code), "error": { "code": code, "message": message.into(), "path": null, "suggestions": [] } })
}

/// The registered SPK code of a scene/live-game error. The devtools `error.code` stays the specific reason
/// (`not_attached`, `unknown_field`, ...); this is the stable class an agent branches on.
fn scene_code(code: &str) -> &'static str {
    match code {
        "bad_command" | "bad_revision" | "dry_run_not_supported" | "changed_on_disk" => crate::mcp::MCP_BAD_ARGS,
        "cannot_read" => crate::mcp::MCP_NOT_FOUND,
        _ => crate::mcp::MCP_RUNTIME,
    }
}

fn path_arg(a: &Value) -> Result<Option<PathBuf>, String> {
    match a.get("path").and_then(Value::as_str) {
        None => Ok(None),
        Some(p) if p.is_empty() || p.starts_with('-') => Err("path is empty or starts with '-'".into()),
        Some(p) => Ok(Some(PathBuf::from(p))),
    }
}

// ---------------------------------------------------------------------------------------------------------
// Inverses that have no JSON form (exact states) are kept here and handed out as `{"op":"restore","token":N}`.

const MAX_TOKENS: usize = 256;

#[derive(Default)]
struct Tokens {
    next: u64,
    stored: VecDeque<(u64, Command)>,
}

thread_local! {
    static TOKENS: RefCell<Tokens> = RefCell::new(Tokens::default());
    /// Picture of the tool call that is being answered.
    static IMAGE: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

fn encode_inverse(cmd: &Command) -> Value {
    match cmd {
        Command::Batch(v) => json!({ "op": "batch", "commands": v.iter().map(encode_inverse).collect::<Vec<_>>() }),
        other => command_to_json(other).unwrap_or_else(|_| {
            TOKENS.with(|t| {
                let mut t = t.borrow_mut();
                let token = t.next;
                t.next += 1;
                t.stored.push_back((token, other.clone()));
                if t.stored.len() > MAX_TOKENS {
                    t.stored.pop_front();
                }
                json!({ "op": "restore", "token": token })
            })
        }),
    }
}

/// `commands` as one `batch` command JSON.
fn batch_json(a: &Value) -> Result<Value, Value> {
    match a.get("commands") {
        Some(Value::Array(list)) if !list.is_empty() => Ok(json!({ "op": "batch", "commands": list })),
        _ => Err(fail("bad_command", "`commands` must be a non-empty array of command objects")),
    }
}

/// Applies the batch to a world: all or nothing.
fn apply_batch(world: &mut World, batch: &Value) -> Result<Applied, Value> {
    let resolve = |t: u64| TOKENS.with(|s| s.borrow().stored.iter().find(|(k, _)| *k == t).map(|(_, c)| c.clone()));
    let cmd = command_from_json(batch, &resolve).map_err(|e| error_json(&CommandErrorInfo::from_json_error(&e)))?;
    let mut result = world.apply(&cmd);
    if matches!(&result, Err(e) if e.code() == "wrong_type") {
        // JSON has one number type: `5` is an integer and a float field rejects it. Retry with floats.
        if let Some(Ok(a)) = widen_ints(&cmd).map(|w| world.apply(&w)) {
            result = Ok(a);
        }
    }
    result.map_err(|e| error_json(&CommandErrorInfo::from_command_error(&e)))
}

// ---------------------------------------------------------------------------------------------------------
// Offline

fn cannot_read(path: &Path, why: impl std::fmt::Display) -> Value {
    fail("cannot_read", format!("{}: {why}", path.display()))
}

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, Value> {
    file_tx::read_optional(path).map_err(|e| cannot_read(path, e))
}

fn parse_scene<'a>(path: &Path, bytes: &'a [u8]) -> Result<(&'a str, spark_scene::Loaded), Value> {
    let text = std::str::from_utf8(bytes).map_err(|e| cannot_read(path, e))?;
    let loaded = spark_scene::parse(text).map_err(|e| fail(e.code(), format!("{}: {e}", path.display())))?;
    Ok((text, loaded))
}

fn conflict(path: &Path, expected: Option<Revision>, current: Option<Revision>, batch: &Value) -> Value {
    let error = SaveError::Conflict { path: path.to_path_buf(), expected, current };
    json!({
        "ok": false,
        "code": crate::mcp::MCP_BAD_ARGS,
        "error": { "code": "changed_on_disk", "message": error.to_string(), "path": path.display().to_string(),
            "suggestions": [], "expected_revision": expected.map(|r| r.to_string()), "current_revision": current.map(|r| r.to_string()) },
        "rejected_commands": batch["commands"],
    })
}

fn scene_root(a: &Value, scene: &Path) -> PathBuf {
    match a.get("root").and_then(Value::as_str) {
        Some(r) if !r.is_empty() && !r.starts_with('-') => PathBuf::from(r),
        // The game the scene lies in (the folder with main.luau), like the engine and the editor; a scene outside of any
        // game uses its own folder.
        _ => {
            let folder = scene.parent().map(Path::to_path_buf).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from("."));
            let root = spark_project::find_root(&folder);
            if root.join("main.luau").is_file() {
                return root;
            }
            // A game without game.toml: main.luau a few folders up.
            let full = folder.canonicalize().unwrap_or_else(|_| folder.clone());
            full.ancestors().take(5).find(|d| d.join("main.luau").is_file()).map(Path::to_path_buf).unwrap_or(folder)
        }
    }
}

fn scene_read(a: &Value) -> Result<Value, String> {
    if let Some(path) = path_arg(a)? {
        let read = || {
            let bytes = read_bytes(&path)?.ok_or_else(|| cannot_read(&path, "file does not exist"))?;
            let (text, loaded) = parse_scene(&path, &bytes)?;
            Ok(json!({ "ok": true, "mode": "file", "path": path.display().to_string(), "nodes": loaded.file.nodes.len(),
                "revision": Revision::of(&bytes).to_string(), "text": text }))
        };
        return Ok(read().unwrap_or_else(|e| e));
    }
    live_read()
}

fn scene_apply(a: &Value) -> Result<Value, String> {
    let batch = match batch_json(a) {
        Ok(b) => b,
        Err(e) => return Ok(e),
    };
    let dry = a.get("dry_run").and_then(Value::as_bool) == Some(true);
    let Some(path) = path_arg(a)? else {
        // Nothing can be tried out in a running game without doing it: never apply what was asked to be a rehearsal.
        if dry {
            return Ok(fail("dry_run_not_supported", "dry_run works on a .scene file (give `path`); a live game cannot rehearse commands"));
        }
        if a.get("expected_revision").is_some() {
            return Ok(fail("bad_revision", "expected_revision applies only to scene files (give `path`)"));
        }
        return live_apply(&batch);
    };
    let expected = match a.get("expected_revision") {
        None => None,
        Some(value) => match value.as_str().and_then(|s| s.parse::<Revision>().ok()) {
            Some(r) => Some(r),
            None => return Ok(fail("bad_revision", "expected_revision must be the revision returned by scene_read or scene_apply")),
        },
    };
    let bytes = match read_bytes(&path) {
        Ok(r) => r,
        Err(e) => return Ok(e),
    };
    let before = bytes.as_deref().map(Revision::of);
    if expected.is_some() && before != expected {
        return Ok(conflict(&path, expected, before, &batch));
    }
    let Some(bytes) = bytes else { return Ok(cannot_read(&path, "file does not exist")) };
    let loaded = match parse_scene(&path, &bytes) {
        Ok((_, l)) => l,
        Err(e) => return Ok(e),
    };
    let root = scene_root(a, &path);
    let mut world = World::new();
    world.assets.root = root.clone();
    world.assets.confine = true;
    world.randomize_node_ids();
    let mut loader = FsLoader::new(&root, true);
    if let Err(e) = load_scene(&mut world, &loaded.file, &mut loader, true) {
        return Ok(fail("load_failed", format!("{}: {e}", path.display())));
    }
    let applied = match apply_batch(&mut world, &batch) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let saved = match save_scene_as(&mut world, &mut loader, &loaded.file.name, &loaded.file.comment) {
        Ok(s) => s,
        Err(e) => return Ok(fail("save_failed", e.to_string())),
    };
    let revision = if dry {
        before
    } else {
        if interrupted() {
            return Ok(fail("cancelled", "scene edit interrupted before writing"));
        }
        match file_tx::save(&path, before, saved.text.as_bytes()) {
            Ok(revision) => Some(revision),
            Err(SaveError::Conflict { expected, current, .. }) => return Ok(conflict(&path, expected, current, &batch)),
            Err(e) => return Ok(fail("cannot_write", e.to_string())),
        }
    };
    Ok(json!({
        "ok": true, "mode": "file", "path": path.display().to_string(), "written": !dry,
        "revision": revision.map(|r| r.to_string()), "warnings": saved.warnings,
        "changed": applied.changed.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
        "inverse": encode_inverse(&applied.inverse),
        "resolved": applied.resolved.as_ref().and_then(|c| command_to_json(c).ok()),
    }))
}

// ---------------------------------------------------------------------------------------------------------
// Live

struct Session {
    server: Option<Server>,
    link: Option<GameLink>,
    child: Option<Child>,
    token: String,
    addr: String,
    hello: Option<GameHello>,
    stats: Option<Stats>,
    paused: bool,
    script_error: Option<String>,
    next_request: u64,
}

/// A game started by `attach` never outlives its session (a paused one would stay frozen for good).
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child
            && c.try_wait().ok().flatten().is_none()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// The MCP server ends (the agent closed it): the attached game is asked to quit, then stopped.
pub fn end() {
    let _ = detach();
}

impl Session {
    /// Accepts the game when it connects and takes in what it sent. Returns the messages for the caller to look at.
    fn pump(&mut self) -> Vec<GameMessage> {
        if let Some(server) = &mut self.server {
            for ev in server.poll_game() {
                match ev {
                    ServerEvent::Connected(link, hello) => {
                        self.link = Some(link);
                        self.hello = Some(hello);
                    }
                    ServerEvent::Rejected(m) => eprintln!("spark mcp: {m}"),
                }
            }
            if self.link.is_some() {
                self.server = None;
            }
        }
        let msgs: Vec<GameMessage> = self.link.as_ref().map(|l| l.drain().collect()).unwrap_or_default();
        for m in &msgs {
            match m {
                GameMessage::Stats(s) => self.stats = Some(s.clone()),
                GameMessage::Paused { paused } => self.paused = *paused,
                GameMessage::ScriptError { message, node_id: None } => self.script_error = message.clone(),
                _ => {}
            }
        }
        msgs
    }

    fn connected(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.is_alive())
    }

    /// Pumps until `f` accepts a message or `timeout` passes.
    fn wait<T>(&mut self, timeout: Duration, mut f: impl FnMut(&GameMessage) -> Option<T>) -> Option<T> {
        let start = Instant::now();
        loop {
            if interrupted() {
                return None;
            }
            for m in self.pump() {
                if let Some(t) = f(&m) {
                    return Some(t);
                }
            }
            if start.elapsed() >= timeout || (self.link.is_some() && !self.connected()) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn describe(&self) -> Value {
        json!({
            "connected": self.connected(),
            "waiting_for_game": self.link.is_none(),
            "addr": self.addr,
            "protocol": self.hello.as_ref().map(|h| h.protocol),
            "engine": self.hello.as_ref().map(|h| h.engine.clone()),
            "pid": self.hello.as_ref().map(|h| h.pid),
            "gpu": self.hello.as_ref().map(|h| h.gpu.clone()),
            "paused": self.paused,
            "script_error": self.script_error,
            "stats": self.stats,
        })
    }
}

fn with_live<T>(f: impl FnOnce(&mut Session) -> Result<T, Value>) -> Result<T, Value> {
    SESSION.with(|s| {
        let mut s = s.borrow_mut();
        let Some(session) = s.as_mut() else {
            return Err(fail("not_attached", "no game is attached: call `attach` first (or pass `path` to work on a .scene file)"));
        };
        session.pump();
        if !session.connected() {
            return Err(fail("not_connected", "the game has not connected (yet) or has exited; call `detach`, then `attach`"));
        }
        f(session)
    })
}

fn live_read() -> Result<Value, String> {
    Ok(with_live(|s| {
        let link = s.link.as_ref().expect("connected");
        link.send(EditorCommand::WatchScene { interval_ms: Some(16) });
        let scene = s.wait(Duration::from_secs(5), |m| if let GameMessage::Scene(sc) = m { Some(sc.clone()) } else { None });
        if let Some(l) = &s.link {
            l.send(EditorCommand::WatchScene { interval_ms: None });
        }
        match scene {
            Some(sc) => Ok(json!({ "ok": true, "mode": "live", "scene": sc })),
            None => Err(fail("timeout", "the game did not send its scene within 5 s")),
        }
    })
    .unwrap_or_else(|e| e))
}

fn live_apply(batch: &Value) -> Result<Value, String> {
    Ok(with_live(|s| {
        if s.hello.as_ref().is_some_and(|h| h.protocol < 4) {
            return Err(fail("protocol_too_old", "the game speaks devtools protocol < 4 and cannot take commands"));
        }
        s.next_request += 1;
        let request = s.next_request;
        s.link.as_ref().expect("connected").send_reliable(EditorCommand::Command { request, json: batch.clone(), scene: None });
        let result = s.wait(Duration::from_secs(5), |m| match m {
            GameMessage::CommandResult(r) if r.request == request => Some(r.clone()),
            _ => None,
        });
        let Some(r) = result else { return Err(fail("timeout", "the game did not answer within 5 s")) };
        if let Some(e) = r.error {
            return Err(error_json(&e));
        }
        Ok(json!({ "ok": true, "mode": "live", "changed": r.changed, "inverse": r.inverse, "resolved": r.resolved }))
    })
    .unwrap_or_else(|e| e))
}

fn attach(a: &Value) -> Result<Value, String> {
    if SESSION.with(|s| s.borrow().is_some()) {
        return Ok(fail("already_attached", "a game is already attached: call `detach` first"));
    }
    let listen = a.get("listen").and_then(Value::as_bool) == Some(true);
    let game = path_arg(a)?;
    if game.is_none() && !listen {
        return Err("give `path` (the game folder to launch) or `listen: true`".into());
    }
    if let Some(game) = &game
        && !crate::mcp::is_game_path(game)
    {
        return Err(crate::mcp::coded(
            crate::mcp::MCP_NOT_FOUND,
            format!("no game at '{}': no main.luau there (pass the folder that contains main.luau)", game.display()),
        ));
    }
    let timeout = Duration::from_millis(a.get("timeout_ms").and_then(Value::as_u64).unwrap_or(30_000).clamp(100, 120_000));
    let server = Server::bind_local_authenticated().map_err(|e| crate::mcp::coded(crate::mcp::MCP_RUNTIME, format!("devtools: {e}")))?;
    let token = server.token().unwrap_or_default().to_string();
    let addr = server.addr().to_string();
    let mut child = None;
    if let (Some(game), false) = (&game, listen) {
        if interrupted() {
            return Ok(fail("cancelled", "attach interrupted before launch"));
        }
        let exe = std::env::current_exe()
            .map_err(|e| crate::mcp::coded(crate::mcp::MCP_RUNTIME, format!("cannot find the spark executable: {e}")))?;
        // The token goes through the environment (argv is visible to every process).
        let c = Proc::new(exe)
            .arg(game)
            .arg(spark_devtools::FLAG)
            .arg(&addr)
            .env(spark_devtools::TOKEN_ENV, &token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| crate::mcp::coded(crate::mcp::MCP_RUNTIME, format!("cannot start the game: {e}")))?;
        child = Some(c);
    }
    let mut session = Session {
        server: Some(server),
        link: None,
        child,
        token: token.clone(),
        addr: addr.clone(),
        hello: None,
        stats: None,
        paused: false,
        script_error: None,
        next_request: 0,
    };
    if listen {
        let out = json!({ "ok": true, "state": "waiting", "addr": addr, "token": token,
            "hint": "start the game with SPARK_DEVTOOLS_TOKEN=<token> spark <game> --devtools <addr>; other tools work once it connected" });
        SESSION.with(|s| *s.borrow_mut() = Some(session));
        return Ok(out);
    }
    let start = Instant::now();
    loop {
        if interrupted() {
            // Drop this provisional session (and its child); do not occupy the live slot.
            return Ok(fail("cancelled", "attach interrupted while waiting for the game"));
        }
        session.pump();
        if session.link.is_some() {
            break;
        }
        let exited = session.child.as_mut().and_then(|c| c.try_wait().ok().flatten());
        if exited.is_some() || start.elapsed() > timeout {
            let why = match exited {
                Some(st) => format!("the game exited before it connected ({st})"),
                None => format!("the game did not connect within {} ms", timeout.as_millis()),
            };
            if let Some(c) = &mut session.child {
                let _ = c.kill();
                let _ = c.wait();
            }
            return Ok(fail("attach_failed", format!("{why}. Run `spark check` on the game first; a window needs a GPU.")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut out = session.describe();
    out["ok"] = true.into();
    out["state"] = "connected".into();
    SESSION.with(|s| *s.borrow_mut() = Some(session));
    Ok(out)
}

fn game_control(a: &Value) -> Result<Value, String> {
    let action = a.get("action").and_then(Value::as_str).ok_or("missing argument: action")?.to_string();
    let frames = a.get("frames").and_then(Value::as_u64).unwrap_or(1).clamp(1, 100_000) as u32;
    let on = a.get("on").and_then(Value::as_bool).unwrap_or(true);
    Ok(with_live(|s| {
        let send = |s: &Session, c: EditorCommand| {
            s.link.as_ref().expect("connected").send(c);
        };
        match action.as_str() {
            "status" | "stats" => {}
            "pause" | "resume" => {
                let want = action == "pause";
                send(s, EditorCommand::Pause { paused: want });
                s.wait(Duration::from_secs(2), |m| matches!(m, GameMessage::Paused { paused } if *paused == want).then_some(()));
            }
            "step" => {
                // The answer comes when all the frames ran, not after the first stats message (a following scene_read
                // must not see an intermediate state).
                let start = s.wait(Duration::from_secs(2), |m| match m {
                    GameMessage::Stats(st) => Some(st.frame),
                    _ => None,
                });
                if interrupted() {
                    return Err(fail("cancelled", "step interrupted before sending the command"));
                }
                send(s, EditorCommand::Step { frames });
                s.wait(Duration::from_secs(2), |m| matches!(m, GameMessage::Paused { paused: true }).then_some(()));
                if let Some(start) = start {
                    let target = start + u64::from(frames);
                    let limit = Duration::from_secs(2) + Duration::from_millis(50) * frames.min(1200);
                    let done = s.wait(limit, |m| matches!(m, GameMessage::Stats(st) if st.frame >= target).then_some(()));
                    if done.is_none() {
                        return Err(fail("step_timeout", format!("the game did not reach frame {target} in {} s", limit.as_secs())));
                    }
                }
            }
            "reload" => send(s, EditorCommand::Reload),
            "overlay" => send(s, EditorCommand::Overlay { on }),
            other => {
                return Err(fail("bad_action", format!("unknown action '{other}' (status, pause, resume, step, reload, overlay, stats)")));
            }
        }
        // Let one stats message arrive so the answer is fresh.
        if matches!(action.as_str(), "stats" | "step" | "reload") {
            s.stats = None;
            s.wait(Duration::from_secs(2), |m| matches!(m, GameMessage::Stats(_)).then_some(()));
        }
        let mut out = s.describe();
        out["ok"] = true.into();
        Ok(out)
    })
    .unwrap_or_else(|e| e))
}

/// The picture the last call made, if any.
pub fn take_image() -> Option<Vec<u8>> {
    IMAGE.with(|i| i.borrow_mut().take())
}

fn game_screenshot() -> Result<Value, String> {
    Ok(with_live(|s| {
        if s.hello.as_ref().is_some_and(|h| h.protocol < 5) {
            return Err(fail("protocol_too_old", "the game speaks devtools protocol < 5 and cannot send screenshots"));
        }
        s.next_request += 1;
        let request = s.next_request;
        s.link.as_ref().expect("connected").send_reliable(EditorCommand::Screenshot { request });
        let shot = s.wait(Duration::from_secs(5), |m| match m {
            GameMessage::Screenshot { request: r, frame, width, height, png, error } if *r == request => {
                Some((*frame, *width, *height, png.clone(), error.clone()))
            }
            _ => None,
        });
        let Some((frame, width, height, png, error)) = shot else {
            return Err(fail("timeout", "the game drew no frame within 5 s (a minimized window draws nothing)"));
        };
        if let Some(e) = error {
            return Err(fail("screenshot_failed", e));
        }
        let Some(bytes) = spark_devtools::base64_decode(&png) else { return Err(fail("screenshot_failed", "bad picture data")) };
        IMAGE.with(|i| *i.borrow_mut() = Some(bytes));
        let pid = s.hello.as_ref().map(|h| h.pid);
        Ok(json!({ "ok": true, "mode": "live", "frame": frame, "width": width, "height": height, "pid": pid }))
    })
    .unwrap_or_else(|e| e))
}

fn detach() -> Result<Value, String> {
    let Some(mut s) = SESSION.with(|s| s.borrow_mut().take()) else { return Ok(json!({ "ok": true, "was_attached": false })) };
    if let Some(l) = &s.link {
        l.send(EditorCommand::Quit);
    }
    let mut exited = false;
    if let Some(c) = &mut s.child {
        let start = Instant::now();
        while !interrupted() && start.elapsed() < Duration::from_secs(3) {
            if c.try_wait().ok().flatten().is_some() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !exited {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    let _ = &s.token;
    Ok(json!({ "ok": true, "was_attached": true, "graceful": exited }))
}

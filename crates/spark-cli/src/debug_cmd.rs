//! `spark debug`: a Debug Adapter Protocol server, so VS Code, Neovim, Zed and others can debug a game.
//!
//! The adapter starts the game as its own process and talks to it over the devtools link, exactly like Spark Editor does
//! (`spark_devtools::debug`); this file only translates. The protocol runs over stdin and stdout, or with `--port N` over
//! TCP on this computer. There a client may leave the game running and come back.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use spark_devtools::debug::{
    Breakpoint, BreakpointState, DebugCommand, DebugMessage, DebugReply, DebugVariable, ErrorPause, MAIN_THREAD, StackFrame, StopReason,
};
use spark_devtools::{EditorCommand, GameLink, GameMessage, Server, ServerEvent};

use crate::util;

const USAGE: &str = "usage: spark debug [path/to/game] [--port N] [game flags, e.g. --headless --frames 600]\n\
     Debug Adapter Protocol server for VS Code and other editors: on stdin and stdout, or with --port on 127.0.0.1:N.\n\
     The game starts when the client has set its breakpoints. How to set an editor up: docs/DEBUGGING.md";

/// Largest message a client may send.
const MAX_MESSAGE: usize = 16 << 20;
/// How long the game may take from its start to the first message.
const START_LIMIT: Duration = Duration::from_secs(30);

enum In {
    Request(Value),
    /// A line the game printed; `true` = to stderr.
    Output(String, bool),
    Closed,
}

pub fn run(mut args: Vec<String>) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return util::EXIT_OK;
    }
    let port = match util::take_value(&mut args, "--port")
        .and_then(|p| p.map(|p| p.parse::<u16>().map_err(|_| format!("--port: expected 0 to 65535, got '{p}'"))).transpose())
    {
        Ok(port) => port,
        Err(e) => {
            eprintln!("spark debug: {e}\n{USAGE}");
            return util::EXIT_USAGE;
        }
    };
    let game = if args.first().is_some_and(|a| !a.starts_with("--")) { Some(PathBuf::from(args.remove(0))) } else { None };
    let mut adapter = Adapter::new(game, args);
    let Some(port) = port else {
        adapter.talk(std::io::stdin(), std::io::stdout());
        adapter.end_game();
        return util::EXIT_OK;
    };
    let listener = match std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("spark debug: cannot listen on 127.0.0.1:{port}: {e}");
            return util::EXIT_FAILED;
        }
    };
    let port = listener.local_addr().map_or(port, |a| a.port());
    // Read by scripts that wait for the server.
    eprintln!("spark debug: listening on 127.0.0.1:{port}");
    if let Err(e) = listener.set_nonblocking(true) {
        eprintln!("spark debug: {e}");
        return util::EXIT_FAILED;
    }
    loop {
        let Ok((stream, _)) = listener.accept() else {
            // A game that a client has left runs on: its messages and output still need somebody.
            adapter.poll_game();
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let _ = stream.set_nodelay(true);
        let Ok(reader) = stream.try_clone() else { continue };
        let closer = stream.try_clone();
        adapter.talk(reader, stream);
        // Ends the thread that still reads.
        if let Ok(s) = closer {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// One message with its `Content-Length` header.
fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        // A header is short: whatever sends more is not a debug client.
        if reader.by_ref().take(1024).read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse::<usize>().ok(),
            "content-type" => {}
            // A web page can make a browser send a request here. Its other headers give it away.
            _ => return None,
        }
    }
    let mut body = vec![0; length.filter(|n| *n <= MAX_MESSAGE)?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// A breakpoint of the client. `spec.line` is where the client put it.
struct Point {
    spec: Breakpoint,
    state: BreakpointState,
}

/// A request that waits for the game: its number there, its number and name here.
struct Waiting {
    request: u64,
    seq: i64,
    command: String,
    args: Value,
}

struct Game {
    child: Child,
    server: Server,
    link: Option<GameLink>,
    started: Instant,
    /// Attach was sent.
    attached: bool,
}

struct Adapter {
    path: Option<PathBuf>,
    args: Vec<String>,
    /// Folder of the game, canonical.
    root: PathBuf,
    game: Option<Game>,
    inbox: (Sender<In>, Receiver<In>),
    out: Box<dyn Write>,
    seq: i64,
    points: Vec<Point>,
    next_point: u32,
    errors: ErrorPause,
    stop_on_entry: bool,
    no_debug: bool,
    /// The client has a session with the game (launch or attach).
    in_session: bool,
    /// What `disconnect` does unless it says so.
    owns_game: bool,
    stopped: bool,
    /// The client asked for it: no `continued` event.
    resuming: bool,
    last_error: String,
    next_request: u64,
    waiting: Vec<Waiting>,
    done: bool,
}

impl Adapter {
    fn new(path: Option<PathBuf>, args: Vec<String>) -> Self {
        Self {
            path,
            args,
            root: PathBuf::new(),
            game: None,
            inbox: channel(),
            out: Box::new(std::io::sink()),
            seq: 0,
            points: Vec::new(),
            next_point: 0,
            errors: ErrorPause::Never,
            stop_on_entry: false,
            no_debug: false,
            in_session: false,
            owns_game: true,
            stopped: false,
            resuming: false,
            last_error: String::new(),
            next_request: 0,
            waiting: Vec::new(),
            done: false,
        }
    }

    /// Serves one client until it leaves.
    fn talk(&mut self, reader: impl Read + Send + 'static, writer: impl Write + 'static) {
        self.out = Box::new(writer);
        (self.done, self.in_session, self.seq) = (false, false, 0);
        self.waiting.clear();
        self.points.clear();
        // A new channel per client: a late message of the one before must not end this one.
        let (client, requests) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            while let Some(message) = read_message(&mut reader) {
                if client.send(In::Request(message)).is_err() {
                    return;
                }
            }
            let _ = client.send(In::Closed);
        });
        while !self.done {
            match requests.recv_timeout(Duration::from_millis(5)) {
                Ok(In::Request(message)) => self.request(&message),
                Ok(In::Output(..)) | Err(RecvTimeoutError::Timeout) => {}
                Ok(In::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    self.leave(self.owns_game);
                    break;
                }
            }
            self.poll_game();
        }
        self.out = Box::new(std::io::sink());
    }

    // ------------------------------------------------------------ to the client

    fn write(&mut self, mut message: Value) {
        self.seq += 1;
        message["seq"] = self.seq.into();
        let body = message.to_string();
        let sent = write!(self.out, "Content-Length: {}\r\n\r\n{body}", body.len()).and_then(|()| self.out.flush());
        if sent.is_err() {
            self.done = true;
        }
    }

    fn event(&mut self, event: &str, body: Value) {
        self.write(json!({ "type": "event", "event": event, "body": body }));
    }

    fn respond(&mut self, seq: i64, command: &str, result: Result<Value, String>) {
        let mut message = json!({ "type": "response", "request_seq": seq, "command": command, "success": result.is_ok() });
        match result {
            Ok(Value::Null) => {}
            Ok(body) => message["body"] = body,
            Err(text) => {
                message["message"] = text.clone().into();
                message["body"] = json!({ "error": { "id": 1, "format": text.replace('{', "(").replace('}', ")"), "showUser": true } });
            }
        }
        self.write(message);
    }

    fn output(&mut self, category: &str, text: &str) {
        self.event("output", json!({ "category": category, "output": format!("{text}\n") }));
    }

    // ------------------------------------------------------------ to the game

    fn send(&mut self, command: DebugCommand) -> Option<u64> {
        self.next_request += 1;
        let request = self.next_request;
        let link = self.game.as_ref()?.link.as_ref()?;
        link.send_reliable(EditorCommand::Debug { request, command }).then_some(request)
    }

    /// Passes a request on; the client gets its response when the game has answered.
    fn ask(&mut self, seq: i64, command: &str, args: &Value, ask: DebugCommand) {
        match self.send(ask) {
            Some(request) => self.waiting.push(Waiting { request, seq, command: command.to_string(), args: args.clone() }),
            None => self.respond(seq, command, Err("the game is not running".to_string())),
        }
    }

    fn breakpoints(&self) -> Vec<Breakpoint> {
        if self.no_debug { Vec::new() } else { self.points.iter().map(|p| p.spec.clone()).collect() }
    }

    fn attach_command(&self) -> DebugCommand {
        let errors = if self.no_debug { ErrorPause::Never } else { self.errors };
        DebugCommand::Attach { breakpoints: self.breakpoints(), errors, stop_on_entry: self.stop_on_entry && !self.no_debug }
    }

    // ------------------------------------------------------------ requests

    fn request(&mut self, message: &Value) {
        if message["type"] != "request" {
            return;
        }
        let seq = message["seq"].as_i64().unwrap_or(0);
        let command = message["command"].as_str().unwrap_or_default().to_string();
        let args = message.get("arguments").cloned().unwrap_or(Value::Null);
        let number = |name: &str| args[name].as_u64().unwrap_or(0);
        let ask = match command.as_str() {
            "initialize" => return self.respond(seq, &command, Ok(capabilities())),
            "launch" => {
                let result = self.launch(&args);
                return self.begun(seq, &command, result);
            }
            "attach" => {
                let result = self.attach();
                return self.begun(seq, &command, result);
            }
            "setBreakpoints" => return self.set_breakpoints(seq, &command, &args),
            "setExceptionBreakpoints" => {
                let filters: Vec<&str> = args["filters"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                self.errors = match () {
                    () if filters.contains(&"all") => ErrorPause::All,
                    () if filters.contains(&"uncaught") => ErrorPause::Uncaught,
                    () => ErrorPause::Never,
                };
                if self.game.as_ref().is_some_and(|g| g.attached) {
                    self.send(DebugCommand::SetErrorPause { errors: self.errors });
                }
                return self.respond(seq, &command, Ok(Value::Null));
            }
            "configurationDone" => {
                let result = if self.game.is_none() { self.start_game() } else { Ok(()) };
                let failed = result.clone().err();
                self.respond(seq, &command, result.map(|()| Value::Null));
                if let Some(text) = failed {
                    self.output("stderr", &format!("spark debug: {text}"));
                    self.event("terminated", json!({}));
                }
                return;
            }
            "disconnect" => {
                let end = args["terminateDebuggee"].as_bool().unwrap_or(self.owns_game);
                self.leave(end);
                self.respond(seq, &command, Ok(Value::Null));
                self.done = true;
                return;
            }
            "terminate" => {
                self.end_game();
                self.respond(seq, &command, Ok(Value::Null));
                return self.event("terminated", json!({}));
            }
            "exceptionInfo" => {
                let mode = if self.errors == ErrorPause::All { "always" } else { "unhandled" };
                let body = json!({ "exceptionId": "Script error", "description": self.last_error, "breakMode": mode });
                return self.respond(seq, &command, Ok(body));
            }
            "threads" if !self.game.as_ref().is_some_and(|g| g.attached) => {
                return self.respond(seq, &command, Ok(json!({ "threads": [{ "id": MAIN_THREAD, "name": "Game" }] })));
            }
            "threads" => DebugCommand::Threads,
            "stackTrace" => DebugCommand::Stack { thread: number("threadId") },
            "scopes" => DebugCommand::Scopes { frame: number("frameId") },
            "variables" => DebugCommand::Variables {
                reference: number("variablesReference"),
                start: usize::try_from(number("start")).unwrap_or(0),
                count: usize::try_from(number("count")).unwrap_or(0),
            },
            "evaluate" => DebugCommand::Evaluate {
                frame: args["frameId"].as_u64(),
                text: args["expression"].as_str().unwrap_or_default().to_string(),
                hover: args["context"] == "hover",
            },
            "setVariable" => DebugCommand::SetVariable {
                reference: number("variablesReference"),
                name: args["name"].as_str().unwrap_or_default().to_string(),
                value: args["value"].as_str().unwrap_or_default().to_string(),
            },
            "pause" => DebugCommand::Pause,
            "continue" => DebugCommand::Continue,
            "next" => DebugCommand::StepOver,
            "stepIn" => DebugCommand::StepInto,
            "stepOut" => DebugCommand::StepOut,
            _ => return self.respond(seq, &command, Err(format!("spark debug does not support '{command}'"))),
        };
        self.resuming |= matches!(command.as_str(), "continue" | "next" | "stepIn" | "stepOut");
        self.ask(seq, &command, &args, ask);
    }

    /// The answer to `launch` and `attach`; then the client may send its breakpoints.
    fn begun(&mut self, seq: i64, command: &str, result: Result<(), String>) {
        let ok = result.is_ok();
        self.respond(seq, command, result.map(|()| Value::Null));
        if ok {
            self.in_session = true;
            self.event("initialized", Value::Null);
        }
    }

    fn launch(&mut self, args: &Value) -> Result<(), String> {
        if self.game.is_some() {
            // The game of a client that left it running: "launch" means a new one.
            self.end_game();
        }
        if let Some(program) = args["program"].as_str().filter(|p| !p.is_empty()) {
            self.path = Some(PathBuf::from(program));
        }
        if let Some(list) = args["args"].as_array() {
            self.args = list.iter().filter_map(Value::as_str).map(str::to_string).collect();
        }
        self.stop_on_entry = args["stopOnEntry"].as_bool().unwrap_or(false);
        self.no_debug = args["noDebug"].as_bool().unwrap_or(false);
        self.owns_game = true;
        self.find_root()
    }

    /// To the game that an earlier client has left, or else to a new one.
    fn attach(&mut self) -> Result<(), String> {
        (self.stop_on_entry, self.no_debug) = (false, false);
        self.owns_game = self.game.is_none();
        self.find_root()
    }

    fn find_root(&mut self) -> Result<(), String> {
        let path = self.path.clone().unwrap_or_else(|| PathBuf::from("."));
        let main = if path.is_dir() { path.join("main.luau") } else { path };
        if !main.is_file() {
            return Err(format!("there is no game at {} (\"program\" is the folder with main.luau)", main.display()));
        }
        let main = main.canonicalize().map_err(|e| format!("{}: {e}", main.display()))?;
        self.root = main.parent().map(Path::to_path_buf).unwrap_or_default();
        self.path = Some(main);
        Ok(())
    }

    fn start_game(&mut self) -> Result<(), String> {
        let server = Server::bind_local_authenticated().map_err(|e| format!("cannot open a port for the game: {e}"))?;
        let exe = std::env::current_exe().map_err(|e| format!("cannot find the spark executable: {e}"))?;
        let path = self.path.clone().ok_or("nothing was launched")?;
        let mut child = Command::new(exe)
            .arg(util::plain_path(&path))
            .args(&self.args)
            .args([spark_devtools::FLAG, &server.addr().to_string(), spark_devtools::DEBUG_FLAG])
            .env(spark_devtools::TOKEN_ENV, server.token().unwrap_or_default())
            .current_dir(util::plain_path(&self.root))
            // The streams of this process belong to the client.
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start the game: {e}"))?;
        // What the last game printed at its end is not from this one.
        self.inbox = channel();
        fn forward(stream: Option<impl Read + Send + 'static>, errors: bool, to: Sender<In>) {
            let Some(stream) = stream else { return };
            std::thread::spawn(move || {
                for line in BufReader::new(stream).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
                    if to.send(In::Output(line, errors)).is_err() {
                        return;
                    }
                }
            });
        }
        forward(child.stdout.take(), false, self.inbox.0.clone());
        forward(child.stderr.take(), true, self.inbox.0.clone());
        self.game = Some(Game { child, server, link: None, started: Instant::now(), attached: false });
        self.stopped = false;
        Ok(())
    }

    fn set_breakpoints(&mut self, seq: i64, command: &str, args: &Value) {
        let path = args["source"]["path"].as_str().unwrap_or_default();
        let file = relative(&self.root, Path::new(path));
        let name = file.clone().unwrap_or_else(|| path.to_string());
        self.points.retain(|p| p.spec.file != name);
        for b in args["breakpoints"].as_array().into_iter().flatten() {
            self.next_point += 1;
            let text = |key: &str| b[key].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string);
            let spec = Breakpoint {
                id: self.next_point,
                file: name.clone(),
                line: b["line"].as_u64().and_then(|l| u32::try_from(l).ok()).unwrap_or(1),
                condition: text("condition"),
                hits: text("hitCondition"),
                log: text("logMessage"),
            };
            let why = if file.is_none() { "this file is not in the folder of the game" } else { "the game has not loaded this file yet" };
            self.points.push(Point { state: BreakpointState { id: spec.id, line: None, message: Some(why.to_string()) }, spec });
        }
        if self.game.as_ref().is_some_and(|g| g.attached) {
            let args = json!({ "file": name });
            let breakpoints = self.breakpoints();
            return self.ask(seq, command, &args, DebugCommand::SetBreakpoints { breakpoints });
        }
        let body = self.points_of(&name);
        self.respond(seq, command, Ok(body));
    }

    fn points_of(&self, file: &str) -> Value {
        json!({ "breakpoints": self.points.iter().filter(|p| p.spec.file == file).map(show_point).collect::<Vec<_>>() })
    }

    /// The client goes. `end`: and takes the game with it.
    fn leave(&mut self, end: bool) {
        if end {
            self.end_game();
        } else {
            self.send(DebugCommand::Detach);
            if let Some(game) = &mut self.game {
                game.attached = false;
            }
        }
        self.stopped = false;
        self.in_session = false;
    }

    fn end_game(&mut self) {
        let Some(mut game) = self.game.take() else { return };
        // Asked first, so that it can save; a game that is busy or paused in its own way is ended.
        let asked = game.link.as_ref().is_some_and(|link| link.send_reliable(EditorCommand::Quit));
        let limit = Instant::now() + Duration::from_secs(if asked { 3 } else { 0 });
        while matches!(game.child.try_wait(), Ok(None)) && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = game.child.kill();
        let _ = game.child.wait();
    }

    // ------------------------------------------------------------ from the game

    /// A line that the game printed.
    fn line(&mut self, line: &str, errors: bool) {
        if self.in_session {
            self.output(if errors { "stderr" } else { "stdout" }, line);
        } else {
            eprintln!("{line}");
        }
    }

    fn poll_game(&mut self) {
        while let Ok(In::Output(line, errors)) = self.inbox.1.try_recv() {
            self.line(&line, errors);
        }
        let Some(game) = &mut self.game else { return };
        let mut connected = false;
        if game.link.is_none() {
            for event in game.server.poll_game() {
                match event {
                    ServerEvent::Connected(link, hello) => {
                        if hello.protocol < 6 {
                            self.in_session = false;
                            eprintln!("spark debug: this game is too old to be debugged (protocol {})", hello.protocol);
                        }
                        game.link = Some(link);
                        connected = true;
                    }
                    ServerEvent::Rejected(why) => eprintln!("spark debug: {why}"),
                }
            }
        }
        if game.link.is_some() && !game.attached && self.in_session {
            game.attached = true;
            let attach = self.attach_command();
            self.send(attach);
        } else if connected && !self.in_session {
            // The client left while the game was starting: it must not wait for a debugger.
            self.send(DebugCommand::Detach);
        }
        let Some(game) = &mut self.game else { return };
        let messages: Vec<GameMessage> = game.link.as_ref().map(|l| l.drain().collect()).unwrap_or_default();
        let late = game.link.is_none() && game.started.elapsed() > START_LIMIT;
        let ended = game.child.try_wait().ok().flatten();
        for message in messages {
            if let GameMessage::Debug { message } = message {
                self.message(message);
            }
        }
        if late && ended.is_none() {
            self.output("stderr", "spark debug: the game did not answer");
            self.end_game();
            self.event("terminated", json!({}));
        } else if let Some(status) = ended {
            // Its last lines are still on the way through the pipes.
            std::thread::sleep(Duration::from_millis(50));
            while let Ok(In::Output(line, errors)) = self.inbox.1.try_recv() {
                self.line(&line, errors);
            }
            self.game = None;
            self.stopped = false;
            for w in std::mem::take(&mut self.waiting) {
                self.respond(w.seq, &w.command, Err("the game has ended".to_string()));
            }
            self.event("exited", json!({ "exitCode": status.code().unwrap_or(1) }));
            self.event("terminated", json!({}));
        }
    }

    fn message(&mut self, message: DebugMessage) {
        match message {
            DebugMessage::Stopped { reason, text, breakpoints, .. } => {
                (self.stopped, self.resuming) = (true, false);
                let (name, description) = match reason {
                    StopReason::Breakpoint => ("breakpoint", "Paused at a breakpoint"),
                    StopReason::Step => ("step", "Paused after a step"),
                    StopReason::Pause => ("pause", "Paused"),
                    StopReason::Entry => ("entry", "Paused at the first line"),
                    StopReason::Goto => ("goto", "Paused"),
                    StopReason::Error => ("exception", "Paused at a script error"),
                };
                if reason == StopReason::Error {
                    self.last_error = text.clone().unwrap_or_default();
                }
                let mut body = json!({
                    "reason": name, "description": description, "threadId": MAIN_THREAD, "allThreadsStopped": true,
                    "hitBreakpointIds": breakpoints,
                });
                if let Some(text) = text {
                    body["text"] = text.into();
                }
                self.event("stopped", body);
            }
            DebugMessage::Continued => {
                self.stopped = false;
                if !std::mem::take(&mut self.resuming) {
                    self.event("continued", json!({ "threadId": MAIN_THREAD, "allThreadsContinued": true }));
                }
            }
            DebugMessage::Breakpoints { states } => {
                let mut changed = Vec::new();
                for state in states {
                    if let Some(p) = self.points.iter_mut().find(|p| p.spec.id == state.id)
                        && p.state != state
                    {
                        p.state = state;
                        changed.push(show_point(p));
                    }
                }
                for breakpoint in changed {
                    self.event("breakpoint", json!({ "reason": "changed", "breakpoint": breakpoint }));
                }
            }
            DebugMessage::Log { text, file, line } => {
                let source = self.source(&file);
                self.event("output", json!({ "category": "console", "output": format!("{text}\n"), "source": source, "line": line }));
            }
            DebugMessage::Reply { request, reply } => {
                let Some(at) = self.waiting.iter().position(|w| w.request == request) else { return };
                let w = self.waiting.swap_remove(at);
                let body = self.reply(&w, reply);
                self.respond(w.seq, &w.command, body);
            }
        }
    }

    fn reply(&self, w: &Waiting, reply: DebugReply) -> Result<Value, String> {
        Ok(match reply {
            DebugReply::Error { text } => return Err(text),
            DebugReply::Done if w.command == "setBreakpoints" => self.points_of(w.args["file"].as_str().unwrap_or_default()),
            DebugReply::Done if w.command == "continue" => json!({ "allThreadsContinued": true }),
            DebugReply::Done => Value::Null,
            DebugReply::Threads { threads } => {
                let show = |t: &spark_devtools::debug::DebugThread| {
                    let name = if t.place.is_empty() { t.name.clone() } else { format!("{} (waits at {})", t.name, t.place) };
                    json!({ "id": t.id, "name": name })
                };
                json!({ "threads": threads.iter().map(show).collect::<Vec<_>>() })
            }
            DebugReply::Stack { frames } => {
                let start = usize::try_from(w.args["startFrame"].as_u64().unwrap_or(0)).unwrap_or(0);
                let levels = w.args["levels"].as_u64().filter(|n| *n > 0).and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
                let total = frames.len();
                let list: Vec<Value> = frames.iter().skip(start).take(levels).map(|f| self.show_frame(f)).collect();
                json!({ "stackFrames": list, "totalFrames": total })
            }
            DebugReply::Scopes { scopes } => {
                let show = |s: &spark_devtools::debug::DebugScope| {
                    let name = match s.kind.as_str() {
                        "locals" => "Locals",
                        "upvalues" => "Upvalues",
                        _ => "Globals",
                    };
                    let mut out = json!({ "name": name, "variablesReference": s.reference, "expensive": false });
                    if s.kind == "locals" {
                        out["presentationHint"] = "locals".into();
                    }
                    out
                };
                // An empty group is only noise, but the locals are always looked for.
                json!({ "scopes": scopes.iter().filter(|s| s.count > 0 || s.kind == "locals").map(show).collect::<Vec<_>>() })
            }
            DebugReply::Variables { variables, total } => {
                let start = usize::try_from(w.args["start"].as_u64().unwrap_or(0)).unwrap_or(0);
                let asked = w.args["count"].as_u64().unwrap_or(0);
                let mut list: Vec<Value> = variables.iter().map(show_variable).collect();
                let left = total.saturating_sub(start + variables.len());
                if asked == 0 && left > 0 {
                    list.push(json!({ "name": "...", "value": format!("{left} more"), "variablesReference": 0 }));
                }
                json!({ "variables": list })
            }
            DebugReply::Value { value } => {
                let mut out = show_variable(&value);
                if w.command == "evaluate" {
                    out["result"] = value.value.into();
                }
                out
            }
        })
    }

    fn source(&self, file: &str) -> Value {
        let path = self.root.join(file.replace('/', std::path::MAIN_SEPARATOR_STR));
        json!({ "name": file.rsplit('/').next().unwrap_or(file), "path": util::plain_path(&path) })
    }

    fn show_frame(&self, f: &StackFrame) -> Value {
        let name = if f.coroutine.is_empty() { f.name.clone() } else { format!("{} [{}]", f.name, f.coroutine) };
        json!({ "id": f.id, "name": name, "line": f.line, "column": 1, "source": self.source(&f.file) })
    }
}

/// Path inside of the game folder with `/`.
fn relative(root: &Path, path: &Path) -> Option<String> {
    let full = path.canonicalize().ok()?;
    let inside = full.strip_prefix(root).ok()?;
    Some(inside.to_string_lossy().replace('\\', "/"))
}

fn show_point(p: &Point) -> Value {
    let mut out = json!({ "id": p.spec.id, "verified": p.state.line.is_some(), "line": p.state.line.unwrap_or(p.spec.line) });
    if let Some(why) = &p.state.message {
        out["message"] = why.clone().into();
    }
    out
}

fn show_variable(v: &DebugVariable) -> Value {
    let mut out = json!({ "name": v.name, "value": v.value, "type": v.kind, "variablesReference": v.reference });
    if let Some(n) = v.count.filter(|_| v.kind == "table") {
        out["indexedVariables"] = n.into();
    }
    if !v.writable {
        out["presentationHint"] = json!({ "attributes": ["readOnly"] });
    }
    out
}

fn capabilities() -> Value {
    json!({
        "supportsConfigurationDoneRequest": true,
        "supportsConditionalBreakpoints": true,
        "supportsHitConditionalBreakpoints": true,
        "supportsLogPoints": true,
        "supportsEvaluateForHovers": true,
        "supportsSetVariable": true,
        "supportsExceptionInfoRequest": true,
        "supportsTerminateRequest": true,
        "supportTerminateDebuggee": true,
        "supportsDelayedStackTraceLoading": true,
        "exceptionBreakpointFilters": [
            { "filter": "uncaught", "label": "Uncaught script errors", "default": true },
            { "filter": "all", "label": "All script errors", "description": "Also the ones that a pcall handles", "default": false },
        ],
    })
}

//! Controlled messages and a loopback-only HTTP fixture: no external provider or editor writes.
use super::*;
use crate::ai::{Setup, claude::Transport};
use serde_json::json;
use std::sync::{atomic::AtomicBool, mpsc};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(3);

enum Step {
    Progress(usize, &'static str),
    Finish(Value),
}

struct Paused {
    steps: mpsc::Receiver<Step>,
    calls: mpsc::Sender<Value>,
}

impl Transport for Paused {
    fn send(&mut self, body: &Value, stop: &AtomicBool) -> Result<Value, String> {
        self.send_with_progress(body, stop, &mut |_, _| {})
    }

    fn send_with_progress(&mut self, body: &Value, _: &AtomicBool, update: &mut dyn FnMut(usize, &str)) -> Result<Value, String> {
        self.calls.send(body.clone()).unwrap();
        loop {
            match self.steps.recv_timeout(LIMIT).unwrap() {
                Step::Progress(attempt, text) => update(attempt, text),
                Step::Finish(answer) => return Ok(answer),
            }
        }
    }
}

fn start() -> (AssistantPanel, mpsc::Sender<Step>, mpsc::Receiver<Value>) {
    let (steps, pending) = mpsc::channel();
    let (calls, requests) = mpsc::channel();
    let mut panel = AssistantPanel::default();
    panel.suggest("Что здесь?".into());
    panel.attach(context::Anchor { label: "door".into(), draft: "src/door.luau:4".into(), source: Some("src/door.luau".into()) });
    panel.agent = Some(Agent::start(Box::new(Paused { steps: pending, calls })));
    let config = Setup {
        scope: panel.scope,
        model: "fixture".into(),
        effort: String::new(),
        system: String::new(),
        spark: None,
        root: PathBuf::new(),
    };
    let text = panel.payload();
    assert!(panel.agent.as_ref().unwrap().send(text.clone(), config));
    panel.started(text, None);
    assert_eq!(requests.recv_timeout(LIMIT).unwrap()["messages"][0]["content"], "Что здесь?\n\nsrc/door.luau:4");
    (panel, steps, requests)
}

fn next(panel: &AssistantPanel) -> Event {
    panel.agent.as_ref().unwrap().events.recv_timeout(LIMIT).unwrap()
}

fn consume(panel: &mut AssistantPanel, ctx: &egui::Context) {
    let event = next(panel);
    panel.event(ctx, event);
}

#[test]
fn first_text_follows_a_retry_and_two_reads_without_duplicating_the_final_answer() {
    let (mut panel, steps, calls) = start();
    let ctx = egui::Context::default();
    assert_eq!(panel.status(), t("ai.preparing"));
    steps.send(Step::Progress(1, "")).unwrap();
    consume(&mut panel, &ctx);
    assert_eq!(panel.status(), t("ai.waiting"));
    steps.send(Step::Progress(2, "")).unwrap();
    consume(&mut panel, &ctx);
    assert_eq!(panel.status(), tf("ai.retrying", &[("n", &2)]));
    steps
        .send(Step::Finish(json!({"stop_reason":"tool_use","content":[
            {"type":"tool_use","name":"read_file","id":"a","input":{"path":"src/door.luau"}},
            {"type":"tool_use","name":"scene_read","id":"b","input":{}}
        ]})))
        .unwrap();
    for tool in ["read_file", "scene_read"] {
        consume(&mut panel, &ctx);
        assert_eq!(panel.status(), activity::stage(tool));
        let Event::Editor { name, reply, .. } = next(&panel) else { panic!("expected editor call") };
        assert_eq!(name, tool);
        reply.send(ToolOutput::ok("ok")).unwrap();
        consume(&mut panel, &ctx);
    }
    assert_eq!(calls.recv_timeout(LIMIT).unwrap()["messages"][2]["content"].as_array().unwrap().len(), 2);
    for chunk in ["Гото", "во"] {
        steps.send(Step::Progress(1, chunk)).unwrap();
        consume(&mut panel, &ctx);
        assert_eq!(panel.status(), t("ai.receiving"));
    }
    assert!(matches!(panel.items.last(),Some(Item::Text(text)) if text=="Готово"));
    steps.send(Step::Finish(json!({"stop_reason":"end_turn","content":[{"type":"text","text":"Готово!"}]}))).unwrap();
    consume(&mut panel, &ctx);
    consume(&mut panel, &ctx);
    assert!(!panel.is_busy());
    assert!(matches!(panel.items.as_slice(), [Item::User(_),Item::Tool{..},Item::Tool{..},Item::Text(text)] if text=="Готово!"));
    assert!(calls.try_recv().is_err());
}

#[test]
fn stop_keeps_the_received_prefix_and_retry_restores_references_only_into_an_empty_draft() {
    let (mut panel, steps, calls) = start();
    let ctx = egui::Context::default();
    steps.send(Step::Progress(1, "Получено")).unwrap();
    consume(&mut panel, &ctx);
    panel.suggest("Следующий вопрос".into());
    panel.stop();
    panel.event(&ctx, Event::Text("Already queued".into()));
    steps.send(Step::Progress(1, "Too late")).unwrap();
    steps.send(Step::Finish(json!({"stop_reason":"end_turn","content":[{"type":"text","text":"Too late"}]}))).unwrap();
    consume(&mut panel, &ctx);
    assert!(!panel.is_busy());
    assert!(matches!(panel.items.as_slice(),[Item::User(_),Item::Text(text)] if text=="Получено"));
    panel.restore_request();
    assert_eq!(panel.payload(), "Следующий вопрос");
    panel.input.clear();
    panel.restore_request();
    assert_eq!(panel.payload(), "Что здесь?\n\nsrc/door.luau:4");
    assert_eq!(panel.attachments.len(), 1);
    panel.change_scope(Scope::Chat);
    assert_eq!(panel.payload(), "Что здесь?");
    assert!(calls.try_recv().is_err(), "Retry prepares a draft, never a request");
}

#[test]
fn leaving_a_stopped_read_disconnects_its_worker_and_preserves_unsent_text() {
    let (mut panel, steps, calls) = start();
    panel.suggest("Дальше".into());
    let previous = panel.generation;
    panel.stop();
    panel.new_chat();
    assert_ne!(panel.generation, previous);
    assert!(!panel.is_busy() && panel.agent.is_none());
    steps.send(Step::Progress(1, "late")).unwrap();
    steps
        .send(Step::Finish(json!({"stop_reason":"tool_use","content":[{"type":"tool_use","id":"x","name":"scene_read","input":{}}]})))
        .unwrap();
    assert_eq!(calls.recv_timeout(LIMIT), Err(mpsc::RecvTimeoutError::Disconnected));
    assert!(panel.items.is_empty() && panel.retry_draft.is_none());
    assert_eq!(panel.payload(), "Дальше");
}

#[test]
fn http_stream_displays_text_before_eof_and_stops_before_a_late_tool_or_reply() {
    use crate::ai::openai::OpenAiHttp;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Instant;

    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = server.local_addr().unwrap().port();
    server.set_nonblocking(true).unwrap();
    let accept = || {
        let deadline = Instant::now() + LIMIT;
        let mut socket = loop {
            match server.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => std::thread::yield_now(),
                Err(e) => panic!("missing loopback request: {e}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        let mut reader = BufReader::new(&socket);
        let mut length = None;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line.trim().is_empty() {
                break;
            }
            if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = Some(size.trim().parse::<usize>().unwrap());
            }
        }
        let mut bytes = vec![0; length.unwrap()];
        reader.read_exact(&mut bytes).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["stream"], true);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n: ready\r\n\r\n")
            .unwrap();
        (socket, body)
    };
    let send = |socket: &mut TcpStream, delta: Value, finish: Option<&str>| {
        let event = json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        write!(socket, "data: {event}\r\n\r\n").unwrap();
        if finish.is_some() {
            socket.write_all(b"data: [DONE]\r\n\r\n").unwrap();
        }
    };
    let ctx = egui::Context::default();
    let mut panel = AssistantPanel::default();
    panel.suggest("Что здесь?".into());
    panel.change_scope(Scope::Read);
    let submit = |panel: &mut AssistantPanel| {
        let config = Setup {
            scope: panel.scope,
            model: "fixture".into(),
            effort: String::new(),
            system: String::new(),
            spark: None,
            root: PathBuf::new(),
        };
        let text = panel.payload();
        let agent = Agent::start(Box::new(OpenAiHttp::loopback(port)));
        assert!(agent.send(text.clone(), config));
        panel.agent = Some(agent);
        panel.started(text, None);
        consume(panel, &ctx);
        assert_eq!(panel.status(), t("ai.waiting"));
    };
    submit(&mut panel);
    let (mut first, _) = accept();
    send(
        &mut first,
        json!({"tool_calls":[
            {"index":0,"id":"a","function":{"name":"read_file","arguments":"{\"path\":\"src/"}},
            {"index":1,"id":"b","function":{"name":"scene_read","arguments":"{"}}
        ]}),
        None,
    );
    send(
        &mut first,
        json!({"tool_calls":[
            {"index":1,"function":{"arguments":"}"}},
            {"index":0,"function":{"arguments":"дверь.luau\"}"}}
        ]}),
        Some("tool_calls"),
    );
    drop(first);
    for expected in ["read_file", "scene_read"] {
        consume(&mut panel, &ctx);
        let Event::Editor { name, input, reply } = next(&panel) else { panic!("expected a completed read") };
        assert_eq!(name, expected);
        if name == "read_file" {
            assert_eq!(input["path"], "src/дверь.luau");
        }
        reply.send(ToolOutput::ok("ok")).unwrap();
        consume(&mut panel, &ctx);
    }
    consume(&mut panel, &ctx);
    let (mut second, body) = accept();
    assert_eq!(body["messages"][3]["tool_call_id"], "a");
    assert_eq!(body["messages"][4]["tool_call_id"], "b");
    send(&mut second, json!({"content":"Получено"}), None);
    consume(&mut panel, &ctx);
    assert!(matches!(panel.items.last(),Some(Item::Text(text)) if text=="Получено"));
    panel.stop();
    send(&mut second, json!({"content":" поздно"}), Some("stop"));
    drop(second);
    consume(&mut panel, &ctx);
    assert!(!panel.is_busy());
    assert!(matches!(panel.items.last(),Some(Item::Text(text)) if text=="Получено"));
    panel.restore_request();
    assert_eq!(panel.payload(), "Что здесь?");
    panel.new_chat();
    panel.change_scope(Scope::Chat);
    submit(&mut panel);
    let (mut fresh, body) = accept();
    assert!(body.get("tools").is_none(), "plain chat must not advertise project tools");
    assert_eq!(body["messages"].as_array().unwrap().len(), 2, "old tool results must not follow the retry");
    send(&mut fresh, json!({"content":"Готово"}), Some("stop"));
    drop(fresh);
    for _ in 0..3 {
        consume(&mut panel, &ctx);
    }
    assert!(matches!(panel.items.as_slice(),[Item::User(_),Item::Text(text)] if text=="Готово"));
    assert!(!panel.is_busy());
}

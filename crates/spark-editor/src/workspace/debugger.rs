//! The script debugger of the editor: breakpoints of the project, the paused script with its call stack and values, and
//! the panel that shows them.
//!
//! One model serves both ways of playing. The game inside the editor and the separate process speak the same messages
//! (`spark_devtools::debug`); the workspace carries them, see [`super::debugging`].

mod panel;

pub(super) use panel::paint_mark;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use eframe::egui;
use spark_devtools::debug::{
    Breakpoint, DebugCommand, DebugMessage, DebugReply, DebugScope, DebugThread, DebugVariable, ErrorPause, StackFrame, StopReason,
};

use super::documents::Documents;
use crate::i18n::t;
use crate::project_state::{DebuggerState, SavedBreakpoint};

/// A breakpoint of the project.
struct Point {
    id: u32,
    /// Relative to the project, with `/`.
    file: String,
    /// From 1, in the text of the editor.
    line: u32,
    /// The same line in the saved file: that is what the game runs.
    saved: u32,
    enabled: bool,
    condition: String,
    hits: String,
    log: String,
    /// Why the running game cannot stop here.
    problem: Option<String>,
}

impl Point {
    fn plain(&self) -> bool {
        self.condition.is_empty() && self.hits.is_empty() && self.log.is_empty()
    }

    /// Text of the lists and tooltips.
    fn details(&self) -> String {
        let mut parts = Vec::new();
        for (label, text) in [("debugger.when", &self.condition), ("debugger.hits", &self.hits), ("debugger.log", &self.log)] {
            if !text.is_empty() {
                parts.push(format!("{}: {text}", t(label)));
            }
        }
        parts.join(" · ")
    }
}

/// How the gutter shows a line.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Stop,
    Condition,
    Log,
    Off,
    /// The game runs and cannot stop here.
    Lost,
}

/// The game that is debugged: a new number means a new game that knows nothing yet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Run {
    pub id: u64,
    /// It holds its first line until the breakpoints have arrived.
    pub waits: bool,
}

/// What the answer to a request is for.
enum Asked {
    Nothing,
    Threads,
    Stack(u64),
    Scopes(u64),
    Children(u64),
    Watch(String),
    Input(String),
    Hover(String),
    Changed,
}

type Shown = Result<DebugVariable, String>;

struct Pause {
    reason: StopReason,
    text: Option<String>,
    frames: Vec<StackFrame>,
    /// Id of the frame whose values are shown.
    frame: Option<u64>,
    scopes: HashMap<u64, Vec<DebugScope>>,
    /// By reference. `None` = asked for.
    children: HashMap<u64, Option<Rc<Page>>>,
    threads: Option<Vec<DebugThread>>,
    stacks: HashMap<u64, Vec<StackFrame>>,
    watches: HashMap<String, Shown>,
    hover: Option<(String, Option<Shown>)>,
}

#[derive(Default)]
struct Page {
    variables: Vec<DebugVariable>,
    total: usize,
    error: Option<String>,
}

/// A value that is being typed.
struct Editing {
    reference: u64,
    name: String,
    text: String,
    focus: bool,
}

/// The window with the settings of one breakpoint.
struct Form {
    id: u32,
    condition: String,
    hits: String,
    log: String,
}

/// What the workspace has to do.
pub(super) enum DebugEvent {
    /// Paused here: bring the line on the screen.
    Paused(Option<(String, u32)>),
    /// The game runs on, and not only for one step.
    Resumed,
    Problem(String),
}

#[derive(Default)]
pub(super) struct ScriptDebugger {
    points: Vec<Point>,
    next_id: u32,
    errors: ErrorPause,
    watches: Vec<String>,
    /// The text each file with breakpoints had when their lines were right.
    seen: HashMap<String, String>,
    run: Option<Run>,
    attached: bool,
    /// This game got its breakpoints once and does not wait any more.
    served: bool,
    sent: Vec<Breakpoint>,
    sent_errors: ErrorPause,
    out: Vec<(u64, DebugCommand)>,
    requests: u64,
    asked: HashMap<u64, Asked>,
    pause: Option<Pause>,
    /// A step or "pause" is under way.
    stepping: bool,
    events: Vec<DebugEvent>,
    /// Open branches of the trees, by path: they stay open from step to step.
    open: HashSet<String>,
    editing: Option<Editing>,
    form: Option<Form>,
    new_watch: String,
    input: String,
    /// Entered expressions with their results, newest last.
    results: Vec<(String, Option<Shown>)>,
    recall: usize,
    /// Steps of a picture for the docs that wait for a pause.
    shot: VecDeque<String>,
    shot_run: bool,
}

/// Children asked for at once.
const PAGE: usize = 200;
/// Results of the input line that are kept.
const RESULTS: usize = 50;

fn some(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn same_file(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// Where line `line` of `old` is in `new`. The change is taken as one replaced range.
fn moved(old: &str, new: &str, line: u32) -> u32 {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let rest = a.len().min(b.len()) - same;
    let tail = a.iter().rev().zip(b.iter().rev()).take(rest).take_while(|(x, y)| x == y).count();
    let (old_end, new_end) = (a.len() - tail, b.len() - tail);
    let mut start = 0;
    for _ in 1..line {
        match a[start..].iter().position(|c| *c == b'\n') {
            Some(at) => start += at + 1,
            None => break,
        }
    }
    let count = |text: &[u8]| text.iter().filter(|c| **c == b'\n').count() as u32;
    if start < same || (start == same && old_end > start && !a[start..old_end].contains(&b'\n')) {
        // Before the change, or the change is inside of this line.
        line
    } else if start >= old_end {
        line + count(&b[same..new_end]) - count(&a[same..old_end])
    } else {
        // The line itself was replaced: the breakpoint stays at the place.
        1 + count(&b[..same]) + (line - 1 - count(&a[..same])).min(count(&b[same..new_end]))
    }
}

/// The name with its owners under the pointer: `self.speed` for a pointer on `speed` in `self.speed.x`.
pub(super) fn expression_at(line: &str, column: usize) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !chars.get(column).is_some_and(|c| word(*c)) {
        return None;
    }
    let mut start = column;
    while start > 0 && (word(chars[start - 1]) || chars[start - 1] == '.') {
        start -= 1;
    }
    let mut end = column;
    while end < chars.len() && word(chars[end]) {
        end += 1;
    }
    let text: String = chars[start..end].iter().collect();
    // `f().x` and `list[i].x` start in the middle of an expression.
    let cut = start > 0 && matches!(chars[start - 1], ':' | ')' | ']');
    let bad = cut || text.starts_with(|c: char| c == '.' || c.is_ascii_digit()) || text.contains("..");
    let keyword = matches!(
        text.as_str(),
        "and"
            | "break"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "false"
            | "for"
            | "function"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
            | "continue"
    );
    (!bad && !keyword).then_some(text)
}

impl ScriptDebugger {
    pub(super) fn new(state: &DebuggerState) -> Self {
        let mut out = Self {
            watches: state.watches.clone(),
            errors: match state.pause_on_error.as_str() {
                "uncaught" => ErrorPause::Uncaught,
                "all" => ErrorPause::All,
                _ => ErrorPause::Never,
            },
            open: HashSet::from(["locals".to_owned()]),
            ..Default::default()
        };
        for p in &state.breakpoints {
            let id = out.add(&p.file, p.line.max(1));
            if let Some(point) = out.points.iter_mut().find(|q| q.id == id) {
                point.enabled = p.enabled;
                point.condition.clone_from(&p.condition);
                point.hits.clone_from(&p.hits);
                point.log.clone_from(&p.log);
            }
        }
        out
    }

    /// For the state of the project.
    pub(super) fn state(&self) -> DebuggerState {
        DebuggerState {
            breakpoints: self
                .points
                .iter()
                .map(|p| SavedBreakpoint {
                    file: p.file.clone(),
                    line: p.line,
                    enabled: p.enabled,
                    condition: p.condition.clone(),
                    hits: p.hits.clone(),
                    log: p.log.clone(),
                })
                .collect(),
            watches: self.watches.clone(),
            pause_on_error: match self.errors {
                ErrorPause::Never => "",
                ErrorPause::Uncaught => "uncaught",
                ErrorPause::All => "all",
            }
            .to_owned(),
        }
    }

    // ------------------------------------------------------------ breakpoints

    fn add(&mut self, file: &str, line: u32) -> u32 {
        self.next_id += 1;
        self.points.push(Point {
            id: self.next_id,
            file: file.to_owned(),
            line,
            saved: line,
            enabled: true,
            condition: String::new(),
            hits: String::new(),
            log: String::new(),
            problem: None,
        });
        self.points.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        self.next_id
    }

    fn at(&self, file: &str, line: u32) -> Option<&Point> {
        self.points.iter().find(|p| p.line == line && same_file(&p.file, file))
    }

    /// The name of a script in the messages, `None` for other files.
    pub(super) fn file_of(root: &Path, path: &Path) -> Option<String> {
        let luau = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("luau") || e.eq_ignore_ascii_case("lua"));
        let relative = path.strip_prefix(root).ok().filter(|_| luau)?;
        Some(relative.to_string_lossy().replace('\\', "/"))
    }

    pub(super) fn toggle(&mut self, file: &str, line: u32) {
        match self.at(file, line).map(|p| p.id) {
            Some(id) => self.points.retain(|p| p.id != id),
            None => {
                self.add(file, line);
            }
        }
    }

    pub(super) fn mark(&self, file: &str, line: u32) -> Option<(Mark, String)> {
        let p = self.at(file, line)?;
        let mark = if !p.enabled {
            Mark::Off
        } else if p.problem.is_some() && self.attached {
            Mark::Lost
        } else if !p.log.is_empty() {
            Mark::Log
        } else if p.plain() {
            Mark::Stop
        } else {
            Mark::Condition
        };
        let mut hint = match mark {
            Mark::Off => t("debugger.off").to_owned(),
            Mark::Log => t("debugger.log_point").to_owned(),
            _ => t("debugger.breakpoint").to_owned(),
        };
        let details = p.details();
        for line in [details.as_str(), p.problem.as_deref().filter(|_| mark == Mark::Lost).unwrap_or_default()] {
            if !line.is_empty() {
                hint.push('\n');
                hint.push_str(line);
            }
        }
        Some((mark, hint))
    }

    /// The menu of a line in the gutter.
    pub(super) fn line_menu(&mut self, ui: &mut egui::Ui, file: &str, line: u32) {
        let found = self.at(file, line).map(|p| (p.id, p.enabled));
        let mut chosen = false;
        match found {
            Some((id, enabled)) => {
                chosen |= entry(ui, t("debugger.remove"), || self.points.retain(|p| p.id != id));
                chosen |= entry(ui, if enabled { t("debugger.disable") } else { t("debugger.enable") }, || {
                    if let Some(p) = self.points.iter_mut().find(|p| p.id == id) {
                        p.enabled = !enabled;
                    }
                });
                chosen |= entry(ui, t("debugger.edit"), || self.edit(id));
            }
            None => {
                chosen |= entry(ui, t("debugger.add"), || self.toggle(file, line));
                chosen |= entry(ui, t("debugger.add_condition"), || {
                    let id = self.add(file, line);
                    self.edit(id);
                });
            }
        }
        if self.pause.is_some() {
            ui.separator();
            chosen |= entry(ui, t("debugger.run_to"), || self.run_to(file, line));
        }
        if chosen {
            ui.close();
        }
    }

    fn edit(&mut self, id: u32) {
        if let Some(p) = self.points.iter().find(|p| p.id == id) {
            self.form = Some(Form { id, condition: p.condition.clone(), hits: p.hits.clone(), log: p.log.clone() });
        }
    }

    pub(super) fn renamed(&mut self, root: &Path, from: &Path, to: &Path) {
        let relative = |p: &Path| p.strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/"));
        let (Ok(from), Ok(to)) = (relative(from), relative(to)) else { return };
        for p in &mut self.points {
            if same_file(&p.file, &from) {
                p.file.clone_from(&to);
            } else if let Some(rest) = p.file.strip_prefix(&from).filter(|rest| rest.starts_with('/')) {
                p.file = format!("{to}{rest}");
            }
        }
        self.seen.clear();
    }

    /// The breakpoints follow the edits of the open files.
    pub(super) fn follow(&mut self, root: &Path, docs: &Documents) {
        if self.points.is_empty() {
            self.seen.clear();
            return;
        }
        let mut shown = HashSet::new();
        for doc in docs.iter() {
            let Some(file) = Self::file_of(root, &doc.path) else { continue };
            if !self.points.iter().any(|p| same_file(&p.file, &file)) {
                continue;
            }
            let old = self.seen.get(&file).map(String::as_str);
            let changed = old.is_some_and(|old| old != doc.text);
            let dirty = doc.is_dirty();
            for p in self.points.iter_mut().filter(|p| same_file(&p.file, &file)) {
                if let Some(old) = old.filter(|_| changed) {
                    p.line = moved(old, &doc.text, p.line);
                }
                if !dirty {
                    p.saved = p.line;
                }
            }
            if changed || old.is_none() {
                self.seen.insert(file.clone(), doc.text.clone());
                self.merge();
            }
            shown.insert(file);
        }
        self.seen.retain(|file, _| shown.contains(file));
    }

    /// Two breakpoints that ended up on one line become one.
    fn merge(&mut self) {
        let mut taken = HashSet::new();
        self.points.retain(|p| taken.insert((p.file.clone(), p.line)));
    }

    fn list(&self) -> Vec<Breakpoint> {
        self.points
            .iter()
            .filter(|p| p.enabled)
            .map(|p| Breakpoint {
                id: p.id,
                file: p.file.clone(),
                line: p.saved,
                condition: some(&p.condition),
                hits: some(&p.hits),
                log: some(&p.log),
            })
            .collect()
    }

    // ------------------------------------------------------------ the running game

    /// A game that starts now needs a debugger.
    pub(super) fn wanted(&self) -> bool {
        self.errors != ErrorPause::Never || self.points.iter().any(|p| p.enabled)
    }

    pub(super) fn attached(&self) -> bool {
        self.attached
    }

    pub(super) fn paused(&self) -> bool {
        self.pause.is_some()
    }

    pub(super) fn running(&self) -> bool {
        self.run.is_some()
    }

    pub(super) fn stepping(&self) -> bool {
        self.stepping
    }

    /// Waits for an answer of the game.
    pub(super) fn waiting(&self) -> bool {
        !self.asked.is_empty()
    }

    /// The line the paused script is at (`true`), or the one of the frame that is looked at.
    pub(super) fn line_in(&self, file: &str) -> Vec<(u32, bool)> {
        let Some(pause) = &self.pause else { return Vec::new() };
        let mut out = Vec::new();
        for (i, f) in pause.frames.iter().enumerate() {
            if same_file(&f.file, file) && (i == 0 || pause.frame == Some(f.id)) {
                out.push((f.line, i == 0));
            }
        }
        out
    }

    fn request(&mut self, command: DebugCommand, asked: Asked) {
        self.requests += 1;
        if !matches!(asked, Asked::Nothing) {
            self.asked.insert(self.requests, asked);
        }
        self.out.push((self.requests, command));
    }

    fn forget_run(&mut self) {
        (self.attached, self.served) = (false, false);
        self.pause = None;
        self.stepping = false;
        self.asked.clear();
        self.out.clear();
        self.editing = None;
        for p in &mut self.points {
            p.problem = None;
        }
    }

    /// Attaches to the game when there is something to stop at, and lets go of it when there is not: a game without
    /// a debugger runs at full speed.
    pub(super) fn sync(&mut self, run: Option<Run>) {
        if self.run.map(|r| r.id) != run.map(|r| r.id) {
            self.forget_run();
            self.run = run;
        }
        let Some(run) = run else { return };
        let list = self.list();
        if !self.attached {
            if self.wanted() || run.waits && !self.served || self.stepping {
                let attach = DebugCommand::Attach { breakpoints: list.clone(), errors: self.errors, stop_on_entry: false };
                self.requests += 1;
                // Before a "pause" that waits already.
                self.out.insert(0, (self.requests, attach));
                (self.attached, self.served) = (true, true);
                (self.sent, self.sent_errors) = (list, self.errors);
            }
            return;
        }
        if !self.wanted() && self.pause.is_none() && !self.stepping {
            self.request(DebugCommand::Detach, Asked::Nothing);
            self.attached = false;
            return;
        }
        if list != self.sent {
            self.request(DebugCommand::SetBreakpoints { breakpoints: list.clone() }, Asked::Nothing);
            self.sent = list;
        }
        if self.errors != self.sent_errors {
            self.request(DebugCommand::SetErrorPause { errors: self.errors }, Asked::Nothing);
            self.sent_errors = self.errors;
        }
    }

    pub(super) fn take_out(&mut self) -> Vec<(u64, DebugCommand)> {
        std::mem::take(&mut self.out)
    }

    pub(super) fn take_events(&mut self) -> Vec<DebugEvent> {
        std::mem::take(&mut self.events)
    }

    pub(super) fn go(&mut self, command: DebugCommand) {
        let step = matches!(command, DebugCommand::StepOver | DebugCommand::StepInto | DebugCommand::StepOut);
        let pause = matches!(command, DebugCommand::Pause);
        if self.run.is_none() || pause == self.pause.is_some() {
            return;
        }
        self.stepping = step || pause;
        self.request(command, Asked::Nothing);
    }

    pub(super) fn run_to(&mut self, file: &str, line: u32) {
        self.go(DebugCommand::RunTo { file: file.to_owned(), line });
    }

    pub(super) fn receive(&mut self, message: DebugMessage) {
        match message {
            DebugMessage::Stopped { reason, text, frames, .. } => {
                self.stepping = false;
                self.asked.clear();
                self.editing = None;
                let shown = frames.iter().find(|f| !f.file.is_empty()).or(frames.first());
                let frame = shown.map(|f| f.id);
                self.events.push(DebugEvent::Paused(shown.filter(|f| !f.file.is_empty()).map(|f| (f.file.clone(), f.line))));
                self.pause = Some(Pause {
                    reason,
                    text,
                    frames,
                    frame,
                    scopes: HashMap::new(),
                    children: HashMap::new(),
                    threads: None,
                    stacks: HashMap::new(),
                    watches: HashMap::new(),
                    hover: None,
                });
                self.request(DebugCommand::Threads, Asked::Threads);
                self.refresh();
            }
            DebugMessage::Continued => {
                self.pause = None;
                self.asked.clear();
                self.editing = None;
                if !self.stepping {
                    self.events.push(DebugEvent::Resumed);
                }
            }
            DebugMessage::Breakpoints { states } => {
                for s in states {
                    let Some(i) = self.points.iter().position(|p| p.id == s.id) else { continue };
                    let p = &mut self.points[i];
                    p.problem = s.message;
                    if let Some(line) = s.line.filter(|line| *line > p.saved) {
                        // It moved to the next line with code: show where the game really stops.
                        p.line += line - p.saved;
                        p.saved = line;
                        if let Some(sent) = self.sent.iter_mut().find(|b| b.id == s.id) {
                            sent.line = line;
                        }
                    }
                }
                self.merge();
            }
            // The game logs the text too, and its log is in the console already.
            DebugMessage::Log { .. } => {}
            DebugMessage::Reply { request, reply } => self.answered(request, reply),
        }
    }

    fn answered(&mut self, request: u64, reply: DebugReply) {
        let asked = self.asked.remove(&request);
        let error = if let DebugReply::Error { text } = &reply { Some(text.clone()) } else { None };
        let Some(pause) = &mut self.pause else { return };
        let value = |reply: DebugReply| match reply {
            DebugReply::Value { value } => Ok(value),
            DebugReply::Error { text } => Err(text),
            _ => Err(String::new()),
        };
        match (asked, reply) {
            (Some(Asked::Threads), DebugReply::Threads { threads }) => pause.threads = Some(threads),
            (Some(Asked::Stack(thread)), DebugReply::Stack { frames }) => {
                pause.stacks.insert(thread, frames);
            }
            (Some(Asked::Scopes(frame)), DebugReply::Scopes { scopes }) => {
                pause.scopes.insert(frame, scopes);
            }
            (Some(Asked::Children(reference)), DebugReply::Variables { variables, total }) => {
                pause.children.insert(reference, Some(Rc::new(Page { variables, total, error: None })));
            }
            (Some(Asked::Children(reference)), _) => {
                pause.children.insert(reference, Some(Rc::new(Page { error, ..Default::default() })));
            }
            (Some(Asked::Watch(text)), reply) => {
                pause.watches.insert(text, value(reply));
            }
            (Some(Asked::Hover(text)), reply) => {
                if let Some((shown, result)) = &mut pause.hover
                    && *shown == text
                {
                    *result = Some(value(reply));
                }
            }
            (Some(Asked::Input(text)), reply) => {
                let result = value(reply);
                if let Some((_, slot)) = self.results.iter_mut().rev().find(|(input, slot)| *input == text && slot.is_none()) {
                    *slot = Some(result);
                }
                // The expression may have changed something.
                self.reload_values();
            }
            (Some(Asked::Changed), _) => {
                if let Some(error) = error {
                    self.events.push(DebugEvent::Problem(error));
                }
                self.reload_values();
            }
            // A step or a line to run to that the game refused.
            (_, DebugReply::Error { text }) => {
                self.stepping = false;
                self.events.push(DebugEvent::Problem(text));
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ values

    fn select_frame(&mut self, id: u64) {
        if let Some(pause) = &mut self.pause
            && pause.frame != Some(id)
        {
            pause.frame = Some(id);
            pause.watches.clear();
            pause.hover = None;
            self.refresh();
        }
    }

    /// Asks for what the chosen frame shows.
    fn refresh(&mut self) {
        let Some(frame) = self.pause.as_ref().and_then(|p| p.frame) else { return };
        if self.pause.as_ref().is_some_and(|p| !p.scopes.contains_key(&frame)) {
            self.request(DebugCommand::Scopes { frame }, Asked::Scopes(frame));
        }
        for text in self.watches.clone() {
            self.watch(text);
        }
    }

    fn watch(&mut self, text: String) {
        if let Some(pause) = &self.pause {
            let command = DebugCommand::Evaluate { frame: pause.frame, text: text.clone(), hover: false };
            self.request(command, Asked::Watch(text));
        }
    }

    /// Values may have changed: the old ones stay on the screen until the new ones are here.
    fn reload_values(&mut self) {
        let Some(pause) = &mut self.pause else { return };
        pause.hover = None;
        let known: Vec<u64> = pause.children.keys().copied().collect();
        for reference in known {
            self.request(DebugCommand::Variables { reference, start: 0, count: PAGE }, Asked::Children(reference));
        }
        for text in self.watches.clone() {
            self.watch(text);
        }
    }

    /// The children of a value, asked for when they are seen for the first time.
    fn children(&mut self, reference: u64) -> Option<Rc<Page>> {
        let pause = self.pause.as_mut()?;
        if let Some(page) = pause.children.get(&reference) {
            return page.clone();
        }
        pause.children.insert(reference, None);
        self.request(DebugCommand::Variables { reference, start: 0, count: PAGE }, Asked::Children(reference));
        None
    }

    /// The value of a name in the source, once it is known.
    pub(super) fn hover(&mut self, name: &str) -> Option<Shown> {
        let pause = self.pause.as_mut()?;
        if let Some((text, value)) = &pause.hover
            && text == name
        {
            return value.clone();
        }
        pause.hover = Some((name.to_owned(), None));
        let command = DebugCommand::Evaluate { frame: pause.frame, text: name.to_owned(), hover: true };
        self.request(command, Asked::Hover(name.to_owned()));
        None
    }

    fn enter(&mut self) {
        let Some(text) = some(&self.input) else { return };
        self.input.clear();
        self.evaluate(text);
    }

    fn evaluate(&mut self, text: String) {
        let Some(pause) = &self.pause else { return };
        let frame = pause.frame;
        self.results.push((text.clone(), None));
        let extra = self.results.len().saturating_sub(RESULTS);
        self.results.drain(..extra);
        self.recall = self.results.len();
        self.request(DebugCommand::Evaluate { frame, text: text.clone(), hover: false }, Asked::Input(text));
    }

    /// Sets up a picture for the docs: `break:src/main.luau:12`, `when:x > 3`, `watch:self.speed`, `open:self`; the rest
    /// (`over`, `into`, `out`, `continue`, `eval:1 + 1`) is done one by one while the game is paused.
    pub(super) fn prepare_shot(&mut self, step: &str) {
        let (kind, rest) = step.split_once(':').unwrap_or((step, ""));
        match kind {
            "break" => {
                if let Some((file, line)) = rest.rsplit_once(':')
                    && let Ok(line) = line.parse()
                {
                    self.toggle(file, line);
                }
            }
            "when" => {
                if let Some(p) = self.points.last_mut() {
                    p.condition = rest.to_owned();
                }
            }
            "watch" => self.watches.push(rest.to_owned()),
            "open" => {
                self.open.insert(format!("locals/{}", rest.replace('.', "/")));
            }
            "errors" => self.errors = ErrorPause::Uncaught,
            "edit" => {
                if let Some(id) = self.points.last().map(|p| p.id) {
                    self.edit(id);
                }
            }
            _ => self.shot.push_back(step.to_owned()),
        }
        self.shot_run = true;
    }

    pub(super) fn next_shot_step(&mut self) {
        if !self.paused() || self.waiting() || self.stepping {
            return;
        }
        let Some(step) = self.shot.pop_front() else { return };
        match step.as_str() {
            "over" => self.go(DebugCommand::StepOver),
            "into" => self.go(DebugCommand::StepInto),
            "out" => self.go(DebugCommand::StepOut),
            "continue" => self.go(DebugCommand::Continue),
            _ => {
                if let Some(text) = step.strip_prefix("eval:") {
                    self.evaluate(text.to_owned());
                }
            }
        }
    }

    /// The picture waits for the pause it shows.
    pub(super) fn shot_waiting(&self) -> bool {
        self.shot_run && self.running() && (!self.paused() || self.waiting() || !self.shot.is_empty())
    }

    /// Relative path of the game -> file on disk.
    pub(super) fn path(root: &Path, file: &str) -> PathBuf {
        root.join(file)
    }
}

fn entry(ui: &mut egui::Ui, label: &str, run: impl FnOnce()) -> bool {
    let clicked = ui.button(label).clicked();
    if clicked {
        run();
    }
    clicked
}

//! Several people in one project: what the editor knows about the session (`spark-collab`) and shows of it.
//!
//! The welcome screen joins with the same state the workspace works with; it is handed over when the project is here.

mod panel;
mod question;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui::{self, Color32};
use spark_collab::{Ask, DocEvent, HostOptions, Invite, JoinOptions, News, Person, Presence, Reach, Refusal, Session, State};

pub(crate) use question::{Answer, Question};

use crate::i18n::{t, tf};
use crate::settings::Settings;
use crate::toasts::Toasts;

/// Older lines of the chat are forgotten.
const LINES: usize = 300;

/// What the buttons of the panel want from the workspace.
#[derive(Clone, Debug)]
pub enum Deed {
    Host,
    Join,
    Leave,
    CopyInvite,
    /// Looks along with this person until the view is moved.
    Follow(u32),
    /// Goes once to where this person looks from.
    Visit(u32),
    Kick(u32),
    Say(String),
    /// Keeps the selection for this person, or gives it back.
    Lock(bool),
    Answer(Answer),
}

/// The fields of the panel while nobody is connected.
#[derive(Default)]
struct Form {
    filled: bool,
    name: String,
    port: String,
    password: String,
    /// The rarely needed fields are shown.
    network: bool,
    /// Only this computer: two editors next to each other.
    local: bool,
    /// The router is asked to let the port through.
    open_port: bool,
    /// The meeting server, or nothing.
    server: String,
    invite: String,
    /// Where a project is received (welcome screen).
    folder: String,
    error: Option<String>,
}

#[derive(Clone, Debug)]
struct Line {
    /// `None` = the session itself says it.
    who: Option<(String, Color32)>,
    text: String,
}

struct Live {
    session: Session,
    hosting: bool,
    /// What the others need to join.
    invite: Option<String>,
    /// Who can use it.
    reach: Reach,
    me: u32,
    project: String,
    state: State,
    /// Was ready once: the files of the project are here.
    settled: bool,
    people: Vec<Person>,
    presence: BTreeMap<u32, (Presence, Instant)>,
    shown: Option<Presence>,
}

#[derive(Default)]
pub(crate) struct Collab {
    form: Form,
    live: Option<Live>,
    /// Said after the session is over.
    farewell: Option<String>,
    chat: VecDeque<Line>,
    unread: usize,
    message: String,
    pub(crate) follow: Option<u32>,
    pub(crate) questions: VecDeque<Question>,
    /// Name of the document the host knows this editor has open.
    pub(crate) open: Option<String>,
    /// When the document was asked for.
    pub(crate) asked: Option<Instant>,
    /// For the open document.
    pub(crate) events: Vec<(String, DocEvent)>,
    /// Files of others that were written into the project.
    pub(crate) received: Vec<String>,
}

pub(crate) fn colour(of: [f32; 3]) -> Color32 {
    let [r, g, b] = of.map(|c| (c * 255.0) as u8);
    Color32::from_rgb(r, g, b)
}

fn refusal_text(refusal: &Refusal) -> String {
    match refusal {
        Refusal::Version { host } => tf("collab.refused_version", &[("host", host), ("mine", &crate::VERSION)]),
        Refusal::Full => t("collab.refused_full").to_owned(),
        Refusal::Password => t("collab.refused_password").to_owned(),
        Refusal::Key => t("collab.refused_key").to_owned(),
        Refusal::NoAnswer => t("collab.refused_silent").to_owned(),
        Refusal::Other { why } => tf("collab.refused_other", &[("why", why)]),
    }
}

impl Collab {
    fn fill(&mut self, settings: &Settings) {
        if std::mem::replace(&mut self.form.filled, true) {
            return;
        }
        let system = || std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
        self.form.name = if settings.collab_name.is_empty() { system() } else { settings.collab_name.clone() };
        self.form.port = settings.collab_port.to_string();
        self.form.password = new_password();
        self.form.open_port = settings.collab_open_port;
        self.form.server.clone_from(&settings.collab_server);
        self.form.folder = settings.projects_dir().join("shared-project").display().to_string();
    }

    pub(crate) fn is_on(&self) -> bool {
        self.live.is_some()
    }

    pub(crate) fn is_hosting(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.hosting)
    }

    /// The host is there and has every edit, so a document can be left without saving it.
    pub(crate) fn is_online(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.settled && l.state != State::Offline)
    }

    /// This person's number once documents can be shared.
    pub(crate) fn ready(&self) -> Option<u32> {
        self.live.as_ref().filter(|l| l.settled && l.me != 0 && l.state != State::Offline).map(|l| l.me)
    }

    /// Nothing is on its way.
    pub(crate) fn is_quiet(&self) -> bool {
        self.live.as_ref().is_none_or(|l| l.state == State::Ready)
    }

    pub(crate) fn people(&self) -> &[Person] {
        self.live.as_ref().map_or(&[], |l| &l.people)
    }

    pub(crate) fn name_of(&self, who: u32) -> String {
        self.people().iter().find(|p| p.id == who).map_or_else(|| format!("#{who}"), |p| p.name.clone())
    }

    /// The others with what they are doing.
    pub(crate) fn others(&self) -> impl Iterator<Item = (&Person, &Presence)> {
        let live = self.live.iter();
        live.flat_map(|l| l.people.iter().filter(|p| p.id != l.me).filter_map(|p| Some((p, &l.presence.get(&p.id)?.0))))
    }

    pub(crate) fn presence_of(&self, who: u32) -> Option<&Presence> {
        self.live.as_ref()?.presence.get(&who).map(|(presence, _)| presence)
    }

    pub(crate) fn ask(&self, what: Ask) {
        if let Some(live) = &self.live {
            live.session.ask(what);
        }
    }

    pub(crate) fn show_presence(&mut self, presence: Presence) {
        if let Some(live) = self.live.as_mut().filter(|l| l.shown.as_ref() != Some(&presence)) {
            live.shown = Some(presence.clone());
            live.session.ask(Ask::Presence(presence));
        }
    }

    // ------------------------------------------------------------------ start and end

    fn begin(&mut self, session: Result<Session, String>, hosting: bool) {
        match session {
            Ok(session) => {
                self.form.error = None;
                self.farewell = None;
                self.chat.clear();
                self.unread = 0;
                self.questions.clear();
                self.live = Some(Live {
                    session,
                    hosting,
                    invite: None,
                    reach: Reach::default(),
                    me: 0,
                    project: String::new(),
                    state: State::Connecting,
                    settled: false,
                    people: Vec::new(),
                    presence: BTreeMap::new(),
                    shown: None,
                });
            }
            Err(why) => self.form.error = Some(why),
        }
    }

    fn my_name(&mut self, settings: &mut Settings) -> String {
        self.fill(settings);
        let name = self.form.name.trim().to_owned();
        settings.collab_name.clone_from(&name);
        if name.is_empty() { t("collab.someone").to_owned() } else { name }
    }

    pub(crate) fn host(&mut self, root: &Path, project: &str, settings: &mut Settings, ctx: &egui::Context) {
        let name = self.my_name(settings);
        let Ok(port) = self.form.port.trim().parse::<u16>() else {
            self.form.error = Some(t("collab.bad_port").to_owned());
            self.form.network = true;
            return;
        };
        settings.collab_port = port;
        settings.collab_open_port = self.form.open_port;
        settings.collab_server = self.form.server.trim().to_owned();
        // Nobody who only knows the address may read the project.
        if self.form.password.trim().is_empty() {
            self.form.password = new_password();
        }
        let options = HostOptions {
            root: root.to_path_buf(),
            project: project.to_owned(),
            name,
            version: crate::VERSION.to_owned(),
            port,
            password: Some(self.form.password.trim().to_owned()),
            public: !self.form.local,
            server: Some(settings.collab_server.clone()).filter(|s| !s.is_empty()),
            open_port: self.form.open_port,
            conditioner: None,
        };
        let ctx = ctx.clone();
        self.begin(Session::host(options, move || ctx.request_repaint()), true);
    }

    pub(crate) fn invite(&mut self) -> Option<Invite> {
        let invite = self.form.invite.parse().ok();
        if invite.is_none() {
            self.form.error = Some(t("collab.bad_invite").to_owned());
        }
        invite
    }

    pub(crate) fn join(&mut self, root: &Path, invite: Invite, settings: &mut Settings, ctx: &egui::Context) {
        let name = self.my_name(settings);
        let options = JoinOptions { root: root.to_path_buf(), invite, name, version: crate::VERSION.to_owned(), conditioner: None };
        let ctx = ctx.clone();
        self.begin(Session::join(options, move || ctx.request_repaint()), false);
    }

    pub(crate) fn leave(&mut self) {
        self.live = None;
        self.follow = None;
        self.open = None;
        self.asked = None;
        self.questions.clear();
        self.events.clear();
    }

    // ------------------------------------------------------------------ news

    fn note(&mut self, who: Option<(String, Color32)>, text: String) {
        self.chat.push_back(Line { who, text });
        if self.chat.len() > LINES {
            self.chat.pop_front();
        }
    }

    /// Takes what the session tells. Returns `true` when the session ended.
    pub(crate) fn listen(&mut self, toasts: &mut Toasts) -> bool {
        let news: Vec<News> = self.live.iter().flat_map(|l| l.session.news()).collect();
        let mut over = false;
        for item in news {
            let Some(live) = &mut self.live else { break };
            match item {
                News::State(state) => {
                    live.settled |= state == State::Ready;
                    if state == State::Offline {
                        toasts.warning(t("collab.lost"));
                    } else if live.state == State::Offline {
                        toasts.success(t("collab.back"));
                    }
                    live.state = state;
                }
                News::Hosting { invite, reach } => {
                    live.invite = Some(spark_collab::invite_line(&invite));
                    live.reach = reach;
                }
                News::Joined { you, project } => {
                    // Back after a lost connection with a new number: the old one is not somebody who left.
                    let old = std::mem::replace(&mut live.me, you);
                    if old != you {
                        live.people.retain(|p| p.id != old);
                    }
                    live.project = project;
                    live.shown = None;
                    // After a lost connection the documents are opened again.
                    self.open = None;
                }
                News::Differences(list) => self.questions.push_back(Question::differences(list)),
                News::Clash(path) => self.questions.push_back(Question::clash(path)),
                News::People(people) => self.greet(people, toasts),
                News::Presence(who, presence) => _ = live.presence.insert(who, (presence, Instant::now())),
                News::Doc { path, event } => self.events.push((path, event)),
                News::Chat { from, name, text } => {
                    let mine = from == live.me;
                    let tint = live.people.iter().find(|p| p.id == from).map_or(Color32::GRAY, |p| colour(p.colour));
                    self.unread += usize::from(!mine);
                    self.note(Some((name, tint)), text);
                }
                News::Received(path) => self.received.push(path),
                News::LeftOut(files) => {
                    let names = files.iter().take(8).map(String::as_str).collect::<Vec<_>>().join(", ");
                    toasts.warning(tf("collab.left_out", &[("count", &files.len()), ("files", &names)]));
                }
                News::Trouble(why) => toasts.error(why),
                News::Refused(refusal) => {
                    self.form.error = Some(refusal_text(&refusal));
                    toasts.error(refusal_text(&refusal));
                    over = true;
                }
                News::Ended { kicked } => {
                    let text = t(if kicked { "collab.kicked" } else { "collab.ended" });
                    self.farewell = Some(text.to_owned());
                    toasts.info(text);
                    over = true;
                }
            }
        }
        over
    }

    fn greet(&mut self, people: Vec<Person>, toasts: &mut Toasts) {
        let Some(live) = &mut self.live else { return };
        let old = std::mem::replace(&mut live.people, people);
        let gone: Vec<String> =
            old.iter().filter(|p| !live.people.iter().any(|q| q.id == p.id)).map(|p| tf("collab.left", &[("name", &p.name)])).collect();
        let came = live.people.iter().filter(|p| p.id != live.me && !old.iter().any(|q| q.id == p.id));
        let came: Vec<String> = came.map(|p| tf("collab.came", &[("name", &p.name)])).collect();
        let ids: Vec<u32> = live.people.iter().map(|p| p.id).collect();
        live.presence.retain(|id, _| ids.contains(id));
        self.follow = self.follow.filter(|id| ids.contains(id));
        if old.is_empty() {
            // Just joined: they were here before.
            return;
        }
        for text in gone.into_iter().chain(came) {
            toasts.info(text.clone());
            self.note(None, text);
        }
    }

    /// The icon, text and warning of the status bar.
    pub(crate) fn status(&self) -> Option<(String, bool)> {
        let live = self.live.as_ref()?;
        let mut text = match &live.state {
            State::Ready => tf("collab.status", &[("count", &live.people.len())]),
            other => state_text(other),
        };
        if self.unread > 0 {
            text.push_str(&format!("  ●{}", self.unread));
        }
        Some((text, live.state == State::Offline))
    }

    /// Where a project from another computer goes, for the welcome screen.
    pub(crate) fn folder(&self) -> PathBuf {
        PathBuf::from(self.form.folder.trim())
    }

    /// The project is here and can be opened.
    pub(crate) fn has_project(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.settled)
    }

    /// For the screenshot mode.
    pub(crate) fn prepare(&mut self, name: &str, port: &str, password: &str, invite: Option<&str>, settings: &Settings) {
        self.fill(settings);
        self.form.name = name.to_owned();
        self.form.local = true;
        if !port.is_empty() {
            self.form.port = port.to_owned();
            self.form.password = password.to_owned();
        }
        if let Some(invite) = invite {
            self.form.invite = invite.to_owned();
        }
    }

    /// For the screenshot mode: the fields of the network, without the router.
    pub(crate) fn prepare_network(&mut self, settings: &Settings) {
        self.fill(settings);
        self.form.network = true;
        self.form.open_port = false;
    }

    /// For the screenshot mode: also for other computers, by a meeting server, but not through the router.
    pub(crate) fn prepare_server(&mut self, server: &str) {
        self.form.local = false;
        self.form.open_port = false;
        self.form.server = server.to_owned();
    }
}

fn new_password() -> String {
    spark_collab::new_password()
}

fn state_text(state: &State) -> String {
    match state {
        State::Reading { files } => tf("collab.reading", &[("count", files)]),
        State::Connecting => t("collab.connecting").to_owned(),
        State::Deciding => t("collab.deciding").to_owned(),
        State::Receiving { done, all } => {
            let mb = |bytes: &u64| format!("{:.1}", *bytes as f64 / 1_048_576.0);
            tf("collab.receiving", &[("done", &mb(done)), ("all", &mb(all))])
        }
        State::Ready => t("collab.ready").to_owned(),
        State::Offline => t("collab.offline").to_owned(),
    }
}

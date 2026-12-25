//! A session on its own thread. The editor asks with [`Ask`] and hears with [`News`]; nothing here waits for it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::Duration;

use spark_core::NodeId;
use spark_core::clock::Instant;
use spark_core::file_tx::Revision;
use spark_net::transport::{Channel, LinkConditioner};
use spark_net::{Event, HostConfig, Invite, Net, Reach, udp};

use crate::client::Client;
pub use crate::client::Difference;
use crate::files::{self, Files, Scan};
use crate::model::{Model, Op};
use crate::pipe::{Arrived, Pipe};
use crate::protocol::{Announce, Blob, DocEvent, Down, GAME, HOST, PROTOCOL, Person, Presence, Refusal, Seen, Uid, Up, presence_packet};
use crate::server::Server;
use crate::wire::{self, Reader, Wire};

/// Everyone together.
const PEOPLE: u32 = 16;
const TICK: Duration = Duration::from_millis(5);
/// Presence goes out this often when it changes, and now and then anyway: a packet may be lost.
const PRESENCE: Duration = Duration::from_millis(80);
const PRESENCE_AGAIN: Duration = Duration::from_secs(1);
/// Between tries to find a lost host again.
const RETRY: Duration = Duration::from_secs(4);
/// How long the last messages may take when a session ends.
const GOODBYE: Duration = Duration::from_millis(800);
/// Long enough for an answer from far away.
const ANSWER: Duration = Duration::from_millis(250);

/// Starts a session for a project.
// No `Debug`: it holds the password.
#[derive(Clone)]
pub struct HostOptions {
    pub root: PathBuf,
    /// The name of the project, for the others.
    pub project: String,
    /// The name of the person.
    pub name: String,
    /// The version of the editor; only the same one may join.
    pub version: String,
    /// 0 = any free one.
    pub port: u16,
    pub password: Option<String>,
    /// Other computers can join; otherwise only this one.
    pub public: bool,
    /// The meeting server that brings in people from outside the network.
    pub server: Option<String>,
    /// Asks the router to let the port through.
    pub open_port: bool,
    /// A bad connection on purpose, for tests.
    pub conditioner: Option<LinkConditioner>,
}

#[derive(Clone, Debug)]
pub struct JoinOptions {
    /// The project, or an empty folder that receives it.
    pub root: PathBuf,
    pub invite: Invite,
    pub name: String,
    pub version: String,
    pub conditioner: Option<LinkConditioner>,
}

/// What the editor wants.
#[derive(Debug)]
pub enum Ask {
    /// Work on a document together. `mine` = with the unsaved edits of the host.
    Open {
        path: String,
        mine: Option<Box<Model>>,
    },
    Close {
        path: String,
    },
    Edit {
        path: String,
        epoch: u64,
        no: u64,
        ops: Vec<Op>,
    },
    /// `wrote` = the version this editor has just put on its own disk.
    Save {
        path: String,
        wrote: Option<Revision>,
    },
    Lock {
        path: String,
        node: NodeId,
        on: bool,
    },
    Chat(String),
    Presence(Presence),
    /// These files may have changed on disk.
    Touched(Vec<String>),
    /// Any file may have changed on disk.
    Rescan,
    /// About a [`News::Differences`] or a [`News::Clash`]: who wins, `true` = this editor.
    Decide(Vec<(String, bool)>),
    Kick(u32),
}

/// Where a session stands.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Looks at the files of the project.
    Reading {
        files: usize,
    },
    Connecting,
    /// Waits for the answer to [`News::Differences`].
    Deciding,
    /// Files are on their way: bytes that arrived, and all.
    Receiving {
        done: u64,
        all: u64,
    },
    Ready,
    /// The host does not answer; edits are kept and sent later.
    Offline,
}

#[derive(Debug)]
pub enum News {
    State(State),
    /// This host can be joined now, with this invite. Comes again when the router or the meeting server has answered.
    Hosting {
        invite: Invite,
        reach: Reach,
    },
    /// Let in: this person's number and the name of the project.
    Joined {
        you: u32,
        project: String,
    },
    Differences(Vec<Difference>),
    /// Someone else changed the same part of this file.
    Clash(String),
    People(Vec<Person>),
    Presence(u32, Presence),
    Doc {
        path: String,
        event: DocEvent,
    },
    Chat {
        from: u32,
        name: String,
        text: String,
    },
    /// A file of someone else is about to be written here.
    Received(String),
    /// Files that are not shared: too large, or too many.
    LeftOut(Vec<String>),
    Trouble(String),
    Refused(Refusal),
    /// The session is over: the host ended it, or this person was sent away.
    Ended {
        kicked: bool,
    },
}

type Wake = Box<dyn Fn() + Send>;

pub struct Session {
    ask: Option<Sender<Ask>>,
    news: Receiver<News>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    pub fn host(options: HostOptions, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        Self::start(wake, move |line| host(&options, line))
    }

    pub fn join(options: JoinOptions, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        Self::start(wake, move |line| Guest::new(options, line).run())
    }

    fn start(wake: impl Fn() + Send + 'static, run: impl FnOnce(Line) + Send + 'static) -> Result<Self, String> {
        let (ask, asked) = channel();
        let (tell, news) = channel();
        let line = Line { asked, tell, wake: Box::new(wake), state: None };
        let thread = std::thread::Builder::new().name("collab".into()).spawn(move || run(line)).map_err(|e| e.to_string())?;
        Ok(Self { ask: Some(ask), news, thread: Some(thread) })
    }

    pub fn ask(&self, what: Ask) {
        // A session that is over does not listen; it has said so.
        let _ = self.ask.as_ref().map(|ask| ask.send(what));
    }

    pub fn news(&self) -> impl Iterator<Item = News> {
        self.news.try_iter()
    }
}

impl Drop for Session {
    /// Leaves the session; what was asked before is still sent.
    fn drop(&mut self) {
        self.ask = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The thread's end of the line to the editor.
struct Line {
    asked: Receiver<Ask>,
    tell: Sender<News>,
    wake: Wake,
    state: Option<State>,
}

impl Line {
    fn tell(&self, news: News) {
        let _ = self.tell.send(news);
        (self.wake)();
    }

    fn announce(&self) -> Announce {
        let tell = self.tell.clone();
        Box::new(move |path| _ = tell.send(News::Received(path.to_owned())))
    }

    fn state(&mut self, state: State) {
        if self.state.as_ref() != Some(&state) {
            self.state = Some(state.clone());
            self.tell(News::State(state));
        }
    }

    /// Waits a moment for the editor, a shorter one while much is on its way. `Err` = it left.
    fn listen(&self, busy: bool) -> Result<Vec<Ask>, ()> {
        if busy {
            // A wait on the channel takes a whole tick of the system clock, 16 ms on Windows. The speed of a transfer
            // depends on how soon the packets are answered.
            std::thread::sleep(Duration::from_millis(1));
            let first = match self.asked.try_recv() {
                Ok(ask) => ask,
                Err(TryRecvError::Empty) => return Ok(Vec::new()),
                Err(TryRecvError::Disconnected) => return Err(()),
            };
            return Ok(std::iter::once(first).chain(self.asked.try_iter()).collect());
        }
        let first = match self.asked.recv_timeout(TICK) {
            Ok(ask) => ask,
            Err(RecvTimeoutError::Timeout) => return Ok(Vec::new()),
            Err(RecvTimeoutError::Disconnected) => return Err(()),
        };
        Ok(std::iter::once(first).chain(self.asked.try_iter()).collect())
    }
}

/// Own presence, sent when it changed.
struct Beacon {
    now: Presence,
    sent: Option<(Presence, Instant)>,
}

impl Beacon {
    fn new() -> Self {
        Self { now: Presence::default(), sent: None }
    }

    fn due(&mut self) -> Option<Presence> {
        let due = match &self.sent {
            None => true,
            Some((what, when)) => when.elapsed() >= if *what == self.now { PRESENCE_AGAIN } else { PRESENCE },
        };
        due.then(|| {
            self.sent = Some((self.now.clone(), Instant::now()));
            self.now.clone()
        })
    }
}

/// The same messages the others send, from the editor of this process.
fn to_up(ask: Ask) -> Option<Up> {
    Some(match ask {
        Ask::Open { path, mine } => Up::Open { path, mine },
        Ask::Close { path } => Up::Close { path },
        Ask::Edit { path, epoch, no, ops } => Up::Batch { path, epoch, no, ops },
        Ask::Save { path, .. } => Up::Save { path },
        Ask::Lock { path, node, on } => Up::Lock { path, node, on },
        Ask::Chat(text) => Up::Chat { text },
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------------------
// Host

struct Guests {
    net: Net,
    pipes: BTreeMap<u32, Pipe>,
    /// Files they asked for.
    needs: HashMap<u32, BTreeSet<String>>,
    since: HashMap<u32, Instant>,
}

fn open_host(options: &HostOptions) -> Result<Net, String> {
    let config = HostConfig {
        port: options.port,
        max_players: PEOPLE,
        public: options.public,
        game: GAME.into(),
        password: options.password.clone().filter(|p| !p.is_empty()),
        secret: None,
        migrate: false,
        web: false,
        server: options.server.clone(),
        open_port: options.open_port,
    };
    let Some(conditioner) = options.conditioner else { return Net::host(config) };
    let ip = if options.public { "0.0.0.0" } else { "127.0.0.1" };
    let udp = udp::Udp::host_as(&format!("{ip}:{}", options.port), PEOPLE as usize * 2 + 4, None).map_err(|e| e.to_string())?;
    let port = udp.local_addr().map_or(options.port, |a| a.port());
    Net::host_on(Box::new(udp.with_conditioner(conditioner)), config, port)
}

fn host(options: &HostOptions, mut line: Line) {
    let mut files = Files::new(&options.root);
    let mut scan = Scan::new(&options.root);
    let mut early = Vec::new();
    while !scan.step(&mut files, Duration::from_millis(30)) {
        line.state(State::Reading { files: scan.found.len() });
        match line.listen(false) {
            Ok(asks) => early.extend(asks),
            Err(()) => return,
        }
    }
    let net = match open_host(options) {
        Ok(net) => net,
        Err(why) => {
            line.tell(News::Refused(Refusal::Other { why }));
            return;
        }
    };
    let mut reach = net.reach();
    let hosting = |net: &Net, reach: &Reach| {
        let plain = || Invite {
            address: format!("127.0.0.1:{}", net.port()),
            key: net.host_key(),
            password: options.password.clone(),
            ..Invite::default()
        };
        News::Hosting { invite: net.invite().unwrap_or_else(plain), reach: reach.clone() }
    };
    line.tell(hosting(&net, &reach));
    if !scan.left_out.is_empty() {
        line.tell(News::LeftOut(scan.left_out));
    }
    let me: Uid = spark_net::new_secret();
    let mut server = Server::new(options.project.clone(), options.version.clone(), files, scan.found, (me, &options.name), line.announce());
    line.tell(News::Joined { you: HOST, project: options.project.clone() });
    server.tell_people();
    line.state(State::Ready);
    let mut guests = Guests { net, pipes: BTreeMap::new(), needs: HashMap::new(), since: HashMap::new() };
    let mut beacon = Beacon::new();
    let mut looking: Option<Scan> = None;
    while let Ok(asks) = line.listen(guests.pipes.values().any(Pipe::is_busy)) {
        for ask in early.drain(..).chain(asks).collect::<Vec<_>>() {
            match ask {
                Ask::Presence(presence) => beacon.now = presence,
                Ask::Touched(paths) => paths.iter().for_each(|path| server.touched(path)),
                Ask::Rescan => looking = Some(Scan::new(&options.root)),
                Ask::Kick(who) if who != HOST => {
                    let _ = guests.net.kick(who);
                }
                Ask::Save { path, wrote } => {
                    if let Some(hash) = wrote {
                        server.wrote(&path, hash);
                    }
                    server.handle(HOST, Up::Save { path });
                }
                other => {
                    if let Some(up) = to_up(other) {
                        server.handle(HOST, up);
                    }
                }
            }
        }
        if let Some(scan) = &mut looking
            && scan.step(server.files(), TICK)
        {
            let all: BTreeSet<String> = scan.found.keys().chain(server.known()).cloned().collect();
            looking = None;
            all.iter().for_each(|path| server.touched(path));
        }
        guests.poll(&mut server, &line);
        let now = guests.net.reach();
        if now != reach {
            reach = now;
            line.tell(hosting(&guests.net, &reach));
        }
        if let Some(presence) = beacon.due() {
            guests.show(HOST, &presence, &server);
        }
        guests.deliver(&mut server, &line);
    }
    server.finish();
    // The others get what was saved last, and only then hear that it is over: they ask for a file when they hear of it.
    guests.empty(&mut server, &line, ANSWER);
    let ids: Vec<u32> = guests.pipes.keys().copied().filter(|id| server.is_member(*id)).collect();
    server.out.extend(ids.into_iter().map(|id| (id, Down::Ended)));
    guests.empty(&mut server, &line, Duration::ZERO);
    guests.net.finish();
}

impl Guests {
    /// Goes on until nothing was on its way for `quiet`, but not much longer than a person wants to wait.
    fn empty(&mut self, server: &mut Server, line: &Line, quiet: Duration) {
        let start = Instant::now();
        let mut busy = start;
        while start.elapsed() < GOODBYE && !self.pipes.is_empty() {
            self.poll(server, line);
            self.deliver(server, line);
            if !self.pipes.values().all(Pipe::is_idle) || self.needs.values().any(|list| !list.is_empty()) {
                busy = Instant::now();
            } else if busy.elapsed() >= quiet {
                break;
            }
            std::thread::sleep(TICK);
        }
    }

    fn poll(&mut self, server: &mut Server, line: &Line) {
        for event in self.net.poll() {
            match event {
                Event::Join(id) => {
                    self.pipes.insert(id, Pipe::to_stranger(id));
                    self.since.insert(id, Instant::now());
                }
                Event::Leave(id, _) => {
                    self.pipes.remove(&id);
                    self.needs.remove(&id);
                    self.since.remove(&id);
                    server.leave(id);
                }
                Event::Raw { from, bytes, channel: Channel::Sequenced } if server.is_member(from) => {
                    if let Ok(seen) = wire::decode::<Seen>(&bytes) {
                        self.show(from, &seen.presence, server);
                        line.tell(News::Presence(from, seen.presence));
                    }
                }
                Event::Raw { from, bytes, channel: Channel::Reliable } => {
                    let Some(pipe) = self.pipes.get_mut(&from) else { continue };
                    // Whoever is not let in has nothing to send but a greeting.
                    let read = pipe.receive(&bytes).and_then(|arrived| self.take(from, arrived, server));
                    if let Err(why) = read {
                        self.send_away(from, &why.to_string());
                    }
                    // At once, not after all that came in: one packet can ask for thousands of documents.
                    self.hand_out(server, line);
                    if self.pipes.get(&from).is_some_and(Pipe::is_choked) {
                        self.send_away(from, "asks for more than it reads");
                    }
                }
                _ => {}
            }
        }
        // Someone who connected and says nothing.
        let silent: Vec<u32> = self
            .since
            .iter()
            .filter(|(id, at)| at.elapsed() > Duration::from_secs(15) && !server.is_member(**id))
            .map(|(id, _)| *id)
            .collect();
        for id in silent {
            self.since.remove(&id);
            let _ = self.net.kick(id);
        }
    }

    /// Nothing more of them is looked at; `server` hears it from the network.
    fn send_away(&mut self, who: u32, why: &str) {
        log::warn!("collaboration: person {who}: {why}");
        self.pipes.remove(&who);
        self.needs.remove(&who);
        let _ = self.net.kick(who);
    }

    fn take(&mut self, from: u32, arrived: Option<Arrived>, server: &mut Server) -> wire::Read<()> {
        match arrived {
            None => {}
            Some(Arrived::File(bytes)) => server.blob(from, wire::decode::<Blob>(&bytes)?),
            Some(Arrived::Message(bytes)) => match wire::decode::<Up>(&bytes)? {
                Up::Need { path } if server.is_member(from) && server.knows(&path) => {
                    self.needs.entry(from).or_default().insert(path);
                }
                up => server.handle(from, up),
            },
        }
        Ok(())
    }

    /// Passes on what a person is doing.
    fn show(&mut self, who: u32, presence: &Presence, server: &Server) {
        let packet = presence_packet(who, presence);
        for id in self.pipes.keys().filter(|id| **id != who && server.is_member(**id)) {
            let _ = self.net.send_raw(*id, &packet, Channel::Sequenced);
        }
    }

    /// What the server has to say goes into the pipes.
    fn hand_out(&mut self, server: &mut Server, line: &Line) {
        let mut refused = Vec::new();
        for (to, down) in std::mem::take(&mut server.out) {
            if to == HOST {
                match down {
                    Down::People { people } => line.tell(News::People(people)),
                    Down::Doc { path, event } => line.tell(News::Doc { path, event }),
                    Down::Chat { from, name, text } => line.tell(News::Chat { from, name, text }),
                    _ => {}
                }
            } else if let Some(pipe) = self.pipes.get_mut(&to) {
                match down {
                    Down::Refuse { .. } => refused.push(to),
                    Down::Welcome { .. } => pipe.trust(),
                    _ => {}
                }
                pipe.send(&down);
            }
        }
        for id in refused {
            // The answer has to arrive first.
            self.since.insert(id, Instant::now() - Duration::from_secs(12));
        }
    }

    fn deliver(&mut self, server: &mut Server, line: &Line) {
        self.hand_out(server, line);
        // A guest that does not read for long, while the others go on.
        let choked: Vec<u32> = self.pipes.iter().filter(|(_, p)| p.is_choked()).map(|(id, _)| *id).collect();
        for id in choked {
            self.send_away(id, "too slow");
        }
        for (id, pipe) in &mut self.pipes {
            while pipe.wants_file()
                && let Some(path) = self.needs.get_mut(id).and_then(BTreeSet::pop_first)
            {
                match files::read(server.files().root(), &path) {
                    Ok(Some(bytes)) => pipe.send_file(wire::encode(&Blob { path, base: None, mine: None, bytes })),
                    // Gone or changed meanwhile: they hear about it.
                    _ => server.touched(&path),
                }
            }
            pipe.flush(&mut self.net);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// Guest

enum Step {
    /// Looks at the own files; the greeting comes after it, so that the host does not wait.
    Reading(Scan),
    Dialing(Net),
    /// Let in.
    In(Net),
    Waiting(Instant),
}

struct Guest {
    options: JoinOptions,
    line: Line,
    uid: Uid,
    client: Client,
    pipe: Pipe,
    beacon: Beacon,
    /// Was let in before: the connection is worth waiting for.
    known: bool,
    /// Let in over the present connection.
    greeted: bool,
    /// The person has not decided about the first differences.
    deciding: bool,
    local: BTreeMap<String, files::Entry>,
    looking: Option<Scan>,
    /// Asked while the connection was gone.
    later: Vec<Ask>,
}

enum Over {
    Refused(Refusal),
    Ended { kicked: bool },
    Lost,
}

impl Guest {
    fn new(options: JoinOptions, line: Line) -> Self {
        let client = Client::new(Files::new(&options.root), line.announce());
        Self {
            options,
            line,
            uid: spark_net::new_secret(),
            client,
            pipe: Pipe::new(HOST),
            beacon: Beacon::new(),
            known: false,
            greeted: false,
            deciding: false,
            local: BTreeMap::new(),
            looking: None,
            later: Vec::new(),
        }
    }

    fn dial(&self) -> Result<Net, Refusal> {
        let other = |why: String| Refusal::Other { why };
        let invite = &self.options.invite;
        let Some(conditioner) = self.options.conditioner else {
            return Net::join_invite(invite, GAME, None).map_err(other);
        };
        let (password, key) = (invite.password.as_deref(), invite.key.as_deref());
        let pin = udp::Pin::default();
        if let Some(key) = key {
            *pin.lock().unwrap_or_else(|e| e.into_inner()) = Some(key.parse().map_err(other)?);
        }
        let udp = udp::Udp::connect_to(&invite.address, pin.clone()).map_err(|e| other(e.to_string()))?.with_conditioner(conditioner);
        let port = invite.address.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let links = udp::Links { route: udp::Route::to(&invite.address), pin };
        Ok(Net::join_on(Box::new(udp), udp::SERVER, GAME, password, port, Some(Box::new(links))))
    }

    fn run(mut self) {
        let mut step = Step::Reading(Scan::new(&self.options.root));
        loop {
            let asks = self.line.listen(self.pipe.is_busy() || self.client.progress().is_some());
            let left = asks.is_err();
            for ask in asks.unwrap_or_default() {
                self.heard(ask, matches!(step, Step::In(_)));
            }
            step = match step {
                step if left => return self.goodbye(step),
                Step::Reading(mut scan) => {
                    if scan.step(self.client.files(), Duration::from_millis(30)) {
                        if !scan.left_out.is_empty() {
                            self.line.tell(News::LeftOut(scan.left_out));
                        }
                        self.local = scan.found;
                        self.redial()
                    } else {
                        self.line.state(State::Reading { files: scan.found.len() });
                        Step::Reading(scan)
                    }
                }
                Step::Waiting(until) if Instant::now() < until => Step::Waiting(until),
                Step::Waiting(_) => self.redial(),
                Step::Dialing(net) | Step::In(net) => {
                    let mut net = net;
                    match self.connected(&mut net) {
                        Ok(true) => Step::In(net),
                        Ok(false) => Step::Dialing(net),
                        Err(Over::Lost) if self.known => {
                            self.line.state(State::Offline);
                            Step::Waiting(Instant::now() + RETRY)
                        }
                        Err(Over::Lost) => return self.line.tell(News::Refused(Refusal::NoAnswer)),
                        Err(Over::Refused(refusal)) => return self.line.tell(News::Refused(refusal)),
                        Err(Over::Ended { kicked }) => return self.line.tell(News::Ended { kicked }),
                    }
                }
            };
        }
    }

    fn redial(&mut self) -> Step {
        if !self.known {
            self.line.state(State::Connecting);
        }
        self.pipe = Pipe::new(HOST);
        self.greeted = false;
        match self.dial() {
            Ok(net) => Step::Dialing(net),
            Err(refusal) => {
                if !self.known {
                    self.line.tell(News::Refused(refusal));
                }
                Step::Waiting(Instant::now() + RETRY)
            }
        }
    }

    fn goodbye(mut self, step: Step) {
        let Step::In(mut net) = step else { return };
        let start = Instant::now();
        while start.elapsed() < GOODBYE && !self.pipe.is_idle() {
            for event in net.poll() {
                if let Event::Raw { bytes, channel: Channel::Reliable, .. } = event {
                    let _ = self.pipe.receive(&bytes);
                }
            }
            self.pipe.flush(&mut net);
            std::thread::sleep(TICK);
        }
        net.finish();
    }

    fn heard(&mut self, ask: Ask, online: bool) {
        match ask {
            Ask::Presence(presence) => self.beacon.now = presence,
            Ask::Decide(list) => {
                for (path, mine) in list {
                    self.client.decide(&path, mine);
                }
            }
            Ask::Touched(paths) if online && self.known => paths.iter().for_each(|path| self.client.touched(path)),
            // A new look at all files comes with the connection.
            Ask::Touched(_) => {}
            Ask::Rescan => self.looking = online.then(|| Scan::new(&self.options.root)),
            Ask::Save { path, wrote } => {
                if let Some(hash) = wrote {
                    self.client.wrote(&path, hash);
                }
                if online {
                    self.pipe.send(&Up::Save { path });
                }
            }
            // Its edits will not be sent as operations any more: the file is what is left of them.
            Ask::Close { path } if !online => self.client.closed_offline(&path),
            // The editor opens its documents again and sends their edits itself when it is back.
            Ask::Open { .. } | Ask::Edit { .. } | Ask::Lock { .. } if !online => {}
            Ask::Chat(_) if !online => self.later.push(ask),
            Ask::Kick(_) => {}
            other => {
                if let Some(up) = to_up(other) {
                    self.pipe.send(&up);
                }
            }
        }
    }

    /// One round with the host. `Ok(true)` = this person is in.
    fn connected(&mut self, net: &mut Net) -> Result<bool, Over> {
        for event in net.poll() {
            match event {
                Event::Join(_) => {
                    let version = self.options.version.clone();
                    let name = self.options.name.clone();
                    self.pipe.send(&Up::Hello { protocol: PROTOCOL, version, uid: self.uid.clone(), name });
                }
                Event::Leave(_, reason) => return Err(over(&reason, self.known)),
                Event::Raw { bytes, channel: Channel::Sequenced, .. } => {
                    if let Ok(seen) = wire::decode::<Seen>(&bytes) {
                        self.line.tell(News::Presence(seen.who, seen.presence));
                    }
                }
                Event::Raw { bytes, channel: Channel::Reliable, .. } => {
                    let broken = |why: wire::BadMessage| Over::Refused(Refusal::Other { why: why.to_string() });
                    match self.pipe.receive(&bytes).map_err(broken)? {
                        None => {}
                        Some(Arrived::File(bytes)) => {
                            self.client.blob(Blob::get(&mut Reader::new(&bytes)).map_err(broken)?);
                        }
                        Some(Arrived::Message(bytes)) => self.take(wire::decode(&bytes).map_err(broken)?)?,
                    }
                }
                _ => {}
            }
        }
        if let Some(scan) = &mut self.looking
            && scan.step(self.client.files(), TICK)
        {
            let found = std::mem::take(&mut scan.found);
            self.looking = None;
            self.client.settle_all(&found);
        }
        let inside = self.greeted;
        if inside {
            while self.pipe.wants_file()
                && let Some(blob) = self.client.upload()
            {
                self.pipe.send_file(wire::encode(&blob));
            }
            for up in self.client.out.drain(..) {
                self.pipe.send(&up);
            }
            for path in self.client.clashes.drain(..) {
                self.line.tell(News::Clash(path));
            }
            for why in self.client.trouble.drain(..) {
                self.line.tell(News::Trouble(why));
            }
            if let Some(presence) = self.beacon.due() {
                let _ = net.send_raw(HOST, &presence_packet(0, &presence), Channel::Sequenced);
            }
            self.line.state(match self.client.progress() {
                _ if net.is_reconnecting() => State::Offline,
                _ if self.deciding && !self.client.undecided().is_empty() => State::Deciding,
                Some((done, all)) => State::Receiving { done: done + self.pipe.arriving().min(all - done), all },
                None => {
                    self.deciding = false;
                    State::Ready
                }
            });
        }
        self.pipe.flush(net);
        Ok(inside)
    }

    fn take(&mut self, down: Down) -> Result<(), Over> {
        match down {
            Down::Welcome { you, project, files } => {
                self.client.welcome(files);
                self.greeted = true;
                self.line.tell(News::Joined { you, project });
                if std::mem::replace(&mut self.known, true) {
                    // What happened to the files while the connection was gone.
                    self.looking = Some(Scan::new(&self.options.root));
                } else {
                    let local = std::mem::take(&mut self.local);
                    let differences = self.client.compare(&local);
                    if !differences.is_empty() {
                        self.deciding = true;
                        self.line.tell(News::Differences(differences));
                    }
                    self.client.settle_all(&local);
                }
                for ask in std::mem::take(&mut self.later) {
                    self.heard(ask, true);
                }
            }
            Down::Refuse { refusal } => return Err(Over::Refused(refusal)),
            Down::People { people } => self.line.tell(News::People(people)),
            Down::Doc { path, event } => self.line.tell(News::Doc { path, event }),
            Down::Chat { from, name, text } => self.line.tell(News::Chat { from, name, text }),
            Down::Changed { path, entry, .. } => self.client.changed(path, entry),
            Down::Taken { path, entry, clash } => self.client.taken(path, entry, clash),
            Down::Ended => return Err(Over::Ended { kicked: false }),
        }
        Ok(())
    }
}

/// What the reason of `spark-net` means here.
fn over(reason: &str, known: bool) -> Over {
    let has = |text: &str| reason.contains(text);
    if has("kicked") || has("flood") {
        Over::Ended { kicked: true }
    } else if known {
        if reason == "closed" { Over::Ended { kicked: false } } else { Over::Lost }
    } else if has("meeting server") || has("nobody hosts") {
        Over::Refused(Refusal::Other { why: reason.to_owned() })
    } else if has("full") {
        Over::Refused(Refusal::Full)
    } else if has("password") {
        Over::Refused(Refusal::Password)
    } else if has("key") {
        Over::Refused(Refusal::Key)
    } else if has("did not answer") {
        Over::Refused(Refusal::NoAnswer)
    } else {
        Over::Refused(Refusal::Other { why: reason.to_owned() })
    }
}

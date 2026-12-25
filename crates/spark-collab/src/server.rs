//! The host: the one place where the operations and files of everyone are put in order. It knows people by number and
//! leaves the network to [`crate::session`]; the host's own editor is person 1 and talks to it like the others.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use spark_core::NodeId;
use spark_core::file_tx::Revision;

use crate::files::{self, Entry, Files};
use crate::merge::{self, Side};
use crate::model::{Model, Op};
use crate::protocol::{Announce, Blob, DocEvent, Down, HOST, PROTOCOL, Person, Refusal, Uid, Up, plain};

const COLOURS: [[f32; 3]; 10] = [
    [0.36, 0.67, 1.0],
    [1.0, 0.58, 0.25],
    [0.45, 0.85, 0.45],
    [0.95, 0.45, 0.75],
    [0.98, 0.84, 0.3],
    [0.62, 0.5, 1.0],
    [0.3, 0.85, 0.82],
    [1.0, 0.42, 0.42],
    [0.72, 0.8, 0.35],
    [0.8, 0.68, 0.55],
];

struct Live {
    model: Model,
    epoch: u64,
    seq: u64,
    open: BTreeSet<u32>,
    locks: BTreeMap<NodeId, u32>,
    /// The last batch of every editor.
    last: HashMap<Uid, u64>,
}

struct Member {
    person: Person,
    uid: Uid,
}

pub struct Server {
    project: String,
    version: String,
    files: Files,
    /// What everyone has or is getting.
    known: BTreeMap<String, Entry>,
    live: BTreeMap<String, Live>,
    people: BTreeMap<u32, Member>,
    next_epoch: u64,
    backup: PathBuf,
    pub out: Vec<(u32, Down)>,
    announce: Announce,
}

fn is_document(path: &str) -> bool {
    path.ends_with(".scene") || path.ends_with(".prefab")
}

impl Server {
    pub fn new(
        project: String,
        version: String,
        files: Files,
        known: BTreeMap<String, Entry>,
        (uid, name): (Uid, &str),
        announce: Announce,
    ) -> Self {
        let backup = files::backup_folder(files.root());
        // Another life of the same document must not have the number of the one before.
        let next_epoch =
            spark_core::clock::SystemTime::now().duration_since(spark_core::clock::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64);
        let person = Person { id: HOST, name: plain(name, 40), colour: COLOURS[0], online: true };
        let people = BTreeMap::from([(HOST, Member { person, uid })]);
        Self { project, version, files, known, live: BTreeMap::new(), people, next_epoch, backup, out: Vec::new(), announce }
    }

    pub fn files(&mut self) -> &mut Files {
        &mut self.files
    }

    pub fn known(&self) -> impl Iterator<Item = &String> {
        self.known.keys()
    }

    pub fn knows(&self, path: &str) -> bool {
        self.known.contains_key(path)
    }

    pub fn is_member(&self, who: u32) -> bool {
        self.people.get(&who).is_some_and(|m| m.person.online)
    }

    fn all(&mut self, message: &Down) {
        let online = self.people.values().filter(|m| m.person.online).map(|m| m.person.id);
        self.out.extend(online.map(|id| (id, message.clone())));
    }

    pub fn tell_people(&mut self) {
        let people = self.people.values().map(|m| m.person.clone()).collect();
        self.all(&Down::People { people });
    }

    fn doc(&mut self, path: &str, event: &DocEvent) {
        let Some(live) = self.live.get(path) else { return };
        self.out.extend(live.open.iter().map(|id| (*id, Down::Doc { path: path.to_owned(), event: event.clone() })));
    }

    /// `who` is gone. Their locks go too; what they did stays.
    pub fn leave(&mut self, who: u32) {
        let Some(member) = self.people.get_mut(&who) else { return };
        member.person.online = false;
        self.people.remove(&who);
        let paths: Vec<String> = self.live.keys().cloned().collect();
        for path in paths {
            self.close(who, &path);
        }
        self.tell_people();
    }

    pub fn handle(&mut self, who: u32, message: Up) {
        if let Up::Hello { protocol, version, uid, name } = message {
            return self.hello(who, (protocol, version), uid, &name);
        }
        if !self.is_member(who) {
            return;
        }
        match message {
            Up::Hello { .. } => {}
            Up::Open { path, mine } => {
                if let Err(why) = self.open(who, &path, mine.filter(|_| who == HOST)) {
                    self.out.push((who, Down::Doc { path, event: DocEvent::Failed { why } }));
                }
            }
            Up::Close { path } => self.close(who, &path),
            Up::Batch { path, epoch, no, ops } => self.batch(who, &path, (epoch, no), ops),
            Up::Save { path } => self.save(who, &path),
            Up::Lock { path, node, on } => self.lock(who, &path, node, on),
            Up::Chat { text } => {
                let text = plain(&text, 2000);
                let name = self.people.get(&who).map(|m| m.person.name.clone()).unwrap_or_default();
                if !text.is_empty() {
                    self.all(&Down::Chat { from: who, name, text });
                }
            }
            // The session sends files, only what is missing arrives here.
            Up::Need { path } => {
                let entry = self.known.get(&path).copied();
                self.out.push((who, Down::Changed { path, entry, by: HOST }));
            }
            Up::Remove { path, base } => self.remove(who, &path, base),
        }
    }

    fn hello(&mut self, who: u32, (protocol, version): (u32, String), uid: Uid, name: &str) {
        if protocol != PROTOCOL || version != self.version {
            let refusal = Refusal::Version { host: self.version.clone() };
            self.out.push((who, Down::Refuse { refusal }));
            return;
        }
        // The same editor after its connection was lost: the old one is not needed any more.
        let old: Vec<u32> = self.people.values().filter(|m| m.uid == uid && m.person.id != who).map(|m| m.person.id).collect();
        for id in old.into_iter().filter(|id| *id != HOST) {
            self.leave(id);
        }
        let used: Vec<[f32; 3]> = self.people.values().map(|m| m.person.colour).collect();
        let colour = COLOURS.into_iter().find(|c| !used.contains(c)).unwrap_or(COLOURS[who as usize % COLOURS.len()]);
        let name = Some(plain(name, 40)).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("#{who}"));
        self.people.insert(who, Member { person: Person { id: who, name, colour, online: true }, uid });
        let files = self.known.iter().map(|(path, entry)| (path.clone(), *entry)).collect();
        self.out.push((who, Down::Welcome { you: who, project: self.project.clone(), files }));
        self.tell_people();
    }

    // ------------------------------------------------------------------ documents

    fn open(&mut self, who: u32, path: &str, mine: Option<Box<Model>>) -> Result<(), String> {
        files::check_path(path)?;
        if !is_document(path) {
            return Err(format!("'{path}' is not a scene"));
        }
        if !self.live.contains_key(path) {
            let model = match mine {
                Some(model) => *model,
                None => self.read_model(path)?,
            };
            self.next_epoch += 1;
            let live = Live { model, epoch: self.next_epoch, seq: 0, open: BTreeSet::new(), locks: BTreeMap::new(), last: HashMap::new() };
            self.live.insert(path.to_owned(), live);
        }
        let uid = self.people.get(&who).map(|m| m.uid.clone()).unwrap_or_default();
        let Some(live) = self.live.get_mut(path) else { return Ok(()) };
        live.open.insert(who);
        let last = live.last.get(&uid).copied().unwrap_or(0);
        let model = Box::new(live.model.clone());
        let locks = live.locks.iter().map(|(node, who)| (node.clone(), *who)).collect();
        let snapshot = DocEvent::Snapshot { epoch: live.epoch, seq: live.seq, last, model };
        for event in [snapshot, DocEvent::Locks { locks }] {
            self.out.push((who, Down::Doc { path: path.to_owned(), event }));
        }
        Ok(())
    }

    fn read_model(&mut self, path: &str) -> Result<Model, String> {
        let bytes = files::read(self.files.root(), path)?.ok_or_else(|| format!("there is no '{path}'"))?;
        let text = std::str::from_utf8(&bytes).map_err(|_| format!("'{path}' is not a text"))?;
        let loaded = spark_scene::parse(text).map_err(|e| format!("'{path}': {e}"))?;
        Ok(Model::from_file(&loaded.file))
    }

    fn close(&mut self, who: u32, path: &str) {
        let Some(live) = self.live.get_mut(path) else { return };
        if !live.open.remove(&who) {
            return;
        }
        let locks = live.locks.len();
        live.locks.retain(|_, owner| *owner != who);
        let changed = locks != live.locks.len();
        if live.open.is_empty() {
            // Nobody has it in front any more, so nobody could save it later.
            if live.model.is_unsaved() {
                self.save(HOST, path);
            } else {
                self.live.remove(path);
            }
        } else if changed {
            self.tell_locks(path);
        }
    }

    fn tell_locks(&mut self, path: &str) {
        let Some(live) = self.live.get(path) else { return };
        let locks = live.locks.iter().map(|(node, who)| (node.clone(), *who)).collect();
        self.doc(path, &DocEvent::Locks { locks });
    }

    fn lock(&mut self, who: u32, path: &str, node: NodeId, on: bool) {
        let Some(live) = self.live.get_mut(path).filter(|l| l.open.contains(&who)) else { return };
        let owner = live.locks.get(&node).copied();
        if on && owner.is_none() && live.model.item(&node).is_some() {
            live.locks.insert(node, who);
        } else if !on && (owner == Some(who) || who == HOST) {
            live.locks.remove(&node);
        }
        self.tell_locks(path);
    }

    fn batch(&mut self, who: u32, path: &str, (epoch, no): (u64, u64), ops: Vec<Op>) {
        let uid = self.people.get(&who).map(|m| m.uid.clone()).unwrap_or_default();
        let Some(live) = self.live.get_mut(path).filter(|l| l.epoch == epoch && l.open.contains(&who)) else { return };
        // Sent again after the connection was lost.
        if live.last.get(&uid).is_some_and(|last| *last >= no) {
            return;
        }
        live.last.insert(uid, no);
        if let Some((node, owner)) = held(live, who, &ops) {
            let event = DocEvent::Refused { epoch, no, node, who: owner };
            self.out.push((who, Down::Doc { path: path.to_owned(), event }));
            return;
        }
        self.order(who, path, no, ops);
    }

    fn order(&mut self, author: u32, path: &str, no: u64, ops: Vec<Op>) {
        let Some(live) = self.live.get_mut(path) else { return };
        for op in &ops {
            live.model.apply(op);
        }
        live.seq += 1;
        let locks = live.locks.len();
        live.locks.retain(|node, _| live.model.item(node).is_some());
        let fewer = locks != live.locks.len();
        let event = DocEvent::Ordered { epoch: live.epoch, seq: live.seq, author, no, ops };
        self.doc(path, &event);
        if fewer {
            self.tell_locks(path);
        }
    }

    /// The session ends: what is open only in other editors is written, so that the project of the host is complete.
    pub fn finish(&mut self) {
        let theirs = |live: &Live| !live.open.contains(&HOST) && live.model.is_unsaved();
        let paths: Vec<String> = self.live.iter().filter(|(_, live)| theirs(live)).map(|(path, _)| path.clone()).collect();
        for path in paths {
            self.save(HOST, &path);
        }
    }

    fn save(&mut self, who: u32, path: &str) {
        // What someone else wrote into the file meanwhile becomes part of the document first.
        self.touched(path);
        let Some(live) = self.live.get_mut(path) else { return };
        let written = live.model.to_text().and_then(|text| {
            let now = self.files.look(path)?.map(|e| e.hash);
            if now != Some(Revision::of(text.as_bytes())) {
                files::write(self.files.root(), path, now, text.as_bytes())?;
            }
            Ok(())
        });
        if let Err(why) = written {
            self.out.push((who, Down::Doc { path: path.to_owned(), event: DocEvent::Failed { why } }));
            return;
        }
        live.model.mark_saved();
        self.doc(path, &DocEvent::Saved { by: who });
        self.announce(who, path);
        if self.live.get(path).is_some_and(|l| l.open.is_empty()) {
            self.live.remove(path);
        }
    }

    // ------------------------------------------------------------------ files

    /// Tells everyone what the file is now.
    fn announce(&mut self, by: u32, path: &str) {
        let entry = match self.files.look(path) {
            Ok(entry) => entry,
            Err(why) => {
                log::warn!("collaboration: {why}");
                return;
            }
        };
        if self.known.get(path) == entry.as_ref() {
            return;
        }
        match entry {
            Some(entry) => _ = self.known.insert(path.to_owned(), entry),
            None => _ = self.known.remove(path),
        }
        self.all(&Down::Changed { path: path.to_owned(), entry, by });
    }

    /// The host's own editor wrote the document itself; the file has nothing the document does not have.
    pub fn wrote(&mut self, path: &str, hash: Revision) {
        if let Ok(Some(entry)) = self.files.look(path)
            && entry.hash == hash
        {
            self.known.insert(path.to_owned(), entry);
            self.all(&Down::Changed { path: path.to_owned(), entry: Some(entry), by: HOST });
        }
    }

    /// Something on the host's disk may have changed: another program, git, the host's own editor.
    pub fn touched(&mut self, path: &str) {
        if files::check_path(path).is_err() {
            return;
        }
        let Ok(now) = self.files.look(path) else { return };
        if now.as_ref() == self.known.get(path) {
            return;
        }
        if self.live.contains_key(path) && now.is_some() {
            let read = files::read(self.files.root(), path).ok().flatten();
            if let Some(bytes) = read {
                self.known.insert(path.to_owned(), Entry { hash: Revision::of(&bytes), size: bytes.len() as u64 });
                self.document_takes(HOST, path, &bytes);
                self.all(&Down::Changed { path: path.to_owned(), entry: self.known.get(path).copied(), by: HOST });
                return;
            }
        }
        self.announce(HOST, path);
    }

    /// A new version of the file of an open document: its edits go into the document, which is saved then, so that the
    /// document and the file do not drift apart.
    fn document_takes(&mut self, by: u32, path: &str, bytes: &[u8]) -> bool {
        let Some(live) = self.live.get(path) else { return false };
        let parsed = std::str::from_utf8(bytes).ok().and_then(|text| spark_scene::parse(text).ok());
        let Some(loaded) = parsed else {
            log::warn!("collaboration: '{path}' was changed outside and cannot be read; the open document stays");
            return false;
        };
        let saved = live.model.saved();
        let ops = saved.ops_to(&saved.adopt_order(&loaded.file));
        if !ops.is_empty() {
            self.order(by, path, 0, ops);
            let Some(live) = self.live.get_mut(path) else { return false };
            if let Ok(text) = live.model.to_text() {
                let now = self.files.look(path).ok().flatten().map(|e| e.hash);
                match files::write(self.files.root(), path, now, text.as_bytes()) {
                    Ok(()) => live.model.mark_saved(),
                    Err(why) => {
                        log::warn!("collaboration: {why}");
                        return false;
                    }
                }
                self.doc(path, &DocEvent::Saved { by });
                self.announce(by, path);
            }
        }
        true
    }

    fn remove(&mut self, who: u32, path: &str, base: Revision) {
        if files::check_path(path).is_err() {
            return;
        }
        self.touched(path);
        // An edit of someone else is worth more than deleting.
        if self.known.get(path).is_some_and(|now| now.hash == base) {
            if let Err(why) = files::remove(self.files.root(), path) {
                log::warn!("collaboration: {why}");
            }
            self.announce(who, path);
        }
        self.taken(who, path, false);
    }

    fn taken(&mut self, who: u32, path: &str, clash: bool) {
        let entry = self.known.get(path).copied();
        self.out.push((who, Down::Taken { path: path.to_owned(), entry, clash }));
    }

    /// A version of a file from someone.
    pub fn blob(&mut self, who: u32, blob: Blob) {
        let path = blob.path.as_str();
        if !self.is_member(who) || files::check_path(path).is_err() {
            return;
        }
        self.touched(path);
        let new = Revision::of(&blob.bytes);
        self.files.remember(new, &blob.bytes);
        let now = self.known.get(path).copied();
        let total: u64 = self.known.values().map(|e| e.size).sum();
        if now.is_none() && (self.known.len() >= files::MOST || total + blob.bytes.len() as u64 > files::PROJECT) {
            log::warn!("collaboration: '{path}' is not taken, the project is too large");
            return self.taken(who, path, false);
        }
        if now.is_some_and(|n| n.hash == new) {
            return self.taken(who, path, false);
        }
        if self.live.contains_key(path) && (blob.mine == Some(false) || self.document_takes(who, path, &blob.bytes)) {
            return self.taken(who, path, false);
        }
        let straight = match now {
            // Deleted by someone, edited by someone else: the edit stays.
            None => true,
            Some(now) => Some(now.hash) == blob.base,
        };
        let merged = if straight { Some((blob.bytes.clone(), 0)) } else { self.merge(&blob) };
        let bytes = match (merged, blob.mine) {
            (Some((bytes, conflicts)), decided) if conflicts == 0 || decided.is_some() => bytes,
            (None, Some(true)) => blob.bytes.clone(),
            (None, Some(false)) => return self.taken(who, path, false),
            _ => return self.taken(who, path, true),
        };
        (self.announce)(path);
        let done = files::back_up(self.files.root(), &self.backup, path)
            .and_then(|()| files::write(self.files.root(), path, now.map(|n| n.hash), &bytes));
        if let Err(why) = done {
            log::warn!("collaboration: {why}");
        }
        self.announce(who, path);
        self.taken(who, path, false);
    }

    fn merge(&mut self, blob: &Blob) -> Option<(Vec<u8>, usize)> {
        let base = self.files.remembered(blob.base?)?;
        let now = files::read(self.files.root(), &blob.path).ok()??;
        let prefer = if blob.mine == Some(false) { Side::Ours } else { Side::Theirs };
        merge::merge(&blob.path, &base, &now, &blob.bytes, prefer).map(|m| (m.bytes, m.conflicts))
    }
}

/// The first node of `ops` that someone else has locked.
fn held(live: &Live, who: u32, ops: &[Op]) -> Option<(NodeId, u32)> {
    let other = |id: &NodeId| live.locks.get(id).filter(|owner| **owner != who).map(|owner| (id.clone(), *owner));
    if live.locks.is_empty() {
        return None;
    }
    ops.iter().find_map(|op| match op {
        Op::Delete { node } => live.model.branch(node).into_iter().find_map(|item| other(&item.node.id)),
        Op::Set { node, .. } => node.as_ref().and_then(other),
        Op::Move { node, .. } => other(node),
        Op::Create { .. } => None,
    })
}

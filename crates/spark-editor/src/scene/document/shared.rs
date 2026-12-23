//! A document several people edit at the same time (`spark-collab`, ADR 0018).
//!
//! The edits still go through the commands and the history of the document. What they changed is read from the world
//! and sent as operations, and the operations of the others are shown in the world. Undo takes the operations of a
//! step back, not the state of the world, so the work of the others stays.

use std::collections::BTreeMap;

use eframe::egui::Color32;
use spark_collab::{Camera, Change, DocEvent, Mirror, Model, Op, Replica, Rollback, Update};

use super::*;
use crate::i18n::{t, tf};

/// What the workspace has to send or show.
#[derive(Debug)]
pub(crate) enum Outgoing {
    Edit { epoch: u64, no: u64, ops: Vec<Op> },
}

/// Someone else who has the same document open.
pub(crate) struct Peer {
    pub name: String,
    pub colour: Color32,
    pub selected: Vec<NodeId>,
    pub camera: Option<Camera>,
}

pub(super) struct Shared {
    /// This person in the session.
    me: u32,
    /// The name the session knows the file by.
    name: String,
    /// `None` until the host has sent the document.
    copy: Option<(Replica, Mirror)>,
    /// Has the document of the present connection.
    online: bool,
    /// What the undo steps changed, by the state they led to; and what brings an undone step back.
    done: BTreeMap<u64, Vec<Change>>,
    undone: BTreeMap<u64, Vec<Change>>,
    /// Nodes other people changed.
    others: HashSet<NodeId>,
    locks: BTreeMap<NodeId, (u32, String)>,
    peers: Vec<Peer>,
    out: Vec<Outgoing>,
    notices: Vec<String>,
    /// This revision was written to the disk; the host has not said "saved" yet.
    written: Option<u64>,
    /// The person has to decide about edits that collide.
    question: bool,
    /// A file arrived: what could not be shown is tried again.
    retry: bool,
    /// Something had no place while files were still on their way.
    unfinished: bool,
}

fn nodes_of(cmd: &Command, out: &mut HashSet<NodeId>, placed: &mut bool) {
    let mut list = Vec::new();
    tools::leaves(cmd, &mut list);
    for cmd in list {
        *placed |= matches!(cmd, Command::Spawn { .. } | Command::Delete { .. } | Command::Reparent { .. });
        out.extend(tools::subject(cmd).cloned());
    }
    spawned_ids(cmd, out);
}

impl SceneDocument {
    /// The name of the document in the session, while it is shared.
    pub(crate) fn shared_name(&self) -> Option<&str> {
        self.shared.as_ref().map(|s| s.name.as_str())
    }

    /// Shared, and the document of the host is here.
    pub(crate) fn is_shared(&self) -> bool {
        self.shared.as_ref().is_some_and(|s| s.copy.is_some())
    }

    /// Edits the host has not confirmed.
    pub(crate) fn unconfirmed(&self) -> usize {
        self.shared.as_ref().and_then(|s| s.copy.as_ref()).map_or(0, |(copy, _)| copy.waiting())
    }

    /// The document as operations see it, with what is not saved.
    fn as_model(&mut self) -> Result<Model, String> {
        let (text, _) = self.file_text()?;
        let now = spark_scene::parse(&text).map_err(|e| e.to_string())?.file;
        let disk = file_tx::read_optional(&self.path).ok().flatten().and_then(|bytes| String::from_utf8(bytes).ok());
        let saved = disk.and_then(|text| spark_scene::parse(&text).ok()).map(|l| l.file);
        let mut model = Model::from_file(saved.as_ref().unwrap_or(&SceneFile::new(self.kind)));
        let now = model.adopt_order(&now);
        for op in model.ops_to(&now) {
            model.apply(&op);
        }
        Ok(model)
    }

    /// The document becomes a shared one as soon as the host answers. Returns the model for the host, whose unsaved
    /// edits are part of the session.
    pub(crate) fn share(&mut self, me: u32, hosting: bool) -> Result<Option<Box<Model>>, String> {
        let model = if hosting { Some(Box::new(self.as_model()?)) } else { None };
        self.end_group();
        self.history.seal();
        if let Some(shared) = &mut self.shared {
            shared.me = me;
            return Ok(model);
        }
        self.shared = Some(Shared {
            me,
            name: self.game_path(),
            copy: None,
            online: false,
            done: BTreeMap::new(),
            undone: BTreeMap::new(),
            others: HashSet::new(),
            locks: BTreeMap::new(),
            peers: Vec::new(),
            out: Vec::new(),
            notices: Vec::new(),
            written: None,
            question: false,
            retry: false,
            unfinished: false,
        });
        Ok(model)
    }

    /// The session is over for this document. It stays as it is, with its unsaved edits.
    pub(crate) fn unshare(&mut self) {
        let Some(shared) = self.shared.take() else { return };
        let Some((copy, _)) = shared.copy else { return };
        let unsaved = copy.is_unsaved() && shared.written != Some(self.revision);
        if !shared.others.is_empty() {
            // The steps know nothing of what the others did.
            self.history = History::default();
            self.prefab_steps.clear();
            self.prefab_pre.clear();
            self.notes.clear();
        }
        self.saved_state = if unsaved { u64::MAX } else { self.history.state_id() };
        self.disk = file_tx::read_revision(&self.path).unwrap_or(self.disk);
        self.conflict = false;
    }

    /// The connection is gone; edits are collected.
    pub(crate) fn shared_offline(&mut self) {
        if let Some(shared) = &mut self.shared {
            shared.online = false;
            shared.out.clear();
        }
    }

    pub(crate) fn take_outgoing(&mut self) -> Vec<Outgoing> {
        self.shared.as_mut().map(|s| std::mem::take(&mut s.out)).unwrap_or_default()
    }

    pub(crate) fn take_notices(&mut self) -> Vec<String> {
        self.shared.as_mut().map(|s| std::mem::take(&mut s.notices)).unwrap_or_default()
    }

    /// Edits made without a connection collide with those of the others: see [`SceneDocument::settle_offline`].
    pub(crate) fn has_offline_question(&self) -> bool {
        self.shared.as_ref().is_some_and(|s| s.question)
    }

    /// Who has locked the node, if it is someone else.
    pub(crate) fn locked_by(&self, id: &NodeId) -> Option<&str> {
        let shared = self.shared.as_ref()?;
        shared.locks.get(id).filter(|(who, _)| *who != shared.me).map(|(_, name)| name.as_str())
    }

    /// Whether this person has locked the node for the others.
    pub(crate) fn locked_by_me(&self, id: &NodeId) -> bool {
        self.shared.as_ref().is_some_and(|s| s.locks.get(id).is_some_and(|(who, _)| *who == s.me))
    }

    pub(crate) fn set_peers(&mut self, peers: Vec<Peer>) {
        if let Some(shared) = &mut self.shared {
            shared.peers = peers;
        }
    }

    pub(crate) fn peers(&self) -> &[Peer] {
        self.shared.as_ref().map_or(&[], |s| &s.peers)
    }

    pub(super) fn has_shared_locks(&self) -> bool {
        self.shared.as_ref().is_some_and(|s| s.locks.values().any(|(who, _)| *who != s.me))
    }

    /// Whether the node (or the instance it came with) is locked by someone else.
    pub(super) fn shared_lock(&self, id: &NodeId) -> Option<String> {
        let owner = self.world.prefab_owner(id).unwrap_or(id);
        self.locked_by(owner).map(|name| tf("collab.locked_by", &[("name", &name), ("node", &self.display_name(owner))]))
    }

    pub(super) fn shared_dirty(&self) -> Option<bool> {
        let shared = self.shared.as_ref()?;
        let (copy, _) = shared.copy.as_ref()?;
        Some(copy.is_unsaved() && shared.written != Some(self.revision))
    }

    pub(super) fn shared_text(&self) -> Option<Result<String, String>> {
        self.shared.as_ref()?.copy.as_ref().map(|(copy, _)| copy.model().to_text())
    }

    /// Writes the shared document to this disk at once; the host writes and spreads it too.
    pub(super) fn save_shared(&mut self, text: &str) -> Result<(), String> {
        let now = file_tx::read_revision(&self.path).map_err(|e| e.to_string())?;
        self.disk = Some(file_tx::save(&self.path, now, text.as_bytes()).map_err(|e| e.to_string())?);
        self.conflict = false;
        self.end_group();
        self.history.seal();
        if let Some(shared) = &mut self.shared {
            shared.written = Some(self.revision);
        }
        Ok(())
    }

    // ------------------------------------------------------------------ own edits

    /// A local edit is in the world: it goes to the others too. `cmd` = what was applied, `None` = look at everything.
    pub(super) fn share_edit(&mut self, cmd: Option<&Command>, changed: &[NodeId]) {
        if !self.is_shared() {
            return;
        }
        let mut touched: HashSet<NodeId> = changed.iter().cloned().collect();
        let mut placed = false;
        match cmd {
            Some(cmd) => nodes_of(cmd, &mut touched, &mut placed),
            None => {
                let seen = self.shared.as_ref().and_then(|s| s.copy.as_ref()).map(|(copy, _)| copy.model().ids());
                touched.extend(seen.into_iter().flatten().cloned());
                touched.extend(Mirror::all(&self.world));
                placed = true;
            }
        }
        let state = self.history.state_id();
        let Some(shared) = &mut self.shared else { return };
        let Some((copy, mirror)) = &mut shared.copy else { return };
        let ops = mirror.read(&mut self.world, &mut self.prefab_loader.pinned(), copy.model(), &touched, placed);
        if ops.is_empty() {
            return;
        }
        let Some((no, changes)) = copy.edit(ops.clone()) else { return };
        shared.undone.clear();
        spark_collab::squash(shared.done.entry(state).or_default(), changes);
        if shared.online && !copy.is_held() {
            shared.out.push(Outgoing::Edit { epoch: copy.epoch(), no, ops });
        }
    }

    /// Makes the shared document into this one, as own edits.
    pub(super) fn share_text(&mut self, text: &str) -> Result<(), String> {
        let file = spark_scene::parse(text).map_err(|e| e.to_string())?.file;
        let Some(shared) = &mut self.shared else { return Ok(()) };
        let Some((copy, _)) = &mut shared.copy else { return Ok(()) };
        let ops = copy.model().ops_to(&copy.model().adopt_order(&file));
        let Some((no, _, before)) = copy.edit_unseen(ops.clone()) else { return Ok(()) };
        if shared.online && !copy.is_held() {
            shared.out.push(Outgoing::Edit { epoch: copy.epoch(), no, ops });
        }
        self.show_update(&before);
        Ok(())
    }

    // ------------------------------------------------------------------ what the others did

    /// Shows in the world what `update` changed in the document.
    fn show_update(&mut self, before: &Rollback) {
        if before.is_empty() {
            return;
        }
        let Some(shared) = &mut self.shared else { return };
        let Some((copy, mirror)) = &mut shared.copy else { return };
        let done = mirror.write(&mut self.world, &mut self.prefab_loader.pinned(), copy.model(), before, &shared.name);
        // Not only files can be missing: two edits that met can leave a node without a place.
        shared.retry |= mirror.is_waiting();
        self.applied.extend(done.commands);
        self.remember_instances();
        self.after_change();
    }

    /// `people` = the names of everyone, for locks.
    pub(crate) fn shared_event(&mut self, event: DocEvent, people: &dyn Fn(u32) -> String) {
        let Some(shared) = &mut self.shared else { return };
        match event {
            DocEvent::Snapshot { epoch, seq, last, model } => {
                shared.online = true;
                self.take_snapshot((epoch, seq, last), &model);
            }
            DocEvent::Ordered { epoch, seq, author, no, ops } => {
                let me = shared.me;
                let Some((copy, _)) = shared.copy.as_mut().filter(|(copy, _)| copy.epoch() == epoch) else { return };
                let mine = (author == me && no > 0).then_some(no);
                if author != me {
                    shared.others.extend(ops.iter().filter_map(|op| op.node().cloned()));
                }
                let Update { before, lost } = copy.ordered(seq, mine, &ops);
                if lost > 0 {
                    shared.notices.push(tf("collab.lost_edits", &[("name", &people(author))]));
                }
                self.show_update(&before);
            }
            DocEvent::Refused { epoch, no, node, who } => {
                let Some((copy, _)) = shared.copy.as_mut().filter(|(copy, _)| copy.epoch() == epoch) else { return };
                let update = copy.refused(no);
                let name = self.display_name(&node);
                let notice = tf("collab.locked_by", &[("name", &people(who)), ("node", &name)]);
                if let Some(shared) = &mut self.shared {
                    shared.notices.push(notice);
                }
                self.show_update(&update.before);
            }
            DocEvent::Saved { .. } => {
                if let Some((copy, _)) = &mut shared.copy {
                    copy.saved();
                    shared.written = None;
                    self.disk = file_tx::read_revision(&self.path).unwrap_or(self.disk);
                    self.conflict = false;
                }
            }
            DocEvent::Locks { locks } => {
                shared.locks = locks.into_iter().map(|(node, who)| (node, (who, people(who)))).collect();
            }
            DocEvent::Failed { why } => {
                shared.written = None;
                // A scene that is only here is asked for again once it is saved.
                if shared.copy.is_some() {
                    shared.notices.push(why);
                }
            }
        }
    }

    fn take_snapshot(&mut self, (epoch, seq, last): (u64, u64, u64), theirs: &Model) {
        let first = self.shared.as_ref().is_some_and(|s| s.copy.is_none());
        if first {
            // What this editor shows becomes the document by the same way as the edits of others.
            let file = match self.file_text().and_then(|(text, _)| spark_scene::parse(&text).map_err(|e| e.to_string())) {
                Ok(loaded) => loaded.file,
                Err(why) => {
                    log::warn!("{}: {why}", self.name);
                    SceneFile::new(self.kind)
                }
            };
            let model = theirs.adopt_order(&file);
            let mirror = Mirror::new(&mut self.world, &mut self.prefab_loader.pinned(), &model);
            if let Some(shared) = &mut self.shared {
                shared.copy = Some((Replica::new(epoch, seq, model, last + 1), mirror));
            }
        }
        let Some(shared) = &mut self.shared else { return };
        let Some((copy, _)) = &mut shared.copy else { return };
        let Update { before, lost } = copy.rejoin(epoch, seq, theirs, last);
        shared.others.extend(before.nodes().cloned());
        shared.written = None;
        shared.question = copy.is_held();
        if lost > 0 {
            shared.notices.push(t("collab.lost_offline").to_owned());
        }
        self.send_unconfirmed();
        self.show_update(&before);
    }

    fn send_unconfirmed(&mut self) {
        let Some(shared) = &mut self.shared else { return };
        let Some((copy, _)) = &shared.copy else { return };
        let epoch = copy.epoch();
        shared.out = copy.unconfirmed().map(|(no, ops)| Outgoing::Edit { epoch, no, ops: ops.to_vec() }).collect();
    }

    /// The answer to [`SceneDocument::has_offline_question`].
    pub(crate) fn settle_offline(&mut self, keep_mine: bool) {
        let Some(shared) = &mut self.shared else { return };
        let Some((copy, _)) = &mut shared.copy else { return };
        shared.question = false;
        let update = copy.settle(keep_mine);
        self.send_unconfirmed();
        self.show_update(&update.before);
    }

    /// Files changed: prefabs and models that were missing may be here now.
    pub(super) fn shared_files_changed(&mut self, reloaded: bool) {
        let Some(shared) = &mut self.shared else { return };
        let Some((copy, mirror)) = &mut shared.copy else { return };
        if reloaded {
            mirror.look_again(&mut self.world, &mut self.prefab_loader.pinned(), copy.model());
        }
        shared.retry = true;
    }

    /// Tries to show what waits for files. `complete` = nothing is on its way any more: what still cannot be shown then
    /// refers to something that does not exist.
    pub(crate) fn mend_shared(&mut self, complete: bool) {
        let Some(shared) = &mut self.shared else { return };
        let Some((copy, mirror)) = &mut shared.copy else { return };
        let later = std::mem::take(&mut shared.unfinished) && complete;
        if !std::mem::take(&mut shared.retry) && !later {
            return;
        }
        let mut commands = Vec::new();
        if mirror.is_waiting() {
            commands = mirror.retry(&mut self.world, &mut self.prefab_loader.pinned(), copy.model(), &shared.name).commands;
        }
        let ops = if complete { mirror.repairs(&mut self.prefab_loader.pinned(), copy.model()) } else { Vec::new() };
        shared.unfinished = !complete;
        let mut before = Rollback::default();
        if let Some((no, _, back)) = (!ops.is_empty()).then(|| copy.edit_unseen(ops.clone())).flatten() {
            before = back;
            if shared.online && !copy.is_held() {
                shared.out.push(Outgoing::Edit { epoch: copy.epoch(), no, ops });
            }
        }
        if !commands.is_empty() {
            self.applied.extend(commands);
            self.remember_instances();
            self.after_change();
        }
        self.show_update(&before);
    }

    // ------------------------------------------------------------------ undo

    fn say(&mut self, key: &'static str) {
        if let Some(shared) = &mut self.shared {
            shared.notices.push(t(key).to_owned());
        }
    }

    /// Takes own `changes` back in the document and the world. Returns what does the opposite.
    fn take_back(&mut self, changes: &[Change]) -> Vec<Change> {
        let Some(shared) = &mut self.shared else { return Vec::new() };
        let Some((copy, _)) = &mut shared.copy else { return Vec::new() };
        let (no, before, done, kept) = copy.revert(changes);
        if let Some(no) = no
            && shared.online
            && !copy.is_held()
        {
            let ops = copy.ops_of(no).to_vec();
            shared.out.push(Outgoing::Edit { epoch: copy.epoch(), no, ops });
        }
        self.show_update(&before);
        if kept > 0 {
            self.say("collab.undo_kept");
        }
        done
    }

    pub(super) fn undo_shared(&mut self) -> Result<Option<String>, String> {
        let steps = self.history.undo_steps();
        let Some(step) = steps.last() else { return Ok(None) };
        let state = step.state();
        let before = steps.len().checked_sub(2).map_or(self.history.base_state(), |i| steps[i].state());
        let label = self.prefab_steps.get(&state).map_or_else(|| step.label.clone(), |s| s.label.clone());
        let inverse = step.inverse.clone();
        let Some(shared) = &mut self.shared else { return Ok(None) };
        let covered: Vec<u64> = shared.done.keys().copied().filter(|s| *s == state || (*s > before && *s < state)).collect();
        let changes: Vec<Change> = covered.iter().filter_map(|s| shared.done.remove(s)).flatten().collect();
        if !changes.is_empty() {
            let back = self.take_back(&changes);
            if let Some(shared) = &mut self.shared {
                shared.undone.insert(state, back);
            }
            self.history.step_back();
            return Ok(Some(label));
        }
        // A step from before the document was shared. Its inverse is right as long as nobody else was there.
        let (mut touched, mut placed) = (HashSet::new(), false);
        nodes_of(&inverse, &mut touched, &mut placed);
        let foreign = touched.iter().any(|id| shared.others.contains(id)) || self.prefab_steps.contains_key(&state);
        if foreign || self.world.apply(&inverse).is_err() {
            self.history.step_back();
            self.say("collab.undo_lost");
            return Ok(Some(label));
        }
        self.after_change();
        self.applied.push(inverse.clone());
        self.history.step_back();
        // Without the entry in `done`, which belongs to steps that were made.
        let now = self.history.state_id();
        self.share_edit(Some(&inverse), &[]);
        if let Some(shared) = &mut self.shared
            && let Some(changes) = shared.done.remove(&now)
        {
            shared.undone.insert(state, changes);
        }
        Ok(Some(label))
    }

    pub(super) fn redo_shared(&mut self) -> Result<Option<String>, String> {
        let Some(step) = self.history.redo_steps().last() else { return Ok(None) };
        let state = step.state();
        let label = self.prefab_steps.get(&state).map_or_else(|| step.label.clone(), |s| s.label.clone());
        let changes = self.shared.as_mut().and_then(|s| s.undone.remove(&state));
        match changes {
            Some(changes) => {
                let back = self.take_back(&changes);
                if let Some(shared) = &mut self.shared {
                    shared.done.insert(state, back);
                }
            }
            None => self.say("collab.undo_lost"),
        }
        self.history.step_forward();
        Ok(Some(label))
    }
}

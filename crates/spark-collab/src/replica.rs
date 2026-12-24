//! One editor's copy of a shared document: what the host has confirmed, and on top of it the person's own operations
//! that are still on their way.

use std::collections::VecDeque;

use crate::model::{Change, Model, Op, Rollback, overlap};

struct Pending {
    /// The number the author gave the batch.
    no: u64,
    ops: Vec<Op>,
    back: Rollback,
    /// It did something when it was last applied.
    worked: bool,
}

/// What a message changed here.
#[derive(Debug, Default)]
pub struct Update {
    /// The document as it was, for the nodes that changed; the scene of the editor follows.
    pub before: Rollback,
    /// Own operations that no longer do anything: someone deleted what they were about.
    pub lost: usize,
}

pub struct Replica {
    /// One life of the document on the host. It changes when the host loads the file again.
    epoch: u64,
    seq: u64,
    model: Model,
    pending: VecDeque<Pending>,
    next: u64,
    /// The edits made without a connection wait for an answer: they collide with what the others did.
    held: bool,
    /// What the others did meanwhile.
    news: Vec<Op>,
}

impl Replica {
    /// `next` numbers this editor's batches; it goes on from document to document.
    pub fn new(epoch: u64, seq: u64, model: Model, next: u64) -> Self {
        Self { epoch, seq, model, pending: VecDeque::new(), next: next.max(1), held: false, news: Vec::new() }
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn next(&self) -> u64 {
        self.next
    }

    /// Differs from the file on disk.
    pub fn is_unsaved(&self) -> bool {
        self.model.is_unsaved()
    }

    /// Own batches the host has not confirmed yet, unless they wait for an answer.
    pub fn unconfirmed(&self) -> impl Iterator<Item = (u64, &[Op])> {
        self.pending.iter().filter(|_| !self.held).map(|p| (p.no, p.ops.as_slice()))
    }

    pub fn waiting(&self) -> usize {
        self.pending.len()
    }

    pub fn is_held(&self) -> bool {
        self.held
    }

    fn push(&mut self, ops: Vec<Op>, back: Rollback) -> u64 {
        let no = self.next;
        self.next += 1;
        self.pending.push_back(Pending { no, ops, back, worked: true });
        no
    }

    /// Applies an own edit at once. Returns its number and what it changed; `None` = nothing changed.
    pub fn edit(&mut self, ops: Vec<Op>) -> Option<(u64, Vec<Change>)> {
        self.edit_unseen(ops).map(|(no, changes, _)| (no, changes))
    }

    /// The same for operations the world does not show yet; also returns what was there before.
    pub fn edit_unseen(&mut self, ops: Vec<Op>) -> Option<(u64, Vec<Change>, Rollback)> {
        let (changes, back) = self.model.record(|m| ops.iter().flat_map(|op| m.apply(op)).collect::<Vec<_>>());
        if changes.is_empty() {
            return None;
        }
        Some((self.push(ops, back.clone()), changes, back))
    }

    /// The operations of an own batch that is on its way.
    pub fn ops_of(&self, no: u64) -> &[Op] {
        self.pending.iter().find(|own| own.no == no).map_or(&[], |own| &own.ops)
    }

    /// Takes own `changes` back where nobody changed the same since. Returns what must be shown, the changes this made
    /// (reverting them is the redo) and how many were left alone.
    pub fn revert(&mut self, changes: &[Change]) -> (Option<u64>, Rollback, Vec<Change>, usize) {
        let ((ops, done, kept), back) = self.model.record(|m| m.revert(changes));
        let no = (!done.is_empty()).then(|| self.push(ops, back.clone()));
        (no, back, done, kept)
    }

    /// Changes the confirmed document below the own operations.
    fn beneath(&mut self, change: impl FnOnce(&mut Model, &mut VecDeque<Pending>)) -> Update {
        let pending = &mut self.pending;
        let (lost, before) = self.model.record(|model| {
            for own in pending.iter().rev() {
                model.roll_back(&own.back);
            }
            change(model, pending);
            let mut lost = 0;
            for own in pending.iter_mut() {
                let (worked, back) = model.record(|m| own.ops.iter().fold(false, |any, op| !m.apply(op).is_empty() | any));
                lost += usize::from(own.worked && !worked);
                own.worked = worked;
                own.back = back;
            }
            lost
        });
        Update { before, lost }
    }

    /// The host put a batch in its place. `mine` = the number, when this editor sent it.
    pub fn ordered(&mut self, seq: u64, mine: Option<u64>, ops: &[Op]) -> Update {
        self.seq = seq;
        if let Some(no) = mine
            && self.pending.front().is_some_and(|own| own.no == no)
        {
            // It already stands right after what was confirmed.
            self.pending.pop_front();
            return Update::default();
        }
        self.beneath(|model, pending| {
            pending.retain(|own| Some(own.no) != mine);
            for op in ops {
                model.apply(op);
            }
        })
    }

    /// The host did not take a batch (a node is locked): it is undone here.
    pub fn refused(&mut self, no: u64) -> Update {
        self.beneath(|_, pending| pending.retain(|own| own.no != no))
    }

    /// The file on disk is the confirmed document now.
    pub fn saved(&mut self) {
        self.beneath(|model, _| model.mark_saved());
    }

    /// The document of the host after the connection was gone. `last` is the last own batch it has.
    pub fn rejoin(&mut self, epoch: u64, seq: u64, theirs: &Model, last: u64) -> Update {
        let same = epoch == self.epoch;
        (self.epoch, self.seq) = (epoch, seq);
        let mut news = Vec::new();
        let update = self.beneath(|model, pending| {
            news = model.ops_to(theirs);
            model.become_other(theirs);
            if same {
                pending.retain(|own| own.no > last);
            }
        });
        let collides = |op: &Op| news.iter().any(|new| overlap(op, new));
        self.next = self.next.max(last + 1);
        self.held = self.pending.iter().flat_map(|own| &own.ops).any(collides);
        self.news = news;
        update
    }

    /// The person decided about the edits that collide: sends them, or drops the ones that do.
    pub fn settle(&mut self, keep_mine: bool) -> Update {
        let news = std::mem::take(&mut self.news);
        if !std::mem::take(&mut self.held) || keep_mine {
            return Update::default();
        }
        self.beneath(|_, pending| {
            for own in pending.iter_mut() {
                own.ops.retain(|op| !news.iter().any(|new| overlap(op, new)));
            }
            pending.retain(|own| !own.ops.is_empty());
        })
    }
}

//! Undo / redo of commands (ADR 0005, section 2).
//!
//! A [`History`] is the undo stack of one document. Record every applied command with [`History::record`] (or let
//! [`History::apply`] apply and record in one call). Undo applies the stored inverse, redo re-applies the command.
//!
//! Dragging a gizmo sends many `SetProperty` commands for the same node and path; they coalesce into one undo step
//! (the first inverse, the last value). A step ends when something else is recorded, on undo / redo, or when the UI
//! calls [`History::seal`] (mouse released). This is the explicit merge key of the ADR: `(node, path)`. A drag of
//! several selected nodes is a `Batch` of `SetProperty` commands; consecutive batches that set the same properties
//! of the same nodes coalesce the same way.
//!
//! [`History::state_id`] names the document state the history is at, so an editor knows whether the document differs
//! from what it saved (also after undoing back to the saved state).

use crate::command::{Applied, Command, CommandError};
use crate::node_id::NodeId;
use crate::world::World;

/// One undo step.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Shown in the UI ("Set transform.position").
    pub label: String,
    /// Re-applied by redo (generated ids made explicit).
    pub forward: Command,
    /// Applied by undo.
    pub inverse: Command,
    /// Consecutive commands with the same key coalesce: the `(node, path)` of a `SetProperty`, or of every
    /// `SetProperty` of a `Batch` made only of them (in order). `None` = never coalesces.
    pub merge_key: Option<Vec<(NodeId, String)>>,
    /// The document state after this step (see [`History::state_id`]).
    state: u64,
}

impl Entry {
    /// The document state after this step (compare with [`History::state_id`] at the time of a save).
    pub fn state(&self) -> u64 {
        self.state
    }
}

/// The coalescing key of a command: see [`Entry::merge_key`].
fn merge_key(cmd: &Command) -> Option<Vec<(NodeId, String)>> {
    match cmd {
        Command::SetProperty { node, path, .. } => Some(vec![(node.clone(), path.clone())]),
        Command::Batch(cmds) if !cmds.is_empty() => cmds
            .iter()
            .map(|c| match c {
                Command::SetProperty { node, path, .. } => Some((node.clone(), path.clone())),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// Undo / redo stacks of one document.
#[derive(Clone, Debug)]
pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    limit: usize,
    /// The next record starts a new step even if its merge key matches the last one.
    sealed: bool,
    /// The state the document is in when every step is undone (see [`History::state_id`]).
    base_state: u64,
    /// Last state id handed out.
    last_state: u64,
    /// An open group: its label and how many undo steps there were when it began (see [`History::begin_group`]).
    group: Option<(String, usize)>,
}

impl Default for History {
    fn default() -> Self {
        Self::new(1000)
    }
}

impl History {
    /// A history that keeps at most `limit` undo steps (the oldest are dropped).
    pub fn new(limit: usize) -> Self {
        Self { undo: Vec::new(), redo: Vec::new(), limit: limit.max(1), sealed: true, base_state: 0, last_state: 0, group: None }
    }

    fn new_state(&mut self) -> u64 {
        self.last_state += 1;
        self.last_state
    }

    /// Identifies the document state the history is at. Every recorded command (also one that coalesces into the
    /// current step) gives a new id; undo and redo move between the ids of the states they return to. An editor
    /// remembers the id when it saves: the document has unsaved changes exactly while `state_id()` differs, so
    /// undoing back to the saved state makes it clean again. A new history starts at 0; [`History::clear`] starts a
    /// new state (what was saved before it is not this document any more).
    pub fn state_id(&self) -> u64 {
        self.undo.last().map_or(self.base_state, |e| e.state)
    }

    /// The state the document is in when every step is undone.
    pub fn base_state(&self) -> u64 {
        self.base_state
    }

    /// The undo steps, oldest first (for a history panel).
    pub fn undo_steps(&self) -> &[Entry] {
        &self.undo
    }

    /// The undone steps, the next one to redo last.
    pub fn redo_steps(&self) -> &[Entry] {
        &self.redo
    }

    /// Stages a rewrite of both stacks without recording an edit or moving the saved-state IDs. The caller
    /// publishes the rewritten history only if the external change it describes can also be applied.
    pub fn try_map_commands<E>(&self, mut map: impl FnMut(&mut Command, &str) -> Result<(), E>) -> Result<Self, E> {
        let mut history = self.clone();
        for entry in history.undo.iter_mut().chain(&mut history.redo) {
            map(&mut entry.forward, &entry.label)?;
            map(&mut entry.inverse, &entry.label)?;
        }
        history.seal();
        Ok(history)
    }

    /// Applies `cmd` to the world and records it. Nothing is recorded on error.
    pub fn apply(&mut self, world: &mut World, cmd: Command) -> Result<Applied, CommandError> {
        let applied = world.apply(&cmd)?;
        self.record(cmd, applied.clone());
        Ok(applied)
    }

    /// Records a command that was applied with [`World::apply`]. Clears the redo stack.
    pub fn record(&mut self, cmd: Command, applied: Applied) {
        self.redo.clear();
        let forward = applied.resolved.unwrap_or(cmd);
        let key = merge_key(&forward);
        let state = self.new_state();
        if let (false, Some(k), Some(last)) = (self.sealed, &key, self.undo.last_mut())
            && last.merge_key.as_ref() == Some(k)
        {
            last.forward = forward; // keeps the first inverse: undo goes back to before the drag
            last.state = state;
            return;
        }
        self.sealed = false;
        let label = forward.label();
        self.undo.push(Entry { label, forward, inverse: applied.inverse, merge_key: key, state });
        if self.undo.len() > self.limit {
            // The oldest step can no longer be undone: the state after it is as far back as undo goes now.
            self.base_state = self.undo.remove(0).state;
            if let Some((_, start)) = &mut self.group {
                *start = start.saturating_sub(1);
            }
        }
    }

    /// Starts a group: every step recorded until [`History::end_group`] becomes ONE undo step called `label`, so a
    /// whole edit made of many commands (an assistant's answer, a paste, a tool that builds a level) is undone with one
    /// undo. Groups do not nest: a second `begin_group` ends the open one first.
    pub fn begin_group(&mut self, label: impl Into<String>) {
        self.end_group();
        self.sealed = true;
        self.group = Some((label.into(), self.undo.len()));
    }

    /// Ends the open group: the steps recorded since [`History::begin_group`] fold into one (its forward is their
    /// commands in order, its inverse their inverses in reverse order, both as a `Batch`). A group that recorded one
    /// step keeps it with the group's label; an empty group leaves no step. No-op without an open group.
    pub fn end_group(&mut self) {
        let Some((label, start)) = self.group.take() else { return };
        self.sealed = true;
        if self.undo.len() <= start {
            return;
        }
        let steps: Vec<Entry> = self.undo.drain(start..).collect();
        let state = steps.last().map_or(self.base_state, |e| e.state);
        let (forward, inverse) = if let [e] = steps.as_slice() {
            (e.forward.clone(), e.inverse.clone())
        } else {
            let inverses: Vec<Command> = steps.iter().rev().map(|e| e.inverse.clone()).collect();
            (Command::Batch(steps.into_iter().map(|e| e.forward).collect()), Command::Batch(inverses))
        };
        self.undo.push(Entry { label, forward, inverse, merge_key: None, state });
    }

    /// Folds every step recorded after the document was in `state` into one step called `label`: what a tool made with
    /// several edits, each of which may itself be a step or a group, is undone at once.
    pub fn fold_since(&mut self, state: u64, label: impl Into<String>) {
        self.end_group();
        let start = match self.undo.iter().position(|e| e.state == state) {
            Some(at) => at + 1,
            None if state == self.base_state => 0,
            None => return,
        };
        self.group = Some((label.into(), start));
        self.end_group();
    }

    /// Whether a group is open (see [`History::begin_group`]).
    pub fn in_group(&self) -> bool {
        self.group.is_some()
    }

    /// Ends the current step: the next `SetProperty` starts a new undo step even for the same node and path.
    pub fn seal(&mut self) {
        self.sealed = true;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Label of the step undo would revert.
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|e| e.label.as_str())
    }

    /// Label of the step redo would re-apply.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }

    /// Number of undo steps.
    pub fn len(&self) -> usize {
        self.undo.len()
    }

    pub fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }

    /// Forgets everything (after a scene load or a hot reload: old node ids may be gone).
    pub fn clear(&mut self) {
        self.group = None;
        self.undo.clear();
        self.redo.clear();
        self.sealed = true;
        self.base_state = self.new_state();
    }

    /// Moves the last step to the redo stack without applying anything: the caller took it back in its own way (a
    /// document several people edit, where the exact inverse would undo the work of the others too).
    pub fn step_back(&mut self) -> bool {
        self.end_group();
        self.sealed = true;
        let Some(step) = self.undo.pop() else { return false };
        self.redo.push(step);
        true
    }

    /// The other way round: the last undone step is done again, by the caller.
    pub fn step_forward(&mut self) -> bool {
        self.end_group();
        self.sealed = true;
        let Some(step) = self.redo.pop() else { return false };
        self.undo.push(step);
        true
    }

    /// Reverts the last step. Returns the nodes that changed (empty when there was nothing to undo). On error the
    /// step stays on the undo stack.
    pub fn undo(&mut self, world: &mut World) -> Result<Vec<NodeId>, CommandError> {
        self.end_group();
        self.sealed = true;
        let Some(e) = self.undo.pop() else { return Ok(Vec::new()) };
        match world.apply(&e.inverse) {
            Ok(a) => {
                self.redo.push(e);
                Ok(a.changed)
            }
            Err(err) => {
                self.undo.push(e);
                Err(err)
            }
        }
    }

    /// Re-applies the last undone step. Returns the nodes that changed. On error the step stays on the redo stack.
    pub fn redo(&mut self, world: &mut World) -> Result<Vec<NodeId>, CommandError> {
        self.end_group();
        self.sealed = true;
        let Some(e) = self.redo.pop() else { return Ok(Vec::new()) };
        match world.apply(&e.forward) {
            Ok(a) => {
                self.undo.push(e);
                Ok(a.changed)
            }
            Err(err) => {
                self.redo.push(e);
                Err(err)
            }
        }
    }
}

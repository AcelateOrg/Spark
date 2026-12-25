//! The shared form of a scene: the nodes of the file, without the contents of prefabs, and the operations on them.
//!
//! Every editor applies the same operations in the order the host gave them, and [`Model::apply`] decides from the
//! document alone what an operation does. So everyone ends with the same document, whatever was in conflict.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use spark_core::doc::{Environment, FileKind, FileNode, MAX_DEPTH, SceneFile, normalize_component};
use spark_core::registry::registry;
use spark_core::{NodeId, doc::RESERVED_COMPONENTS};
use spark_reflect::{Reflect, Value};

use crate::order;
use crate::wire::{BadMessage, Read, Reader, Wire, wire_enum, wire_struct};

/// First step of the path of a component of a node, and of an override of a prefab instance.
const COMPONENT: &str = "c";
const OVERRIDE: &str = "o";
/// First step of the path of a field of the environment.
const ENVIRONMENT: &str = "env";

/// A node of the file and its place among its siblings.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub node: FileNode,
    pub order: String,
}
wire_struct!(Item { node, order });

/// What belongs to the file and not to a node.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub kind: FileKind,
    pub name: String,
    pub comment: Vec<String>,
    /// The environment as a value, so that its fields are set one by one.
    pub environment: Value,
    pub sky_cubemap: Option<String>,
}
wire_struct!(Header { kind, name, comment, environment, sky_cubemap });

impl Header {
    pub fn of(file: &SceneFile) -> Self {
        let mut environment = file.environment;
        // A handle of this run; the path is kept beside it.
        if let Some(sky) = &mut environment.sky {
            sky.cubemap = None;
        }
        Self {
            kind: file.kind,
            name: file.name.clone(),
            comment: file.comment.clone(),
            environment: environment.to_value(),
            sky_cubemap: file.sky_cubemap.clone(),
        }
    }

    pub fn environment(&self) -> Environment {
        Environment::from_value(&self.environment).unwrap_or_default()
    }
}

/// Where a node hangs.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub parent: Option<NodeId>,
    /// The node of the prefab, when `parent` is an instance and the node hangs inside it.
    pub parent_in: Option<NodeId>,
    pub order: String,
}
wire_struct!(Place { parent, parent_in, order });

/// One edit of a document.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// Sets or (`None`) removes what `path` names; `node` is `None` for the file itself.
    Set {
        node: Option<NodeId>,
        path: Vec<String>,
        value: Option<Value>,
    },
    Create {
        item: Box<Item>,
    },
    /// With everything below it.
    Delete {
        node: NodeId,
    },
    Move {
        node: NodeId,
        to: Place,
    },
}
wire_enum!(Op { 0 => Set { node, path, value }, 1 => Create { item }, 2 => Delete { node }, 3 => Move { node, to } });

impl Op {
    pub fn node(&self) -> Option<&NodeId> {
        match self {
            Op::Set { node, .. } => node.as_ref(),
            Op::Create { item } => Some(&item.node.id),
            Op::Delete { node } | Op::Move { node, .. } => Some(node),
        }
    }
}

impl<T: Wire> Wire for Box<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.as_ref().put(out);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        T::get(from).map(Box::new)
    }
}

/// What an operation did, enough to take it back later.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Set {
        node: Option<NodeId>,
        path: Vec<String>,
        before: Option<Value>,
        after: Option<Value>,
    },
    Created(Vec<Arc<Item>>),
    /// The deleted nodes, parents first.
    Deleted(Vec<Arc<Item>>),
    Moved {
        node: NodeId,
        before: Place,
        after: Place,
    },
}

impl Change {
    pub fn node(&self) -> Option<&NodeId> {
        match self {
            Change::Set { node, .. } => node.as_ref(),
            Change::Created(items) | Change::Deleted(items) => items.first().map(|i| &i.node.id),
            Change::Moved { node, .. } => Some(node),
        }
    }
}

/// The items as they were before something: `None` = the node did not exist.
pub type Before = HashMap<NodeId, Option<Arc<Item>>>;

/// Undoes exactly what was recorded, whatever it was.
#[derive(Clone, Debug, Default)]
pub struct Rollback {
    items: Before,
    header: Option<Arc<Header>>,
}

impl Rollback {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.header.is_none()
    }

    pub fn nodes(&self) -> impl Iterator<Item = &NodeId> {
        self.items.keys()
    }

    pub(crate) fn items(&self) -> &Before {
        &self.items
    }

    pub(crate) fn header(&self) -> Option<&Arc<Header>> {
        self.header.as_ref()
    }
}

type Siblings = BTreeSet<(String, NodeId)>;

#[derive(Clone, Debug)]
pub struct Model {
    header: Arc<Header>,
    items: HashMap<NodeId, Arc<Item>>,
    children: HashMap<Option<NodeId>, Siblings>,
    /// Recording for the caller of [`Model::record`].
    log: Option<Rollback>,
    /// How the file on disk differs: the items as they are there.
    unsaved: Before,
    saved_header: Option<Arc<Header>>,
}

impl PartialEq for Model {
    /// The same document; what is recorded or saved does not count.
    fn eq(&self, other: &Self) -> bool {
        self.header == other.header && self.items == other.items
    }
}

impl Wire for Model {
    fn put(&self, out: &mut Vec<u8>) {
        self.header.as_ref().put(out);
        let items: Vec<&Arc<Item>> = self.in_order();
        (items.len() as u64).put(out);
        items.iter().for_each(|i| i.put(out));
        // What is not saved yet, so that a person who joins sees the same "unsaved" mark.
        self.saved_header.as_deref().cloned().put(out);
        let mut unsaved: Vec<_> = self.unsaved.iter().map(|(id, i)| (id.clone(), i.as_deref().cloned())).collect();
        unsaved.sort_by(|a, b| a.0.cmp(&b.0));
        unsaved.put(out);
    }

    fn get(from: &mut Reader<'_>) -> Read<Self> {
        let mut model = Self::empty(Header::get(from)?);
        for item in Vec::<Item>::get(from)? {
            model.place(item.node.id.clone(), Some(Arc::new(item)));
        }
        // Nodes in a ring, or below one that is not there: what walks the tree would never end or never find them.
        if model.in_order().len() != model.len() {
            return Err(BadMessage("a document is not a tree"));
        }
        let saved = Option::<Header>::get(from)?.map(Arc::new);
        let unsaved = Vec::<(NodeId, Option<Item>)>::get(from)?;
        model.saved_header = saved;
        model.unsaved = unsaved.into_iter().map(|(id, i)| (id, i.map(Arc::new))).collect();
        Ok(model)
    }
}

impl Model {
    fn empty(header: Header) -> Self {
        Self {
            header: Arc::new(header),
            items: HashMap::new(),
            children: HashMap::new(),
            log: None,
            unsaved: HashMap::new(),
            saved_header: None,
        }
    }

    /// The document of a file as it is written: instances of prefabs are one node.
    pub fn from_file(file: &SceneFile) -> Self {
        let mut model = Self::empty(Header::of(file));
        let mut counts: HashMap<&Option<NodeId>, usize> = HashMap::new();
        file.nodes.iter().for_each(|n| *counts.entry(&n.parent).or_default() += 1);
        let mut keys: HashMap<_, _> = counts.into_iter().map(|(parent, count)| (parent, order::spread(count))).collect();
        for node in &file.nodes {
            let order = keys.get_mut(&node.parent).and_then(Iterator::next).unwrap_or_default();
            model.place(node.id.clone(), Some(Arc::new(Item { node: tidy(node), order })));
        }
        model.unsaved.clear();
        model
    }

    /// The file: parents before their children, siblings in their order.
    pub fn to_file(&self) -> SceneFile {
        let mut file = SceneFile::new(self.header.kind);
        file.name = self.header.name.clone();
        file.comment = self.header.comment.clone();
        file.environment = self.header.environment();
        file.sky_cubemap = self.header.sky_cubemap.clone();
        file.nodes = self.in_order().into_iter().map(|i| i.node.clone()).collect();
        file
    }

    /// The text of the file. It is the same in every editor that has this document.
    pub fn to_text(&self) -> Result<String, String> {
        if self.header.kind == FileKind::Prefab {
            let roots = self.children(None).count();
            if roots != 1 {
                return Err(format!(
                    "a prefab has exactly one root node, this one has {roots}: put everything under one node (drag the others onto it)"
                ));
            }
        }
        spark_scene::to_string(&self.to_file()).map_err(|e| e.to_string())
    }

    pub fn header(&self) -> &Arc<Header> {
        &self.header
    }

    pub fn item(&self, id: &NodeId) -> Option<&Arc<Item>> {
        self.items.get(id)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The nodes below `parent` (`None` = the roots), in order.
    pub fn children(&self, parent: Option<&NodeId>) -> impl DoubleEndedIterator<Item = &NodeId> {
        self.children.get(&parent.cloned()).into_iter().flatten().map(|(_, id)| id)
    }

    /// The node and everything below it, parents first.
    pub fn branch<'a>(&'a self, id: &'a NodeId) -> Vec<&'a Arc<Item>> {
        self.walk(vec![id])
    }

    pub fn ids(&self) -> impl Iterator<Item = &NodeId> {
        self.items.keys()
    }

    fn in_order(&self) -> Vec<&Arc<Item>> {
        self.walk(self.children(None).rev().collect())
    }

    fn walk<'a>(&'a self, mut todo: Vec<&'a NodeId>) -> Vec<&'a Arc<Item>> {
        let mut out = Vec::new();
        while let Some(id) = todo.pop() {
            let Some(item) = self.items.get(id) else { continue };
            out.push(item);
            todo.extend(self.children(Some(id)).rev());
        }
        out
    }

    pub(crate) fn depth(&self, id: &NodeId) -> usize {
        std::iter::successors(self.items.get(id), |i| i.node.parent.as_ref().and_then(|p| self.items.get(p))).take(MAX_DEPTH + 1).count()
    }

    fn height(&self, id: &NodeId) -> usize {
        let mut deepest = 0;
        let mut todo = vec![(id, 1)];
        while let Some((id, depth)) = todo.pop() {
            deepest = deepest.max(depth);
            todo.extend(self.children(Some(id)).map(|c| (c, depth + 1)));
        }
        deepest
    }

    /// Whether `id` is `above` or below it.
    fn is_below(&self, id: &NodeId, above: &NodeId) -> bool {
        let mut at = Some(id);
        for _ in 0..=MAX_DEPTH {
            match at {
                Some(id) if id == above => return true,
                Some(id) => at = self.items.get(id).and_then(|i| i.node.parent.as_ref()),
                None => return false,
            }
        }
        true
    }

    // ------------------------------------------------------------------ the one place that changes items

    fn place(&mut self, id: NodeId, item: Option<Arc<Item>>) {
        let old = match &item {
            Some(new) => self.items.insert(id.clone(), new.clone()),
            None => self.items.remove(&id),
        };
        if let Some(log) = &mut self.log {
            log.items.entry(id.clone()).or_insert_with(|| old.clone());
        }
        let spot = |i: &Arc<Item>| (i.node.parent.clone(), i.order.clone());
        let (from, to) = (old.as_ref().map(spot), item.as_ref().map(spot));
        if from != to {
            if let Some((parent, order)) = from
                && let Some(list) = self.children.get_mut(&parent)
            {
                list.remove(&(order, id.clone()));
                if list.is_empty() {
                    self.children.remove(&parent);
                }
            }
            if let Some((parent, order)) = to {
                self.children.entry(parent).or_default().insert((order, id.clone()));
            }
        }
        let saved = self.unsaved.entry(id.clone()).or_insert(old);
        if *saved == item {
            self.unsaved.remove(&id);
        }
    }

    fn set_header(&mut self, header: Header) {
        let old = std::mem::replace(&mut self.header, Arc::new(header));
        if let Some(log) = &mut self.log {
            log.header.get_or_insert_with(|| old.clone());
        }
        if self.saved_header.get_or_insert(old) == &self.header {
            self.saved_header = None;
        }
    }

    /// Runs `edit` and says how to take it back exactly.
    pub fn record<R>(&mut self, edit: impl FnOnce(&mut Self) -> R) -> (R, Rollback) {
        let outer = self.log.replace(Rollback::default());
        let result = edit(self);
        let done = self.log.take().unwrap_or_default();
        if let Some(mut outer) = outer {
            for (id, item) in &done.items {
                outer.items.entry(id.clone()).or_insert_with(|| item.clone());
            }
            outer.header = outer.header.or_else(|| done.header.clone());
            self.log = Some(outer);
        }
        (result, done)
    }

    pub fn roll_back(&mut self, done: &Rollback) {
        for (id, item) in &done.items {
            self.place(id.clone(), item.clone());
        }
        if let Some(header) = &done.header {
            self.set_header(header.as_ref().clone());
        }
    }

    // ------------------------------------------------------------------ saved or not

    /// The document is what the file on disk has.
    pub fn mark_saved(&mut self) {
        self.unsaved.clear();
        self.saved_header = None;
    }

    pub fn is_unsaved(&self) -> bool {
        !self.unsaved.is_empty() || self.saved_header.is_some()
    }

    /// The document of the file on disk.
    pub fn saved(&self) -> Self {
        let mut saved = self.clone();
        saved.roll_back(&Rollback { items: self.unsaved.clone(), header: self.saved_header.clone() });
        saved.mark_saved();
        saved
    }

    /// Becomes the other document; a running [`Model::record`] sees only what differs.
    pub fn become_other(&mut self, other: &Self) {
        let ids: HashSet<NodeId> = self.items.keys().chain(other.items.keys()).cloned().collect();
        for id in ids {
            if self.items.get(&id) != other.items.get(&id) {
                self.place(id.clone(), other.items.get(&id).cloned());
            }
        }
        if self.header != other.header {
            self.set_header(other.header.as_ref().clone());
        }
        self.unsaved = other.unsaved.clone();
        self.saved_header = other.saved_header.clone();
    }

    // ------------------------------------------------------------------ operations

    /// Applies an operation. The result is empty when it does nothing here: its node is gone, someone else already did
    /// the same, or the result would not be a valid document.
    pub fn apply(&mut self, op: &Op) -> Vec<Change> {
        match op {
            Op::Set { node: None, path, value } => self.set_in_header(path, value).into_iter().collect(),
            Op::Set { node: Some(node), path, value } => self.set_in_node(node, path, value),
            Op::Create { item } => self.create(item).into_iter().collect(),
            Op::Delete { node } => {
                let gone: Vec<Arc<Item>> = self.branch(node).into_iter().cloned().collect();
                for item in gone.iter().rev() {
                    self.place(item.node.id.clone(), None);
                }
                if gone.is_empty() { Vec::new() } else { vec![Change::Deleted(gone)] }
            }
            Op::Move { node, to } => self.move_to(node, to).into_iter().collect(),
        }
    }

    /// Whether something can hang there.
    fn is_place(&self, to: &Place) -> bool {
        if !order::is_key(&to.order) {
            return false;
        }
        let Some(parent) = &to.parent else { return to.parent_in.is_none() };
        let Some(item) = self.items.get(parent) else { return false };
        match &to.parent_in {
            None => true,
            Some(inner) => item.node.prefab.is_some() && !is_taken_out(&item.node, inner),
        }
    }

    fn create(&mut self, item: &Item) -> Option<Change> {
        let id = &item.node.id;
        let place = place_of(item);
        if self.items.contains_key(id) || NodeId::new(id.as_str()).is_err() || !self.is_place(&place) {
            return None;
        }
        if place.parent.as_ref().is_some_and(|p| self.depth(p) >= MAX_DEPTH) {
            return None;
        }
        let mut node = tidy(&item.node);
        for (name, value) in &mut node.components {
            *value = normalize_component(name, value).ok()?;
        }
        if has(&node, "body") {
            node.components.retain(|(name, _)| name != "body2d");
        }
        let made = Arc::new(Item { node, order: item.order.clone() });
        self.place(id.clone(), Some(made.clone()));
        Some(Change::Created(vec![made]))
    }

    fn move_to(&mut self, id: &NodeId, to: &Place) -> Option<Change> {
        let old = self.items.get(id)?.clone();
        let before = place_of(&old);
        if before == *to || !self.is_place(to) {
            return None;
        }
        if let Some(parent) = &to.parent
            && (self.is_below(parent, id) || self.depth(parent) + self.height(id) > MAX_DEPTH)
        {
            return None;
        }
        let mut item = old.as_ref().clone();
        item.node.parent = to.parent.clone();
        item.node.parent_in = to.parent_in.clone();
        item.order = to.order.clone();
        self.place(id.clone(), Some(Arc::new(item)));
        Some(Change::Moved { node: id.clone(), before, after: to.clone() })
    }

    fn set_in_header(&mut self, path: &[String], value: &Option<Value>) -> Option<Change> {
        let before = header_value(&self.header, path);
        if before == *value {
            return None;
        }
        let mut header = self.header.as_ref().clone();
        match (path.split_first()?, value) {
            ((head, []), Some(Value::Str(text))) if head == "name" => header.name = text.clone(),
            ((head, []), Some(list)) if head == "comment" => header.comment = texts(list)?,
            ((head, []), value) if head == "sky_cubemap" => {
                header.sky_cubemap = match value {
                    Some(Value::Asset(path)) => Some(path.clone()),
                    None => None,
                    _ => return None,
                }
            }
            ((head, rest), value) if head == ENVIRONMENT => {
                put_value(&mut header.environment, rest, value.clone())?;
                header.environment = Environment::from_value(&header.environment).ok()?.to_value();
            }
            _ => return None,
        }
        let after = header_value(&header, path);
        self.set_header(header);
        Some(Change::Set { node: None, path: path.to_vec(), before, after })
    }

    fn set_in_node(&mut self, id: &NodeId, path: &[String], value: &Option<Value>) -> Vec<Change> {
        let Some(old) = self.items.get(id).cloned() else { return Vec::new() };
        let before = node_value(&old.node, path);
        if before == *value {
            return Vec::new();
        }
        let mut node = old.node.clone();
        if set_field(&mut node, path, value).is_none() {
            return Vec::new();
        }
        let mut changes = Vec::new();
        // An object has one kind of body: the last one that was added stays.
        for (added, other) in [("body", "body2d"), ("body2d", "body")] {
            if path.len() == 2 && path[1] == added && path[0] == COMPONENT && has(&node, added) && has(&node, other) {
                let path = vec![COMPONENT.to_owned(), other.to_owned()];
                let before = node_value(&node, &path);
                node.components.retain(|(name, _)| name != other);
                changes.push(Change::Set { node: Some(id.clone()), path, before, after: None });
            }
        }
        // What goes with this value comes first in the list: undo has the place back before it needs it.
        changes.extend(self.let_go(&old.node, &node));
        let after = node_value(&node, path);
        changes.push(Change::Set { node: Some(id.clone()), path: path.to_vec(), before, after });
        self.place(id.clone(), Some(Arc::new(Item { node, order: old.order.clone() })));
        changes
    }

    /// An instance loses parts, or stops being an instance. Someone may have hung a node there at the same time, which
    /// would leave a file that cannot be read: below a deleted part it is deleted too, of an unpacked instance it hangs
    /// from the object itself.
    fn let_go(&mut self, old: &FileNode, new: &FileNode) -> Vec<Change> {
        let mut changes = Vec::new();
        if old.prefab.is_none() || (new.prefab.is_some() && old.overrides == new.overrides) {
            return changes;
        }
        let inside: Vec<Arc<Item>> = self
            .children(Some(&old.id))
            .filter_map(|id| self.items.get(id))
            .filter(|item| item.node.parent_in.as_ref().is_some_and(|inner| new.prefab.is_none() || is_taken_out(new, inner)))
            .cloned()
            .collect();
        for item in inside {
            let id = &item.node.id;
            if new.prefab.is_some() {
                changes.extend(self.apply(&Op::Delete { node: id.clone() }));
                continue;
            }
            let mut free = item.as_ref().clone();
            free.node.parent_in = None;
            changes.push(Change::Moved { node: id.clone(), before: place_of(&item), after: place_of(&free) });
            self.place(id.clone(), Some(Arc::new(free)));
        }
        if new.prefab.is_none() {
            // The overrides end with the instance, and it gets what every plain node has.
            let set = |head: &str, name: &str, before, after| {
                let path = vec![head.to_owned(), name.to_owned()];
                Change::Set { node: Some(old.id.clone()), path, before, after }
            };
            changes.extend(old.overrides.iter().map(|(key, value)| set(OVERRIDE, key, Some(value.clone()), None)));
            let added = new.components.iter().filter(|(name, _)| !has(old, name));
            changes.extend(added.map(|(name, value)| set(COMPONENT, name, None, Some(value.clone()))));
        }
        changes
    }

    pub fn value(&self, node: Option<&NodeId>, path: &[String]) -> Option<Value> {
        match node {
            None => header_value(&self.header, path),
            Some(id) => node_value(&self.items.get(id)?.node, path),
        }
    }

    // ------------------------------------------------------------------ taking back

    /// Takes `changes` back as far as nobody else changed the same since. Returns the operations that do it, what they
    /// changed (taking that back is the redo), and how much was left alone.
    pub fn revert(&mut self, changes: &[Change]) -> (Vec<Op>, Vec<Change>, usize) {
        let (mut ops, mut done, mut kept) = (Vec::new(), Vec::new(), 0);
        for change in changes.iter().rev() {
            let Some(list) = self.inverse(change) else {
                kept += 1;
                continue;
            };
            for op in list {
                done.extend(self.apply(&op));
                ops.push(op);
            }
        }
        (ops, done, kept)
    }

    fn inverse(&self, change: &Change) -> Option<Vec<Op>> {
        match change {
            Change::Set { node, path, before, after } => {
                if node.as_ref().is_some_and(|id| !self.items.contains_key(id)) || self.value(node.as_ref(), path) != *after {
                    return None;
                }
                Some(vec![Op::Set { node: node.clone(), path: path.clone(), value: before.clone() }])
            }
            Change::Created(items) => {
                let mine: HashMap<&NodeId, &Arc<Item>> = items.iter().map(|i| (&i.node.id, i)).collect();
                let mut ops = Vec::new();
                for item in items {
                    let below = item.node.parent.as_ref().is_some_and(|p| mine.contains_key(p));
                    let id = &item.node.id;
                    if below || !self.items.contains_key(id) {
                        continue;
                    }
                    // Work of others inside it is not thrown away.
                    if self.branch(id).iter().any(|now| mine.get(&now.node.id).is_none_or(|made| made.node != now.node)) {
                        return None;
                    }
                    ops.push(Op::Delete { node: id.clone() });
                }
                (!ops.is_empty()).then_some(ops)
            }
            Change::Deleted(items) => {
                let mut back: HashSet<&NodeId> = HashSet::new();
                let mut ops = Vec::new();
                for item in items.iter().filter(|i| !self.items.contains_key(&i.node.id)) {
                    let mut item = item.as_ref().clone();
                    let place = place_of(&item);
                    // The place can be gone meanwhile: the node comes back as a root then.
                    if !place.parent.as_ref().is_some_and(|p| back.contains(p)) && !self.is_place(&place) {
                        item.node.parent = None;
                        item.node.parent_in = None;
                    }
                    if let Some(original) = items.iter().find(|i| i.node.id == item.node.id) {
                        back.insert(&original.node.id);
                    }
                    ops.push(Op::Create { item: Box::new(item) });
                }
                (!ops.is_empty()).then_some(ops)
            }
            Change::Moved { node, before, after } => {
                let now = place_of(self.items.get(node)?);
                if now != *after || !self.is_place(before) || before.parent.as_ref().is_some_and(|p| self.is_below(p, node)) {
                    return None;
                }
                Some(vec![Op::Move { node: node.clone(), to: before.clone() }])
            }
        }
    }

    // ------------------------------------------------------------------ differences

    /// The operations that make this document into `other`.
    pub fn ops_to(&self, other: &Self) -> Vec<Op> {
        let mut ops = header_ops(&self.header, &other.header);
        for new in other.in_order() {
            let id = &new.node.id;
            match self.items.get(id) {
                None => ops.push(Op::Create { item: Box::new(new.as_ref().clone()) }),
                Some(old) if old == new => {}
                Some(old) => {
                    if place_of(old) != place_of(new) {
                        ops.push(Op::Move { node: id.clone(), to: place_of(new) });
                    }
                    ops.extend(node_ops(&old.node, &new.node));
                }
            }
        }
        // A part goes when everything that is to stay has left it.
        let takes_out = |op: &Op| matches!(op, Op::Set { path, value: Some(Value::Bool(true)), .. } if path.last().is_some_and(|key| key.ends_with("/node.removed")));
        let (last, mut ops): (Vec<Op>, Vec<Op>) = ops.into_iter().partition(takes_out);
        ops.extend(last);
        let gone = |id: &NodeId| !other.items.contains_key(id);
        for item in self.in_order() {
            if gone(&item.node.id) && !item.node.parent.as_ref().is_some_and(gone) {
                ops.push(Op::Delete { node: item.node.id.clone() });
            }
        }
        ops
    }

    /// Takes the keys of this document over where a file has the same order of siblings, so that reading a file again
    /// does not move every node.
    pub fn adopt_order(&self, file: &SceneFile) -> Self {
        let mut other = Self::from_file(file);
        let parents: Vec<Option<NodeId>> = other.children.keys().cloned().collect();
        for parent in parents {
            let list: Vec<NodeId> = other.children(parent.as_ref()).cloned().collect();
            let known = |id: &NodeId| self.items.get(id).filter(|i| i.node.parent == parent).map(|i| i.order.clone());
            for (id, order) in rekey(&list, known, 0) {
                if let Some(item) = other.items.get(&id).cloned() {
                    other.place(id, Some(Arc::new(Item { order, ..item.as_ref().clone() })));
                }
            }
        }
        other.mark_saved();
        other
    }
}

/// Keys for `list` in this order. Nodes whose `known` key fits keep it.
pub(crate) fn rekey(list: &[NodeId], known: impl Fn(&NodeId) -> Option<String>, salt: u64) -> Vec<(NodeId, String)> {
    let keys: Vec<Option<String>> = list.iter().map(known).collect();
    let borrowed: Vec<Option<&str>> = keys.iter().map(Option::as_deref).collect();
    let keep = order::in_order(&borrowed);
    let mut out: Vec<(NodeId, String)> = Vec::with_capacity(list.len());
    // The next key that stays, for every position.
    let mut next: Vec<Option<&str>> = vec![None; list.len()];
    let mut ahead = None;
    for (slot, (key, keep)) in next.iter_mut().zip(borrowed.iter().zip(&keep)).rev() {
        *slot = ahead;
        if *keep {
            ahead = *key;
        }
    }
    for (((id, key), keep), next) in list.iter().zip(&borrowed).zip(keep).zip(next) {
        let low = out.last().map(|(_, k)| k.as_str());
        let key = match key {
            Some(key) if keep => (*key).to_owned(),
            _ => order::between(low, next, salt.wrapping_add(out.len() as u64 * 977)).unwrap_or_else(|| "V".to_owned()),
        };
        out.push((id.clone(), key));
    }
    out
}

pub(crate) fn place_of(item: &Item) -> Place {
    Place { parent: item.node.parent.clone(), parent_in: item.node.parent_in.clone(), order: item.order.clone() }
}

fn has(node: &FileNode, component: &str) -> bool {
    node.component(component).is_some()
}

/// Whether the instance leaves out this node of its prefab, or the nested instance it is in. What hangs below such a node
/// inside the prefab only the file of the prefab tells: see `Mirror::repairs`.
pub(crate) fn is_taken_out(instance: &FileNode, inner: &NodeId) -> bool {
    instance.overrides.iter().any(|(key, value)| {
        *value == Value::Bool(true)
            && key
                .strip_suffix("/node.removed")
                .is_some_and(|gone| inner.as_str().strip_prefix(gone).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
    })
}

/// A node as the document keeps it: nothing of a live world, and lists in one order.
pub(crate) fn tidy(node: &FileNode) -> FileNode {
    let mut node = node.clone();
    node.member = None;
    node.replaced_components.clear();
    node.sort_components();
    node.overrides.sort_by(|a, b| a.0.cmp(&b.0));
    node.overrides.dedup_by(|a, b| a.0 == b.0);
    node
}

// ---------------------------------------------------------------------------------------------------------
// Values by path

fn texts(value: &Value) -> Option<Vec<String>> {
    let Value::List(list) = value else { return None };
    list.iter().map(|v| if let Value::Str(s) = v { Some(s.clone()) } else { None }).collect()
}

fn list(texts: &[String]) -> Value {
    Value::List(texts.iter().cloned().map(Value::Str).collect())
}

fn value_at<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, step| match value {
        Value::Map(pairs) => pairs.iter().find(|(key, _)| key == step).map(|(_, v)| v),
        _ => None,
    })
}

/// Sets or removes a value inside maps. `None` when what holds it is not there.
fn put_value(value: &mut Value, path: &[String], new: Option<Value>) -> Option<()> {
    let Some((step, rest)) = path.split_first() else {
        *value = new?;
        return Some(());
    };
    let Value::Map(pairs) = value else { return None };
    let at = pairs.iter().position(|(key, _)| key == step);
    if !rest.is_empty() {
        return put_value(&mut pairs[at?].1, rest, new);
    }
    match (at, new) {
        (Some(at), Some(new)) => pairs[at].1 = new,
        (Some(at), None) => {
            pairs.remove(at);
        }
        (None, Some(new)) => pairs.push((step.clone(), new)),
        (None, None) => return None,
    }
    Some(())
}

fn header_value(header: &Header, path: &[String]) -> Option<Value> {
    match path.split_first()? {
        (head, []) if head == "name" => Some(Value::Str(header.name.clone())),
        (head, []) if head == "comment" => Some(list(&header.comment)),
        (head, []) if head == "sky_cubemap" => header.sky_cubemap.clone().map(Value::Asset),
        (head, rest) if head == ENVIRONMENT => value_at(&header.environment, rest).cloned(),
        _ => None,
    }
}

fn node_value(node: &FileNode, path: &[String]) -> Option<Value> {
    match path.split_first()? {
        (head, []) => match head.as_str() {
            "name" => Some(Value::Str(node.name.clone())),
            "visible" => Some(Value::Bool(node.visible)),
            "tags" => Some(list(&node.tags)),
            "prefab" => node.prefab.clone().map(Value::Asset),
            _ => None,
        },
        (head, [key]) if head == OVERRIDE => node.overrides.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
        (head, [component, rest @ ..]) if head == COMPONENT => value_at(node.component(component)?, rest).cloned(),
        _ => None,
    }
}

/// `None` = this cannot be set here; the node may be half changed then.
fn set_field(node: &mut FileNode, path: &[String], value: &Option<Value>) -> Option<()> {
    match (path.split_first()?, value) {
        ((head, []), Some(Value::Str(text))) if head == "name" => node.name = text.clone(),
        ((head, []), Some(Value::Bool(on))) if head == "visible" => node.visible = *on,
        ((head, []), Some(tags)) if head == "tags" => node.tags = texts(tags)?,
        ((head, []), value) if head == "prefab" => match value {
            Some(Value::Asset(path)) => node.prefab = Some(path.clone()),
            None => {
                node.prefab = None;
                node.overrides.clear();
                // Every plain node has these.
                for (name, value) in FileNode::new(node.id.clone()).components {
                    if !has(node, &name) {
                        node.set_component(&name, value);
                    }
                }
            }
            _ => return None,
        },
        ((head, [key]), value) if head == OVERRIDE => {
            node.prefab.as_ref()?;
            node.overrides.retain(|(k, _)| k != key);
            if let Some(value) = value {
                let at = node.overrides.partition_point(|(k, _)| k < key);
                node.overrides.insert(at, (key.clone(), value.clone()));
            }
        }
        ((head, [component, rest @ ..]), value) if head == COMPONENT => {
            let whole = match (rest, value) {
                ([], None) => {
                    let required = !RESERVED_COMPONENTS.contains(&component.as_str()) && registry().component(component)?.required;
                    if required && node.prefab.is_none() {
                        return None;
                    }
                    node.components.retain(|(name, _)| name != component);
                    return Some(());
                }
                ([], Some(value)) => value.clone(),
                (rest, value) => {
                    let mut whole = node.component(component)?.clone();
                    put_value(&mut whole, rest, value.clone())?;
                    whole
                }
            };
            node.set_component(component, normalize_component(component, &whole).ok()?);
        }
        _ => return None,
    }
    Some(())
}

fn differences(path: &mut Vec<String>, old: &Value, new: &Value, out: &mut Vec<(Vec<String>, Option<Value>)>) {
    if old == new {
        return;
    }
    let (Value::Map(a), Value::Map(b)) = (old, new) else {
        out.push((path.clone(), Some(new.clone())));
        return;
    };
    for (key, _) in a.iter().filter(|(key, _)| !b.iter().any(|(k, _)| k == key)) {
        path.push(key.clone());
        out.push((path.clone(), None));
        path.pop();
    }
    for (key, value) in b {
        path.push(key.clone());
        match a.iter().find(|(k, _)| k == key) {
            Some((_, old)) => differences(path, old, value, out),
            None => out.push((path.clone(), Some(value.clone()))),
        }
        path.pop();
    }
}

pub(crate) fn header_ops(old: &Header, new: &Header) -> Vec<Op> {
    let mut out = Vec::new();
    for name in ["name", "comment", "sky_cubemap"] {
        let path = vec![name.to_owned()];
        let value = header_value(new, &path);
        if value != header_value(old, &path) {
            out.push((path, value));
        }
    }
    differences(&mut vec![ENVIRONMENT.to_owned()], &old.environment, &new.environment, &mut out);
    out.into_iter().map(|(path, value)| Op::Set { node: None, path, value }).collect()
}

/// The operations that turn the fields of one node into the other's; its place is not looked at.
pub(crate) fn node_ops(old: &FileNode, new: &FileNode) -> Vec<Op> {
    let mut out = Vec::new();
    // The prefab first: what follows depends on whether the node is an instance.
    for name in ["prefab", "name", "visible", "tags"] {
        let path = vec![name.to_owned()];
        let value = node_value(new, &path);
        if value != node_value(old, &path) {
            out.push((path, value));
        }
    }
    let path = |head: &str, name: &str| vec![head.to_owned(), name.to_owned()];
    for (name, _) in old.components.iter().filter(|(name, _)| !has(new, name)) {
        out.push((path(COMPONENT, name), None));
    }
    for (name, value) in &new.components {
        match old.component(name) {
            None => out.push((path(COMPONENT, name), Some(value.clone()))),
            // A mesh is a recipe as a whole.
            Some(before) if name == "mesh" && before != value => out.push((path(COMPONENT, name), Some(value.clone()))),
            Some(before) => differences(&mut path(COMPONENT, name), before, value, &mut out),
        }
    }
    let find = |node: &'_ FileNode, key: &str| node.overrides.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    for (key, _) in old.overrides.iter().filter(|(key, _)| find(new, key).is_none()) {
        out.push((path(OVERRIDE, key), None));
    }
    for (key, value) in new.overrides.iter().filter(|(key, value)| find(old, key).as_ref() != Some(value)) {
        out.push((path(OVERRIDE, key), Some(value.clone())));
    }
    out.into_iter().map(|(path, value)| Op::Set { node: Some(new.id.clone()), path, value }).collect()
}

/// Names what an operation writes, to find out whether two people changed the same.
pub(crate) fn touches(op: &Op) -> (Option<NodeId>, &[String]) {
    match op {
        Op::Set { node, path, .. } => (node.clone(), path),
        Op::Create { item } => (Some(item.node.id.clone()), &[]),
        Op::Delete { node } | Op::Move { node, .. } => (Some(node.clone()), &[]),
    }
}

/// Whether two operations disagree about something, so that the later one covers the earlier.
pub fn overlap(a: &Op, b: &Op) -> bool {
    if a == b {
        return false;
    }
    let ((node, path), (other, other_path)) = (touches(a), touches(b));
    if node != other {
        return false;
    }
    match (a, b) {
        (Op::Set { .. }, Op::Set { .. }) => path.iter().zip(other_path).all(|(x, y)| x == y),
        (Op::Set { .. }, Op::Move { .. }) | (Op::Move { .. }, Op::Set { .. }) => false,
        _ => true,
    }
}

/// Adds the changes of the next part of the same undo step. A value that is dragged is one change from its first to its
/// last value.
pub fn squash(list: &mut Vec<Change>, new: Vec<Change>) {
    for change in new {
        if let Change::Set { node, path, before, after } = &change {
            // The last change that has to do with the same value.
            let last = list.iter_mut().rev().find(|c| match c {
                Change::Set { node: n, path: p, .. } => n == node && p.iter().zip(path).all(|(a, b)| a == b),
                _ => true,
            });
            if let Some(Change::Set { path: p, after: a, node: n, .. }) = last
                && (&*n, &*p, &*a) == (node, path, before)
            {
                *a = after.clone();
                continue;
            }
        }
        list.push(change);
    }
}

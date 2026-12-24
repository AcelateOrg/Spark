//! Between the shared document and the live `World` an editor shows.
//!
//! [`Mirror::read`] turns what a local edit did to the world into operations, [`Mirror::write`] shows in the world what
//! others did. Both look only at the nodes that were touched. The mirror remembers every node as it last read it from
//! the world: a value that comes back from the world a little rounded is then not taken for an edit.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use spark_core::command::ComponentState;
use spark_core::doc::{
    FileKind, FileNode, PrefabInstance, SceneFile, capture_environment, capture_nodes, component_commands, environment_command,
    instantiate, instantiate_replacing_at, instantiate_replacing_in_place,
};
use spark_core::{Command, NodeId, ObjectId, SceneDoc, World};
use spark_reflect::Value;
use spark_scene::{PrefabSource, collapse, expand_reusing};

use crate::model::{Header, Item, Model, Op, Place, Rollback, header_ops, is_taken_out, node_ops, place_of, rekey, tidy};

/// What [`Mirror::write`] did to the world.
#[derive(Debug, Default)]
pub struct Written {
    /// The same as commands, for a running game that follows the editor.
    pub commands: Vec<Command>,
}

#[derive(Default)]
pub struct Mirror {
    /// The nodes of the document as they were last read from the world.
    seen: HashMap<NodeId, Arc<FileNode>>,
    /// The nodes of live instances -> the instance.
    members: HashMap<NodeId, NodeId>,
    header: Option<Header>,
    /// Nodes of the document the world cannot show now: their prefab or model has not arrived, or their parent is one of
    /// them.
    absent: HashSet<NodeId>,
    /// Shown, but the last change could not be: tried again later.
    behind: HashSet<NodeId>,
    salt: u64,
}

/// Another number for every mirror, so that two people do not make the same keys for siblings.
fn chance() -> u64 {
    RandomState::new().hash_one(0)
}

/// The node of the document an object belongs to: itself, or the instance it came with.
fn unit(world: &World, id: &NodeId) -> NodeId {
    world.prefab_owner(id).unwrap_or(id).clone()
}

/// Whether a file can say that `node` hangs from `parent`: a part of a prefab stays in its instance.
pub fn can_hang(world: &World, node: &NodeId, parent: Option<&NodeId>) -> bool {
    let owner = world.prefab_owner(node).filter(|root| *root != node);
    owner.is_none() || parent.and_then(|p| world.prefab_owner(p)) == owner
}

/// Where a live node hangs, as a file says it.
fn hangs(world: &World, object: ObjectId) -> (Option<NodeId>, Option<NodeId>) {
    let Some(parent) = world.scene[object].parent().and_then(|p| world.node_id_of(p)) else { return (None, None) };
    match world.prefab_owner(parent).filter(|root| *root != parent) {
        Some(root) => {
            let key = world.prefab_instance(root).and_then(|i| i.members.iter().find(|(_, id)| id == parent)).map(|(key, _)| key.clone());
            (Some(root.clone()), key)
        }
        None => (Some(parent.clone()), None),
    }
}

/// The live node something hangs from: `Ok(None)` = the scene itself.
fn holder(world: &World, node: &FileNode) -> Result<Option<NodeId>, ()> {
    let Some(parent) = &node.parent else { return Ok(None) };
    let id = match &node.parent_in {
        None => parent.clone(),
        Some(key) => {
            let instance = world.prefab_instance(parent).ok_or(())?;
            instance.members.iter().find(|(k, _)| k == key).map(|(_, id)| id.clone()).ok_or(())?
        }
    };
    if world.find_node(&id).is_some() { Ok(Some(id)) } else { Err(()) }
}

fn siblings(world: &World, parent: Option<ObjectId>) -> Vec<ObjectId> {
    let mut all = parent.map_or_else(|| world.scene.roots(), |p| world.scene[p].child_ids().to_vec());
    // The parts a terrain makes for itself have no place in the document.
    all.retain(|o| !world.scene[*o].is_transient());
    all
}

/// A small document of its own: its first node is a root.
fn piece(kind: FileKind, nodes: impl IntoIterator<Item = FileNode>) -> SceneFile {
    let mut file = SceneFile::new(kind);
    file.nodes.extend(nodes);
    if let Some(root) = file.nodes.first_mut() {
        root.parent = None;
        root.parent_in = None;
    }
    file
}

/// The open document. Its name is for prefabs that would contain themselves.
#[derive(Clone, Copy)]
struct Home<'a> {
    model: &'a Model,
    name: &'a str,
}

/// The nodes of the prefabs in `file`, with the ids the live instances already have.
fn expanded(world: &World, home: Home<'_>, file: &SceneFile, source: &mut dyn PrefabSource) -> Result<SceneFile, String> {
    let mut own: HashSet<NodeId> = HashSet::new();
    let mut ids: HashMap<(NodeId, NodeId), NodeId> = HashMap::new();
    for node in file.nodes.iter().filter(|n| n.prefab.is_some()) {
        // An id the document uses for a node of its own is not for a part.
        let members = world.prefab_instance(&node.id).into_iter().flat_map(|i| &i.members);
        for (key, id) in members.filter(|(_, id)| *id == node.id || home.model.item(id).is_none()) {
            own.insert(id.clone());
            ids.insert((node.id.clone(), key.clone()), id.clone());
        }
    }
    let taken = |id: &NodeId| own.contains(id) || world.find_node(id).is_some() || home.model.item(id).is_some();
    let known = |root: &NodeId, key: &NodeId| ids.get(&(root.clone(), key.clone())).cloned();
    let mut out = expand_reusing(file, home.name, source, &taken, &known).map_err(|e| e.to_string())?;
    out.kind = FileKind::Prefab; // never touches the environment
    Ok(out)
}

fn changed_components(old: &FileNode, new: &FileNode) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> = old.components.iter().chain(&new.components).map(|(name, _)| name).collect();
    names.into_iter().filter(|name| old.component(name) != new.component(name)).cloned().collect()
}

/// The commands that make a live node with the content of `old` into `new`.
fn field_commands(old: &FileNode, new: &FileNode, world: &mut World) -> Result<Vec<Command>, String> {
    let set = |path: &str, value| Command::SetProperty { node: new.id.clone(), path: path.into(), value };
    let mut out = Vec::new();
    if old.name != new.name {
        out.push(set("name", Value::Str(new.name.clone())));
    }
    if old.visible != new.visible {
        out.push(set("visible", Value::Bool(new.visible)));
    }
    if old.tags != new.tags {
        out.push(set("tags", Value::List(new.tags.iter().cloned().map(Value::Str).collect())));
    }
    let names = changed_components(old, new);
    if !names.is_empty() {
        out.extend(component_commands(new, &names, world).map_err(|e| e.to_string())?);
    }
    Ok(out)
}

impl Mirror {
    /// Follows a world that already shows `model`.
    pub fn new(world: &mut World, source: &mut dyn PrefabSource, model: &Model) -> Self {
        let mut mirror = Self { salt: chance(), ..Self::default() };
        mirror.look_again(world, source, model);
        mirror
    }

    /// Builds the whole document in an empty world. What cannot be shown yet is left for [`Mirror::retry`].
    pub fn open(world: &mut World, source: &mut dyn PrefabSource, model: &Model, name: &str) -> Self {
        let mut mirror = Self { salt: chance(), ..Self::default() };
        let file = model.to_file();
        let whole =
            expanded(world, Home { model, name }, &file, source).and_then(|nodes| instantiate(&nodes, world).map_err(|e| e.to_string()));
        if let Err(why) = whole {
            log::warn!("{name}: {why}; what can be shown is shown");
            mirror.absent.extend(file.nodes.iter().map(|n| n.id.clone()));
            mirror.build_absent(world, source, model, name, &mut Written::default());
        }
        mirror.apply_header(world, model, &mut Written::default());
        mirror.look_again(world, source, model);
        mirror
    }

    /// Reads everything again without making operations: prefab files changed, not the document.
    pub fn look_again(&mut self, world: &mut World, source: &mut dyn PrefabSource, model: &Model) {
        let units: Vec<NodeId> = Self::all(world).iter().map(|id| unit(world, id)).collect::<HashSet<_>>().into_iter().collect();
        self.seen = capture(world, source, &units).into_iter().map(|(id, node)| (id, Arc::new(node))).collect();
        self.members.clear();
        self.note_members(world, &units);
        self.header = Some(world_header(world, model.header()));
        self.absent = model.ids().filter(|id| world.find_node(id).is_none()).cloned().collect();
    }

    fn note_members<'a>(&mut self, world: &World, units: impl IntoIterator<Item = &'a NodeId>) {
        for id in units {
            for (_, member) in world.prefab_instance(id).into_iter().flat_map(|i| &i.members) {
                self.members.insert(member.clone(), id.clone());
            }
        }
    }

    /// Every node of the world and the environment, as if all of it was touched.
    pub fn all(world: &World) -> HashSet<NodeId> {
        let nodes = world.scene.iter().filter(|(_, o)| !o.is_transient()).filter_map(|(oid, _)| world.node_id_of(oid).cloned());
        nodes.chain([NodeId::environment()]).collect()
    }

    /// Nodes that cannot be shown now.
    pub fn absent(&self) -> usize {
        self.absent.len()
    }

    /// Something waits for a file or for another try.
    pub fn is_waiting(&self) -> bool {
        !self.absent.is_empty() || !self.behind.is_empty()
    }

    // ------------------------------------------------------------------ world -> document

    /// The operations of a local edit. `touched` = the nodes its commands named, also the deleted ones; `placed` = one of
    /// them was created, moved or deleted.
    pub fn read(
        &mut self,
        world: &mut World,
        source: &mut dyn PrefabSource,
        model: &Model,
        touched: &HashSet<NodeId>,
        placed: bool,
    ) -> Vec<Op> {
        let mut ops = Vec::new();
        if touched.contains(&NodeId::environment()) {
            let now = world_header(world, model.header());
            if let Some(old) = &self.header {
                ops.extend(header_ops(old, &now));
            }
            self.header = Some(now);
        }
        let mut units: Vec<NodeId> = Vec::new();
        let mut gone: Vec<NodeId> = Vec::new();
        let mut done = HashSet::new();
        for id in touched.iter().filter(|id| !id.is_environment()) {
            let live = world.find_node(id).is_some();
            // A deleted part of an instance changes the instance.
            let owner = if live { unit(world, id) } else { self.members.get(id).unwrap_or(id).clone() };
            if (!live || owner != *id) && self.seen.contains_key(id) {
                gone.push(id.clone());
            }
            if world.find_node(&owner).is_some() && done.insert(owner.clone()) {
                units.push(owner);
            }
        }
        let mut now = capture(world, source, &units);
        units.retain(|id| now.contains_key(id));
        let depth = |world: &World, id: &NodeId| std::iter::successors(world.find_node(id), |o| world.scene[*o].parent()).count();
        units.sort_by_cached_key(|id| (depth(world, id), id.clone()));
        let orders = if placed { self.orders(world, model, &units) } else { HashMap::new() };
        let mut fields = Vec::new();
        for id in &units {
            let Some(node) = now.remove(id) else { continue };
            let order = orders.get(id).cloned();
            match self.seen.get(id) {
                Some(old) => {
                    let hung = (&old.parent, &old.parent_in) != (&node.parent, &node.parent_in);
                    let known = model.item(id).map(|i| i.order.clone());
                    if hung || (order.is_some() && order != known) {
                        let order = order.or(known).unwrap_or_default();
                        let to = Place { parent: node.parent.clone(), parent_in: node.parent_in.clone(), order };
                        ops.push(Op::Move { node: id.clone(), to });
                    }
                    fields.extend(node_ops(old, &node));
                }
                None => ops.push(Op::Create { item: Box::new(Item { node: node.clone(), order: order.unwrap_or_default() }) }),
            }
            self.seen.insert(id.clone(), Arc::new(node));
        }
        // Siblings that had to make room.
        for (id, order) in orders.iter().filter(|(id, _)| !done.contains(*id)) {
            if let Some(item) = model.item(id).filter(|i| i.order != **order) {
                ops.push(Op::Move { node: id.clone(), to: Place { order: order.clone(), ..place_of(item) } });
            }
        }
        ops.extend(fields);
        for id in &gone {
            self.seen.remove(id);
        }
        self.note_members(world, &done);
        // What is below a deleted node goes with it.
        let gone: HashSet<NodeId> = gone.into_iter().collect();
        let top = |id: &&NodeId| model.item(id).is_some_and(|i| !i.node.parent.as_ref().is_some_and(|p| gone.contains(p)));
        let mut tops: Vec<&NodeId> = gone.iter().filter(top).collect();
        tops.sort();
        ops.extend(tops.into_iter().map(|node| Op::Delete { node: node.clone() }));
        ops
    }

    /// New keys where the live order of siblings is not the order of the document.
    fn orders(&mut self, world: &World, model: &Model, units: &[NodeId]) -> HashMap<NodeId, String> {
        let mut out = HashMap::new();
        let mut parents = HashSet::new();
        for id in units {
            let Some(object) = world.find_node(id) else { continue };
            let parent = world.scene[object].parent();
            if !parents.insert(parent) {
                continue;
            }
            let hung = hangs(world, object);
            let list: Vec<NodeId> = siblings(world, parent)
                .into_iter()
                .filter_map(|o| world.node_id_of(o))
                .filter(|id| world.prefab_owner(id).is_none_or(|root| root == *id))
                .cloned()
                .collect();
            let known =
                |id: &NodeId| model.item(id).filter(|i| (&i.node.parent, &i.node.parent_in) == (&hung.0, &hung.1)).map(|i| i.order.clone());
            self.salt = self.salt.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            out.extend(rekey(&list, known, self.salt >> 20));
        }
        out
    }

    // ------------------------------------------------------------------ document -> world

    /// Shows in the world what changed in the document. `before` has the nodes as the world shows them.
    pub fn write(&mut self, world: &mut World, source: &mut dyn PrefabSource, model: &Model, before: &Rollback, name: &str) -> Written {
        let mut out = Written::default();
        let home = Home { model, name };
        if before.header().is_some_and(|old| old != model.header()) {
            self.apply_header(world, model, &mut out);
        }
        // Parents first; the last sibling first, so that the next one always stands where it belongs.
        let mut placed: Vec<&NodeId> = Vec::new();
        let mut fields: Vec<&NodeId> = Vec::new();
        for (id, old) in before.items() {
            match (old, model.item(id)) {
                (None, Some(_)) => placed.push(id),
                (Some(old), Some(new)) => {
                    if place_of(old) != place_of(new) {
                        placed.push(id);
                    }
                    if !same_content(&old.node, &new.node) {
                        fields.push(id);
                    }
                }
                _ => {}
            }
        }
        placed.sort_by_cached_key(|id| {
            (model.depth(id), std::cmp::Reverse(model.item(id).map(|i| i.order.clone())), std::cmp::Reverse((*id).clone()))
        });
        // A node comes back whose id a part of an instance has here (somebody took the making of a prefab back).
        let is_part = |world: &World, id: &NodeId| world.find_node(id).is_some() && unit(world, id) != *id;
        let clashing: HashSet<NodeId> = placed.iter().filter(|id| is_part(world, id)).map(|id| unit(world, id)).collect();
        for root in &clashing {
            self.take_down(world, model, root, &mut out);
        }
        let mut fresh: HashSet<NodeId> = HashSet::new();
        for id in placed {
            if fresh.contains(id) {
                continue;
            }
            if world.find_node(id).is_none() || self.absent.contains(id) {
                let new = |i: &Item| before.items().get(&i.node.id).is_some_and(Option::is_none);
                self.build(world, source, home, (id, &new), &mut fresh, &mut out);
            } else {
                self.put(world, model, id, &mut out);
                fresh.insert(id.clone());
            }
        }
        for (id, _) in before.items().iter().filter(|(id, _)| model.item(id).is_none()) {
            self.absent.remove(id);
            self.behind.remove(id);
            self.seen.remove(id);
            if world.find_node(id).is_some() && unit(world, id) == *id {
                run(world, Command::Delete { node: id.clone() }, &mut out);
            }
        }
        let mut touched: HashSet<NodeId> = fresh.clone();
        for id in fields {
            if world.find_node(id).is_none() {
                continue;
            }
            let old = before.items().get(id).and_then(Option::as_ref);
            self.refresh(world, source, home, (id, old.map(|i| &i.node)), &mut touched, &mut out);
        }
        self.reread(world, source, touched);
        if !clashing.is_empty() {
            self.build_absent(world, source, model, name, &mut out);
        }
        out
    }

    /// Removes a live node with everything below it, to be built again from the document.
    fn take_down(&mut self, world: &mut World, model: &Model, root: &NodeId, out: &mut Written) {
        let mut todo: Vec<ObjectId> = world.find_node(root).into_iter().collect();
        while let Some(object) = todo.pop() {
            todo.extend(world.scene[object].child_ids());
            let Some(id) = world.node_id_of(object) else { continue };
            self.seen.remove(id);
            self.behind.remove(id);
            if model.item(id).is_some() {
                self.absent.insert(id.clone());
            }
        }
        if world.find_node(root).is_some() {
            run(world, Command::Delete { node: root.clone() }, out);
        }
    }

    /// Tries again what could not be shown: files arrived.
    pub fn retry(&mut self, world: &mut World, source: &mut dyn PrefabSource, model: &Model, name: &str) -> Written {
        let mut out = Written::default();
        self.build_absent(world, source, model, name, &mut out);
        let home = Home { model, name };
        let mut touched = HashSet::new();
        for id in std::mem::take(&mut self.behind) {
            if world.find_node(&id).is_some() {
                self.refresh(world, source, home, (&id, None), &mut touched, &mut out);
            }
        }
        self.reread(world, source, touched);
        out
    }

    /// What the document says about nodes a prefab no longer has: such overrides are dropped, and what hung from such a
    /// node moves to the instance itself. What hangs below a part that was deleted goes too. Every editor finds the same, so it does not matter whose operations come first.
    /// Only sensible once all files have arrived.
    pub fn repairs(&self, source: &mut dyn PrefabSource, model: &Model) -> Vec<Op> {
        let mut keys: HashMap<String, Option<Parts>> = HashMap::new();
        let mut out = Vec::new();
        let mut ids: Vec<&NodeId> = model.ids().collect();
        ids.sort();
        for item in ids.into_iter().filter_map(|id| model.item(id)) {
            let node = &item.node;
            if let Some(path) = &node.prefab {
                let known = keys.entry(path.clone()).or_insert_with(|| keys_of(path, source));
                for (key, _) in &node.overrides {
                    let inner = key.rsplit_once('/').map(|(inner, _)| inner);
                    if known.as_ref().zip(inner).is_some_and(|(known, inner)| !known.keys().any(|k| k.as_str() == inner)) {
                        out.push(Op::Set { node: Some(node.id.clone()), path: vec!["o".into(), key.clone()], value: None });
                    }
                }
            }
            let Some((parent, inner)) = node.parent.as_ref().zip(node.parent_in.as_ref()) else { continue };
            let Some(instance) = model.item(parent).map(|p| &p.node) else { continue };
            let Some(path) = instance.prefab.clone() else { continue };
            let known = keys.entry(path.clone()).or_insert_with(|| keys_of(&path, source));
            match known {
                Some(known) if !known.contains_key(inner) => {
                    out.push(Op::Move { node: node.id.clone(), to: Place { parent_in: None, ..place_of(item) } });
                }
                Some(known) if goes_with(instance, known, inner) => out.push(Op::Delete { node: node.id.clone() }),
                _ => {}
            }
        }
        out
    }

    fn build_absent(&mut self, world: &mut World, source: &mut dyn PrefabSource, model: &Model, name: &str, out: &mut Written) {
        let home = Home { model, name };
        let mut waiting: Vec<NodeId> = self.absent.iter().filter(|id| model.item(id).is_some()).cloned().collect();
        waiting.sort_by_cached_key(|id| (model.depth(id), std::cmp::Reverse(model.item(id).map(|i| i.order.clone()))));
        let mut fresh = HashSet::new();
        for id in waiting {
            if !fresh.contains(&id) && world.find_node(&id).is_none() {
                // One by one: a single broken node must not hide the others.
                self.build(world, source, home, (&id, &|_: &Item| false), &mut fresh, out);
            }
        }
        self.reread(world, source, fresh);
    }

    fn apply_header(&mut self, world: &mut World, model: &Model, out: &mut Written) {
        let header = model.header();
        if header.kind == FileKind::Scene {
            match environment_command(world, header.environment(), header.sky_cubemap.as_deref()) {
                Ok(command) => run(world, command, out),
                Err(why) => log::warn!("environment: {why}"),
            }
        }
        self.header = Some(world_header(world, header));
    }

    /// Creates a node, and with it the nodes below it that `with` accepts.
    fn build(
        &mut self,
        world: &mut World,
        source: &mut dyn PrefabSource,
        home: Home<'_>,
        (top, with): (&NodeId, &dyn Fn(&Item) -> bool),
        fresh: &mut HashSet<NodeId>,
        out: &mut Written,
    ) {
        let model = home.model;
        let mut inside: HashSet<&NodeId> = HashSet::from([top]);
        let mut nodes: Vec<FileNode> = Vec::new();
        for item in model.branch(top) {
            let node = &item.node;
            let below = node.parent.as_ref().is_some_and(|p| inside.contains(p)) && with(item) && world.find_node(&node.id).is_none();
            if node.id == *top || below {
                inside.insert(&node.id);
                nodes.push(node.clone());
            }
        }
        let Some(first) = nodes.first().cloned() else { return };
        let ids: Vec<NodeId> = nodes.iter().map(|n| n.id.clone()).collect();
        let result = holder(world, &first).map_err(|()| "its parent is not there".to_owned()).and_then(|parent| {
            let file = expanded(world, home, &piece(home.model.header().kind, nodes), source)?;
            let index = self.index(world, model, top, parent.as_ref());
            instantiate_replacing_at(&file, world, &[], parent.as_ref(), index).map_err(|e| e.to_string())?;
            let object = world.find_node(top).ok_or("nothing was created")?;
            let subtree = SceneDoc::new(world.capture(object));
            out.commands.push(Command::Spawn { subtree, parent, index });
            Ok(())
        });
        match result {
            Ok(()) => {
                ids.iter().for_each(|id| _ = self.absent.remove(id));
                fresh.extend(ids);
            }
            Err(why) => {
                log::debug!("node '{top}' cannot be shown yet: {why}");
                self.absent.extend(ids.iter().cloned());
                if ids.len() > 1 {
                    // The rest may still be fine.
                    self.build(world, source, home, (top, &|_: &Item| false), fresh, out);
                    let below: Vec<NodeId> = ids.into_iter().skip(1).filter(|id| world.find_node(id).is_none()).collect();
                    if world.find_node(top).is_some() {
                        for id in below {
                            self.build(world, source, home, (&id, &|_: &Item| false), fresh, out);
                        }
                    }
                }
            }
        }
    }

    /// The live position in front of the next sibling of the document.
    fn index(&self, world: &World, model: &Model, id: &NodeId, parent: Option<&NodeId>) -> Option<usize> {
        let item = model.item(id)?;
        let mut later = model.children(item.node.parent.as_ref()).skip_while(|c| *c != id).skip(1);
        let holder = parent.and_then(|p| world.find_node(p));
        let next = later.find_map(|c| world.find_node(c).filter(|o| world.scene[*o].parent() == holder))?;
        let me = world.find_node(id);
        siblings(world, holder).into_iter().filter(|o| Some(*o) != me).position(|o| o == next)
    }

    /// Moves a live node to its place in the document.
    fn put(&mut self, world: &mut World, model: &Model, id: &NodeId, out: &mut Written) {
        let Some(item) = model.item(id) else { return };
        let moved = holder(world, &item.node).ok().is_some_and(|parent| {
            let index = self.index(world, model, id, parent.as_ref());
            let command = Command::Reparent { node: id.clone(), parent, index };
            match world.apply(&command) {
                Ok(_) => {
                    out.commands.push(command);
                    true
                }
                Err(why) => {
                    log::warn!("node '{id}' cannot be moved: {why}");
                    false
                }
            }
        });
        if !moved {
            // Its new parent is not shown, so it is not either.
            for item in model.branch(id) {
                self.seen.remove(&item.node.id);
                self.absent.insert(item.node.id.clone());
            }
            run(world, Command::Delete { node: id.clone() }, out);
        }
    }

    /// Gives a live node the fields it has in the document. `old` = what it shows; `None` = look.
    fn refresh(
        &mut self,
        world: &mut World,
        source: &mut dyn PrefabSource,
        home: Home<'_>,
        (id, old): (&NodeId, Option<&FileNode>),
        touched: &mut HashSet<NodeId>,
        out: &mut Written,
    ) {
        let model = home.model;
        let Some(item) = model.item(id) else { return };
        let seen = self.seen.get(id).cloned();
        let Some(old) = old.filter(|_| !self.behind.contains(id)).or(seen.as_deref()) else { return };
        touched.insert(id.clone());
        let result = if old.prefab != item.node.prefab {
            self.rebuild(world, source, home, id, touched, out)
        } else if item.node.prefab.is_some() {
            match self.patch_instance(world, source, home, &item.node, out) {
                Ok(true) => Ok(()),
                Ok(false) => self.rebuild(world, source, home, id, touched, out),
                Err(why) => Err(why),
            }
        } else {
            field_commands(old, &item.node, world).and_then(|list| run_all(world, list, out))
        };
        match result {
            Ok(()) => _ = self.behind.remove(id),
            Err(why) => {
                log::debug!("node '{id}' cannot be updated yet: {why}");
                self.behind.insert(id.clone());
            }
        }
    }

    /// Sets the differences on the nodes of an instance. `false` = it has other nodes now and must be built again.
    fn patch_instance(
        &mut self,
        world: &mut World,
        source: &mut dyn PrefabSource,
        home: Home<'_>,
        node: &FileNode,
        out: &mut Written,
    ) -> Result<bool, String> {
        let Some(instance) = world.prefab_instance(&node.id).cloned() else { return Ok(false) };
        let new = expanded(world, home, &piece(home.model.header().kind, [node.clone()]), source)?;
        let objects: Vec<ObjectId> = instance.members.iter().filter_map(|(_, id)| world.find_node(id)).collect();
        let live: HashMap<NodeId, FileNode> = capture_nodes(world, &objects).nodes.into_iter().map(|n| (n.id.clone(), n)).collect();
        let same_tree = live.len() == new.nodes.len()
            && new.nodes.iter().all(|n| live.get(&n.id).is_some_and(|l| n.id == node.id || l.parent == n.parent));
        if !same_tree {
            return Ok(false);
        }
        let mut commands = Vec::new();
        for n in &new.nodes {
            commands.extend(field_commands(&live[&n.id], n, world)?);
        }
        let replaced = new.nodes.iter().filter(|n| !n.replaced_components.is_empty());
        let next = PrefabInstance {
            replaced_components: replaced.map(|n| (n.id.clone(), n.replaced_components.clone())).collect(),
            ..instance.clone()
        };
        if next != instance {
            commands.push(Command::Restore { node: node.id.clone(), state: ComponentState::Prefab(Some(next)) });
        }
        run_all(world, commands, out).map(|()| true)
    }

    /// Builds a node and everything below it again, in its place.
    fn rebuild(
        &mut self,
        world: &mut World,
        source: &mut dyn PrefabSource,
        home: Home<'_>,
        id: &NodeId,
        touched: &mut HashSet<NodeId>,
        out: &mut Written,
    ) -> Result<(), String> {
        let model = home.model;
        let all: Vec<FileNode> = model.branch(id).into_iter().map(|i| i.node.clone()).collect();
        let mut left_out = Vec::new();
        let file = expanded(world, home, &piece(home.model.header().kind, all.clone()), source).or_else(|_| {
            // What hangs inside a prefab may have lost its place there.
            let mut kept: HashSet<NodeId> = HashSet::new();
            let mut nodes = Vec::new();
            for node in all {
                if node.id == *id || (node.parent_in.is_none() && node.parent.as_ref().is_some_and(|p| kept.contains(p))) {
                    kept.insert(node.id.clone());
                    nodes.push(node);
                } else {
                    left_out.push(node.id);
                }
            }
            expanded(world, home, &piece(home.model.header().kind, nodes), source)
        })?;
        instantiate_replacing_in_place(&file, world).map_err(|e| e.to_string())?;
        if let Some(object) = world.find_node(id) {
            let subtree = SceneDoc::new(world.capture(object));
            let parent = world.scene[object].parent();
            let index = siblings(world, parent).into_iter().position(|o| o == object);
            let parent = parent.and_then(|p| world.node_id_of(p).cloned());
            out.commands.push(Command::Delete { node: id.clone() });
            out.commands.push(Command::Spawn { subtree, parent, index });
        }
        for item in model.branch(id) {
            self.absent.remove(&item.node.id);
            touched.insert(item.node.id.clone());
        }
        let mut again = HashSet::new();
        for lost in left_out {
            self.absent.insert(lost.clone());
            self.build(world, source, home, (&lost, &|_: &Item| false), &mut again, out);
        }
        Ok(())
    }

    fn reread(&mut self, world: &mut World, source: &mut dyn PrefabSource, touched: HashSet<NodeId>) {
        let units: Vec<NodeId> = touched.into_iter().filter(|id| world.find_node(id).is_some()).collect();
        self.note_members(world, &units);
        for (id, node) in capture(world, source, &units) {
            self.seen.insert(id, Arc::new(node));
        }
    }
}

/// The nodes of a prefab as overrides name them, each with the one it hangs from.
type Parts = HashMap<NodeId, Option<NodeId>>;

/// Whether the instance leaves out this part, or one above it.
fn goes_with(instance: &FileNode, parts: &Parts, inner: &NodeId) -> bool {
    let above = |part: &NodeId| {
        let moved = instance.overrides.iter().find(|(key, _)| key.strip_suffix("/node.parent") == Some(part.as_str()));
        match moved {
            Some((_, Value::Str(to))) => parts.keys().find(|key| key.as_str() == to).cloned(),
            _ => parts.get(part).cloned().flatten(),
        }
    };
    std::iter::successors(Some(inner.clone()), above).take(parts.len()).any(|part| is_taken_out(instance, &part))
}

/// `None` = the prefab cannot be read.
fn keys_of(path: &str, source: &mut dyn PrefabSource) -> Option<Parts> {
    let mut node = FileNode::new(NodeId::new("instance").ok()?);
    node.components.clear();
    node.prefab = Some(path.to_owned());
    let expanded = expand_reusing(&piece(FileKind::Scene, [node]), "", source, &|_| false, &|_, _| None).ok()?;
    let names: HashMap<&NodeId, &NodeId> = expanded.nodes.iter().filter_map(|n| Some((&n.id, &n.member.as_ref()?.node))).collect();
    let above = |n: &FileNode| n.parent.as_ref().and_then(|p| names.get(p)).map(|key| (*key).clone());
    Some(expanded.nodes.iter().filter_map(|n| Some((n.member.as_ref()?.node.clone(), above(n)))).collect())
}

fn same_content(a: &FileNode, b: &FileNode) -> bool {
    (&a.name, a.visible, &a.prefab, &a.tags) == (&b.name, b.visible, &b.prefab, &b.tags)
        && a.components == b.components
        && a.overrides == b.overrides
}

fn run(world: &mut World, command: Command, out: &mut Written) {
    if let Err(why) = run_all(world, vec![command], out) {
        log::warn!("a change of someone else cannot be shown: {why}");
    }
}

fn run_all(world: &mut World, commands: Vec<Command>, out: &mut Written) -> Result<(), String> {
    let command = match commands.len() {
        0 => return Ok(()),
        1 => commands.into_iter().next().unwrap_or(Command::Batch(Vec::new())),
        _ => Command::Batch(commands),
    };
    world.apply(&command).map_err(|e| e.to_string())?;
    out.commands.push(command);
    Ok(())
}

fn world_header(world: &World, file: &Header) -> Header {
    let mut scene = SceneFile::new(file.kind);
    if file.kind == FileKind::Scene {
        (scene.environment, scene.sky_cubemap) = capture_environment(world);
    }
    Header { name: file.name.clone(), comment: file.comment.clone(), ..Header::of(&scene) }
}

/// The nodes of the document as the world has them. An instance whose prefab cannot be read is left out.
fn capture(world: &mut World, source: &mut dyn PrefabSource, units: &[NodeId]) -> BTreeMap<NodeId, FileNode> {
    let mut objects = Vec::new();
    for id in units {
        match world.prefab_instance(id) {
            Some(instance) => objects.extend(instance.members.iter().filter_map(|(_, id)| world.find_node(id))),
            None => objects.extend(world.find_node(id)),
        }
    }
    let file = capture_nodes(world, &objects);
    let nodes = match collapse(&file, source) {
        Ok(done) => done.file.nodes,
        Err(_) if units.len() > 1 => {
            return units.iter().flat_map(|id| capture(world, source, std::slice::from_ref(id))).collect();
        }
        Err(why) => {
            log::warn!("{why}");
            Vec::new()
        }
    };
    let mut out = BTreeMap::new();
    for node in nodes {
        let Some(object) = world.find_node(&node.id) else { continue };
        let mut node = tidy(&node);
        (node.parent, node.parent_in) = hangs(world, object);
        out.insert(node.id.clone(), node);
    }
    out
}

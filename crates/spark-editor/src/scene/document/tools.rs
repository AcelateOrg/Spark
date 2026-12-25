//! Editor-side tools of a document: isolation and locks (never part of the file), grouping, the node clipboard, and
//! the readable form of the undo history.

use std::collections::{HashMap, HashSet};

use engine::doc::{FileKind, SceneFile, capture_subtrees, instantiate};
use engine::history::Entry;
use engine::{Command, ComponentState, Mat4, NodeDoc, NodeId, ObjectId, SceneDoc, Vec3};
use spark_reflect::Value;
use spark_scene::{collapse, expand_named};

use super::{SceneDocument, euler_degrees, remap_instance};
use crate::i18n::{t, tf};

/// Copied nodes, as a scene file would describe them: usable in another scene too.
#[derive(Clone)]
pub struct Clipboard {
    file: SceneFile,
    /// World matrices of the copied roots.
    places: Vec<Mat4>,
    pub names: Vec<String>,
}

/// One line of the history panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub icon: &'static str,
    /// "Position changed".
    pub title: String,
    /// The node or nodes it was about.
    pub target: String,
    pub node: Option<NodeId>,
    pub change: Option<(String, String)>,
}

impl Step {
    pub fn caption(&self) -> String {
        if self.target.is_empty() { self.title.clone() } else { format!("{} · {}", self.title, self.target) }
    }
}

/// The commands of a step without the batches around them.
pub(super) fn leaves<'a>(cmd: &'a Command, out: &mut Vec<&'a Command>) {
    match cmd {
        Command::Batch(list) => list.iter().for_each(|c| leaves(c, out)),
        other => out.push(other),
    }
}

pub(super) fn subject(cmd: &Command) -> Option<&NodeId> {
    match cmd {
        Command::Spawn { subtree, .. } => subtree.root.id.as_ref(),
        Command::Delete { node }
        | Command::SetProperty { node, .. }
        | Command::Reparent { node, .. }
        | Command::AddComponent { node, .. }
        | Command::RemoveComponent { node, .. }
        | Command::Restore { node, .. } => Some(node),
        Command::Batch(_) => None,
    }
}

/// A short form for a history line, not the exact file text.
fn brief(value: &Value) -> String {
    let number = |x: f64| {
        let text = format!("{x:.3}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        if text == "-0" { "0".to_owned() } else { text.to_owned() }
    };
    let list = |items: &[f32]| items.iter().map(|x| number(f64::from(*x))).collect::<Vec<_>>().join(", ");
    match value {
        Value::Float(x) => number(*x),
        Value::Vec2(a) => list(a),
        Value::Vec3(a) => list(a),
        Value::Vec4(a) => list(a),
        Value::Color(c) => {
            let [r, g, b, a] = c.map(|x| (x.clamp(0., 1.) * 255.).round() as u8);
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
        }
        Value::Bool(on) => if *on { t("view_tools.on") } else { t("view_tools.off") }.to_owned(),
        Value::None => "—".to_owned(),
        other => {
            let text = crate::scene::inspector::value_text(other);
            if text.chars().count() > 40 { format!("{}…", text.chars().take(39).collect::<String>()) } else { text }
        }
    }
}

impl SceneDocument {
    // ------------------------------------------------------------------ marks of the view

    pub(super) fn hand_over_marks(&mut self, next: &mut Self) {
        next.hidden = std::mem::take(&mut self.hidden);
        next.locked = std::mem::take(&mut self.locked);
        next.isolated = self.isolated.take();
    }

    /// The node itself, then its ancestors.
    fn lineage(&self, id: &NodeId) -> impl Iterator<Item = ObjectId> + '_ {
        std::iter::successors(self.object(id), |oid| self.world.scene[*oid].parent())
    }

    /// Not shown in the scene view: hidden by the user (also through a parent) or outside the isolated set.
    pub fn masked(&self, id: &NodeId) -> bool {
        if self.hidden.is_empty() && self.isolated.is_none() {
            return false;
        }
        let mut inside = self.isolated.is_none();
        for oid in self.lineage(id) {
            let Some(node) = self.world.node_id_of(oid) else { continue };
            if self.hidden.contains(node) {
                return true;
            }
            inside |= self.isolated.as_ref().is_some_and(|set| set.contains(node));
        }
        !inside
    }

    /// Whether clicks in the view go through the object: masked or locked. Terrain chunks answer for their owner.
    pub fn untouchable(&self, oid: ObjectId) -> bool {
        let mut current = Some(oid);
        while let Some(o) = current {
            if let Some(id) = self.world.node_id_of(o) {
                return self.locked.contains(id) || self.masked(id);
            }
            current = self.world.scene[o].parent();
        }
        false
    }

    /// The objects the renderer must skip, and how: `true` hides the whole branch, `false` only the object's own mesh
    /// (an ancestor of something isolated, or a light that still has to shine on it).
    pub fn mask(&self) -> Vec<(ObjectId, bool)> {
        let mut out: Vec<_> = self.hidden.iter().filter_map(|id| self.object(id)).map(|oid| (oid, true)).collect();
        let Some(isolated) = &self.isolated else { return out };
        let keep: HashSet<ObjectId> = isolated.iter().filter_map(|id| self.object(id)).collect();
        let mut above = HashSet::new();
        let spare = |oid: ObjectId| keep.contains(&oid) || self.world.scene[oid].light.is_some();
        for (oid, _) in self.world.scene.iter().filter(|(oid, _)| spare(*oid)) {
            let mut parent = self.world.scene[oid].parent();
            while let Some(p) = parent.filter(|p| above.insert(*p)) {
                parent = self.world.scene[p].parent();
            }
        }
        let mut todo = self.world.scene.roots();
        while let Some(oid) = todo.pop() {
            if keep.contains(&oid) {
                continue;
            }
            let passes = above.contains(&oid) || self.world.scene[oid].light.is_some();
            out.push((oid, !passes));
            if passes {
                todo.extend(self.world.scene[oid].child_ids().iter().copied());
            }
        }
        out
    }

    pub fn isolate(&mut self, ids: &[NodeId]) {
        self.isolated = (!ids.is_empty()).then(|| ids.iter().cloned().collect());
    }

    pub fn isolate_add(&mut self, ids: &[NodeId]) {
        self.isolated.get_or_insert_default().extend(ids.iter().cloned());
    }

    /// Taking the last node out ends the mode.
    pub fn isolate_remove(&mut self, ids: &[NodeId]) {
        if let Some(set) = &mut self.isolated {
            set.retain(|id| !ids.contains(id));
            if set.is_empty() {
                self.isolated = None;
            }
        }
    }

    pub fn hide(&mut self, ids: &[NodeId]) {
        self.hidden.extend(ids.iter().cloned());
    }

    /// Hides every branch that holds none of `ids`. Ancestors stay, with whatever they show.
    pub fn hide_others(&mut self, ids: &[NodeId]) {
        let keep: HashSet<ObjectId> = ids.iter().flat_map(|id| self.lineage(id).collect::<Vec<_>>()).collect();
        let selected: HashSet<ObjectId> = ids.iter().filter_map(|id| self.object(id)).collect();
        let mut todo = self.world.scene.roots();
        while let Some(oid) = todo.pop() {
            if selected.contains(&oid) {
                continue;
            }
            if keep.contains(&oid) {
                todo.extend(self.world.scene[oid].child_ids().iter().copied());
            } else if let Some(id) = self.id_of(oid) {
                self.hidden.insert(id);
            }
        }
    }

    /// Everything below the nodes, the nodes included.
    pub fn branch(&self, ids: &[NodeId]) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut todo: Vec<NodeId> = ids.to_vec();
        while let Some(id) = todo.pop() {
            todo.extend(self.children(&id));
            out.push(id);
        }
        out
    }

    pub fn select_all(&mut self) {
        let all = self.branch(&self.roots());
        self.selection = all.into_iter().rev().filter(|id| !self.masked(id) && !self.locked.contains(id)).collect();
    }

    // ------------------------------------------------------------------ locks

    pub fn is_locked(&self, id: &NodeId) -> bool {
        self.locked.contains(id)
    }

    fn locked_error(&self, id: &NodeId) -> String {
        tf("lock.refused", &[("name", &self.display_name(id))])
    }

    /// A mass edit skips what is locked. Only a selection with nothing left is an error.
    pub(super) fn unlocked<'a>(&self, ids: &'a [NodeId]) -> Result<Vec<&'a NodeId>, String> {
        let free: Vec<_> = ids.iter().filter(|id| !self.locked.contains(id)).collect();
        match ids.last() {
            Some(id) if free.is_empty() => Err(self.locked_error(id)),
            _ => Ok(free),
        }
    }

    /// The one gate every edit passes, whoever asks for it (a panel, a gizmo, the assistant).
    pub(super) fn check_locks(&self, cmd: &Command) -> Result<(), String> {
        if self.is_shared() {
            // The file cannot hold it, so the others would never see it.
            let mut list = Vec::new();
            leaves(cmd, &mut list);
            let stays = |cmd: &&Command| match cmd {
                Command::Reparent { node, parent, .. } => spark_collab::can_hang(&self.world, node, parent.as_ref()),
                _ => true,
            };
            if !list.iter().all(stays) {
                return Err(t("collab.prefab_part").to_owned());
            }
        }
        let shared = self.has_shared_locks();
        if self.locked.is_empty() && !shared {
            return Ok(());
        }
        let mut list = Vec::new();
        leaves(cmd, &mut list);
        for cmd in list {
            if shared {
                let named = match cmd {
                    Command::Spawn { .. } => Vec::new(),
                    Command::Delete { node } => self.branch(std::slice::from_ref(node)),
                    other => subject(other).cloned().into_iter().collect(),
                };
                if let Some(why) = named.iter().find_map(|id| self.shared_lock(id)) {
                    return Err(why);
                }
            }
            let hit = match cmd {
                Command::Spawn { .. } => None,
                Command::Delete { node } => self.branch(std::slice::from_ref(node)).into_iter().find(|id| self.locked.contains(id)),
                other => subject(other).filter(|id| self.locked.contains(id)).cloned(),
            };
            if let Some(id) = hit {
                return Err(self.locked_error(&id));
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ groups

    pub(super) fn note(&mut self, key: &'static str) {
        let state = self.history.state_id();
        self.notes.insert(state, key);
    }

    pub(crate) fn note_as(&mut self, key: &'static str) {
        self.note(key);
    }

    /// Adds an edit to the step that was just made: undo takes both back.
    pub(crate) fn extend_last(&mut self, cmd: Command) -> Result<(), String> {
        let steps = self.history.undo_steps();
        let label = steps.last().map(|s| s.label.clone()).unwrap_or_default();
        let before = steps.len().checked_sub(2).map_or(self.history.base_state(), |i| steps[i].state());
        let note = self.notes.get(&self.history.state_id()).copied();
        self.apply(cmd)?;
        self.history.fold_since(before, label);
        if let Some(note) = note {
            self.note(note);
        }
        Ok(())
    }

    /// Runs several edits as one undo step. A failed one takes the others back with it.
    pub(crate) fn as_one<R>(&mut self, note: &'static str, edit: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        self.end_group();
        self.history.seal();
        let state = self.history.state_id();
        let result = edit(self);
        self.end_group();
        if result.is_ok() {
            if self.history.state_id() != state {
                self.history.fold_since(state, t(note));
                self.note(note);
            }
        } else {
            while self.history.state_id() != state && self.undo()?.is_some() {}
        }
        result
    }

    fn sibling_index(&self, id: &NodeId) -> Option<usize> {
        let siblings = self.parent(id).map_or_else(|| self.roots(), |p| self.children(&p));
        siblings.iter().position(|s| s == id)
    }

    /// Puts the selection under a new empty node at its centre.
    pub fn group_selected(&mut self) -> Result<NodeId, String> {
        let tops = self.selected_roots();
        let first = tops.first().ok_or_else(|| t("sceneview.nothing_selected").to_owned())?;
        let shared = self.parent(first).filter(|p| tops.iter().all(|id| self.parent(id).as_ref() == Some(p)));
        let same_level = tops.iter().all(|id| self.parent(id) == shared);
        let index = if same_level { tops.iter().filter_map(|id| self.sibling_index(id)).min() } else { None };
        let mut bounds = engine::Aabb::EMPTY;
        for oid in tops.iter().filter_map(|id| self.object(id)) {
            bounds = bounds.union(&self.branch_bounds(oid));
        }
        let matrix = shared.as_ref().and_then(|p| self.object(p)).map_or(Mat4::IDENTITY, |p| self.world.scene.world_matrix(p));
        let center = matrix.inverse().transform_point3((bounds.min + bounds.max) * 0.5);
        let name = self.unique_name("Group");
        self.as_one("history.grouped", |doc| {
            let mut node = NodeDoc::named(&name);
            node.transform.position = if center.is_finite() { center } else { Vec3::ZERO };
            let spawn = Command::Spawn { subtree: SceneDoc::new(node), parent: shared.clone(), index };
            let id = doc.apply(spawn)?.into_iter().next().ok_or("the group was not created")?;
            let moves = doc.plan_move(&tops, Some(&id), None)?;
            doc.apply(Command::Batch(moves))?;
            doc.selection = vec![id.clone()];
            Ok(id)
        })
    }

    /// Dissolves plain groups: the children take the group's place, keeping their world pose.
    pub fn ungroup_selected(&mut self) -> Result<(), String> {
        let groups: Vec<NodeId> = self
            .selected_roots()
            .into_iter()
            .filter(|id| !self.children(id).is_empty() && self.world.prefab_instance(id).is_none() && self.only_transform(id))
            .collect();
        if groups.is_empty() {
            return Err(t("hierarchy.not_a_group").into());
        }
        self.as_one("history.ungrouped", |doc| {
            let mut freed = Vec::new();
            for id in &groups {
                let children = doc.children(id);
                let parent = doc.parent(id);
                let index = doc.sibling_index(id);
                let moves = doc.plan_move(&children, parent.as_ref(), index)?;
                doc.apply(Command::Batch(moves))?;
                doc.apply(Command::Delete { node: id.clone() })?;
                freed.extend(children);
            }
            doc.selection = freed;
            Ok(())
        })
    }

    /// A pure pivot: nothing would be lost with it.
    fn only_transform(&self, id: &NodeId) -> bool {
        let Some(oid) = self.object(id) else { return false };
        engine::registry::registry().components.iter().all(|c| c.required || (c.get)(&self.world.scene[oid]).is_none())
    }

    pub(crate) fn branch_bounds(&self, oid: ObjectId) -> engine::Aabb {
        let scene = &self.world.scene;
        let mut bounds = engine::Aabb::EMPTY;
        let mut todo = vec![oid];
        while let Some(o) = todo.pop() {
            bounds = bounds.union(&scene.world_bounds(o));
            todo.extend(scene[o].child_ids().iter().copied());
        }
        if bounds.is_empty() {
            let p = scene.world_position(oid);
            bounds = engine::Aabb { min: p, max: p };
        }
        bounds
    }

    // ------------------------------------------------------------------ clipboard

    pub fn copy_selected(&mut self) -> Result<Clipboard, String> {
        let tops = self.selected_roots();
        if tops.is_empty() {
            return Err(t("sceneview.nothing_selected").into());
        }
        if let Some(e) = tops.iter().find_map(|id| self.member_error(id, "copy")) {
            return Err(e);
        }
        let objects: Vec<ObjectId> = tops.iter().filter_map(|id| self.object(id)).collect();
        let places = objects.iter().map(|o| self.world.scene.world_matrix(*o)).collect();
        let captured = capture_subtrees(&mut self.world, &objects);
        let file = collapse(&captured, &mut self.prefab_loader.previous()).map_err(|e| e.to_string())?.file;
        Ok(Clipboard { file, places, names: tops.iter().map(|id| self.display_name(id)).collect() })
    }

    pub fn cut_selected(&mut self) -> Result<Clipboard, String> {
        let clip = self.copy_selected()?;
        self.delete_selected()?;
        Ok(clip)
    }

    /// Adds the copied nodes beside the selected one (or as roots) at the place they were copied from.
    pub fn paste(&mut self, clip: &Clipboard) -> Result<Vec<NodeId>, String> {
        // A copy placed inside a prefab instance could not be written to the file: go up to the instance's own level.
        let mut beside = self.primary().cloned();
        while let Some(super::PrefabRole::Member(root)) = beside.as_ref().and_then(|id| self.prefab_role(id)) {
            beside = Some(root);
        }
        let mut parent = beside.as_ref().and_then(|id| self.parent(id));
        if parent.is_none() && self.kind == FileKind::Prefab {
            parent = self.roots().into_iter().next();
        }
        let mut file = clip.file.clone();
        let mut fresh = HashMap::new();
        for node in &file.nodes {
            let id = self.world.fresh_node_id(&|id| fresh.values().any(|used| used == id));
            fresh.insert(node.id.clone(), id);
        }
        let mut roots = Vec::new();
        for node in &mut file.nodes {
            node.id = fresh[&node.id].clone();
            node.parent = node.parent.as_ref().and_then(|p| fresh.get(p)).cloned();
            if node.parent.is_none() {
                roots.push(node.id.clone());
            }
        }
        file.kind = self.kind;
        let name = self.game_path();
        let mut expanded = {
            let world = &self.world;
            expand_named(&file, &name, &mut self.prefab_loader.pinned(), &|c| world.find_node(c).is_some()).map_err(|e| e.to_string())?
        };
        // Built at the root, captured and taken out again: the paste itself is then one ordinary command.
        expanded.kind = FileKind::Prefab;
        let done = instantiate(&expanded, &mut self.world).map_err(|e| e.to_string())?;
        let taken: Vec<_> = roots.iter().filter_map(|id| Some((id.clone(), self.object(id)?))).collect();
        let mut subtrees: Vec<NodeDoc> = taken.iter().map(|(_, oid)| self.world.capture(*oid)).collect();
        let created: HashSet<NodeId> = self.branch(&roots).into_iter().collect();
        let instances: Vec<(NodeId, engine::doc::PrefabInstance)> = self
            .world
            .prefab_instances()
            .into_iter()
            .filter(|(id, _)| created.contains(*id))
            .map(|(id, inst)| (id.clone(), inst.clone()))
            .collect();
        self.world.apply(&done.undo).map_err(|e| e.to_string())?;

        let matrix = parent.as_ref().and_then(|p| self.object(p)).map_or(Mat4::IDENTITY, |p| self.world.scene.world_matrix(p));
        let mut commands = Vec::new();
        for (node, place) in subtrees.iter_mut().zip(&clip.places) {
            let local = matrix.inverse() * *place;
            if local.is_finite() && local.determinant().is_normal() {
                let (scale, rotation, position) = local.to_scale_rotation_translation();
                node.transform.position = position;
                node.transform.rotation = rotation;
                node.transform.scale = scale;
            }
            node.name = self.unique_name(&node.name);
        }
        for node in subtrees {
            commands.push(Command::Spawn { subtree: SceneDoc::new(node), parent: parent.clone(), index: None });
        }
        let same = created.iter().map(|id| (id.clone(), id.clone())).collect();
        for (root, instance) in instances {
            let state = ComponentState::Prefab(Some(remap_instance(&instance, &same)));
            commands.push(Command::Restore { node: root, state });
        }
        self.apply(Command::Batch(commands))?;
        self.note("history.pasted");
        self.remember_instances();
        self.selection = roots.clone();
        Ok(roots)
    }

    // ------------------------------------------------------------------ history

    /// The names of nodes that are gone live on in the steps that made or deleted them.
    fn step_name(&self, id: &NodeId) -> String {
        if *id == NodeId::environment() {
            return t("inspector.environment").to_owned();
        }
        if self.object(id).is_some() {
            return self.display_name(id);
        }
        fn find<'a>(node: &'a NodeDoc, id: &NodeId) -> Option<&'a str> {
            if node.id.as_ref() == Some(id) {
                return Some(&node.name);
            }
            node.children.iter().find_map(|child| find(child, id))
        }
        let mut list = Vec::new();
        for step in self.history.undo_steps().iter().chain(self.history.redo_steps()) {
            leaves(&step.forward, &mut list);
            leaves(&step.inverse, &mut list);
        }
        let name = list.into_iter().find_map(|cmd| match cmd {
            Command::Spawn { subtree, .. } => find(&subtree.root, id),
            _ => None,
        });
        name.filter(|n| !n.is_empty()).map_or_else(|| id.to_string(), str::to_owned)
    }

    pub(super) fn describe(&self, entry: &Entry) -> Step {
        use crate::scene::inspector::{component_title, property_title};
        use crate::theme::icon;
        let mut list = Vec::new();
        leaves(&entry.forward, &mut list);
        let mut nodes: Vec<&NodeId> = list.iter().filter_map(|c| subject(c)).collect();
        nodes.dedup();
        let target = match nodes.as_slice() {
            [] => String::new(),
            [first, rest @ ..] => {
                let others = rest.iter().filter(|id| *id != first).collect::<HashSet<_>>().len();
                let name = self.step_name(first);
                if others > 0 { format!("{name} +{others}") } else { name }
            }
        };
        let node = nodes.first().map(|id| (*id).clone());
        let step = |icon, title: String| Step { icon, title, target: target.clone(), node: node.clone(), change: None };
        if let Some(prefab) = self.prefab_steps.get(&entry.state()) {
            return Step { target: super::game_path(&self.root, &prefab.path), ..step(icon::PREFAB, t("history.prefab").into()) };
        }
        if let Some(note) = self.notes.get(&entry.state()) {
            let glyph = match *note {
                "history.duplicated" | "history.pasted" => icon::COPY,
                "history.dropped" => icon::MOVE,
                "history.camera" | "history.camera_active" => icon::CAMERA,
                _ => icon::HIERARCHY,
            };
            return step(glyph, t(note).into());
        }
        let has = |test: fn(&Command) -> bool| list.iter().any(|c| test(c));
        if has(|c| matches!(c, Command::Spawn { .. })) {
            return step(icon::PLUS, t("history.created").into());
        }
        if has(|c| matches!(c, Command::Delete { .. })) {
            return step(icon::TRASH, t("history.deleted").into());
        }
        if has(|c| matches!(c, Command::Reparent { .. })) {
            return step(icon::HIERARCHY, t("history.moved").into());
        }
        match list.first() {
            Some(Command::AddComponent { component, .. }) => {
                let mut before = Vec::new();
                leaves(&entry.inverse, &mut before);
                let replaced = before.iter().any(|c| matches!(c, Command::Restore { .. }));
                let key = if replaced { "history.component_changed" } else { "history.component_added" };
                step(crate::theme::component_icon(component), tf(key, &[("name", &component_title(component))]))
            }
            Some(Command::RemoveComponent { component, .. }) => {
                step(crate::theme::component_icon(component), tf("history.component_removed", &[("name", &component_title(component))]))
            }
            Some(Command::SetProperty { node, path, value }) => {
                let component = path.split('.').next().unwrap_or_default();
                let environment = *node == NodeId::environment();
                let same = list.iter().all(|c| matches!(c, Command::SetProperty { path: other, .. } if other == path));
                let title = if path == "name" {
                    t("history.renamed").to_owned()
                } else if same {
                    tf("history.property", &[("name", &property_title(path, environment))])
                } else {
                    tf("history.component_changed", &[("name", &component_title(component))])
                };
                let glyph = if environment { icon::ENVIRONMENT } else { crate::theme::component_icon(component) };
                let change = (same && list.len() == 1).then(|| self.old_value(entry, path)).flatten();
                Step { change: change.map(|old| (brief(&old), brief(value))), ..step(glyph, title) }
            }
            Some(Command::Restore { state, .. }) => step(
                crate::theme::component_icon(state.component()),
                tf("history.component_changed", &[("name", &component_title(state.component()))]),
            ),
            _ => step(icon::LIST, entry.label.clone()),
        }
    }

    fn old_value(&self, entry: &Entry, path: &str) -> Option<Value> {
        let mut before = Vec::new();
        leaves(&entry.inverse, &mut before);
        match before.first()? {
            Command::SetProperty { value, path: other, .. } if other == path => Some(value.clone()),
            Command::Restore { state: ComponentState::Transform(old), .. } => Some(match path {
                "transform.position" => Value::Vec3(old.position.to_array()),
                "transform.rotation" => euler_degrees(old.rotation),
                "transform.scale" => Value::Vec3(old.scale.to_array()),
                _ => return None,
            }),
            _ => None,
        }
    }

    /// Every step, oldest first, and how many of them are applied now.
    pub fn steps(&self) -> (Vec<Step>, usize) {
        let done = self.history.undo_steps();
        let undone = self.history.redo_steps().iter().rev();
        (done.iter().chain(undone).map(|entry| self.describe(entry)).collect(), done.len())
    }

    /// The position in [`SceneDocument::steps`] that is on disk (`0` = before the first step).
    pub fn saved_step(&self) -> Option<usize> {
        if self.history.base_state() == self.saved_state {
            return Some(0);
        }
        let done = self.history.undo_steps().iter().chain(self.history.redo_steps().iter().rev());
        done.map(Entry::state).position(|state| state == self.saved_state).map(|i| i + 1)
    }

    /// Undoes or redoes up to the state after `count` steps.
    pub fn go_to_step(&mut self, count: usize) -> Result<(), String> {
        while self.history.len() > count {
            if self.undo()?.is_none() {
                break;
            }
        }
        while self.history.len() < count {
            if self.redo()?.is_none() {
                break;
            }
        }
        Ok(())
    }

    /// Forgets how the scene got here. The scene and what is unsaved in it stay.
    pub fn clear_history(&mut self) {
        let clean = !self.is_edited();
        self.history.clear();
        self.saved_state = if clean { self.history.state_id() } else { u64::MAX };
        self.prefab_steps.clear();
        self.prefab_pre.clear();
        self.notes.clear();
        self.assistant_step = None;
        self.recent_deletion = None;
        self.revision += 1;
    }
}

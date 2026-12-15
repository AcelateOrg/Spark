//! Bring a model into a scene as a *complete* hierarchy. A mesh alone has no joints
//! for the runtime animator to target. Place it by a Project drop or an explicit action on a preview clip.

use std::path::Path;

use engine::anim_graph::{AnimMachine, MachineState};
use engine::{Command, ModelData, NodeId, ObjectId, SceneDoc, World, animation};
use spark_reflect::Reflect;

use crate::i18n::t;
use crate::scene::document::SceneDocument;

pub(super) fn root_above(doc: &SceneDocument) -> Option<NodeId> {
    let mut node = doc.primary()?.clone();
    while let Some(parent) = doc.parent(&node) {
        let oid = doc.object(&parent)?;
        if doc.world.scene[oid].animator.is_some() && doc.world.animator.instance(oid).is_some() {
            return Some(parent);
        }
        node = parent;
    }
    None
}

fn within_depth(world: &World, root: ObjectId) -> bool {
    let mut stack = vec![(root, 1)];
    while let Some((id, depth)) = stack.pop() {
        if depth > engine::doc::MAX_DEPTH {
            return false;
        }
        stack.extend(world.scene[id].child_ids().iter().map(|&id| (id, depth + 1)));
    }
    true
}

fn simple_machine(model: &ModelData, requested: Option<&super::Clip>) -> Result<AnimMachine, String> {
    let Some(clip) = model.clips.iter().find(|c| {
        !c.name.trim().is_empty()
            && c.duration.is_finite()
            && c.duration > 0.0
            && requested.is_none_or(|pick| pick.name == c.name && pick.duration == c.duration)
    }) else {
        return Err(t(if requested.is_some() { "asset.clip_changed" } else { "preview.no_clips" }).into());
    };
    if model.clips.iter().filter(|c| c.name == clip.name).count() != 1 {
        return Err(t("anim_track.bad_clip").into());
    }
    let initial = clip.name.clone();
    Ok(AnimMachine {
        states: vec![MachineState { name: initial.clone(), clip: Some(initial.clone()), ..Default::default() }],
        initial,
        ..Default::default()
    })
}

/// A rig saved by a script may have no Animator. Check the real saved hierarchy
/// in a disposable world: calling attach on the authoring world would replace
/// its skinned meshes even if the user later undid the edit.
pub(super) fn attach(doc: &mut SceneDocument) -> Result<(), String> {
    let invalid = || t("anim_track.incomplete").to_owned();
    let [node] = doc.selection() else { return Err(invalid()) };
    let node = node.clone();
    let id = doc.object(&node).ok_or_else(invalid)?;
    if doc.world.scene[id].animator.is_some() || !within_depth(&doc.world, id) {
        return Err(invalid());
    }
    let mut probe = World::new();
    probe.assets.root = doc.root().to_owned();
    probe.assets.confine = true;
    let subtree = SceneDoc::new(doc.world.capture(id));
    probe.apply(&Command::Spawn { subtree, parent: None, index: None }).map_err(|e| e.to_string())?;
    let root = probe.find_node(&node).ok_or_else(invalid)?;
    if !animation::attach(&mut probe, root) {
        return Err(invalid());
    }
    let instance = probe.animator.instance(root).ok_or_else(invalid)?;
    let machine = simple_machine(probe.assets.model(instance.model).ok_or_else(invalid)?, None)?;
    doc.add_component(&[node], "animator", Some(machine.to_value()))
}

pub(super) fn insert(doc: &mut SceneDocument, path: &Path, clip: Option<&super::Clip>) -> Result<NodeId, String> {
    if !doc.edits_environment() {
        return Err(t("anim_track.scene_only").into());
    }
    let invalid = || t("anim_track.drop_hint").to_owned();
    let relative = path.strip_prefix(doc.root()).ok().and_then(Path::to_str).ok_or_else(invalid)?.replace('\\', "/");
    if !super::is_model_file(&relative)
        || !path.is_file()
        || !doc.root().canonicalize().is_ok_and(|base| path.canonicalize().is_ok_and(|actual| actual.starts_with(base)))
    {
        return Err(invalid());
    }
    let world = &mut doc.world;
    let id = world.assets.load_model(&relative)?;
    let model = world.assets.model(id).ok_or_else(invalid)?;
    let machine = simple_machine(model, clip)?;
    // Like prefab placement: stage with the engine, capture and remove the temporary tree,
    // then insert once through history. Asset/material handles never cross world boundaries.
    let temp = animation::spawn_model(world, id, None).ok_or_else(invalid)?;
    // A direct spawn knows every joint by index. A scene reopens by asset and name:
    // check that the latter operation actually works before offering an editable track.
    world.animator.remove_object(temp);
    let loadable = within_depth(world, temp) && animation::attach(world, temp);
    let tree = loadable.then(|| world.capture(temp));
    world.destroy_object(temp);
    let mut tree = tree.ok_or_else(|| t("anim_track.incomplete").to_owned())?;
    tree.animator = Some(machine);
    doc.spawn(tree, None, None)
}

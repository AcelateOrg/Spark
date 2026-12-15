//! Scene-owned animation events, not a second animation format. An edit stays in the panel
//! until accepted; the document sees one normal command, including after a long drag.

use engine::anim_graph::{AnimMachine, AnimMarker, EventArg, MachineState};
use engine::animation::{self, ClipMarker};
use engine::{NodeId, ObjectId, World};
use spark_reflect::{Reflect, Value};

use super::{Clip, Target};
use crate::i18n::t;
use crate::scene::document::SceneDocument;

pub(super) fn machine(doc: &SceneDocument) -> Option<&AnimMachine> {
    let root = doc.object(doc.primary()?)?;
    doc.world.scene[root].animator.as_ref()
}

pub(super) fn can_author(doc: &SceneDocument) -> bool {
    let Some(node) = doc.primary() else { return false };
    doc.selection().len() == 1 && doc.object(node).is_some_and(|id| doc.world.animator.instance(id).is_some()) && machine(doc).is_some()
}

pub(super) fn unambiguous(target: &Target, clip: &Clip) -> bool {
    !clip.name.trim().is_empty()
        && clip.duration.is_finite()
        && clip.duration > 0.0
        && target.clips.iter().filter(|c| c.name == clip.name).count() == 1
}

fn subject(doc: &SceneDocument) -> Result<(NodeId, &AnimMachine), String> {
    let missing = || t("anim_track.root_required").to_string();
    if !can_author(doc) {
        return Err(missing());
    }
    Ok((doc.primary().cloned().ok_or_else(missing)?, machine(doc).ok_or_else(missing)?))
}

pub(super) fn initial(machine: &AnimMachine) -> Option<&str> {
    machine.states.iter().find(|state| state.name == machine.initial)?.clip.as_deref()
}

/// Preserve every state, transition, speed, loop setting and blend space. A missing simple
/// state is appended, never substituted for a state which happens to share a clip name.
pub(super) fn set_start(doc: &mut SceneDocument, target: &Target, clip: &Clip) -> Result<(), String> {
    let (node, current) = subject(doc)?;
    if !unambiguous(target, clip) {
        return Err(t("anim_track.bad_clip").into());
    }
    if initial(current) == Some(clip.name.as_str()) {
        return Ok(());
    }
    let mut next = current.clone();
    if let Some(state) = next.states.iter().find(|s| s.clip.as_ref() == Some(&clip.name) && s.blend_space.is_none()) {
        next.initial.clone_from(&state.name);
    } else {
        let mut name = clip.name.clone();
        let mut n = 2;
        while next.states.iter().any(|s| s.name == name) {
            name = format!("{} {n}", clip.name);
            n += 1;
        }
        next.initial.clone_from(&name);
        next.states.push(MachineState { name, clip: Some(clip.name.clone()), ..Default::default() });
    }
    next.build(&|name| target.clips.iter().position(|c| c.name == name))?;
    doc.set_property(&[node], "animator", next.to_value(), false)
}

#[derive(Clone, Debug)]
pub(super) struct Draft {
    pub index: Option<usize>,
    pub name: String,
    pub time: f32,
    pub focus: bool,
    pub payload: Vec<EventArg>,
    before: Option<AnimMarker>,
    node: NodeId,
    revision: u64,
    clip: String,
}

impl Draft {
    pub fn begin(doc: &SceneDocument, clip: &Clip, time: f32, index: Option<usize>) -> Result<Self, String> {
        let (node, machine) = subject(doc)?;
        let before = match index {
            Some(i) => Some(machine.events.get(i).filter(|m| m.clip == clip.name).ok_or_else(|| t("anim_track.stale").to_owned())?.clone()),
            None => None,
        };
        Ok(Self {
            index,
            name: before.as_ref().map(|m| m.name.clone()).unwrap_or_default(),
            time: before.as_ref().map_or(time, |m| m.time),
            focus: true,
            payload: before.as_ref().map(|m| m.payload.clone()).unwrap_or_default(),
            before,
            node,
            revision: doc.revision(),
            clip: clip.name.clone(),
        })
    }

    pub fn valid(&self, clip: &Clip) -> bool {
        !self.name.trim().is_empty()
            && self.time.is_finite()
            && (0.0..=clip.duration).contains(&self.time)
            && self.payload.iter().all(|arg| arg.number.is_none_or(f32::is_finite) && arg.vector.is_none_or(|v| v.is_finite()))
    }

    /// Keep component order, even for equal-time markers. An Inspector edit, selection
    /// change or undo cannot repurpose a draft for the event now occupying its index.
    pub fn commit(&self, doc: &mut SceneDocument, clip: &Clip, delete: bool) -> Result<Option<usize>, String> {
        let (node, machine) = subject(doc)?;
        if self.node != node
            || self.revision != doc.revision()
            || self.clip != clip.name
            || self.index.and_then(|i| machine.events.get(i)) != self.before.as_ref()
        {
            return Err(t("anim_track.stale").into());
        }
        let mut events = machine.events.clone();
        let selected = if delete {
            let i = self.index.ok_or_else(|| t("anim_track.stale").to_owned())?;
            events.remove(i);
            None
        } else {
            if !self.valid(clip) {
                return Err(t("anim_track.invalid").into());
            }
            let mut marker = self.before.clone().unwrap_or_else(|| AnimMarker { clip: clip.name.clone(), ..Default::default() });
            marker.time = self.time;
            marker.name.clone_from(&self.name);
            marker.payload.clone_from(&self.payload);
            if let Some(i) = self.index {
                if events[i] == marker {
                    return Ok(Some(i));
                }
                events[i] = marker;
                Some(i)
            } else {
                events.push(marker);
                Some(events.len() - 1)
            }
        };
        let values = Value::List(events.iter().map(AnimMarker::to_value).collect());
        doc.set_property(&[node], "animator.events", values, false)?;
        Ok(selected)
    }
}

/// Use the engine's crossing rules (including loop wrap and equal-time events), never
/// infer events by proximity to the scrub cursor. Seeking a pose emits nothing.
pub(super) fn bind(world: &mut World, root: ObjectId, clip: &str, machine: Option<&AnimMachine>) -> Result<(), String> {
    let markers = machine
        .into_iter()
        .flat_map(|m| &m.events)
        .filter(|m| m.clip == clip)
        .map(|m| ClipMarker { name: m.name.clone(), time: m.time, payload: m.payload.clone() })
        .collect();
    animation::set_clip_markers(world, root, clip, markers)
}

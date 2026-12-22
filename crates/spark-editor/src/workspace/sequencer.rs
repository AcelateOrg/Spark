//! The Timeline panel edits the `sequence` component of an object: tracks of keys, clips, sounds, events and cameras.
//! The scene view shows the moment under the playhead ([`engine::sequence::preview`]) and the scene itself stays as it is.

use eframe::egui::{self, Align2, FontId, Key, Pos2, Rect, RichText, Sense, pos2, vec2};
use engine::sequence::{self, CameraCue, ClipCue, EventCue, KeyEase, Sequence, SequenceKey, SequenceTrack, SoundCue, TrackKind};
use engine::{Command, NodeId, ObjectId};
use spark_reflect::ReflectField;

use crate::i18n::{t, tf};
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

const ROW: f32 = 26.;
const RULER: f32 = 22.;
/// The grid the keys snap to, in keys per second.
const GRID: f32 = 30.;

/// What the scene view shows instead of the scene as it is saved.
#[derive(Clone, Debug)]
pub(crate) struct Moment {
    pub owner: NodeId,
    pub time: f32,
    /// Through the cameras of the sequence.
    pub look: bool,
    /// The interface pass that asked for it: a hidden panel asks for nothing.
    pub pass: u64,
}

pub(super) struct TimelinePanel {
    owner: Option<NodeId>,
    time: f32,
    playing: bool,
    preview: bool,
    look: bool,
    snap: bool,
    record: bool,
    /// Seconds across the plot, and the first one; 0 = everything.
    span: f32,
    start: f32,
    selected: Option<(usize, usize)>,
    drag: Option<(usize, usize)>,
    /// A scrub or a play that ended poses the recorded objects.
    pose: bool,
    /// Where to start with the next object.
    first: f32,
    seen: Vec<Option<Vec<f32>>>,
    seen_revision: Option<u64>,
    filter: String,
}

impl Default for TimelinePanel {
    fn default() -> Self {
        Self {
            owner: None,
            time: 0.,
            playing: false,
            preview: true,
            look: false,
            snap: true,
            record: false,
            span: 0.,
            start: 0.,
            selected: None,
            drag: None,
            pose: false,
            first: 0.,
            seen: Vec::new(),
            seen_revision: None,
            filter: String::new(),
        }
    }
}

fn kind_icon(kind: &TrackKind) -> &'static str {
    match kind {
        TrackKind::Property { property, .. } => theme::component_icon(property.split('.').next().unwrap_or("")),
        TrackKind::Clips { .. } => icon::ANIMATOR,
        TrackKind::Sounds { .. } => icon::SOUND,
        TrackKind::Events { .. } => icon::SHADER,
        TrackKind::Cameras { .. } => icon::CAMERA,
    }
}

fn kind_title(kind: &TrackKind) -> &str {
    match kind {
        TrackKind::Property { property, .. } => property,
        TrackKind::Clips { .. } => t("sequencer.clips"),
        TrackKind::Sounds { .. } => t("sequencer.sounds"),
        TrackKind::Events { .. } => t("sequencer.events"),
        TrackKind::Cameras { .. } => t("sequencer.cameras"),
    }
}

fn time_mut(kind: &mut TrackKind, i: usize) -> Option<&mut f32> {
    match kind {
        TrackKind::Property { keys, .. } => keys.get_mut(i).map(|k| &mut k.time),
        TrackKind::Clips { cues } => cues.get_mut(i).map(|k| &mut k.time),
        TrackKind::Sounds { cues } => cues.get_mut(i).map(|k| &mut k.time),
        TrackKind::Events { cues } => cues.get_mut(i).map(|k| &mut k.time),
        TrackKind::Cameras { cues } => cues.get_mut(i).map(|k| &mut k.time),
    }
}

/// Moves one key and keeps the track in order. Returns where the key is now.
fn move_key(kind: &mut TrackKind, i: usize, time: f32) -> usize {
    fn go<T>(keys: &mut Vec<T>, i: usize, at: impl Fn(&T) -> f32) -> usize {
        let key = keys.remove(i);
        let to = keys.partition_point(|k| at(k) <= at(&key));
        keys.insert(to, key);
        to
    }
    let Some(slot) = time_mut(kind, i) else { return i };
    *slot = time;
    match kind {
        TrackKind::Property { keys, .. } => go(keys, i, |k| k.time),
        TrackKind::Clips { cues } => go(cues, i, |k| k.time),
        TrackKind::Sounds { cues } => go(cues, i, |k| k.time),
        TrackKind::Events { cues } => go(cues, i, |k| k.time),
        TrackKind::Cameras { cues } => go(cues, i, |k| k.time),
    }
}

fn remove_key(kind: &mut TrackKind, i: usize) {
    match kind {
        TrackKind::Property { keys, .. } => drop(keys.remove(i)),
        TrackKind::Clips { cues } => drop(cues.remove(i)),
        TrackKind::Sounds { cues } => drop(cues.remove(i)),
        TrackKind::Events { cues } => drop(cues.remove(i)),
        TrackKind::Cameras { cues } => drop(cues.remove(i)),
    }
}

/// Times without the end of a camera blend.
fn starts(kind: &TrackKind) -> Vec<f32> {
    match kind {
        TrackKind::Property { keys, .. } => keys.iter().map(|k| k.time).collect(),
        TrackKind::Clips { cues } => cues.iter().map(|k| k.time).collect(),
        TrackKind::Sounds { cues } => cues.iter().map(|k| k.time).collect(),
        TrackKind::Events { cues } => cues.iter().map(|k| k.time).collect(),
        TrackKind::Cameras { cues } => cues.iter().map(|k| k.time).collect(),
    }
}

fn cue_text(kind: &TrackKind, i: usize) -> Option<&str> {
    let text = match kind {
        TrackKind::Property { .. } => return None,
        TrackKind::Clips { cues } => &cues.get(i)?.clip,
        TrackKind::Sounds { cues } => &cues.get(i)?.path,
        TrackKind::Events { cues } => &cues.get(i)?.name,
        TrackKind::Cameras { cues } => &cues.get(i)?.camera,
    };
    Some(if text.is_empty() { "…" } else { text })
}

/// Sets the value of a property track at a time: the key that is there, or a new one.
fn put(keys: &mut Vec<SequenceKey>, time: f32, value: Vec<f32>) -> usize {
    if let Some(i) = keys.iter().position(|k| (k.time - time).abs() < 0.5 / 240.) {
        keys[i].value = value;
        return i;
    }
    let i = keys.partition_point(|k| k.time <= time);
    let ease = i.checked_sub(1).map_or(KeyEase::Smooth, |i| keys[i].ease);
    keys.insert(i, SequenceKey { time, value, ease });
    i
}

/// The value the scene has for a property track now.
fn scene_value(doc: &SceneDocument, owner: ObjectId, track: &SequenceTrack) -> Option<Vec<f32>> {
    let TrackKind::Property { property, .. } = &track.kind else { return None };
    let id = sequence::target(&doc.world.scene, owner, &track.target)?;
    sequence::numbers(&sequence::read(&doc.world, id, property)?)
}

/// Adds a key or a cue at a time.
fn add_key(doc: &SceneDocument, owner: ObjectId, track: &mut SequenceTrack, time: f32) -> usize {
    let now = scene_value(doc, owner, track);
    let clip = sequence::target(&doc.world.scene, owner, &track.target).and_then(|id| clips(doc, id).into_iter().next());
    match &mut track.kind {
        TrackKind::Property { keys, .. } => {
            let value = now.or_else(|| sequence::sample(keys, time)).unwrap_or_else(|| vec![0.]);
            return put(keys, time, value);
        }
        TrackKind::Clips { cues } => cues.push(ClipCue { clip: clip.unwrap_or_default(), ..Default::default() }),
        TrackKind::Sounds { cues } => cues.push(SoundCue::default()),
        TrackKind::Events { cues } => cues.push(EventCue { name: "event".into(), ..Default::default() }),
        TrackKind::Cameras { cues } => {
            let camera = doc.world.scene.camera_nodes().iter().filter_map(|id| doc.world.scene.get(*id)).map(|o| o.name.clone());
            cues.push(CameraCue { camera: camera.into_iter().find(|n| !n.is_empty()).unwrap_or_default(), ..Default::default() });
        }
    }
    let last = starts(&track.kind).len() - 1;
    move_key(&mut track.kind, last, time)
}

pub(super) fn clips(doc: &SceneDocument, id: ObjectId) -> Vec<String> {
    engine::animation::clip_names(&doc.world, id)
}

/// What to do with the tracks after the panel was drawn.
enum Change {
    /// `true` = one of many while something is dragged.
    Tracks(Vec<SequenceTrack>, bool),
    Set(&'static str, spark_reflect::Value),
}

impl TimelinePanel {
    /// Opens the next object at a time (screenshots).
    pub(super) fn show(&mut self, time: f32) {
        *self = Self { first: time, ..Default::default() };
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let has = |doc: &SceneDocument, id: &NodeId| doc.object(id).is_some_and(|o| doc.world.scene[o].sequence.is_some());
        // A selected object with a sequence of its own takes the panel over; any other one is something to animate.
        if let Some(id) = doc.primary().filter(|id| has(doc, id))
            && self.owner.as_ref() != Some(id)
        {
            let id = id.clone();
            *self =
                Self { owner: Some(id), time: self.first, look: self.look, snap: self.snap, preview: self.preview, ..Default::default() };
        }
        let Some(owner) = self.owner.clone().filter(|id| has(doc, id)) else {
            self.owner = None;
            self.nothing(ui, doc, events);
            return;
        };
        let Some(object) = doc.object(&owner) else { return };
        let Some(sequence) = doc.world.scene[object].sequence.clone() else { return };
        let length = sequence.length();
        let mut change = None;
        self.advance(ui, &sequence, length);
        self.toolbar(ui, doc, object, &sequence, &mut change);
        self.details(ui, doc, object, &sequence, &mut change);
        ui.add_space(2.);
        self.plot(ui, doc, object, &sequence, &mut change);
        if let Some(change) = change {
            let result = match change {
                Change::Tracks(tracks, continuous) => {
                    doc.set_property(std::slice::from_ref(&owner), "sequence.tracks", tracks.to_val(), continuous)
                }
                Change::Set(path, value) => doc.set_property(std::slice::from_ref(&owner), path, value, false),
            };
            if let Err(e) = result {
                events.push(SceneEvent::Error(e));
            }
        }
        if ui.input(|i| i.pointer.any_released()) {
            doc.end_interaction();
        }
        if self.record
            && let Err(e) = self.recording(ui, doc, &owner, object)
        {
            self.record = false;
            events.push(SceneEvent::Error(e));
        }
        doc.moment =
            (self.preview || self.playing).then(|| Moment { owner, time: self.time, look: self.look, pass: ui.ctx().cumulative_pass_nr() });
    }

    fn nothing(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let Some(id) = doc.primary().cloned() else {
            theme::empty_state(ui, icon::FIRST_FRAME, t("sequencer.select"));
            return;
        };
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.5 - 40.).max(8.));
            ui.label(tf("sequencer.none", &[("name", &doc.display_name(&id))]));
            ui.add_space(6.);
            if ui.button(format!("{}  {}", icon::PLUS, t("sequencer.create"))).clicked() {
                match doc.add_component(std::slice::from_ref(&id), "sequence", None) {
                    Ok(()) => self.owner = Some(id),
                    Err(e) => events.push(SceneEvent::Error(e)),
                }
            }
        });
    }

    fn advance(&mut self, ui: &egui::Ui, s: &Sequence, length: f32) {
        if self.playing {
            self.time += ui.input(|i| i.stable_dt).min(0.1) * s.speed;
            if self.time >= length {
                self.time = if s.looping && length > 0. { self.time % length } else { length };
                self.playing = s.looping && length > 0.;
                self.pose = !self.playing;
            }
            ui.ctx().request_repaint();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, object: ObjectId, s: &Sequence, change: &mut Option<Change>) {
        let length = s.length();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            if theme::icon_button_sized(ui, icon::FIRST_FRAME, false, t("sequencer.to_start"), 24.).clicked() {
                self.time = 0.;
                self.pose = true;
            }
            let (glyph, hint) = if self.playing { (icon::PAUSE, t("sequencer.pause")) } else { (icon::RUN, t("sequencer.play")) };
            let space =
                !ui.ctx().egui_wants_keyboard_input() && ui.rect_contains_pointer(ui.max_rect()) && ui.input(|i| i.key_pressed(Key::Space));
            if theme::icon_button_sized(ui, glyph, self.playing, hint, 24.).clicked() || space {
                self.playing = !self.playing && length > 0.;
                self.pose = !self.playing;
                if self.playing && self.time >= length {
                    self.time = 0.;
                }
            }
            if theme::icon_button_sized(ui, icon::LOOP, s.looping, t("sequencer.looping"), 24.).clicked() {
                *change = Some(Change::Set("sequence.looping", spark_reflect::Value::Bool(!s.looping)));
            }
            let mut time = self.time;
            if ui
                .add(egui::DragValue::new(&mut time).range(0. ..=f32::MAX).speed(0.01).fixed_decimals(2).suffix(t("sequencer.s")))
                .changed()
            {
                self.time = time;
                self.pose = true;
            }
            ui.weak("/");
            let mut end = length;
            let field = ui.add(
                egui::DragValue::new(&mut end)
                    .range(0. ..=36000.)
                    .speed(0.02)
                    .fixed_decimals(2)
                    .suffix(t("sequencer.s"))
                    .update_while_editing(false),
            );
            if field.on_hover_text(t("sequencer.length")).changed() {
                *change = Some(Change::Set("sequence.duration", spark_reflect::Value::Float(end.into())));
            }
            ui.separator();
            self.add_menu(ui, doc, object, s, change);
            if theme::icon_button_sized(ui, icon::SPLINE, false, t("sequencer.key"), 24.).clicked() {
                let mut tracks = s.tracks.clone();
                let selected = self.selected.map(|(track, _)| track);
                for (i, track) in tracks.iter_mut().enumerate() {
                    if matches!(track.kind, TrackKind::Property { .. }) && selected.is_none_or(|s| s == i) {
                        let key = add_key(doc, object, track, self.time);
                        self.selected = selected.map(|_| (i, key));
                    }
                }
                *change = Some(Change::Tracks(tracks, false));
            }
            let (button, record) = ui.allocate_exact_size(vec2(24., 24.), Sense::click());
            if self.record || record.hovered() {
                ui.painter().rect_filled(button, theme::RADIUS, theme::RAISED);
            }
            ui.painter().circle_filled(button.center(), 5.5, if self.record { theme::ERROR } else { theme::TEXT_DIM });
            if record.on_hover_text(t("sequencer.record")).clicked() {
                self.record = !self.record;
                self.pose = self.record;
                self.seen.clear();
            }
            ui.separator();
            for (on, glyph, hint) in [
                (&mut self.preview, icon::EYE, t("sequencer.preview")),
                (&mut self.look, icon::CAMERA, t("sequencer.look")),
                (&mut self.snap, icon::SNAP, t("sequencer.snap")),
            ] {
                if theme::icon_button_sized(ui, glyph, *on, hint, 24.).clicked() {
                    *on = !*on;
                }
            }
            ui.weak(&doc.world.scene[object].name);
        });
    }

    fn add_menu(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, object: ObjectId, s: &Sequence, change: &mut Option<Change>) {
        let subject = doc.primary().and_then(|id| doc.object(id)).unwrap_or(object);
        let name = if subject == object { String::new() } else { doc.world.scene[subject].name.clone() };
        let button = ui.button(format!("{}  {}", icon::PLUS, t("sequencer.track")));
        let popup = egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        popup.width(290.).show(|ui| {
            // Tracks find their object by its name.
            if subject != object && (name.is_empty() || sequence::target(&doc.world.scene, object, &name) != Some(subject)) {
                ui.add(egui::Label::new(RichText::new(t("sequencer.name_it")).color(theme::WARN)).wrap());
                return;
            }
            ui.weak(&doc.world.scene[subject].name);
            let mut made = None;
            for kind in [
                TrackKind::Clips { cues: Vec::new() },
                TrackKind::Sounds { cues: Vec::new() },
                TrackKind::Events { cues: Vec::new() },
                TrackKind::Cameras { cues: Vec::new() },
            ] {
                let useful = !matches!(kind, TrackKind::Clips { .. }) || !clips(doc, subject).is_empty();
                if theme::menu_action(ui, kind_icon(&kind), kind_title(&kind), "", useful).clicked() {
                    made = Some(kind);
                }
            }
            ui.separator();
            theme::search_field(ui, &mut self.filter, t("sequencer.search"), 280.);
            let needle = self.filter.trim().to_lowercase();
            egui::ScrollArea::vertical().max_height(260.).show(ui, |ui| {
                for property in sequence::properties(&doc.world, subject) {
                    let caption = crate::scene::inspector::property_title(&property, false);
                    if !property.contains(&needle) && !caption.to_lowercase().contains(&needle) {
                        continue;
                    }
                    let glyph = theme::component_icon(property.split('.').next().unwrap_or(""));
                    if theme::menu_action(ui, glyph, &caption, "", true).on_hover_text(&property).clicked() {
                        made = Some(TrackKind::Property { property, keys: Vec::new() });
                    }
                }
            });
            if let Some(kind) = made {
                let mut track = SequenceTrack { target: name.clone(), kind, muted: false };
                let key = add_key(doc, object, &mut track, self.time);
                let mut tracks = s.tracks.clone();
                tracks.push(track);
                self.selected = Some((tracks.len() - 1, key));
                *change = Some(Change::Tracks(tracks, false));
                ui.close();
            }
        });
    }

    /// The fields of the selected key.
    fn details(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, object: ObjectId, s: &Sequence, change: &mut Option<Change>) {
        let Some((track, key)) = self.selected.filter(|&(track, key)| s.tracks.get(track).is_some_and(|t| key < starts(&t.kind).len()))
        else {
            self.selected = None;
            ui.horizontal(|ui| ui.weak(t("sequencer.hint")));
            return;
        };
        let mut tracks = s.tracks.clone();
        let target = sequence::target(&doc.world.scene, object, &tracks[track].target);
        let color = target.zip(match &tracks[track].kind {
            TrackKind::Property { property, .. } => Some(property),
            _ => None,
        });
        let color = color.is_some_and(|(id, p)| matches!(sequence::read(&doc.world, id, p), Some(spark_reflect::Value::Color(_))));
        let (mut edited, mut dragging, mut time, mut deleted) = (false, false, starts(&tracks[track].kind)[key], false);
        ui.horizontal_wrapped(|ui| {
            let mut note = |r: egui::Response| {
                edited |= r.changed();
                dragging |= r.dragged();
            };
            let number = |ui: &mut egui::Ui, v: &mut f32, speed: f32| ui.add(egui::DragValue::new(v).speed(speed).max_decimals(3));
            let old = time;
            ui.weak(t("sequencer.time"));
            note(ui.add(egui::DragValue::new(&mut time).range(0. ..=36000.).speed(0.01).max_decimals(3).update_while_editing(false)));
            match &mut tracks[track].kind {
                TrackKind::Property { keys, .. } => {
                    let k = &mut keys[key];
                    ui.weak(t("sequencer.value"));
                    if let ([r, g, b, rest @ ..], true) = (k.value.as_mut_slice(), color) {
                        let mut rgb = [*r, *g, *b];
                        let field = ui.color_edit_button_rgb(&mut rgb);
                        if field.changed() {
                            (*r, *g, *b) = (rgb[0], rgb[1], rgb[2]);
                        }
                        note(field);
                        for a in rest {
                            note(number(ui, a, 0.01));
                        }
                    } else {
                        for v in &mut k.value {
                            let speed = (v.abs() * 0.01).max(0.01);
                            note(number(ui, v, speed));
                        }
                    }
                    let names = [
                        (KeyEase::Smooth, t("sequencer.smooth")),
                        (KeyEase::Linear, t("sequencer.linear")),
                        (KeyEase::Hold, t("sequencer.hold")),
                        (KeyEase::In, t("sequencer.ease_in")),
                        (KeyEase::Out, t("sequencer.ease_out")),
                        (KeyEase::InOut, t("sequencer.ease_in_out")),
                    ];
                    let shown = names.iter().find(|(e, _)| *e == k.ease).map_or("", |(_, name)| name);
                    egui::ComboBox::from_id_salt("sequencer-ease").selected_text(shown).show_ui(ui, |ui| {
                        for (ease, name) in names {
                            note(ui.selectable_value(&mut k.ease, ease, name));
                        }
                    });
                }
                TrackKind::Clips { cues } => {
                    let cue = &mut cues[key];
                    egui::ComboBox::from_id_salt("sequencer-clip").selected_text(cue.clip.as_str()).show_ui(ui, |ui| {
                        for name in target.map(|id| clips(doc, id)).unwrap_or_default() {
                            note(ui.selectable_value(&mut cue.clip, name.clone(), name));
                        }
                    });
                    ui.weak(t("sequencer.fade"));
                    note(number(ui, &mut cue.fade, 0.01));
                    ui.weak(t("sequencer.speed"));
                    note(number(ui, &mut cue.speed, 0.01));
                    note(ui.checkbox(&mut cue.looping, t("sequencer.looping")));
                }
                TrackKind::Sounds { cues } => {
                    let cue = &mut cues[key];
                    note(ui.add(egui::TextEdit::singleline(&mut cue.path).hint_text("sounds/door.ogg").desired_width(190.)));
                    ui.weak(t("sequencer.volume"));
                    note(number(ui, &mut cue.volume, 0.01));
                    ui.weak(t("sequencer.range"));
                    note(number(ui, &mut cue.range, 0.1));
                }
                TrackKind::Events { cues } => {
                    let cue = &mut cues[key];
                    note(ui.add(egui::TextEdit::singleline(&mut cue.name).desired_width(130.)));
                    ui.weak(t("sequencer.text"));
                    note(ui.add(egui::TextEdit::singleline(&mut cue.text).desired_width(150.)));
                }
                TrackKind::Cameras { cues } => {
                    let cue = &mut cues[key];
                    let caption = if cue.camera.is_empty() { t("sequencer.game_camera") } else { cue.camera.as_str() }.to_string();
                    egui::ComboBox::from_id_salt("sequencer-camera").selected_text(caption).show_ui(ui, |ui| {
                        note(ui.selectable_value(&mut cue.camera, String::new(), t("sequencer.game_camera")));
                        for id in doc.world.scene.camera_nodes() {
                            if let Some(o) = doc.world.scene.get(*id).filter(|o| !o.name.is_empty()) {
                                note(ui.selectable_value(&mut cue.camera, o.name.clone(), &o.name));
                            }
                        }
                    });
                    ui.weak(t("sequencer.blend"));
                    note(number(ui, &mut cue.blend, 0.01));
                }
            }
            if time != old {
                self.selected = Some((track, move_key(&mut tracks[track].kind, key, time)));
            }
            deleted = theme::icon_button_sized(ui, icon::TRASH, false, t("sequencer.delete_key"), 22.).clicked();
        });
        let keyboard = !ui.ctx().egui_wants_keyboard_input() && ui.rect_contains_pointer(ui.max_rect());
        deleted |= keyboard && ui.input(|i| i.key_pressed(Key::Delete));
        if deleted {
            tracks = s.tracks.clone();
            remove_key(&mut tracks[track].kind, key);
            self.selected = None;
        }
        if edited || deleted {
            *change = Some(Change::Tracks(tracks, dragging && !deleted));
        }
    }

    fn quantize(&self, time: f32) -> f32 {
        if self.snap { (time * GRID).round() / GRID } else { time }.max(0.)
    }

    fn plot(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, object: ObjectId, s: &Sequence, change: &mut Option<Change>) {
        let room = ui.available_rect_before_wrap();
        let gutter = (room.width() * 0.24).clamp(120., 260.);
        let whole = (s.length() * 1.08).max(1.);
        let span = if self.span > 0. { self.span } else { whole };
        let start = if self.span > 0. { self.start } else { 0. };
        let left = room.left() + gutter;
        let width = (room.right() - left - 10.).max(20.);
        let x = |time: f32| left + (time - start) / span * width;
        let at = |x: f32| start + (x - left) / width * span;

        // The ruler moves the playhead.
        let ruler = Rect::from_min_max(pos2(left, room.top()), pos2(room.right(), room.top() + RULER));
        let paint = ui.painter_at(room);
        paint.rect_filled(room, 0., theme::INPUT_BG);
        paint.rect_filled(Rect::from_min_max(room.min, pos2(room.right(), ruler.bottom())), 0., theme::SURFACE);
        let response = ui.interact(ruler, ui.id().with("ruler"), Sense::click_and_drag());
        if let Some(p) = response.interact_pointer_pos().filter(|_| response.dragged() || response.clicked()) {
            self.time = self.quantize(at(p.x));
            self.playing = false;
        }
        self.pose |= response.drag_stopped() || response.clicked();
        let rough = span / (width / 80.).max(1.);
        let scale = 10f32.powf(rough.log10().floor());
        let tick = [1., 2., 5., 10.].into_iter().map(|n| n * scale).find(|s| *s >= rough).unwrap_or(rough);
        let digits = if tick >= 1. { 0 } else { (-tick.log10()).ceil() as usize };
        let mut i = (start / tick).ceil();
        while i * tick <= start + span {
            let place = x(i * tick);
            paint.vline(place, ruler.bottom() - 5. ..=room.bottom(), (1., theme::BORDER));
            paint.text(
                pos2(place + 3., ruler.center().y),
                Align2::LEFT_CENTER,
                format!("{:.digits$}", i * tick),
                FontId::monospace(11.),
                theme::TEXT_DIM,
            );
            i += 1.;
        }
        let body = Rect::from_min_max(pos2(room.left(), ruler.bottom()), room.max);
        self.zoom(ui, room, body, at, span, start);

        let mut area = ui.new_child(egui::UiBuilder::new().max_rect(body));
        egui::ScrollArea::vertical().id_salt("sequencer-tracks").auto_shrink([false, false]).show(&mut area, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            for (i, track) in s.tracks.iter().enumerate() {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                self.head(ui, doc, object, s, i, Rect::from_min_max(row.min, pos2(left - 4., row.bottom())), change);
                let lane = Rect::from_min_max(pos2(left - 4., row.top()), row.max);
                self.lane(ui, doc, object, s, (i, track), lane, &x, &at, change);
                ui.painter().hline(row.x_range(), row.bottom(), (1., theme::BORDER));
            }
        });
        let end = x(s.length());
        if end < room.right() {
            let after = Rect::from_min_max(pos2(end.max(left), ruler.bottom()), room.max);
            ui.painter_at(body).rect_filled(after, 0., theme::BG.gamma_multiply(0.5));
        }
        let head = x(self.time);
        if (left - 1. ..=room.right()).contains(&head) {
            let paint = ui.painter_at(room);
            paint.vline(head, ruler.top() + 8. ..=room.bottom(), (1.5, theme::ACCENT));
            let top = ruler.top() + 6.;
            let arrow = vec![pos2(head - 5., top), pos2(head + 5., top), pos2(head, top + 8.)];
            paint.add(egui::Shape::convex_polygon(arrow, theme::ACCENT, egui::Stroke::NONE));
        }
    }

    /// The wheel zooms with Ctrl and scrolls through time with Shift; a double click on the corner shows everything.
    fn zoom(&mut self, ui: &egui::Ui, room: Rect, body: Rect, at: impl Fn(f32) -> f32, span: f32, start: f32) {
        let Some(pointer) = ui.input(|i| i.pointer.hover_pos()).filter(|p| room.contains(*p)) else { return };
        if pointer.y < body.top()
            && pointer.x < body.left() + 120.
            && ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary))
        {
            self.span = 0.;
        }
        let factor = ui.input(egui::InputState::zoom_delta);
        let slide = ui.input(|i| i.smooth_scroll_delta().x);
        if factor != 1. {
            let anchor = at(pointer.x);
            self.span = (span / factor).clamp(0.05, 36000.);
            self.start = (anchor - (anchor - start) * self.span / span).max(0.);
        } else if slide != 0. {
            self.span = span;
            self.start = (start - slide / room.width() * span).max(0.);
        }
    }

    /// The name of a track, its mute switch and menu.
    #[allow(clippy::too_many_arguments)]
    fn head(
        &mut self,
        ui: &mut egui::Ui,
        doc: &SceneDocument,
        object: ObjectId,
        s: &Sequence,
        i: usize,
        rect: Rect,
        change: &mut Option<Change>,
    ) {
        let track = &s.tracks[i];
        let found = sequence::target(&doc.world.scene, object, &track.target);
        let response = ui.interact(rect, ui.id().with(("track", i)), Sense::click());
        let selected = self.selected.is_some_and(|(t, _)| t == i);
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 0., if selected { theme::SELECT } else { theme::PANEL });
        let ink = if track.muted { theme::TEXT_FAINT } else { theme::TEXT };
        theme::symbol(&paint, rect.left_center() + vec2(13., 0.), kind_icon(&track.kind), 14., theme::TEXT_DIM);
        let title = match &track.kind {
            TrackKind::Property { property, .. } => crate::scene::inspector::property_title(property, false),
            kind => kind_title(kind).to_string(),
        };
        let caption = if track.target.is_empty() { title } else { format!("{} · {title}", track.target) };
        let clip = Rect::from_min_max(rect.min, pos2(rect.right() - 26., rect.bottom()));
        let color = if found.is_none() { theme::ERROR } else { ink };
        ui.painter_at(clip).text(rect.left_center() + vec2(25., 0.), Align2::LEFT_CENTER, &caption, FontId::proportional(12.5), color);
        let hint = if found.is_none() { tf("sequencer.lost", &[("name", &track.target)]) } else { caption };
        let eye = Rect::from_center_size(pos2(rect.right() - 13., rect.center().y), vec2(22., 22.));
        let glyph = if track.muted { icon::EYE_SLASH } else { icon::EYE };
        let mut tracks = None;
        let mute = ui.interact(eye, ui.id().with(("mute", i)), Sense::click()).on_hover_text(t("sequencer.mute"));
        theme::symbol(&paint, eye.center(), glyph, 14., if mute.hovered() { theme::TEXT } else { theme::TEXT_FAINT });
        if mute.clicked() {
            let list = tracks.insert(s.tracks.clone());
            list[i].muted = !track.muted;
        }
        let response = response.on_hover_text(hint);
        if response.clicked() && !starts(&track.kind).is_empty() {
            self.selected = Some((i, 0));
        }
        response.context_menu(|ui| {
            for (glyph, name, to, on) in [
                (icon::ARROW_LEFT, t("sequencer.up"), i.checked_sub(1), i > 0),
                (icon::ARROW_RIGHT, t("sequencer.down"), Some(i + 1), i + 1 < s.tracks.len()),
            ] {
                if theme::menu_action(ui, glyph, name, "", on).clicked()
                    && let Some(to) = to
                {
                    tracks.insert(s.tracks.clone()).swap(i, to);
                    self.selected = None;
                    ui.close();
                }
            }
            if theme::menu_action(ui, icon::TRASH, t("sequencer.delete_track"), "", true).clicked() {
                tracks.insert(s.tracks.clone()).remove(i);
                self.selected = None;
                ui.close();
            }
        });
        if let Some(tracks) = tracks {
            *change = Some(Change::Tracks(tracks, false));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lane(
        &mut self,
        ui: &mut egui::Ui,
        doc: &SceneDocument,
        object: ObjectId,
        s: &Sequence,
        (i, track): (usize, &SequenceTrack),
        lane: Rect,
        x: &dyn Fn(f32) -> f32,
        at: &dyn Fn(f32) -> f32,
        change: &mut Option<Change>,
    ) {
        let paint = ui.painter_at(lane);
        let response = ui.interact(lane, ui.id().with(("lane", i)), Sense::click_and_drag());
        if let TrackKind::Property { keys, .. } = &track.kind {
            curves(&paint, lane, keys, at);
        }
        let times = starts(&track.kind);
        let near = |p: Pos2| {
            let distance = |(k, time): (usize, &f32)| (k, (x(*time) - p.x).abs());
            times.iter().enumerate().map(distance).filter(|(_, d)| *d < 7.).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(k, _)| k)
        };
        let hover = response.hover_pos().and_then(near);
        for (k, &time) in times.iter().enumerate() {
            let center = pos2(x(time), lane.center().y);
            let chosen = self.selected == Some((i, k));
            let color = match (chosen, track.muted) {
                (true, _) => theme::ACCENT,
                (_, true) => theme::TEXT_FAINT,
                _ if hover == Some(k) => theme::TEXT,
                _ => theme::INFO,
            };
            if let Some(text) = cue_text(&track.kind, k) {
                let next = times.get(k + 1).map_or(lane.right(), |t| x(*t) - 2.);
                let bar = Rect::from_min_max(pos2(center.x, lane.top() + 4.), pos2(next.max(center.x + 4.), lane.bottom() - 4.));
                paint.rect_filled(bar, 2., color.gamma_multiply(0.22));
                paint.vline(center.x, bar.y_range(), (2., color));
                ui.painter_at(bar.intersect(lane)).text(
                    bar.left_center() + vec2(7., 0.),
                    Align2::LEFT_CENTER,
                    text,
                    FontId::proportional(11.5),
                    theme::TEXT,
                );
            } else {
                let d = 5.5;
                let points = vec![center - vec2(0., d), center + vec2(d, 0.), center + vec2(0., d), center - vec2(d, 0.)];
                paint.add(egui::Shape::convex_polygon(points, color, (1., theme::BG)));
            }
        }
        let pointer = response.interact_pointer_pos();
        if response.double_clicked()
            && let Some(p) = pointer.filter(|p| near(*p).is_none())
        {
            let mut tracks = s.tracks.clone();
            let time = self.quantize(at(p.x));
            self.selected = Some((i, add_key(doc, object, &mut tracks[i], time)));
            *change = Some(Change::Tracks(tracks, false));
        } else if response.clicked() {
            self.selected = pointer.and_then(near).map(|k| (i, k));
        }
        if response.drag_started() {
            self.drag = ui.input(|i| i.pointer.press_origin()).and_then(near).map(|k| (i, k));
            self.selected = self.drag.or(self.selected);
        }
        if let (Some((_, k)), Some(p)) = (self.drag.filter(|(t, _)| *t == i && response.dragged()), pointer) {
            let time = self.quantize(at(p.x));
            if times.get(k).is_some_and(|t| *t != time) {
                let mut tracks = s.tracks.clone();
                let to = move_key(&mut tracks[i].kind, k, time);
                self.drag = Some((i, to));
                self.selected = self.drag;
                *change = Some(Change::Tracks(tracks, true));
            }
        }
        if response.drag_stopped() {
            self.drag = None;
        }
    }

    /// Recording: the scene takes the pose of the playhead when it stops, and what is changed there becomes a key.
    fn recording(&mut self, ui: &egui::Ui, doc: &mut SceneDocument, owner: &NodeId, object: ObjectId) -> Result<(), String> {
        if self.playing || ui.input(|i| i.pointer.any_down()) {
            return Ok(());
        }
        let tracks = doc.world.scene[object].sequence.as_ref().map(|s| s.tracks.clone()).unwrap_or_default();
        if std::mem::take(&mut self.pose) {
            for track in tracks.iter().filter(|t| !t.muted) {
                let TrackKind::Property { property, keys } = &track.kind else { continue };
                let Some(id) = sequence::target(&doc.world.scene, object, &track.target) else { continue };
                let (Some(old), Some(node)) = (sequence::read(&doc.world, id, property), doc.id_of(id)) else { continue };
                let Some(new) = sequence::sample(keys, self.time).and_then(|v| sequence::value_like(&old, &v)) else { continue };
                if new != old {
                    // One step for a whole walk along the timeline.
                    doc.set_property(&[node], property, new, true)?;
                }
            }
            self.seen.clear();
        }
        let revision = doc.revision();
        if self.seen_revision == Some(revision) && !self.seen.is_empty() {
            return Ok(());
        }
        let now: Vec<_> = tracks.iter().map(|track| scene_value(doc, object, track)).collect();
        // An undo changes values too, and must not become a new step.
        if self.seen.len() == now.len() && !doc.can_redo() {
            let mut new = tracks;
            let mut changed = false;
            for (track, (old, now)) in new.iter_mut().zip(self.seen.iter().zip(&now)) {
                if let (TrackKind::Property { keys, .. }, Some(value)) = (&mut track.kind, now)
                    && old != now
                    && !track.muted
                {
                    put(keys, self.time, value.clone());
                    changed = true;
                }
            }
            if changed {
                doc.extend_last(Command::SetProperty { node: owner.clone(), path: "sequence.tracks".into(), value: new.to_val() })?;
            }
        }
        self.seen = now;
        self.seen_revision = Some(doc.revision());
        Ok(())
    }
}

/// The curves of a track behind its keys, each stretched over the height of the row.
fn curves(paint: &egui::Painter, lane: Rect, keys: &[SequenceKey], at: &dyn Fn(f32) -> f32) {
    let Some(first) = keys.first().filter(|_| keys.len() > 1) else { return };
    let steps = (lane.width() / 3.).clamp(8., 400.) as usize;
    let samples: Vec<(f32, Vec<f32>)> = (0..=steps)
        .filter_map(|i| {
            let x = lane.left() + lane.width() * i as f32 / steps as f32;
            Some((x, sequence::sample(keys, at(x))?))
        })
        .collect();
    for c in 0..first.value.len() {
        let (low, high) = keys.iter().fold((f32::MAX, f32::MIN), |(a, b), k| (a.min(k.value[c]), b.max(k.value[c])));
        if high - low < 1e-6 {
            continue;
        }
        let y = |v: f32| lane.bottom() - 4. - (v - low) / (high - low) * (lane.height() - 8.);
        let line = samples.iter().map(|(x, v)| pos2(*x, y(v[c]))).collect();
        paint.add(egui::Shape::line(line, (1., theme::AXES[c.min(3)].gamma_multiply(0.7))));
    }
}

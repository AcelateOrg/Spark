//! The workspace side of [`crate::collab`]: the open document, files that changed, who is where.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use spark_collab::{Ask, Presence, is_shared};

use super::{Dialog, Workspace};
use crate::app::AppAction;
use crate::collab::{Answer, Collab, Deed, Question};
use crate::i18n::t;
use crate::scene::document::{Outgoing, Peer, SceneDocument};
use crate::settings::Settings;
use crate::toasts::Toasts;

/// A document that is not at the host yet (never saved) is asked for again.
const AGAIN: Duration = Duration::from_secs(3);

impl Workspace {
    /// The session of the welcome screen goes on in the project it received.
    pub(crate) fn take_collab(&mut self, collab: Collab) {
        self.collab = collab;
        self.show_tab(super::Tab::Collab);
    }

    /// `changes` were taken from the watcher before this, so what the others wrote is known by now.
    pub(super) fn poll_collab(&mut self, changes: &HashSet<PathBuf>, toasts: &mut Toasts) {
        if !self.collab.is_on() {
            return;
        }
        if self.collab.listen(toasts) {
            self.leave_session();
            return;
        }
        // Scripts of the editor itself run without Play. One that came from someone else waits for the answer again.
        let received = std::mem::take(&mut self.collab.received);
        if received.iter().any(|file| self.extensions.uses(file)) {
            self.extensions.distrust();
            self.local.state.extensions = None;
            self.extensions_asked = false;
        }
        self.tell_changes(changes);
        self.poll_document(toasts);
        self.show_people();
        if self.dialog.is_none()
            && let Some(question) = self.collab.questions.pop_front()
        {
            self.open_dialog(Dialog::Collab(question));
        }
    }

    fn tell_changes(&self, changes: &HashSet<PathBuf>) {
        let mut files = Vec::new();
        let mut folder = false;
        for path in changes {
            // A folder that is gone cannot be told from a file without an ending.
            if path.is_dir() || (path.extension().is_none() && !path.exists()) {
                folder |= is_shared(&self.project.root, path).is_some();
            } else if let Some(name) = is_shared(&self.project.root, path) {
                files.push(name);
            }
        }
        if !files.is_empty() {
            self.collab.ask(Ask::Touched(files));
        }
        if folder {
            self.collab.ask(Ask::Rescan);
        }
    }

    fn poll_document(&mut self, toasts: &mut Toasts) {
        let events = std::mem::take(&mut self.collab.events);
        let path = self.scene.as_ref().map(SceneDocument::game_path);
        // Another scene is in front, or the file has another name now.
        if self.collab.open.is_some() && self.collab.open != path {
            if let Some(old) = self.collab.open.take() {
                self.collab.ask(Ask::Close { path: old });
            }
            self.collab.asked = None;
            if let Some(doc) = &mut self.scene {
                doc.unshare();
            }
        }
        let (Some(doc), Some(path)) = (&mut self.scene, path) else { return };
        let Some(me) = self.collab.ready() else {
            doc.shared_offline();
            return;
        };
        let new = self.collab.open.is_none() || doc.shared_name().is_none();
        let again = !doc.is_shared() && self.collab.asked.is_some_and(|at| at.elapsed() > AGAIN);
        if new || again {
            match doc.share(me, self.collab.is_hosting()) {
                Ok(mine) => {
                    self.collab.ask(Ask::Open { path: path.clone(), mine });
                    self.collab.open = Some(path.clone());
                }
                Err(why) => {
                    if new {
                        toasts.error(why);
                    }
                    self.collab.open = Some(path.clone());
                }
            }
            self.collab.asked = Some(Instant::now());
        }
        let collab = &self.collab;
        for (name, event) in events {
            if name == path {
                doc.shared_event(event, &|who| collab.name_of(who));
            }
        }
        doc.mend_shared(collab.is_quiet());
        for Outgoing::Edit { epoch, no, ops } in doc.take_outgoing() {
            collab.ask(Ask::Edit { path: path.clone(), epoch, no, ops });
        }
        for notice in doc.take_notices() {
            toasts.warning(notice);
        }
        let asks = |question: &Question| matches!(question, Question::Offline);
        let asked = matches!(&self.dialog, Some(Dialog::Collab(question)) if asks(question));
        if doc.has_offline_question() && !asked && !self.collab.questions.iter().any(asks) {
            self.collab.questions.push_back(Question::Offline);
        }
    }

    /// Tells what this person is doing and shows what the others do.
    fn show_people(&mut self) {
        let scene = self.scene.as_ref().map(SceneDocument::game_path);
        let selected = self.scene.as_ref().map(|d| d.selection().to_vec()).unwrap_or_default();
        let camera = self.scene.as_ref().map(|doc| self.scene_view.seen_from(doc));
        self.collab.show_presence(Presence { scene: scene.clone(), selected, camera });
        let here = |presence: &Presence| presence.scene.is_some() && presence.scene == scene;
        let peers: Vec<Peer> = self
            .collab
            .others()
            .filter(|(_, presence)| here(presence))
            .map(|(person, presence)| Peer {
                name: person.name.clone(),
                colour: crate::collab::colour(person.colour),
                selected: presence.selected.clone(),
                camera: presence.camera,
            })
            .collect();
        if let Some(doc) = &mut self.scene {
            doc.set_peers(peers);
        }
        let Some(who) = self.collab.follow else { return };
        let Some(presence) = self.collab.presence_of(who).cloned() else { return };
        if here(&presence) {
            if let Some(camera) = &presence.camera
                && !self.scene_view.look_along(camera)
            {
                self.collab.follow = None;
            }
        } else if let Some(path) = presence.scene.map(|name| self.project.root.join(name))
            && self.dialog.is_none()
            && path.is_file()
            && !self.editing_scene()
        {
            self.follow_to = Some(path);
        }
    }

    /// Opens the scene the followed person went to.
    pub(super) fn follow_scene(&mut self, toasts: &mut Toasts) {
        if let Some(path) = self.follow_to.take() {
            self.open_file(&path, None, toasts);
        }
    }

    /// The scene can be left without a question: the host keeps its edits.
    pub(super) fn session_keeps_scene(&self) -> bool {
        self.collab.is_online() && self.scene.as_ref().is_some_and(SceneDocument::is_shared)
    }

    /// The scene was written to this disk.
    pub(super) fn tell_saved(&self) {
        let Some(doc) = self.scene.as_ref().filter(|d| d.is_shared()) else { return };
        self.collab.ask(Ask::Save { path: doc.game_path(), wrote: doc.disk_revision() });
    }

    fn leave_session(&mut self) {
        self.collab.leave();
        self.scene_view.stop_looking_along();
        if let Some(doc) = &mut self.scene {
            doc.unshare();
        }
        if matches!(self.dialog, Some(Dialog::Collab(_))) {
            self.dialog = None;
        }
    }

    pub(super) fn collab_deed(
        &mut self,
        ctx: &egui::Context,
        deed: Deed,
        settings: &mut Settings,
        toasts: &mut Toasts,
    ) -> Option<AppAction> {
        match deed {
            Deed::Host => {
                self.collab.host(&self.project.root, &self.project.title, settings, ctx);
                return Some(AppAction::SettingsChanged);
            }
            Deed::Join => {
                // What is not saved would be compared with nothing.
                let invite = self.collab.invite()?;
                if self.save_all(toasts) {
                    self.collab.join(&self.project.root, invite, settings, ctx);
                    return Some(AppAction::SettingsChanged);
                }
            }
            Deed::Leave | Deed::Answer(Answer::Leave) => self.leave_session(),
            Deed::CopyInvite => {
                self.clipboard_text = self.collab.invite_text().map(str::to_owned);
                toasts.success(t("collab.copied"));
            }
            Deed::Follow(who) => {
                self.scene_view.stop_looking_along();
                self.collab.follow = (self.collab.follow != Some(who)).then_some(who);
            }
            Deed::Visit(who) => {
                self.collab.follow = None;
                self.scene_view.stop_looking_along();
                let presence = self.collab.presence_of(who).cloned()?;
                if presence.scene != self.scene.as_ref().map(SceneDocument::game_path) {
                    if let Some(path) = presence.scene.map(|name| self.project.root.join(name)).filter(|p| p.is_file()) {
                        self.open_file(&path, None, toasts);
                    }
                } else if let Some(camera) = &presence.camera {
                    self.scene_view.go_to_person(camera);
                    self.show_tab(super::Tab::SceneView);
                }
            }
            Deed::Kick(who) => self.collab.ask(Ask::Kick(who)),
            Deed::Say(text) => self.collab.ask(Ask::Chat(text)),
            Deed::Lock(on) => {
                if let Some(doc) = self.scene.as_ref().filter(|d| d.is_shared()) {
                    let mut nodes: Vec<_> = doc.selection().iter().map(|id| doc.world.prefab_owner(id).unwrap_or(id).clone()).collect();
                    nodes.dedup();
                    for node in nodes {
                        self.collab.ask(Ask::Lock { path: doc.game_path(), node, on });
                    }
                }
            }
            Deed::Answer(Answer::Files(list)) => self.collab.ask(Ask::Decide(list)),
            Deed::Answer(Answer::Offline(mine)) => {
                if let Some(doc) = &mut self.scene {
                    doc.settle_offline(mine);
                }
            }
        }
        None
    }

    /// Runs the screenshot steps that wait for the session, see [`Self::collab_step`].
    pub(super) fn run_collab_steps(&mut self, settings: &mut Settings, toasts: &mut Toasts) {
        while let Some(step) = self.collab_steps.front().cloned() {
            if step.starts_with("collab") {
                if !self.collab_step(&step, settings, toasts) {
                    return;
                }
                self.collab_steps.pop_front();
            } else {
                let rest = std::mem::take(&mut self.collab_steps);
                self.prepare_shot(&step, settings, toasts);
                self.collab_steps = rest;
                self.collab_steps.pop_front();
            }
            log::info!("screenshot step '{step}' done");
            self.collab_since = None;
        }
    }

    /// Screenshot steps: `collab`, `collab:network`, `collab:host:<name>:<port>:<password>[:<meeting server>]`, `collab:join:<name>:<invite>`,
    /// `collab:people:<count>`, `collab:node:<name>` and `collab:gone:<name>` (wait for them), `collab:wait:<seconds>`,
    /// `collab:select:<name>`, `collab:move:<name>:<x>:<y>:<z>`, `collab:say:<text>`, `collab:follow`, `collab:lock`,
    /// `collab:save`, `collab:undo`, `collab:redo`, `collab:delete:<name>`, `collab:leave`, `collab:look:<x>:<y>:<z>:<yaw>:<pitch>[:<height>]`, `collab:asks` (waits for a question),
    /// `collab:answer:mine` or `theirs`, `collab:type:<text>`. `false` = not yet.
    fn collab_step(&mut self, step: &str, settings: &mut Settings, toasts: &mut Toasts) -> bool {
        let ctx = egui::Context::default();
        let mut parts = step.splitn(3, ':').skip(1);
        let (what, rest) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        let since = *self.collab_since.get_or_insert_with(Instant::now);
        let node = |doc: &SceneDocument, name: &str| {
            let mut nodes = doc.world.scene.iter().filter(|(_, object)| object.name == name);
            nodes.find_map(|(id, _)| doc.world.node_id_of(id).cloned())
        };
        let mut deed = None;
        match what {
            "host" => {
                let mut fields = rest.splitn(4, ':');
                let mut next = || fields.next().unwrap_or_default();
                let (name, port, password, server) = (next(), next(), next(), next());
                self.collab.prepare(name, port, password, None, settings);
                if !server.is_empty() {
                    self.collab.prepare_server(server);
                }
                deed = Some(Deed::Host);
            }
            "network" => {
                self.collab.prepare_network(settings);
                self.show_tab(super::Tab::Collab);
            }
            "join" => {
                let (name, invite) = rest.split_once(':').unwrap_or((rest, ""));
                self.collab.prepare(name, "", "", Some(invite), settings);
                deed = Some(Deed::Join);
            }
            "people" => {
                let here = self.scene.as_ref().is_some_and(SceneDocument::is_shared);
                return here && rest.parse().is_ok_and(|count| self.collab.people().len() >= count);
            }
            "node" => return self.scene.as_ref().is_some_and(|doc| node(doc, rest).is_some()),
            "gone" => return self.scene.as_ref().is_some_and(|doc| node(doc, rest).is_none()),
            "wait" => return since.elapsed().as_secs_f32() >= rest.parse().unwrap_or(1.0),
            "select" => {
                if let Some(doc) = &mut self.scene
                    && let Some(id) = node(doc, rest)
                {
                    doc.select(id);
                }
            }
            "move" => {
                let mut fields = rest.split(':');
                let name = fields.next().unwrap_or_default();
                let mut next = || fields.next().and_then(|n| n.parse::<f32>().ok()).unwrap_or_default();
                let value = spark_reflect::Value::Vec3([next(), next(), next()]);
                if let Some(doc) = &mut self.scene
                    && let Some(id) = node(doc, name)
                {
                    _ = doc.set_property(&[id], "transform.position", value, false);
                }
            }
            "look" => {
                let at: Vec<f32> = rest.split(':').filter_map(|n| n.parse().ok()).collect();
                if let [x, y, z, yaw, pitch, ref flat @ ..] = at[..] {
                    let ortho = flat.first().copied();
                    self.scene_view.go_to_person(&spark_collab::Camera { pos: [x, y, z], yaw, pitch, roll: 0.0, ortho });
                }
            }
            "answer" => {
                let answer = match self.dialog.take() {
                    Some(Dialog::Collab(Question::Differences(list))) => {
                        Answer::Files(list.into_iter().map(|(file, _)| (file.path, rest == "mine")).collect())
                    }
                    Some(Dialog::Collab(Question::Clash(path))) => Answer::Files(vec![(path, rest == "mine")]),
                    Some(Dialog::Collab(Question::Offline)) => Answer::Offline(rest == "mine"),
                    other => {
                        self.dialog = other;
                        return false;
                    }
                };
                deed = Some(Deed::Answer(answer));
            }
            // Unsaved text at the end of the file in front.
            "type" => {
                if let Some(path) = self.active_doc.clone()
                    && let Some(doc) = self.docs.get_mut(&path)
                {
                    doc.text.push_str(rest);
                    doc.text.push('\n');
                    self.show_tab(super::Tab::Doc(path));
                }
            }
            "asks" => return matches!(self.dialog, Some(Dialog::Collab(_))),
            "undo" => _ = self.handle(super::Action::SceneUndo, settings, toasts),
            "redo" => _ = self.handle(super::Action::SceneRedo, settings, toasts),
            "delete" => {
                if let Some(doc) = &mut self.scene
                    && let Some(node) = node(doc, rest)
                {
                    _ = doc.apply(engine::Command::Delete { node });
                }
            }
            "say" => deed = Some(Deed::Say(rest.to_owned())),
            "follow" => deed = self.collab.others().next().map(|(person, _)| Deed::Follow(person.id)),
            "lock" => deed = Some(Deed::Lock(true)),
            "leave" => deed = Some(Deed::Leave),
            "save" => _ = self.save_scene(toasts),
            _ => self.show_tab(super::Tab::Collab),
        }
        if let Some(deed) = deed {
            _ = self.collab_deed(&ctx, deed, settings, toasts);
        }
        true
    }
}

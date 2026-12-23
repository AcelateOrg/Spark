//! Pinned properties at the top of the inspector, the component clipboard, the property filters, and the places that
//! take dragged files and nodes.

use std::sync::Arc;

use super::{
    Cx, Edit, FieldFlags, FieldInfo, FieldType, InspectorPanel, Meta, NodeId, SceneDocument, SceneEvent, Value, checked_file, field_row,
    has_component, identity, join_path, prop_type, registry, row, simple_widget,
};
use crate::dnd::{self, Verb};
use crate::i18n::{t, tf};
use crate::scene::AssetDrag;
use crate::scene::hierarchy::NodeDrag;
use crate::theme::{self, icon};
use eframe::egui::{self, DragAndDrop, vec2};
use engine::registry::{ComponentInfo, LuaScope};
use engine::{Command, MeshSource};

/// Which properties the panel lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Show {
    #[default]
    All,
    /// Only what differs from the defaults of the component.
    Changed,
    Favorites,
}

/// A row of the pinned list being moved.
struct RowDrag(usize);

const LIST: &str = "inspector-favorites";
const TOGGLE: &str = "inspector-favorite-toggle";

/// Any menu of the panel may pin or unpin a property; the panel applies it after drawing.
pub(super) fn toggle(ctx: &egui::Context, key: String) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(TOGGLE), key));
}

pub(super) fn is_favorite(ctx: &egui::Context, key: &str) -> bool {
    ctx.data(|d| d.get_temp::<Arc<Vec<String>>>(egui::Id::new(LIST))).is_some_and(|list| list.iter().any(|k| k == key))
}

/// Pin or unpin, as a menu line.
pub(super) fn menu_line(ui: &mut egui::Ui, key: &str) {
    let label = if is_favorite(ui.ctx(), key) { t("favorites.remove") } else { t("favorites.add") };
    if ui.button(format!("{}  {label}", icon::MARKER)).clicked() {
        toggle(ui.ctx(), key.to_owned());
        ui.close();
    }
}

pub(super) fn prop_key(script: &str, prop: &str) -> String {
    format!("script:{script}#{prop}")
}

/// How a script reaches the property: `self.object.position`, `self.object.light.intensity`, `self.speed`.
pub(crate) fn luau_path(path: &str) -> Option<String> {
    if let Some(prop) = path.strip_prefix("script.props.") {
        return Some(format!("self.{prop}"));
    }
    let (component, rest) = path.split_once('.')?;
    let info = registry().component(component)?;
    let (name, tail) = rest.split_once('.').map_or((rest, None), |(a, b)| (a, Some(b)));
    let field = info.info().fields.iter().find(|f| f.name == name)?;
    let lua = match tail {
        // A field of an enum variant has a flat name of its own (`light.kind.angle` is `light.angle`).
        Some(tail) => nested(&field.ty, tail)?.lua?,
        None => field.lua?,
    };
    match info.lua {
        LuaScope::Object => Some(format!("self.object.{lua}")),
        LuaScope::Handle(handle) => Some(format!("self.object.{handle}.{lua}")),
        LuaScope::None => None,
    }
}

fn nested(ty: &FieldType, path: &str) -> Option<&'static FieldInfo> {
    let (name, tail) = path.split_once('.').map_or((path, None), |(a, b)| (a, Some(b)));
    let field = match ty {
        FieldType::Struct(info) => info().fields.iter().find(|f| f.name == name),
        FieldType::Enum(info) => info().variants.iter().flat_map(|v| v.fields).find(|f| f.name == name),
        FieldType::Option(inner) => return nested(inner, path),
        _ => None,
    }?;
    match tail {
        Some(tail) => nested(&field.ty, tail),
        None => Some(field),
    }
}

/// The field and its value below a component, or `None` when the current variant has no such field.
fn lookup<'a>(component: &'static ComponentInfo, value: &'a Value, path: &str) -> Option<(&'static FieldInfo, &'a Value)> {
    let (name, tail) = path.split_once('.').map_or((path, None), |(a, b)| (a, Some(b)));
    let top = component.info().fields.iter().find(|f| f.name == name)?;
    let mut value = value.field(name)?;
    let Some(tail) = tail else { return Some((top, value)) };
    for part in tail.split('.') {
        value = value.field(part)?;
    }
    Some((nested(&top.ty, tail)?, value))
}

/// The field holds something other than the default of its component.
pub(super) fn changed(component: &str, field: &FieldInfo, value: &Value) -> bool {
    if field.flags.contains(FieldFlags::HIDDEN) || field.flags.contains(FieldFlags::TRANSIENT) {
        return false;
    }
    let default = identity(&join_path(component, field.name)).unwrap_or_else(|| (field.default)());
    value.field(field.name).is_some_and(|v| *v != default)
}

/// A component taken from one node for others. Pictures travel as paths, so they work in another scene.
#[derive(Clone)]
pub(super) struct CopiedComponent {
    pub name: &'static str,
    value: Value,
    mesh: Option<MeshSource>,
    assets: Vec<(&'static str, Option<String>)>,
}

impl CopiedComponent {
    pub(super) fn take(doc: &SceneDocument, id: &NodeId, component: &'static ComponentInfo) -> Option<Self> {
        let oid = doc.object(id)?;
        let value = (component.get)(&doc.world.scene[oid])?;
        let material = &doc.world.scene[oid].material;
        let assets = if component.name == "material" {
            engine::MATERIAL_ASSETS.into_iter().map(|slot| (slot, doc.world.material_asset(material, slot))).collect()
        } else {
            Vec::new()
        };
        let mesh = (component.name == "mesh").then(|| doc.mesh_source(id)).flatten();
        Some(Self { name: component.name, value, mesh, assets })
    }

    /// Writes the values into nodes that have the component; with `add` the others get it first.
    pub(super) fn paste(&self, doc: &mut SceneDocument, ids: &[NodeId], add: bool) -> Result<(), String> {
        let component = registry().component(self.name).ok_or_else(|| t("shell.missing").to_owned())?;
        let mut commands = Vec::new();
        for id in ids.iter().filter(|id| !doc.is_locked(id)) {
            let has = has_component(doc, id, component);
            if !has && !add {
                continue;
            }
            let set = |path: String, value: Value| Command::SetProperty { node: id.clone(), path, value };
            if let Some(mesh) = &self.mesh {
                use spark_reflect::ReflectEnum;
                commands.push(Command::AddComponent { node: id.clone(), component: "mesh".into(), value: Some(mesh.to_value()) });
            } else if !has {
                commands.push(Command::AddComponent { node: id.clone(), component: self.name.into(), value: Some(self.value.clone()) });
            } else if self.name == "script" {
                commands.push(set("script".into(), self.value.clone()));
            } else {
                for field in component.info().fields {
                    let fixed = [FieldFlags::TRANSIENT, FieldFlags::READ_ONLY].into_iter().any(|f| field.flags.contains(f));
                    if let Some(value) = self.value.field(field.name).filter(|_| !fixed) {
                        commands.push(set(join_path(self.name, field.name), value.clone()));
                    }
                }
                for (slot, file) in &self.assets {
                    commands.push(set(join_path(self.name, slot), file.clone().map_or(Value::None, Value::Asset)));
                }
            }
        }
        if commands.is_empty() {
            return Err(t("inspect_ui.nothing_to_paste").into());
        }
        doc.apply(Command::Batch(commands))?;
        doc.note_as("history.component_pasted");
        Ok(())
    }
}

/// A file field during a drag: outlined when it takes the file, and the game path once it is dropped there.
pub(crate) fn file_slot(ui: &egui::Ui, response: &egui::Response, doc: &SceneDocument, name: &str, extensions: &[&str]) -> Option<String> {
    let drag = DragAndDrop::payload::<AssetDrag>(ui.ctx())?;
    let hovered = response.dnd_hover_payload::<AssetDrag>().is_some();
    let file = crate::scene::view::game_file(doc, &drag.0).and_then(|path| checked_file(doc.root(), &path, extensions));
    match &file {
        Some(_) => dnd::mark(ui.painter(), response.rect, hovered),
        None if hovered => dnd::hint(ui.ctx(), Verb::No, tf("drop.expects", &[("types", &extensions.join(", "))])),
        None => {}
    }
    if hovered && file.is_some() {
        dnd::hint(ui.ctx(), Verb::Assign, name);
        return response.dnd_release_payload::<AssetDrag>().and(file);
    }
    if hovered {
        // A wrong file must not fall through to the panel behind the field.
        drop(response.dnd_release_payload::<AssetDrag>());
    }
    None
}

/// A text prop during a drag of a scene node: scripts find objects by name, so the name is what it stores.
fn node_slot(ui: &egui::Ui, response: &egui::Response, doc: &SceneDocument, prop: &str) -> Option<Result<String, String>> {
    let drag = DragAndDrop::payload::<NodeDrag>(ui.ctx())?;
    let hovered = response.dnd_hover_payload::<NodeDrag>().is_some();
    let id = drag.ids.first()?;
    let name = doc.name(id);
    let twins = doc.world.scene.iter().filter(|(_, o)| o.name == name).count();
    let refused = if drag.ids.len() != 1 {
        Some(t("drop.one_node"))
    } else if name.is_empty() {
        Some(t("drop.unnamed"))
    } else if twins > 1 {
        Some(t("drop.not_unique"))
    } else {
        None
    };
    if refused.is_none() {
        dnd::mark(ui.painter(), response.rect, hovered);
    }
    if !hovered {
        return None;
    }
    match refused {
        Some(reason) => dnd::hint(ui.ctx(), Verb::No, reason),
        None => dnd::hint(ui.ctx(), Verb::Assign, format!("{prop} = {name}")),
    }
    response.dnd_release_payload::<NodeDrag>()?;
    Some(match refused {
        Some(reason) => Err(reason.to_owned()),
        None => Ok(name),
    })
}

/// One prop of an object script, with its menu, its links and the drops it takes.
pub(super) fn script_prop(
    ui: &mut egui::Ui,
    cx: &mut Cx,
    doc: &SceneDocument,
    script: &str,
    name: &str,
    prop: &Value,
    events: &mut Vec<SceneEvent>,
) {
    let path = format!("script.props.{name}");
    let text = if let Value::Str(s) = prop { Some(s.as_str()).filter(|s| !s.is_empty()) } else { None };
    let node = text.and_then(|s| doc.world.scene.iter().find(|(_, o)| o.name == s)).and_then(|(oid, _)| doc.id_of(oid));
    let file = text.filter(|s| s.contains('.') && !s.contains("..")).map(|s| doc.root().join(s)).filter(|p| p.is_file());
    let meta = Meta { read_only: cx.read_only, ..Meta::PLAIN };
    let mut clear = false;
    let response = row(ui, name, &path, |ui| {
        if node.is_some() || file.is_some() {
            ui.spacing_mut().item_spacing.x = 2.;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clear = theme::icon_button_sized(ui, icon::CLOSE, false, t("references.clear"), 20.).clicked();
                if theme::icon_button_sized(ui, icon::FRAME, false, t("references.go"), 20.).clicked() {
                    match (&node, &file) {
                        (Some(id), _) => events.push(SceneEvent::Reveal(id.clone())),
                        (None, Some(file)) => events.push(SceneEvent::Locate(file.clone())),
                        _ => {}
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    simple_widget(ui, cx, &FieldType::Str, &meta, &path, prop);
                });
            });
            return;
        }
        match prop_type(prop) {
            Some(ty) => simple_widget(ui, cx, &ty, &meta, &path, prop),
            None => {
                ui.weak(super::value_text(prop));
            }
        }
    });
    if clear {
        cx.push(&path, Value::Str(String::new()), false);
    }
    if matches!(prop, Value::Str(_)) && !cx.read_only {
        match node_slot(ui, &response, doc, name) {
            Some(Ok(value)) => cx.push(&path, Value::Str(value), false),
            Some(Err(reason)) => events.push(SceneEvent::Info(reason)),
            None => {}
        }
        if let Some(drag) = DragAndDrop::payload::<AssetDrag>(ui.ctx())
            && let Some(extension) = drag.0.extension().and_then(|e| e.to_str())
            && let Some(file) = file_slot(ui, &response, doc, name, &[extension])
        {
            cx.push(&path, Value::Str(file), false);
        }
    }
    let opening = ui.input(|i| i.pointer.secondary_clicked()) && ui.rect_contains_pointer(response.rect);
    let target = ui.interact(response.rect, ui.make_persistent_id(("prop-menu", name)), egui::Sense::hover());
    let mut popup = egui::Popup::context_menu(&target);
    if opening {
        popup = popup.open_memory(Some(true.into()));
    }
    popup.show(|ui| {
        ui.label(egui::RichText::new(&path).small());
        menu_line(ui, &prop_key(script, name));
        for (label, text) in [(t("inspect_ui.copy_property"), path.clone()), (t("inspect_ui.copy_luau"), format!("self.{name}"))] {
            if ui.button(label).on_hover_text(&text).clicked() {
                ui.ctx().copy_text(text);
                ui.close();
            }
        }
    });
}

impl InspectorPanel {
    pub(super) fn publish_favorites(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(LIST), Arc::new(self.favorites.clone())));
    }

    pub(super) fn collect_favorite(&mut self, ctx: &egui::Context) {
        let Some(key) = ctx.data_mut(|d| d.remove_temp::<String>(egui::Id::new(TOGGLE))) else { return };
        if self.favorites.contains(&key) {
            self.favorites.retain(|k| *k != key);
        } else {
            self.favorites.push(key);
        }
        ctx.request_repaint();
    }

    /// The component is pinned as a whole: it is drawn in the pinned part instead of its usual place.
    pub(super) fn pinned_whole(&self, component: &str) -> bool {
        self.favorites.iter().any(|k| k == component)
    }

    /// Something of this component passes the current filter.
    pub(super) fn passes(&self, component: &ComponentInfo, value: &Value) -> bool {
        match self.show {
            Show::All => true,
            // The recipe of a mesh and the values of a script are choices of the user by themselves.
            Show::Changed => {
                matches!(component.name, "mesh" | "script") || component.info().fields.iter().any(|f| changed(component.name, f, value))
            }
            Show::Favorites => {
                let prefix = format!("{}.", component.name);
                self.favorites
                    .iter()
                    .any(|k| k == component.name || k.starts_with(&prefix) || (component.name == "script" && k.starts_with("script:")))
            }
        }
    }

    pub(super) fn field_passes(&self, component: &str, field: &FieldInfo, value: &Value) -> bool {
        let path = join_path(component, field.name);
        match self.show {
            Show::All => true,
            Show::Changed => changed(component, field, value),
            Show::Favorites => {
                self.pinned_whole(component) || self.favorites.iter().any(|k| *k == path || k.starts_with(&format!("{path}.")))
            }
        }
    }

    /// The pinned properties the whole selection has, in the user's order.
    pub(super) fn favorites_section(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        selection: &[NodeId],
        events: &mut Vec<SceneEvent>,
    ) {
        let Some(oid) = selection.last().and_then(|id| doc.object(id)) else { return };
        let script = doc.world.scene[oid].script().map(|s| s.path.clone());
        let mut rows: Vec<(usize, String)> = Vec::new();
        for (i, key) in self.favorites.iter().enumerate() {
            let shown = if let Some(rest) = key.strip_prefix("script:") {
                selection.len() == 1 && script.as_deref().is_some_and(|s| rest.split_once('#').is_some_and(|(path, _)| path == s))
            } else {
                let name = key.split('.').next().unwrap_or_default();
                registry().component(name).is_some_and(|c| selection.iter().all(|id| has_component(doc, id, c)))
            };
            if shown {
                rows.push((i, key.clone()));
            }
        }
        if rows.is_empty() {
            return;
        }
        let id = egui::Id::new("inspector-favorites-open");
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
        let title = format!("{} · {}", t("favorites.title"), rows.len());
        let mut order = None;
        super::card(ui, |ui| {
            let band = egui::Rect::from_min_size(ui.next_widget_position() - vec2(6., 0.), vec2(ui.available_width() + 12., 26.));
            ui.painter().rect_filled(band, 0., theme::SURFACE);
            if super::card_header(ui, state.is_open(), icon::MARKER, theme::ACCENT, &title, t("favorites.hint")).clicked() {
                state.toggle(ui);
            }
            state.store(ui.ctx());
            if !state.is_open() {
                return;
            }
            for (i, key) in &rows {
                let top = ui.cursor().top();
                let inner = ui.push_id(("favorite", key), |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.;
                        let (grip, handle) = ui.allocate_exact_size(vec2(12., 24.), egui::Sense::drag());
                        let near = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.y >= top && p.y < top + 28.);
                        if handle.hovered() || handle.dragged() || near && ui.rect_contains_pointer(ui.max_rect()) {
                            theme::symbol(ui.painter(), grip.center(), icon::MENU, 12., theme::TEXT_FAINT);
                        }
                        let handle = handle.on_hover_cursor(egui::CursorIcon::Grab).on_hover_text(t("favorites.move"));
                        if handle.drag_started() {
                            let item =
                                dnd::Item { icon: icon::MARKER, color: theme::ACCENT, label: super::property_title(key, false), count: 1 };
                            dnd::begin(ui.ctx(), RowDrag(*i), item);
                        }
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            self.favorite_row(ui, doc, selection, key, script.as_deref(), events);
                        });
                    });
                });
                let area = inner.response;
                if let Some(drag) = area.dnd_hover_payload::<RowDrag>() {
                    let below = ui.ctx().pointer_latest_pos().is_some_and(|p| p.y > area.rect.center().y);
                    let y = if below { area.rect.bottom() } else { area.rect.top() };
                    ui.painter().hline(area.rect.x_range(), y, (2., theme::ACCENT));
                    dnd::hint(ui.ctx(), Verb::Move, "");
                    if area.dnd_release_payload::<RowDrag>().is_some() {
                        order = Some((drag.0, *i + usize::from(below)));
                    }
                }
            }
        });
        if let Some((from, to)) = order
            && from < self.favorites.len()
        {
            let key = self.favorites.remove(from);
            let to = if to > from { to - 1 } else { to };
            self.favorites.insert(to.min(self.favorites.len()), key);
        }
    }

    fn favorite_row(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        selection: &[NodeId],
        key: &str,
        script: Option<&str>,
        events: &mut Vec<SceneEvent>,
    ) {
        let Some(oid) = selection.last().and_then(|id| doc.object(id)) else { return };
        let locked = selection.iter().all(|id| doc.is_locked(id));
        let name = if key.starts_with("script:") { "script" } else { key.split('.').next().unwrap_or_default() };
        let Some(component) = registry().component(name) else { return };
        let Some(value) = (component.get)(&doc.world.scene[oid]) else { return };
        if key == name {
            ui.label(egui::RichText::new(super::component_title(name)).size(12.).color(theme::TEXT_DIM));
            let Some(id) = selection.last() else { return };
            match name {
                "mesh" => self.mesh_section(ui, doc, id, selection, events),
                "script" => self.script_section(ui, doc, selection, &value, events),
                _ => self.component_section(ui, doc, selection, component, &value, events),
            }
            return;
        }
        // Text being typed here is not the text of the same property further down.
        let mut cx = Cx::new(&mut self.favorite_text, &mut self.color_dirty);
        cx.multiple = selection.len() > 1;
        cx.read_only = locked;
        if let Some((_, prop)) = key.strip_prefix("script:").and_then(|rest| rest.split_once('#')) {
            match value.field("props").and_then(|props| props.field(prop)) {
                Some(current) => script_prop(ui, &mut cx, doc, script.unwrap_or_default(), prop, current, events),
                None => {
                    ui.weak(format!("{prop} · {}", t("favorites.default_prop")));
                }
            }
        } else {
            for id in selection.iter().rev().skip(1) {
                if let Some(other) = doc.object(id).and_then(|o| (component.get)(&doc.world.scene[o])) {
                    super::mixed_values(name, &value, &other, &mut cx.mixed);
                }
            }
            let path = &key[name.len() + 1..];
            if name == "material" && engine::MATERIAL_ASSETS.contains(&path) {
                let file = doc.world.material_asset(&doc.world.scene[oid].material, path).unwrap_or_default();
                let label = super::property_title(key, false);
                let slot = row(ui, &label, key, |ui| {
                    ui.add(egui::Label::new(if file.is_empty() { "—" } else { &file }).truncate());
                });
                let extensions: &[&str] = if path == "shader" { &["wgsl", "graph.toml"] } else { engine::ImageData::SOURCE_EXTENSIONS };
                if let Some(file) = file_slot(ui, &slot, doc, &label, extensions) {
                    cx.push(key, Value::Asset(file), false);
                }
            } else {
                match lookup(component, &value, path) {
                    Some((field, current)) => field_row(ui, &mut cx, field, false, key, current),
                    None => {
                        ui.weak(format!("{} · {}", super::property_title(key, false), t("favorites.not_now")));
                    }
                }
            }
        }
        if let Err(error) = super::property::Menu::show(&mut cx, Some((doc, selection))) {
            events.push(SceneEvent::Error(error));
        }
        let (edits, end): (Vec<Edit>, bool) = cx.finish();
        self.apply(doc, selection, edits, end, events);
    }
}

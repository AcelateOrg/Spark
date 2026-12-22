//! `editor.scene` and its nodes. Every change goes through the document's commands, so it is undone, checked against
//! locks and prefabs, and followed by a running game like an edit made by hand.

use engine::registry::registry;
use engine::script::tool;
use engine::{Command, NodeDoc, NodeId, ObjectId, Quat, SceneDoc, Vec3};
use mlua::{AnyUserData, Function, Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_reflect::{FieldType, ReflectEnum, Value as Prop};

use super::{host, rt};
use crate::scene::document::SceneDocument;

type Res<T> = mlua::Result<T>;

/// The open scene, during a call that has one.
fn scene<R>(lua: &Lua, f: impl FnOnce(&mut SceneDocument) -> Res<R>) -> Res<R> {
    let doc: AnyUserData = host(lua)?.scene.borrow().clone().ok_or_else(|| rt("no scene is open (editor.scene.is_open() tells)"))?;
    doc.borrow_mut_scoped::<SceneDocument, _>(f)?
}

/// A node by its id: it stays valid across undo and reloads, and an error names it once it is gone.
#[derive(Clone)]
struct Node(NodeId);

pub(super) fn node(lua: &Lua, id: NodeId) -> Res<Value> {
    lua.create_userdata(Node(id)).map(Value::UserData)
}

pub(super) fn nodes(lua: &Lua, ids: Vec<NodeId>) -> Res<Value> {
    lua.create_sequence_from(ids.into_iter().map(Node)).map(Value::Table)
}

pub(super) fn known_component(name: &str) -> Res<()> {
    match registry().component(name) {
        Some(_) => Ok(()),
        None => Err(tool::unknown("the component list", name, &engine::doc::component_names())),
    }
}

pub(super) fn has(doc: &SceneDocument, id: &NodeId, component: &str) -> bool {
    let Some(oid) = doc.object(id) else { return false };
    registry().component(component).is_some_and(|c| (c.get)(&doc.world.scene[oid]).is_some())
}

fn object(doc: &SceneDocument, id: &NodeId) -> Res<ObjectId> {
    doc.object(id).ok_or_else(|| rt(format!("node '{id}' is no longer in the scene")))
}

/// A node given by a script: the node itself or its id.
pub(super) fn node_id(v: &Value, what: &str) -> Res<Option<NodeId>> {
    match v {
        Value::Nil => Ok(None),
        Value::UserData(u) => u.borrow::<Node>().map(|n| Some(n.0.clone())).map_err(|_| rt(format!("{what}: expected a node"))),
        Value::String(s) => NodeId::new(&s.to_string_lossy()).map(Some).map_err(|e| rt(format!("{what}: {e}"))),
        other => Err(rt(format!("{what}: expected a node, got {}", other.type_name()))),
    }
}

/// The node selected last.
pub(super) fn primary(lua: &Lua) -> Res<Option<NodeId>> {
    if host(lua)?.scene.borrow().is_none() {
        return Ok(None);
    }
    scene(lua, |doc| Ok(doc.primary().cloned()))
}

/// The node or the list of nodes in `v`.
fn list(v: &Value, what: &str) -> Res<Vec<NodeId>> {
    match v {
        Value::Table(t) => t.sequence_values::<Value>().filter_map(|v| v.and_then(|v| node_id(&v, what)).transpose()).collect(),
        v => Ok(node_id(v, what)?.into_iter().collect()),
    }
}

/// Edits while the mouse is down continue one undo step.
fn live(lua: &Lua) -> Res<bool> {
    Ok(host(lua)?.live.get())
}

/// A value from Luau in the form the field wants: a color by name, a path as an asset, a pair as a `vec2`.
fn fit(ty: &FieldType, v: Prop, what: &str) -> Res<Prop> {
    let number = |v: &Prop| match v {
        Prop::Int(i) => Some(*i as f32),
        Prop::Float(f) => Some(*f as f32),
        _ => None,
    };
    let numbers = |v: &Prop, keys: &[&str]| -> Option<Vec<f32>> {
        match v {
            Prop::List(items) if items.len() == keys.len() => items.iter().map(number).collect(),
            Prop::Map(_) => keys.iter().map(|k| v.field(k).and_then(number)).collect(),
            _ => None,
        }
    };
    Ok(match (ty, v) {
        (_, Prop::None) => Prop::None,
        (FieldType::Option(inner), v) => fit(inner, v, what)?,
        (FieldType::Color, Prop::Str(s)) => {
            let c = engine::Color::parse(&s).ok_or_else(|| rt(format!("{what}: '{s}' is not a color")))?;
            Prop::Color([c.r, c.g, c.b, c.a])
        }
        (FieldType::Color, Prop::Vec3([r, g, b])) => Prop::Color([r, g, b, 1.]),
        (FieldType::Asset(_), Prop::Str(s)) => Prop::Asset(s),
        (FieldType::NodeRef, Prop::Str(s)) => Prop::NodeRef(s),
        (FieldType::Vec2, Prop::Vec3([x, y, _])) => Prop::Vec2([x, y]),
        (FieldType::Vec2, v) => match numbers(&v, &["x", "y"]).as_deref() {
            Some(&[x, y]) => Prop::Vec2([x, y]),
            _ => v,
        },
        (FieldType::Vec4, v) => match numbers(&v, &["x", "y", "z", "w"]).as_deref() {
            Some(&[x, y, z, w]) => Prop::Vec4([x, y, z, w]),
            _ => v,
        },
        // An empty table is an empty list.
        (FieldType::List(_), Prop::Map(pairs)) if pairs.is_empty() => Prop::List(Vec::new()),
        (FieldType::List(inner), Prop::List(items)) => {
            Prop::List(items.into_iter().map(|item| fit(inner, item, what)).collect::<Res<_>>()?)
        }
        (FieldType::Struct(info), Prop::Map(pairs)) => {
            let info = info();
            let part = |(k, v): (String, Prop)| {
                let v = match info.field(&k) {
                    Some(field) => fit(&field.ty, v, &format!("{what}.{k}"))?,
                    None => v,
                };
                Ok((k, v))
            };
            Prop::Map(pairs.into_iter().map(part).collect::<Res<_>>()?)
        }
        (_, v) => v,
    })
}

fn property(path: &str, v: &Value) -> Res<Prop> {
    let value = tool::from_lua(v, path)?;
    match spark_devtools::command_json::property_type(path) {
        Some(ty) => fit(&ty, value, path),
        None => Ok(value),
    }
}

/// A mesh by a short name (`"cube"`), by a model file (`"models/tree.glb"`) or as a recipe table.
fn mesh(doc: &mut SceneDocument, v: &Value) -> Res<engine::MeshSource> {
    if let Value::String(s) = v {
        let s = s.to_string_lossy();
        if s.contains('.') {
            return doc.model_mesh(&s).map(|(source, _)| source).map_err(rt);
        }
        return engine::MeshSource::from_value(&Prop::Enum { variant: s, fields: Vec::new() }).map_err(rt);
    }
    engine::MeshSource::from_value(&tool::from_lua(v, "mesh")?).map_err(rt)
}

/// Writes one property; a component that is not there yet is added when its whole value is given.
fn write(lua: &Lua, id: &NodeId, path: &str, v: &Value) -> Res<()> {
    let continuous = live(lua)?;
    let ids = std::slice::from_ref(id);
    let (component, field) = spark_reflect::split_path(path);
    scene(lua, |doc| {
        object(doc, id)?;
        let present = registry().component(component).is_none() || has(doc, id, component);
        if component == "mesh" && field.is_empty() {
            let source = mesh(doc, v)?;
            return doc.set_mesh(ids, &source).map_err(rt);
        }
        if field.is_empty()
            && registry().component(component).is_some()
            && let Value::Table(t) = v
        {
            // Only the given fields change; the rest keeps its value, or its default in a new component.
            if !present {
                doc.add_component(ids, component, None).map_err(rt)?;
            }
            for pair in t.pairs::<String, Value>() {
                let (key, v) = pair.map_err(|_| rt(format!("{path}: the keys must be names of fields")))?;
                let path = format!("{path}.{key}");
                doc.set_property(ids, &path, property(&path, &v)?, continuous).map_err(rt)?;
            }
            return Ok(());
        }
        if !present {
            return Err(rt(format!("'{}' has no {component}: call node:add(\"{component}\") first", doc.display_name(id))));
        }
        doc.set_property(ids, path, property(path, v)?, continuous).map_err(rt)
    })
}

fn read(lua: &Lua, id: &NodeId, path: &str) -> Res<Value> {
    let value = scene(lua, |doc| {
        let oid = object(doc, id)?;
        let o = &doc.world.scene[oid];
        if path == "mesh" {
            return Ok(doc.mesh_source(id).map_or(Prop::None, |m| m.to_value()));
        }
        if let Some(field) = path.strip_prefix("material.")
            && let Some(file) = doc.world.material_asset(&o.material, field)
        {
            return Ok(Prop::Asset(file));
        }
        let (component, field) = spark_reflect::split_path(path);
        if !field.is_empty() && registry().component(component).is_some() && !has(doc, id, component) {
            return Ok(Prop::None);
        }
        registry().get_prop(o, path).map_err(rt)
    })?;
    tool::to_lua(lua, &value)
}

fn transform<R>(lua: &Lua, id: &NodeId, f: impl FnOnce(&engine::Transform) -> R) -> Res<R> {
    scene(lua, |doc| {
        let oid = object(doc, id)?;
        Ok(f(&doc.world.scene[oid].transform))
    })
}

fn place(lua: &Lua, id: &NodeId, path: &str, value: Prop) -> Res<()> {
    let continuous = live(lua)?;
    scene(lua, |doc| {
        object(doc, id)?;
        doc.set_property(std::slice::from_ref(id), path, value, continuous).map_err(rt)
    })
}

fn position(v: Vec3) -> Prop {
    Prop::Vec3(v.to_array())
}

/// A world position in the space of the node's parent.
fn to_parent(doc: &SceneDocument, parent: Option<&NodeId>, p: Vec3) -> Res<Vec3> {
    let Some(parent) = parent else { return Ok(p) };
    let inverse = doc.world.scene.world_matrix(object(doc, parent)?).inverse();
    let p = inverse.transform_point3(p);
    if p.is_finite() { Ok(p) } else { Err(rt("a parent of the node has a zero scale")) }
}

impl UserData for Node {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("id", |_, n| Ok(n.0.to_string()));
        fields.add_field_method_get("name", |lua, n| scene(lua, |doc| object(doc, &n.0).map(|_| doc.name(&n.0))));
        fields.add_field_method_set("name", |lua, n, name: String| {
            scene(lua, |doc| {
                object(doc, &n.0)?;
                doc.rename(&n.0, &name).map_err(rt)
            })
        });
        fields.add_field_method_get("position", |lua, n| Ok(tool::vector(transform(lua, &n.0, |t| t.position)?)));
        fields.add_field_method_set("position", |lua, n, v: Value| {
            place(lua, &n.0, "transform.position", position(tool::vec3(&v, "node.position")?))
        });
        fields.add_field_method_get("scale", |lua, n| Ok(tool::vector(transform(lua, &n.0, |t| t.scale)?)));
        fields
            .add_field_method_set("scale", |lua, n, v: Value| place(lua, &n.0, "transform.scale", position(tool::vec3(&v, "node.scale")?)));
        fields.add_field_method_get("rotation", |lua, n| Ok(tool::euler(transform(lua, &n.0, |t| t.rotation)?)));
        fields.add_field_method_set("rotation", |lua, n, v: Value| {
            place(lua, &n.0, "transform.rotation", tool::degrees(tool::quat(&v, "node.rotation")?))
        });
        fields.add_field_method_get("quat", |lua, n| tool::quat_value(lua, transform(lua, &n.0, |t| t.rotation)?));
        fields.add_field_method_set("quat", |lua, n, v: Value| {
            place(lua, &n.0, "transform.rotation", tool::degrees(tool::quat(&v, "node.quat")?))
        });
        fields.add_field_method_get("world_position", |lua, n| {
            scene(lua, |doc| Ok(tool::vector(doc.world.scene.world_position(object(doc, &n.0)?))))
        });
        fields.add_field_method_set("world_position", |lua, n, v: Value| {
            let p = tool::vec3(&v, "node.world_position")?;
            let p = scene(lua, |doc| to_parent(doc, doc.parent(&n.0).as_ref(), p))?;
            place(lua, &n.0, "transform.position", position(p))
        });
        fields.add_field_method_get("visible", |lua, n| read(lua, &n.0, "visible"));
        fields.add_field_method_set("visible", |lua, n, v: bool| place(lua, &n.0, "visible", Prop::Bool(v)));
        fields.add_field_method_get("tags", |lua, n| read(lua, &n.0, "tags"));
        fields.add_field_method_set("tags", |lua, n, tags: Vec<String>| {
            place(lua, &n.0, "tags", Prop::List(tags.into_iter().map(Prop::Str).collect()))
        });
        fields.add_field_method_get("parent", |lua, n| {
            let parent = scene(lua, |doc| object(doc, &n.0).map(|_| doc.parent(&n.0)))?;
            parent.map_or(Ok(Value::Nil), |id| node(lua, id))
        });
        fields.add_field_method_set("parent", |lua, n, v: Value| {
            let parent = node_id(&v, "node.parent")?;
            scene(lua, |doc| {
                object(doc, &n.0)?;
                if doc.parent(&n.0) == parent {
                    return Ok(());
                }
                // The node stays where it is seen.
                let at = doc.world.scene.world_position(object(doc, &n.0)?);
                let at = to_parent(doc, parent.as_ref(), at)?;
                let moved = Command::Reparent { node: n.0.clone(), parent, index: None };
                let placed = Command::SetProperty { node: n.0.clone(), path: "transform.position".into(), value: position(at) };
                doc.apply(Command::Batch(vec![moved, placed])).map(|_| ()).map_err(rt)
            })
        });
        fields.add_field_method_get("children", |lua, n| {
            let ids = scene(lua, |doc| object(doc, &n.0).map(|_| doc.children(&n.0)))?;
            nodes(lua, ids)
        });
        fields.add_field_method_get("components", |lua, n| {
            let names = engine::doc::component_names();
            scene(lua, |doc| {
                object(doc, &n.0)?;
                Ok(names.into_iter().filter(|c| has(doc, &n.0, c)).collect::<Vec<_>>())
            })
        });
        fields.add_field_method_get("locked", |lua, n| scene(lua, |doc| Ok(doc.is_locked(&n.0))));
        fields.add_field_method_get("exists", |lua, n| scene(lua, |doc| Ok(doc.object(&n.0).is_some())));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("get", |lua, n, path: String| read(lua, &n.0, &path));
        methods.add_method("set", |lua, n, (path, v): (String, Value)| write(lua, &n.0, &path, &v));
        methods.add_method("has", |lua, n, component: String| {
            known_component(&component)?;
            scene(lua, |doc| object(doc, &n.0).map(|_| has(doc, &n.0, &component)))
        });
        methods.add_method("add", |lua, n, (component, v): (String, Value)| {
            known_component(&component)?;
            if component != "mesh" || v.is_nil() {
                scene(lua, |doc| {
                    object(doc, &n.0)?;
                    doc.add_component(std::slice::from_ref(&n.0), &component, None).map_err(rt)
                })?;
            }
            if v.is_nil() { Ok(()) } else { write(lua, &n.0, &component, &v) }
        });
        methods.add_method("remove", |lua, n, component: String| {
            known_component(&component)?;
            scene(lua, |doc| {
                object(doc, &n.0)?;
                doc.remove_component(std::slice::from_ref(&n.0), &component).map_err(rt)
            })
        });
        methods.add_method("delete", |lua, n, ()| {
            scene(lua, |doc| {
                object(doc, &n.0)?;
                doc.delete(std::slice::from_ref(&n.0)).map(|_| ()).map_err(rt)
            })
        });
        methods.add_method("duplicate", |lua, n, ()| {
            let copy = scene(lua, |doc| {
                object(doc, &n.0)?;
                let selection = doc.selection().to_vec();
                let copies = doc.duplicate(std::slice::from_ref(&n.0)).map_err(rt)?;
                doc.set_selection(selection);
                Ok(copies.into_iter().next())
            })?;
            copy.map_or(Ok(Value::Nil), |id| node(lua, id))
        });
        // The box around the node and everything under it, or nil when nothing there has a size.
        methods.add_method("bounds", |lua, n, ()| {
            let bounds = scene(lua, |doc| {
                let mut open = vec![object(doc, &n.0)?];
                let mut all: Option<(Vec3, Vec3)> = None;
                while let Some(oid) = open.pop() {
                    let b = doc.world.scene.world_bounds(oid);
                    if !b.is_empty() {
                        let (min, max) = all.unwrap_or((b.min, b.max));
                        all = Some((min.min(b.min), max.max(b.max)));
                    }
                    open.extend(doc.world.scene.children(oid));
                }
                Ok(all)
            })?;
            Ok(bounds.map_or((Value::Nil, Value::Nil), |(min, max)| (tool::vector(min), tool::vector(max))))
        });
        methods.add_meta_method(MetaMethod::Eq, |_, a, b: AnyUserData| Ok(b.borrow::<Node>().is_ok_and(|b| b.0 == a.0)));
        methods.add_meta_method(MetaMethod::ToString, |lua, n, ()| {
            Ok(scene(lua, |doc| Ok(doc.display_name(&n.0))).unwrap_or_else(|_| n.0.to_string()))
        });
    }
}

/// `name`, then the options of a new node: the place, and a value for every component it gets.
fn create(lua: &Lua, (name, options): (String, Option<Table>)) -> Res<Value> {
    const PLACE: &[&str] = &["parent", "position", "rotation", "scale", "visible", "tags"];
    let (parent, at, turn, size, visible) = match &options {
        None => (None, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, true),
        Some(t) => {
            for pair in t.pairs::<String, Value>() {
                let (key, _) = pair.map_err(|_| rt("scene.create: the keys must be names"))?;
                if !PLACE.contains(&key.as_str()) && registry().component(&key).is_none() {
                    let known: Vec<&str> = PLACE.iter().copied().chain(engine::doc::component_names()).collect();
                    return Err(tool::unknown("scene.create", &key, &known));
                }
            }
            let vec = |key: &str, default: Vec3| match t.get::<Value>(key)? {
                Value::Nil => Ok(default),
                v => tool::vec3(&v, &format!("scene.create: {key}")),
            };
            let turn = match t.get::<Value>("rotation")? {
                Value::Nil => Quat::IDENTITY,
                v => tool::quat(&v, "scene.create: rotation")?,
            };
            let parent = node_id(&t.get("parent")?, "scene.create: parent")?;
            (parent, vec("position", Vec3::ZERO)?, turn, vec("scale", Vec3::ONE)?, t.get::<Option<bool>>("visible")?.unwrap_or(true))
        }
    };
    let mut doc_node = NodeDoc::named(&name);
    doc_node.visible = visible;
    doc_node.transform.position = at;
    doc_node.transform.rotation = turn;
    doc_node.transform.scale = size;
    let id = scene(lua, |doc| {
        if let Some(parent) = &parent {
            object(doc, parent)?;
        }
        let made = doc.apply(Command::Spawn { subtree: SceneDoc::new(doc_node), parent, index: None }).map_err(rt)?;
        made.into_iter().next().ok_or_else(|| rt("the node was not created"))
    })?;
    if let Some(t) = &options {
        // In the order of the registry, so a component that needs another one finds it.
        for component in engine::doc::component_names() {
            match t.get::<Value>(component)? {
                Value::Nil | Value::Boolean(false) => {}
                Value::Boolean(true) => scene(lua, |doc| doc.add_component(std::slice::from_ref(&id), component, None).map_err(rt))?,
                v => write(lua, &id, component, &v)?,
            }
        }
        let tags: Value = t.get("tags")?;
        if !tags.is_nil() {
            write(lua, &id, "tags", &tags)?;
        }
    }
    node(lua, id)
}

/// Every node, parents before children.
fn all(doc: &SceneDocument) -> Vec<NodeId> {
    let mut out = Vec::with_capacity(doc.node_count());
    let mut open: Vec<NodeId> = doc.roots().into_iter().rev().collect();
    while let Some(id) = open.pop() {
        open.extend(doc.children(&id).into_iter().rev());
        out.push(id);
    }
    out
}

pub(super) fn table(lua: &Lua) -> Res<Table> {
    let t = lua.create_table()?;
    t.set("is_open", lua.create_function(|lua, ()| Ok(host(lua)?.scene.borrow().is_some()))?)?;
    t.set("path", lua.create_function(|lua, ()| scene(lua, |doc| Ok(doc.game_path())))?)?;
    t.set(
        "nodes",
        lua.create_function(|lua, filter: Option<Table>| {
            let (mut component, mut tag, mut name) = (None, None, None);
            if let Some(f) = &filter {
                tool::options(f, "scene.nodes", &["component", "tag", "name"])?;
                component = f.get::<Option<String>>("component")?;
                tag = f.get::<Option<String>>("tag")?;
                name = f.get::<Option<String>>("name")?;
            }
            if let Some(c) = &component {
                known_component(c)?;
            }
            let ids = scene(lua, |doc| {
                let fits = |id: &NodeId| {
                    component.as_ref().is_none_or(|c| has(doc, id, c))
                        && name.as_ref().is_none_or(|n| doc.name(id) == *n)
                        && tag
                            .as_ref()
                            .is_none_or(|tag| doc.object(id).is_some_and(|o| doc.world.scene[o].tags().iter().any(|own| own == tag)))
                };
                Ok(all(doc).into_iter().filter(fits).collect())
            })?;
            nodes(lua, ids)
        })?,
    )?;
    t.set("roots", lua.create_function(|lua, ()| scene(lua, |doc| Ok(doc.roots())).and_then(|ids| nodes(lua, ids)))?)?;
    t.set(
        "find",
        lua.create_function(|lua, name: String| {
            let id = scene(lua, |doc| Ok(all(doc).into_iter().find(|id| doc.name(id) == name)))?;
            id.map_or(Ok(Value::Nil), |id| node(lua, id))
        })?,
    )?;
    t.set(
        "get",
        lua.create_function(|lua, id: String| {
            let id = NodeId::new(&id).map_err(rt)?;
            if scene(lua, |doc| Ok(doc.object(&id).is_some()))? { node(lua, id) } else { Ok(Value::Nil) }
        })?,
    )?;
    t.set("selection", lua.create_function(|lua, ()| scene(lua, |doc| Ok(doc.selection().to_vec())).and_then(|ids| nodes(lua, ids)))?)?;
    t.set(
        "select",
        lua.create_function(|lua, v: Value| {
            let ids = list(&v, "scene.select")?;
            scene(lua, |doc| {
                doc.set_selection(ids.into_iter().filter(|id| doc.object(id).is_some()).collect());
                Ok(())
            })
        })?,
    )?;
    t.set("create", lua.create_function(create)?)?;
    t.set(
        "prefab",
        lua.create_function(|lua, (path, options): (String, Option<Table>)| {
            let (mut parent, mut at, mut rest) = (None, Vec3::ZERO, Vec::new());
            if let Some(t) = &options {
                tool::options(t, "scene.prefab", &["parent", "position", "rotation", "scale", "name"])?;
                parent = node_id(&t.get("parent")?, "scene.prefab: parent")?;
                if let Some(v) = t.get::<Option<Value>>("position")? {
                    at = tool::vec3(&v, "scene.prefab: position")?;
                }
                if let Some(v) = t.get::<Option<Value>>("rotation")? {
                    rest.push(("transform.rotation", tool::degrees(tool::quat(&v, "scene.prefab: rotation")?)));
                }
                if let Some(v) = t.get::<Option<Value>>("scale")? {
                    rest.push(("transform.scale", position(tool::vec3(&v, "scene.prefab: scale")?)));
                }
                if let Some(name) = t.get::<Option<String>>("name")? {
                    rest.push(("name", Prop::Str(name)));
                }
            }
            let id = scene(lua, |doc| {
                let selection = doc.selection().to_vec();
                let id = doc.instantiate_prefab(&path, parent.as_ref(), at).map_err(rt)?;
                for (path, value) in rest {
                    doc.set_property(std::slice::from_ref(&id), path, value, false).map_err(rt)?;
                }
                doc.set_selection(selection);
                Ok(id)
            })?;
            node(lua, id)
        })?,
    )?;
    t.set(
        "delete",
        lua.create_function(|lua, v: Value| {
            let ids = list(&v, "scene.delete")?;
            scene(lua, |doc| doc.delete(&ids).map_err(rt))
        })?,
    )?;
    t.set(
        "raycast",
        lua.create_function(|lua, (origin, direction, far): (Value, Value, Option<f32>)| {
            let origin = tool::vec3(&origin, "scene.raycast: origin")?;
            let direction = tool::vec3(&direction, "scene.raycast: direction")?;
            let hit = scene(lua, |doc| {
                let hidden = |doc: &SceneDocument, oid: ObjectId| doc.id_of(oid).is_some_and(|id| doc.masked(&id));
                let hit = doc.cast(origin, origin, direction, far.unwrap_or(10_000.), hidden);
                Ok(hit.and_then(|h| Some((doc.id_of(h.object)?, h))))
            })?;
            let Some((id, hit)) = hit else { return Ok(Value::Nil) };
            let out = lua.create_table()?;
            out.set("node", node(lua, id)?)?;
            out.set("point", tool::vector(hit.point))?;
            out.set("normal", tool::vector(hit.normal))?;
            out.set("distance", hit.distance)?;
            Ok(Value::Table(out))
        })?,
    )?;
    t.set(
        "environment",
        lua.create_function(|lua, path: String| {
            use spark_reflect::Reflect;
            let value = scene(lua, |doc| engine::doc::Environment::of(&doc.world.scene).get(&path).map_err(rt))?;
            tool::to_lua(lua, &value)
        })?,
    )?;
    t.set(
        "set_environment",
        lua.create_function(|lua, (path, v): (String, Value)| {
            use spark_reflect::Reflect;
            let mut value = tool::from_lua(&v, &path)?;
            // The environment is not a component: the shape of its present value tells what a text or a triple means.
            let now = scene(lua, |doc| engine::doc::Environment::of(&doc.world.scene).get(&path).map_err(rt))?;
            if matches!(now, Prop::Color(_)) {
                value = fit(&FieldType::Color, value, &path)?;
            }
            let continuous = live(lua)?;
            scene(lua, |doc| doc.set_environment(&path, value, continuous).map_err(rt))
        })?,
    )?;
    t.set("edit", lua.create_function(edit)?)?;
    Ok(t)
}

/// Runs `f` as one undo step called `label`; when `f` fails, everything it changed is taken back.
fn edit(lua: &Lua, (label, f): (String, Function)) -> Res<Value> {
    let host = host(lua)?;
    let live = host.live.replace(false);
    let own = scene(lua, |doc| Ok(doc.begin_script(&label)));
    let result = own.and_then(|own| {
        let result = f.call::<Value>(());
        if own {
            scene(lua, |doc| {
                if doc.end_script() && result.is_err() {
                    doc.undo().map_err(rt)?;
                }
                Ok(())
            })?;
        }
        result
    });
    host.live.set(live);
    result
}

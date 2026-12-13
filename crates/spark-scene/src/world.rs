//! Scenes and prefabs in a [`World`]: load a level, spawn a prefab, save the world as a `.scene`. This is what the Luau
//! `scene.load`, `scene.save` and `spawn("x.prefab")` and the editor use; the pieces ([`expand`], [`collapse`],
//! [`instantiate`], [`to_string`]) stay available for tools that need less.

use std::collections::{HashMap, HashSet};
use std::fmt;

use spark_core::doc::{
    Environment, FileKind, FileNode, InstantiateError, SceneFile, capture, finish_replacing, instantiate, instantiate_staged,
};
use spark_core::{NodeId, ObjectId, World};

use crate::error::SaveError;
use crate::prefab::{PrefabError, PrefabSource, collapse, expand};
use crate::write::to_string;

/// Why a scene could not be loaded, spawned or saved. The world is unchanged by a failed load.
#[derive(Clone, Debug, PartialEq)]
pub enum WorldError {
    Prefab(Box<PrefabError>),
    Instantiate(InstantiateError),
    /// Something in the world cannot be written to a file (a mesh made by code, texture handles).
    Save(SaveError),
    Message(String),
}

impl fmt::Display for WorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorldError::Prefab(e) => write!(f, "{e}"),
            WorldError::Instantiate(e) => write!(f, "{e}"),
            WorldError::Save(e) => write!(f, "{e}"),
            WorldError::Message(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for WorldError {}

impl From<PrefabError> for WorldError {
    fn from(e: PrefabError) -> Self {
        WorldError::Prefab(Box::new(e))
    }
}

impl From<InstantiateError> for WorldError {
    fn from(e: InstantiateError) -> Self {
        WorldError::Instantiate(e)
    }
}

/// What [`load_scene`] made.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLoad {
    /// The root objects, in file order (an instance counts as its root).
    pub roots: Vec<ObjectId>,
    /// Objects created, prefab nodes included.
    pub count: usize,
    /// Parts of the file the engine does not use yet, and ids that were renamed.
    pub warnings: Vec<String>,
    /// [`load_scene_staged`]: the old objects, still in the scene until [`finish_replacing`]. Empty after [`load_scene`].
    pub replaced: Vec<ObjectId>,
}

/// Creates the objects of a `.scene` in `world`.
///
/// - `replace`: the objects that exist are deleted first (in the same all-or-nothing step: a file that cannot be loaded
///   leaves the old scene alone) and the file's environment (sun, ambient, background, fog, sky) is applied. The node
///   ids of the file are kept.
/// - otherwise the objects are added; a node id that is already used in the world is renamed (reported in the warnings)
///   and the environment of the world stays.
pub fn load_scene(world: &mut World, file: &SceneFile, source: &mut dyn PrefabSource, replace: bool) -> Result<SceneLoad, WorldError> {
    let mut done = load_scene_staged(world, file, source, replace)?;
    finish_replacing(world, std::mem::take(&mut done.replaced));
    Ok(done)
}

/// [`load_scene`] whose old objects (`replace`) are left in the scene, without node ids, in [`SceneLoad::replaced`]:
/// the caller lets them say goodbye (scripts' `on_destroy`) and then calls [`finish_replacing`].
pub fn load_scene_staged(
    world: &mut World,
    file: &SceneFile,
    source: &mut dyn PrefabSource,
    replace: bool,
) -> Result<SceneLoad, WorldError> {
    if file.kind != FileKind::Scene {
        return Err(WorldError::Message(
            "this file is a prefab, not a scene: spawn it with spawn(\"x.prefab\") or put it in a scene as `prefab = \"x.prefab\"`".into(),
        ));
    }
    let old_roots: Vec<NodeId> = if replace {
        let roots: Vec<ObjectId> = world.scene.iter().filter(|(_, o)| o.parent().is_none()).map(|(id, _)| id).collect();
        roots.into_iter().filter_map(|o| world.node_id(o)).collect()
    } else {
        Vec::new()
    };
    let mut expanded = {
        let w: &World = world;
        expand(file, source, &|id| !replace && w.find_node(id).is_some())?
    };
    let mut warnings = Vec::new();
    if !replace {
        let renamed = rename_taken(&mut expanded, world);
        if renamed > 0 {
            warnings.push(format!("{renamed} node id(s) were already used in the scene and were renamed"));
        }
    }
    let environment = Environment::of(&world.scene);
    let done = instantiate_staged(&expanded, world, &old_roots)?;
    if !replace {
        environment.apply_to(&mut world.scene);
    }
    warnings.extend(done.warnings);
    let roots = done.roots.iter().filter_map(|id| world.find_node(id)).collect();
    Ok(SceneLoad { roots, count: done.count, warnings, replaced: done.replaced })
}

/// Gives the nodes whose id is already used in `world` a fresh id. Returns how many were renamed.
fn rename_taken(file: &mut SceneFile, world: &mut World) -> usize {
    let clashes: Vec<NodeId> = file.nodes.iter().filter(|n| world.find_node(&n.id).is_some()).map(|n| n.id.clone()).collect();
    if clashes.is_empty() {
        return 0;
    }
    let mut used: HashSet<NodeId> = file.nodes.iter().map(|n| n.id.clone()).collect();
    let mut renamed: HashMap<NodeId, NodeId> = HashMap::new();
    for old in clashes {
        let new = world.fresh_node_id(&|c| used.contains(c));
        used.insert(new.clone());
        renamed.insert(old, new);
    }
    for n in &mut file.nodes {
        if let Some(new) = renamed.get(&n.id) {
            n.id = new.clone();
        }
        if let Some(new) = n.parent.as_ref().and_then(|p| renamed.get(p)) {
            n.parent = Some(new.clone());
        }
        if let Some(m) = &mut n.member
            && let Some(new) = renamed.get(&m.instance)
        {
            m.instance = new.clone();
        }
    }
    renamed.len()
}

/// Creates an instance of the prefab `path` (as written in a scene: `"prefabs/door.prefab"`) and returns its root.
/// The prefab's nodes get fresh ids; the instance is remembered, so [`save_scene`] writes it as `prefab = "..."`.
pub fn spawn_prefab(world: &mut World, path: &str, source: &mut dyn PrefabSource) -> Result<(ObjectId, Vec<String>), WorldError> {
    let id = world.fresh_node_id(&|_| false);
    let mut node = FileNode::new(id.clone());
    node.components.clear();
    node.prefab = Some(path.to_string());
    let mut file = SceneFile::new(FileKind::Scene);
    file.nodes.push(node);
    let expanded = {
        let w: &World = world;
        expand(&file, source, &|c| w.find_node(c).is_some())?
    };
    let environment = Environment::of(&world.scene);
    let done = instantiate(&expanded, world)?;
    environment.apply_to(&mut world.scene);
    let root = world.find_node(&id).ok_or_else(|| WorldError::Message(format!("prefab '{path}': the instance was not created")))?;
    Ok((root, done.warnings))
}

/// A world as scene text.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedScene {
    pub text: String,
    /// Prefab changes a v1 file cannot hold (see [`Collapsed::warnings`](crate::prefab::Collapsed)); the prefab's
    /// version is what the file says.
    pub warnings: Vec<String>,
}

/// The whole world as the text of a `.scene`: every object, the environment, and prefab instances written as instances
/// with only what differs from their prefab. Fails when something cannot be saved (a mesh made by `Mesh.custom`, texture
/// handles), naming the node.
pub fn save_scene(world: &mut World, source: &mut dyn PrefabSource) -> Result<SavedScene, WorldError> {
    save_scene_as(world, source, "", &[])
}

/// [`save_scene`] of a file that already has a header: its `name` and leading comment block, which no world holds.
pub fn save_scene_as(world: &mut World, source: &mut dyn PrefabSource, name: &str, comment: &[String]) -> Result<SavedScene, WorldError> {
    let mut captured = capture(world);
    captured.name = name.to_string();
    captured.comment = comment.to_vec();
    let collapsed = collapse(&captured, source)?;
    let text = to_string(&collapsed.file).map_err(WorldError::Save)?;
    Ok(SavedScene { text, warnings: collapsed.warnings })
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::doc::{instantiate_replacing, instantiate_replacing_at};
    use spark_core::{Command, History, NodeDoc, SceneDoc};

    fn door(path: &str) -> Result<SceneFile, String> {
        assert_eq!(path, "door.prefab");
        Ok(crate::parse("[prefab]\nformat_version = 2\n[[node]]\nid = 'root'\n[[node]]\nid = 'leaf'\nparent = 'root'\n").unwrap().file)
    }

    fn no_source(path: &str) -> Result<SceneFile, String> {
        Err(format!("unexpected prefab lookup: {path}"))
    }

    fn with_door() -> (World, NodeId, NodeId) {
        let mut world = World::new();
        let file = crate::parse("[scene]\nformat_version = 2\n[[node]]\nid = 'door'\nprefab = 'door.prefab'\n").unwrap().file;
        load_scene(&mut world, &file, &mut door, true).unwrap();
        let root = NodeId::new("door").unwrap();
        let child = world.prefab_instance(&root).unwrap().members[1].1.clone();
        (world, root, child)
    }

    fn plain(id: &NodeId) -> SceneFile {
        let mut file = SceneFile::new(FileKind::Scene);
        let mut node = FileNode::new(id.clone());
        node.name = "Plain".into();
        file.nodes.push(node);
        file
    }

    #[test]
    fn scene_heightmap_is_a_single_undoable_terrain_not_serialized_chunks() {
        use spark_core::{ImageData, Vec3};
        use spark_reflect::Value;

        // A non-square image with deliberately non-grey pixels: test the red channel, both
        // axes and resolution independently of the 16-cell chunk budget.
        let dir = std::env::temp_dir().join(format!("spark-scene-terrain-{}", std::process::id()));
        let pixels = (0..2u8).flat_map(|z| (0..33u8).flat_map(move |x| [7 * x + 31 * z, 255, 17, 255])).collect();
        ImageData::new(33, 2, pixels).save_png(&dir.join("ridge.png")).unwrap();
        let mut world = World::new();
        world.assets.root = dir.clone();
        let file = crate::parse(
            r#"[scene]
format_version = 2
[[node]]
id = "ridge"
[node.transform]
position = [3, 4, -2]
[node.terrain]
width = 32
depth = 16
chunk_size = 16
height_scale = 255
heightmap = "ridge.png"
[[node]]
id = "tree"
parent = "ridge"
"#,
        )
        .unwrap()
        .file;
        let owner = load_scene(&mut world, &file, &mut no_source, true).unwrap().roots[0];
        let node = world.node_id(owner).unwrap();
        let tid = world.terrain_for_object(owner).unwrap();
        let terrain = world.terrains.get(tid).unwrap();
        assert_eq!(terrain.resolution(), 33);
        assert_eq!(terrain.height(-16.0, -8.0), 0.0);
        assert!((terrain.height(16.0, -8.0) - 224.0).abs() < 1e-4);
        assert!((terrain.height(-16.0, 8.0) - 31.0).abs() < 1e-4);
        let collider = terrain.collider_object().unwrap();
        assert_eq!(world.scene[collider].parent(), Some(owner));
        assert!(world.scene[collider].body.is_some());
        let chunks: Vec<_> = terrain.chunk_objects().collect();
        assert_eq!(chunks.len(), 4);
        let mesh = world.assets.mesh(world.scene[chunks[0]].mesh.unwrap()).unwrap();
        let corner = world.scene.world_matrix(chunks[0]).transform_point3(Vec3::from_array(mesh.vertices[0].position));
        assert_eq!(corner, Vec3::new(-13.0, 4.0, -10.0));
        assert_eq!(world.capture(owner).children.len(), 1);
        let saved = save_scene(&mut world, &mut no_source).unwrap();
        assert_eq!(crate::parse(&saved.text).unwrap().file.nodes.len(), 2);

        let mut history = History::default();
        let set = |path: &str, value| Command::SetProperty { node: node.clone(), path: path.into(), value };
        let invalid =
            Command::Batch(vec![set("terrain.width", Value::Float(90.0)), set("terrain.heightmap", Value::Str("absent.png".into()))]);
        assert!(history.apply(&mut world, invalid).unwrap_err().to_string().contains("terrain.heightmap"));
        assert_eq!(world.terrain_for_object(owner), Some(tid));
        assert_eq!(saved, save_scene(&mut world, &mut no_source).unwrap());

        let peak = |w: &World| {
            let terrain = w.terrain_for_object(w.find_node(&node).unwrap()).unwrap();
            w.terrains.get(terrain).unwrap().height(16.0, 8.0)
        };
        history.apply(&mut world, set("terrain.height_scale", Value::Float(0.0))).unwrap();
        assert_eq!(peak(&world), 0.0);
        history.undo(&mut world).unwrap();
        assert_eq!(peak(&world), 255.0);
        history.redo(&mut world).unwrap();
        assert_eq!(peak(&world), 0.0);
        history.undo(&mut world).unwrap();
        history.apply(&mut world, Command::RemoveComponent { node: node.clone(), component: "terrain".into() }).unwrap();
        assert!(world.terrains.is_empty());
        assert_eq!(world.scene.iter().count(), 2);
        history.undo(&mut world).unwrap();
        let slots = (world.assets.mesh_count(), world.assets.texture_count());
        history.apply(&mut world, Command::Delete { node: node.clone() }).unwrap();
        for _ in 0..3 {
            assert!(world.terrains.is_empty());
            assert_eq!(world.scene.iter().count(), 0);
            assert_eq!(world.assets.mesh_bytes(), 0);
            assert_eq!(history.undo(&mut world).unwrap().len(), 2);
            assert_eq!(world.terrains.len(), 1);
            assert_eq!(peak(&world), 255.0);
            assert_eq!(world.scene.iter().count(), 7);
            assert_eq!(saved, save_scene(&mut world, &mut no_source).unwrap());
            assert_eq!((world.assets.mesh_count(), world.assets.texture_count()), slots);
            history.redo(&mut world).unwrap();
        }
        std::fs::remove_file(dir.join("ridge.png")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_scene_terrain_never_publishes_or_recycles_staged_asset_slots() {
        use spark_core::{Color, ImageData, MeshData};
        let mut world = World::new();
        let file = crate::parse("[scene]\nformat_version = 2\n[[node]]\nid='flat'\n[node.terrain]\n").unwrap().file;
        let mut broken = file.clone();
        broken.nodes.extend(
            crate::parse("[scene]\nformat_version = 2\n[[node]]\nid='bad'\n[node.terrain]\nheightmap='../outside.png'\n")
                .unwrap()
                .file
                .nodes,
        );
        let mark = world.assets.mark();
        assert!(load_scene(&mut world, &broken, &mut no_source, true).is_err());
        assert_eq!(world.assets.mark(), mark);
        assert!(world.terrains.is_empty());
        let shared_mesh = world.add_mesh(MeshData::cube(1.0));
        let shared_tex = world.assets.add_texture(ImageData::solid(Color::RED));
        let owner = load_scene(&mut world, &file, &mut no_source, true).unwrap().roots[0];
        let terrain = world.terrains.get(world.terrain_for_object(owner).unwrap()).unwrap();
        assert!(terrain.heights().iter().all(|&h| h == 0.0));
        let chunk = terrain.chunk_objects().next().unwrap();
        let mesh = world.scene[chunk].mesh.unwrap();
        let atlas = terrain.albedo_atlas();
        let survivor = world.spawn(mesh, world.scene[chunk].material);
        let uids = (world.assets.mesh_uid(mesh), world.assets.texture_uid(atlas));
        assert!(world.destroy_object(owner));
        assert!(world.scene.contains(survivor));
        assert_eq!((world.assets.mesh_uid(mesh), world.assets.texture_uid(atlas)), uids);
        assert!(!world.assets.mesh(shared_mesh).unwrap().vertices.is_empty());
        assert_eq!(world.assets.texture(shared_tex), Some(&ImageData::solid(Color::RED)));
    }

    #[test]
    fn duplicate_gltf_names_keep_distinct_meshes_and_animation_after_reload() {
        use spark_core::{animation, model_import};

        // Two different panels, only the wider one moves. A literal selector-shaped
        // name on the third (instanced) panel must not steal the second one's recipe.
        const MODEL: &str = r#"{
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1,2]}],
            "nodes":[{"name":"Panel","mesh":0},{"name":"Panel","mesh":1},{"name":"Panel@spark-node:2","mesh":0}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]},{"primitives":[{"attributes":{"POSITION":1}}]}],
            "buffers":[{"uri":"panels.bin","byteLength":104}],
            "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36},
                           {"buffer":0,"byteOffset":72,"byteLength":8},{"buffer":0,"byteOffset":80,"byteLength":24}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                         {"bufferView":1,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[2,1,0]},
                         {"bufferView":2,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
                         {"bufferView":3,"componentType":5126,"count":2,"type":"VEC3"}],
            "animations":[{"name":"slide","samplers":[{"input":2,"output":3}],
                           "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]}]
        }"#;
        let dir = std::env::temp_dir().join(format!("spark-scene-panels-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("panels.gltf");
        std::fs::write(&path, MODEL).unwrap();
        let data = [
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, // narrow triangle
            0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 1.0, 0.0, // wide triangle
            0.0, 1.0, // key times
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, // translations
        ];
        std::fs::write(dir.join("panels.bin"), data.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>()).unwrap();
        let check = |world: &World, root| {
            let ids: [ObjectId; 3] = world.scene.children(root).try_into().unwrap();
            assert_eq!(ids.map(|id| world.scene[id].name.as_str()), ["Panel", "Panel", "Panel@spark-node:2"]);
            assert_eq!(ids.map(|id| world.assets.mesh_bounds(world.scene[id].mesh.unwrap()).max.x), [1.0, 2.0, 1.0]);
            ids
        };
        let mut world = World::new();
        world.assets.root = dir.clone();
        let model = world.assets.load_model("panels.gltf").unwrap();
        let root = animation::spawn_model(&mut world, model, None).unwrap();
        let saved = save_scene(&mut world, &mut no_source).unwrap();
        let cache = model_import::cache_path(&dir, &path).unwrap();
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        let compiled = model_import::compile(&path, MODEL.as_bytes(), None).unwrap();
        assert!(model_import::is_current(&path, MODEL.as_bytes(), &compiled, false));
        std::fs::write(&cache, compiled).unwrap();
        let (updated, errors) = world.assets.refresh_document_files(&[cache].into());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(updated.len(), 2);
        check(&world, root);

        let mut restored = World::new();
        restored.assets.root = dir.clone();
        let file = crate::parse(&saved.text).unwrap().file;
        let root = load_scene(&mut restored, &file, &mut no_source, true).unwrap().roots[0];
        let ids = check(&restored, root);
        // Reorder the siblings in the editor before the first animation is attached.
        restored.scene.set_parent(ids[0], None).unwrap();
        restored.scene.set_parent(ids[0], Some(root)).unwrap();
        animation::play(&mut restored, root, "slide", Default::default()).unwrap();
        animation::seek(&mut restored, root, 0.5).unwrap();
        assert_eq!(ids.map(|id| restored.scene[id].transform.position.x), [0.0, 0.5, 0.0]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn replace_prefab_by_plain_nodes_reusing_root_and_child_ids_round_trips() {
        let (mut world, root, child) = with_door();
        let mut next = plain(&root);
        let mut leaf = FileNode::new(child.clone());
        leaf.name = "Ordinary child".into();
        leaf.parent = Some(root.clone());
        next.nodes.push(leaf);
        load_scene(&mut world, &next, &mut no_source, true).unwrap();
        assert!(world.prefab_instances().is_empty());
        let saved = save_scene(&mut world, &mut no_source).unwrap();
        assert!(!saved.text.contains("prefab"), "{}", saved.text);
        let parsed = crate::parse(&saved.text).unwrap().file;
        let mut other = World::new();
        assert_eq!(load_scene(&mut other, &parsed, &mut no_source, true).unwrap().count, 2);
        let round_trip = capture(&mut other);
        assert_eq!(round_trip.node(&root).unwrap().name, "Plain");
        assert_eq!(round_trip.node(&child).unwrap().name, "Ordinary child");
        assert_eq!(round_trip.node(&child).unwrap().parent.as_ref(), Some(&root));
    }

    #[test]
    fn failed_batch_and_additive_load_keep_existing_prefab_registrations() {
        let (mut world, root, _) = with_door();
        let occupied = NodeId::new("occupied").unwrap();
        load_scene(&mut world, &plain(&occupied), &mut no_source, false).unwrap();
        let before = save_scene(&mut world, &mut door).unwrap();
        let mut bad = plain(&root);
        bad.nodes.push(FileNode::new(occupied));
        assert!(matches!(instantiate_replacing(&bad, &mut world, std::slice::from_ref(&root)), Err(InstantiateError::Spawn(_))));
        assert_eq!(save_scene(&mut world, &mut door).unwrap(), before);
        load_scene(&mut world, &plain(&root), &mut no_source, false).unwrap();
        let saved = save_scene(&mut world, &mut door).unwrap();
        assert_eq!(saved.text.matches("door.prefab").count(), 1);
        assert_eq!(crate::parse(&saved.text).unwrap().file.nodes.len(), 3);
    }

    #[test]
    fn replacing_only_a_member_keeps_its_plain_successor_out_of_the_instance() {
        let (mut world, root, child) = with_door();
        instantiate_replacing_at(&plain(&child), &mut world, std::slice::from_ref(&child), Some(&root), None).unwrap();
        assert_eq!(world.prefab_instance(&root).unwrap().members.len(), 1);
        let saved = save_scene(&mut world, &mut door).unwrap();
        let file = crate::parse(&saved.text).unwrap().file;
        assert_eq!(file.node(&root).unwrap().prefab.as_deref(), Some("door.prefab"));
        assert_eq!(file.node(&child).unwrap().name, "Plain");
    }

    #[test]
    fn only_undo_restores_the_deleted_prefab_not_an_ordinary_spawn_or_load() {
        let (mut world, root, _) = with_door();
        let mut history = History::default();
        let before = save_scene(&mut world, &mut door).unwrap();
        history.apply(&mut world, Command::Delete { node: root.clone() }).unwrap();
        let node = NodeDoc { id: Some(root.clone()), ..NodeDoc::named("Plain") };
        history.apply(&mut world, Command::Spawn { subtree: SceneDoc::new(node), parent: None, index: None }).unwrap();
        assert!(save_scene(&mut world, &mut no_source).unwrap().text.contains("Plain"));
        history.undo(&mut world).unwrap();
        history.undo(&mut world).unwrap();
        assert_eq!(save_scene(&mut world, &mut door).unwrap(), before);
        history.redo(&mut world).unwrap();
        history.redo(&mut world).unwrap();
        assert!(world.prefab_instance(&root).is_none());
        history.undo(&mut world).unwrap();
        history.undo(&mut world).unwrap();
        let oid = world.find_node(&root).unwrap();
        world.destroy_object(oid);
        load_scene(&mut world, &plain(&root), &mut no_source, false).unwrap();
        assert!(save_scene(&mut world, &mut no_source).unwrap().text.contains("Plain"));
    }
}

//! Spark Engine scene files: `.scene` / `.prefab` (TOML, ADR 0003) <-> [`SceneFile`].
//!
//! - [`parse`]: text -> [`Loaded`] (the document and the `format_version` it declared). Older formats are migrated in
//!   memory ([`migrate`]); a file newer than [`FORMAT_VERSION`] is an error. Every error has the line of the key or
//!   value it is about, and unknown component / field names come with a did-you-mean.
//! - [`to_string`]: document -> canonical text, byte-for-byte deterministic. Parts that cannot be saved (a mesh made
//!   by `Mesh.custom`, texture handles) are an error naming the node; [`to_string_lossy`] saves the rest and reports
//!   what it left out.
//! - [`migrate_text`]: the text of a file rewritten in the current format (`spark migrate`).
//!
//! The document model, [`spark_core::doc::capture`] and [`spark_core::doc::instantiate`] live in `spark-core`, which has no
//! parser. The format is described in `docs/SCENE_FORMAT.md`.
//!
//! ```
//! use spark_core::{World, doc::{capture, instantiate}};
//!
//! let mut world = World::new();
//! let crate_ = world.spawn_empty();
//! world.scene[crate_].name = "Crate".into();
//! world.scene[crate_].transform.position.y = 0.5;
//!
//! let text = spark_scene::to_string(&capture(&mut world)).unwrap();
//! assert!(text.contains("name = \"Crate\"") && text.contains("position = [0, 0.5, 0]"));
//!
//! let mut other = World::new();
//! instantiate(&spark_scene::parse(&text).unwrap().file, &mut other).unwrap();
//! assert_eq!(other.scene[other.scene.find("Crate").unwrap()].transform.position.y, 0.5);
//! ```
#![forbid(unsafe_code)]
// `PrefabError` carries the file, line, key and chain of instances; it is built only on the error path.
#![allow(clippy::result_large_err)]

mod error;
pub mod migrate;
mod prefab;
mod read;
mod reload;
pub mod stream;
mod text;
mod tree;
mod world;
mod write;

pub use error::{ErrorKind, SaveError, SaveIssue, SceneError};
pub use migrate::{FORMAT_VERSION, STEPS, Step, migrate_table};
pub use prefab::{
    ChainLink, Collapsed, FsLoader, MAX_EXPANDED_NODES, PrefabError, PrefabSource, PreviousFiles, Refreshed, collapse, expand, expand_named,
};
pub use read::{Loaded, locate_node, parse, read_version};
pub use reload::{PrefabUpdate, ReloadReport, reload_prefabs, reload_prefabs_with};
pub use spark_core::doc::finish_replacing;
pub use spark_core::doc::{Environment, FileKind, FileNode, SceneFile};
pub use stream::{CellGrid, DEFAULT_CELL_SIZE, PERSISTENT_SCENE, SplitWorld, WORLD_MANIFEST_FILE, WorldManifest, split_scene, write_world};
pub use world::{SavedScene, SceneLoad, WorldError, load_scene, load_scene_staged, save_scene, save_scene_as, spawn_prefab};
pub use write::{to_string, to_string_lossy};

/// A file brought to the current format.
#[derive(Clone, Debug, PartialEq)]
pub struct Migrated {
    /// The version the file declared.
    pub from: u32,
    /// The version of `text` ([`FORMAT_VERSION`]).
    pub to: u32,
    /// The new canonical text; the input unchanged when `from == to` (an up-to-date file is never rewritten).
    pub text: String,
}

/// Rewrites a scene or prefab text in the current format (migration steps, then the canonical writer). A file that is
/// already current comes back unchanged.
pub fn migrate_text(input: &str) -> Result<Migrated, SceneError> {
    let loaded = parse(input)?;
    if !loaded.migrated() {
        return Ok(Migrated { from: loaded.version, to: FORMAT_VERSION, text: input.to_string() });
    }
    let text = to_string(&loaded.file).map_err(|e| SceneError {
        kind: ErrorKind::Migration,
        message: e.to_string(),
        line: None,
        column: None,
        context: None,
    })?;
    Ok(Migrated { from: loaded.version, to: FORMAT_VERSION, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_overlays_round_trip_from_the_scene_through_the_model() {
        use spark_core::anim_graph::{AnimMachine, MachineState, StateLayer};
        use spark_core::{World, animation, doc};
        let mut world = World::new();
        world.assets.root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/games/3d/ragdoll-demo/assets");
        let model = world.assets.load_model("rig.glb").unwrap();
        let hero = animation::spawn_model(&mut world, model, None).unwrap();
        world.scene[hero].name = "Hero".into();
        let layer = StateLayer {
            name: "arm".into(),
            clip: "reach".into(),
            mask: vec!["hand.R".into()],
            additive: true,
            weight: 0.5,
            order: 4,
            ..Default::default()
        };
        let machine = AnimMachine {
            initial: "idle".into(),
            states: vec![MachineState { name: "idle".into(), clip: Some("idle".into()), layers: vec![layer], ..Default::default() }],
            ..Default::default()
        };
        world.scene[hero].animator = Some(machine.clone());
        let serialized = to_string(&doc::capture(&mut world)).unwrap();
        let mut restored = World::new();
        restored.assets.root = world.assets.root.clone();
        doc::instantiate(&parse(&serialized).unwrap().file, &mut restored).unwrap();
        let hero = restored.scene.find("Hero").unwrap();
        assert_eq!(restored.scene[hero].animator.as_ref(), Some(&machine));
        let hand = restored.scene.find("hand.R").unwrap();
        let before = restored.scene[hand].transform.position;
        animation::update(&mut restored, 0.25);
        assert!((restored.scene[hand].transform.position.z - before.z + 0.125).abs() < 1e-5);
    }

    #[test]
    fn roundtrip_all_seven_newly_reflected_components_in_scene_and_prefab() {
        use spark_core::World;
        use spark_core::command::Command;
        use spark_core::doc::FileKind;
        use spark_reflect::Value;

        let mut world = World::new();
        let oid = world.spawn_empty();
        world.scene[oid].name = "FullNode".into();
        let nid = world.node_id(oid).unwrap();

        for comp in ["decal", "reflection_probe", "camera_rig", "destructible", "terrain", "nav_agent", "nav_obstacle"] {
            world
                .apply(&Command::AddComponent { node: nid.clone(), component: comp.to_string(), value: None })
                .unwrap_or_else(|e| panic!("add {comp}: {e}"));
        }
        world.apply(&Command::SetProperty { node: nid.clone(), path: "decal.rotation".into(), value: Value::Float(0.75) }).unwrap();
        let texture = "assets/decals/marker.png";
        world.apply(&Command::SetProperty { node: nid.clone(), path: "decal.texture".into(), value: Value::Str(texture.into()) }).unwrap();
        world
            .apply(&Command::SetProperty { node: nid.clone(), path: "reflection_probe.resolution".into(), value: Value::Int(256) })
            .unwrap();
        world.apply(&Command::SetProperty { node: nid.clone(), path: "camera_rig.distance".into(), value: Value::Float(9.5) }).unwrap();
        world.apply(&Command::SetProperty { node: nid.clone(), path: "destructible.pieces".into(), value: Value::Int(18) }).unwrap();
        world.apply(&Command::SetProperty { node: nid.clone(), path: "terrain.width".into(), value: Value::Float(128.0) }).unwrap();
        world.apply(&Command::SetProperty { node: nid.clone(), path: "nav_agent.speed".into(), value: Value::Float(6.25) }).unwrap();
        world.apply(&Command::SetProperty { node: nid.clone(), path: "nav_obstacle.carve".into(), value: Value::Bool(false) }).unwrap();

        for kind in [FileKind::Scene, FileKind::Prefab] {
            let mut captured = spark_core::doc::capture(&mut world);
            captured.kind = kind;
            let text = to_string(&captured).expect("to_string");
            let parsed = parse(&text).expect("parse").file;

            let mut restored = World::new();
            spark_core::doc::instantiate(&parsed, &mut restored).expect("instantiate");
            let r_oid = restored.scene.find("FullNode").expect("node restored");
            let obj = &restored.scene[r_oid];
            assert_eq!(obj.decal.as_ref().unwrap().texture, texture);
            assert!((obj.decal.as_ref().unwrap().rotation - 0.75).abs() < 1e-4);
            assert_eq!(obj.reflection_probe.as_ref().unwrap().resolution, 256);
            assert!((obj.camera_rig.as_ref().unwrap().distance - 9.5).abs() < 1e-4);
            assert_eq!(obj.destructible.as_ref().unwrap().pieces, 18);
            assert!((obj.terrain_spec.as_ref().unwrap().width - 128.0).abs() < 1e-4);
            assert!((obj.nav_agent.as_ref().unwrap().speed - 6.25).abs() < 1e-4);
            assert!(!obj.nav_obstacle.as_ref().unwrap().carve);
            let mut resaved = spark_core::doc::capture(&mut restored);
            resaved.kind = kind;
            assert_eq!(to_string(&resaved).unwrap().matches(texture).count(), 1);
        }
    }
}

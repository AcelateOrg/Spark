//! `scene.load`, `scene.save` and `spawn("x.prefab", props)`: levels and prefabs (docs/SCENE_FORMAT.md, ADR 0003).
//!
//! ```lua
//! local roots = scene.load("levels/arena.scene", { replace = true })
//! local door = spawn("prefabs/door.prefab", { position = vec3(4, 0, -2) })
//! scene.save("levels/arena.scene")
//! ```
//!
//! Paths are game-relative and stay inside the game folder, like every other file API. Reading works from a packed
//! (shipped) game; writing does not: `scene.save` is for games run from their folder.

use std::cell::RefCell;
use std::path::PathBuf;

use mlua::{Lua, Table, Value};
use spark_core::file_tx::{self, Revision};
use spark_scene::{FsLoader, finish_replacing, load_scene_staged, save_scene_as, spawn_prefab};

use crate::convert::*;
use crate::types::{Obj, apply_props};

/// The level name after `scene.restore` (no file can have it).
pub(crate) const RESTORED: &str = "<scene.restore>";

/// True for the first argument of `spawn` that names a prefab file.
pub(crate) fn is_prefab_path(s: &str) -> bool {
    s.to_ascii_lowercase().ends_with(".prefab")
}

/// Runs `f` with the prefab files of the game folder of `world`: parsed once and read again when the file on disk
/// changes (a nested prefab is a file of its own, so it is watched like the others).
fn with_files<R>(lua: &Lua, f: impl FnOnce(&mut spark_core::World, &mut FsLoader) -> LuaResult<R>) -> LuaResult<R> {
    if lua.app_data_ref::<RefCell<FsLoader>>().is_none() {
        lua.set_app_data(RefCell::new(FsLoader::new(PathBuf::new(), true)));
    }
    let cell = lua.app_data_ref::<RefCell<FsLoader>>().ok_or_else(|| rt("scene: prefab cache is not available"))?;
    let mut files = cell.try_borrow_mut().map_err(|_| rt("scene: prefab files are busy (nested call)"))?;
    with(lua, |w| {
        files.set_root(&w.assets.root);
        f(w, &mut files)
    })
}

/// Hot reload of prefabs: when a prefab file that this game read (a prefab it spawned or that a scene it loaded uses,
/// directly or through other prefabs) changed on disk, the live instances that depend on it are rebuilt in place.
/// Errors are logged and the previous instances keep running. Nothing happens until the game read a prefab.
pub(crate) fn reload_prefabs(lua: &Lua) -> LuaResult<()> {
    if lua.app_data_ref::<RefCell<FsLoader>>().is_none() {
        return Ok(());
    }
    let report = with_files(lua, |w, files| Ok(crate::untimed(|| spark_scene::reload_prefabs(w, files))))?;
    if !report.files.is_empty() {
        log::info!("prefab reloaded: {} ({} instance(s) rebuilt)", report.files.join(", "), report.instances.len());
    }
    for m in &report.warnings {
        log::warn!("prefab reload: {m}");
    }
    for m in &report.errors {
        log::error!("prefab reload: {m}");
    }
    Ok(())
}

fn want_scene(what: &str, path: &str) -> LuaResult<()> {
    if path.to_ascii_lowercase().ends_with(".scene") {
        return Ok(());
    }
    let hint = if is_prefab_path(path) {
        if what == "scene.load" { " (a prefab is created with spawn(\"x.prefab\"))" } else { " (prefabs are written by the editor)" }
    } else {
        ""
    };
    Err(rt(format!("{what}: '{path}' must be a .scene file{hint}")))
}

fn load_opts(opts: Option<Table>) -> LuaResult<bool> {
    let mut replace = false;
    let Some(t) = opts else { return Ok(replace) };
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        match k.as_str() {
            "replace" => replace = to_bool(&v, "scene.load option 'replace'")?,
            _ => return Err(rt(format!("scene.load: unknown option '{k}' (allowed: replace)"))),
        }
    }
    Ok(replace)
}

/// `spawn("x.prefab", props?)`: `second` is the props table (the material slot of `spawn` has no meaning for a prefab).
pub(crate) fn spawn_prefab_call(lua: &Lua, path: &str, second: Value, third: Option<Table>) -> LuaResult<Obj> {
    let props = match (second, third) {
        (Value::Nil, props) => props,
        (Value::Table(t), None) => Some(t),
        (other, _) => {
            return Err(rt(format!(
                "spawn(\"{path}\", props): a prefab takes a table of properties as its second argument, got {}",
                other.type_name()
            )));
        }
    };
    with_files(lua, |w, files| {
        // Reading the prefab and loading its models is file work: it does not count as script time (the watchdog).
        let (root, warnings) =
            crate::untimed(|| spawn_prefab(w, path, &mut files.pinned())).map_err(|e| rt(format!("spawn(\"{path}\"): {e}")))?;
        for m in warnings {
            log::warn!("spawn(\"{path}\"): {m}");
        }
        if let Err(e) = apply_props(w, root, props) {
            w.destroy_object(root);
            return Err(e);
        }
        Ok(Obj(root))
    })
}

/// The objects of the old level: their scripts get `on_destroy` while the objects still exist, then they go.
fn leave(lua: &Lua, replaced: Vec<spark_core::ObjectId>) -> LuaResult<()> {
    let said = crate::object_scripts::before_replace(lua, &replaced);
    // The old level goes in any case: it has no node ids any more.
    with(lua, |w| {
        finish_replacing(w, replaced);
        Ok(())
    })?;
    said
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let scene = lua.create_table()?;
    scene.set(
        "load",
        lua.create_function(|lua, (path, opts): (String, Option<Table>)| {
            want_scene("scene.load", &path)?;
            let replace = load_opts(opts)?;
            let loaded = with_files(lua, |w, files| {
                // A level may load many models: like `Model.load`, that time is not charged to the script watchdog.
                crate::untimed(|| {
                    let file = files.read(&path).map_err(|e| rt(format!("scene.load: {e}")))?;
                    let loaded = load_scene_staged(w, &file, &mut files.pinned(), replace)
                        .map_err(|e| rt(format!("scene.load(\"{path}\"): {e}")))?;
                    w.note_scene_loaded(&path, replace);
                    Ok(loaded)
                })
            })?;
            leave(lua, loaded.replaced)?;
            for m in &loaded.warnings {
                log::warn!("scene.load(\"{path}\"): {m}");
            }
            Ok(loaded.roots.into_iter().map(Obj).collect::<Vec<_>>())
        })?,
    )?;
    scene.set(
        "save",
        lua.create_function(|lua, path: String| {
            want_scene("scene.save", &path)?;
            if spark_core::vfs::is_packed() {
                return Err(rt(format!(
                    "scene.save(\"{path}\"): a packed game (spark build) cannot write its own files; scene.save works when the game runs from its folder"
                )));
            }
            let err = |e: &dyn std::fmt::Display| rt(format!("scene.save(\"{path}\"): {e}"));
            let (full, before) = with(lua, |w| {
                let full = w.assets.resolve(&path).map_err(|e| rt(format!("scene.save: {e}")))?;
                let before = crate::untimed(|| file_tx::read_optional(&full)).map_err(|e| err(&e))?;
                Ok((full, before))
            })?;
            // What object scripts changed in their props goes into the file too.
            crate::object_scripts::store_props(lua)?;
            let saved = with_files(lua, |w, files| {
                // Use the same bytes for the preserved header and the revision check. Disk I/O, including lock
                // contention and sync, does not count as script time.
                crate::untimed(|| {
                    let parsed = before.as_deref().and_then(|b| std::str::from_utf8(b).ok())
                        .and_then(|s| spark_scene::parse(s.trim_start_matches('\u{feff}')).ok());
                    let (name, comment) = parsed.map(|l| (l.file.name, l.file.comment)).unwrap_or_default();
                    let saved = save_scene_as(w, &mut files.previous(), &name, &comment).map_err(|e| err(&e))?;
                    file_tx::save(&full, before.as_deref().map(Revision::of), saved.text.as_bytes()).map_err(|e| err(&e))?;
                    Ok(saved)
                })
            })?;
            for m in &saved.warnings {
                log::warn!("scene.save(\"{path}\"): {m}");
            }
            Ok(saved.warnings)
        })?,
    )?;
    scene.set(
        "snapshot",
        lua.create_function(|lua, ()| {
            crate::object_scripts::store_props(lua)?;
            let saved = with_files(lua, |w, files| {
                save_scene_as(w, &mut files.previous(), "snapshot", &[]).map_err(|e| rt(format!("scene.snapshot: {e}")))
            })?;
            for m in &saved.warnings {
                log::warn!("scene.snapshot: {m}");
            }
            Ok(saved.text)
        })?,
    )?;
    scene.set(
        "restore",
        lua.create_function(|lua, text: String| {
            let loaded = with_files(lua, |w, files| {
                crate::untimed(|| {
                    let file = spark_scene::parse(&text).map_err(|e| rt(format!("scene.restore: {e}")))?;
                    let loaded =
                        load_scene_staged(w, &file.file, &mut files.pinned(), true).map_err(|e| rt(format!("scene.restore: {e}")))?;
                    // The world is no scene file any more: the editor must not apply edits of one to it.
                    w.note_scene_loaded(RESTORED, true);
                    Ok(loaded)
                })
            })?;
            leave(lua, loaded.replaced)?;
            for m in &loaded.warnings {
                log::warn!("scene.restore: {m}");
            }
            Ok(loaded.roots.into_iter().map(Obj).collect::<Vec<_>>())
        })?,
    )?;
    g.set("scene", scene)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::{Game, World};

    #[test]
    fn scene_terrain_restores_once_and_does_not_own_a_luau_terrain() {
        let dir = std::env::temp_dir().join(format!("spark-script-scene-terrain-{}", std::process::id()));
        // A heightmap is byte data. The named RED swatch is 0.9 red, not sample 255.
        spark_core::ImageData::new(1, 1, vec![255, 0, 0, 255]).save_png(&dir.join("hill.png")).unwrap();
        std::fs::write(dir.join("hill.scene"), "[scene]\nformat_version=2\n[[node]]\nid='hill'\n[node.terrain]\nheightmap='hill.png'\n")
            .unwrap();
        std::fs::write(
            dir.join("main.luau"),
            r#"
            function start()
                local owner = scene.load("hill.scene")[1]
                assert(#owner:children() == 0)
                local text = scene.snapshot()
                hill = scene.restore(text)[1]
                assert(not owner:exists() and #hill:children() == 0 and scene.snapshot() == text)
            end
        "#,
        )
        .unwrap();
        let mut game = crate::ScriptGame::new(dir.join("main.luau"));
        let mut world = World::new();
        game.start(&mut world);
        assert!(game.error().is_none(), "{:?}", game.error());
        assert_eq!(world.terrains.len(), 1);
        assert_eq!(world.terrains.iter().next().unwrap().1.height(0.0, 0.0), 16.0);
        game.run(&mut world, |lua| {
            lua.load(
                r#"
            local other = terrain.create({
                height = "hill.png", resolution = 2, max_height = 8,
                layers = {{texture = Texture.solid("green")}}
            })
            assert(hill:destroy())
            assert(other:height(0, 0) == 8)
        "#,
            )
            .exec()
        });
        assert!(game.error().is_none(), "{:?}", game.error());
        assert_eq!(world.terrains.len(), 1);
        assert_eq!(world.terrains.iter().next().unwrap().1.max_height(), 8.0);
        for file in ["main.luau", "hill.scene", "hill.png"] {
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn simulation_checkpoint_restores_scene_terrain_before_the_first_luau_raycast() {
        use spark_core::{ImageData, NodeId, Snapshot, SnapshotRing, Vec3};

        let dir = std::env::temp_dir().join(format!("spark-script-checkpoint-terrain-{}", std::process::id()));
        let path = dir.join("ridge.spk");
        let map = dir.join("ridge.png");
        ImageData::new(33, 2, [5, 0, 0, 255].repeat(66)).save_png(&map).unwrap();
        std::fs::write(
            dir.join("ridge.scene"),
            r#"[scene]
format_version = 2
[[node]]
id = "frame"
[node.transform]
position = [100, 4, -2]
[[node]]
id = "ridge"
parent = "frame"
[node.terrain]
width = 32
depth = 32
height_scale = 255
chunk_size = 16
heightmap = "ridge.png"
[[node]]
id = "tree"
parent = "ridge"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.luau"),
            r#"
            function start()
                local frame = scene.load("ridge.scene")[1]
                ridge = frame:children()[1]
                tree = ridge:children()[1]
                runtime = terrain.create({
                    resolution = 3, size = vec3(4, 0, 4), max_height = 8,
                    layers = {{texture = Texture.solid("green")}}
                })
            end
            function verify()
                -- This must be the first physics query, with no intervening frame or step.
                local from, down = vec3(100.25, 30, -1.875), vec3(0, -1, 0)
                local hit = assert(raycast(from, down, 40))
                assert(hit.object == ridge and math.abs(hit.point.y - 12) < 0.001)
                assert(not raycast(from, down, 40, {ignore = ridge}))
                local visible = assert(pick(from, down, 40))
                assert(visible.object == ridge and math.abs(visible.point.y - 12) < 0.001)
                assert(#ridge:children() == 1 and ridge:children()[1] == tree)
                -- The live script terrain was edited AFTER capture: it must neither rewind
                -- nor keep a handle with missing helpers.
                assert(runtime:height(0, 0) == 3)
                local other = assert(raycast(vec3(0, 10, 0), down, 20))
                assert(math.abs(other.point.y - 3) < 0.001)
            end
            "#,
        )
        .unwrap();
        let mut world = World::new();
        spark_physics::install(&mut world);
        let mut game = crate::ScriptGame::new(dir.join("main.luau"));
        game.start(&mut world);
        assert!(game.error().is_none(), "{:?}", game.error());
        let node = NodeId::new("ridge").unwrap();
        let owner = world.find_node(&node).unwrap();
        let id = world.terrain_for_object(owner).unwrap();
        // One raised vertex: the rendered diagonal gives 3 m at the ray, plus 5 m from
        // the non-square source and 4 m inherited from the authored parent.
        world.set_terrain_height(id, 0.0, 0.0, 0.5, 4.0).unwrap();
        let mut ring = SnapshotRing::new(1);
        let bytes = ring.capture(&world);
        assert!(bytes > 0);
        assert_eq!(ring.latest().unwrap().save(&path).unwrap(), bytes);
        let slots = (world.assets.mesh_count(), world.assets.texture_count());
        let before = world.terrains.get(id).unwrap().collider_object().unwrap();
        game.run(&mut world, |lua| lua.load("runtime:set_height(0, 0, 0.5, 3)").exec());
        assert!(game.error().is_none(), "{:?}", game.error());
        world.set_terrain_height(id, 0.0, 0.0, 0.5, -4.0).unwrap();
        spark_core::physics::sync(&mut world).unwrap();
        ImageData::new(1, 1, vec![255; 4]).save_png(&map).unwrap();
        let checkpoint = Snapshot::load(&path).unwrap();
        assert_eq!(&checkpoint, ring.latest().unwrap());
        world.restore(&checkpoint).unwrap();
        assert!(!world.scene.contains(before));
        game.run(&mut world, |lua| lua.load("verify()").exec());
        assert!(game.error().is_none(), "{:?}", game.error());

        std::fs::remove_file(&map).unwrap();
        for _ in 0..2 {
            assert!(world.destroy_object(owner));
            let future = world.spawn_empty();
            ring.restore(&mut world, 0).unwrap();
            assert!(!world.scene.contains(future));
            assert_eq!(world.find_node(&node), Some(owner));
            assert_eq!(world.scene[owner].terrain_spec.as_ref().unwrap().heightmap, "ridge.png");
            assert_eq!(world.terrains.len(), 2);
            assert_eq!(world.terrains.get(world.terrain_for_object(owner).unwrap()).unwrap().chunk_objects().count(), 4);
            assert_eq!((world.assets.mesh_count(), world.assets.texture_count()), slots);
            game.run(&mut world, |lua| lua.load("verify()").exec());
            assert!(game.error().is_none(), "{:?}", game.error());
        }

        // A fresh receiver needs neither the image nor the original World or Luau state.
        let mut fresh = World::new();
        spark_physics::install(&mut fresh);
        fresh.restore(&checkpoint).unwrap();
        assert_eq!(fresh.terrains.len(), 1);
        spark_core::physics::sync(&mut fresh).unwrap();
        let hit = fresh.physics().raycast(Vec3::new(100.25, 30.0, -1.875), -Vec3::Y, 40.0, None).unwrap();
        assert_eq!(hit.object, owner);
        assert!((hit.point.y - 12.0).abs() < 1e-3);
        for file in ["main.luau", "ridge.scene", "ridge.spk"] {
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn rejected_nested_prefab_versions_do_not_leak_into_scene_calls() {
        struct Folder(PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Folder(std::env::temp_dir().join(format!("spark-script-prefab-versions-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let write = |path: &str, text: &str| std::fs::write(dir.0.join(path), text).unwrap();
        const PART: &str =
            "[prefab]\nformat_version = 2\n[[node]]\nid = 'root'\n[[node]]\nid = 'part'\nparent = 'root'\nname = 'Inherited'\n";
        write("part.prefab", PART);
        write(
            "outer.prefab",
            "[prefab]\nformat_version = 2\n[[node]]\nid = 'root'\n[[node]]\nid = 'inner'\nparent = 'root'\nprefab = 'part.prefab'\n",
        );
        write(
            "level.scene",
            "[scene]\nformat_version = 2\n[[node]]\nid = 'one'\nprefab = 'outer.prefab'\n[node.overrides]\n'inner/part/node.name' = 'Local override'\n",
        );
        write("main.luau", "function start() scene.load('level.scene') end");
        let mut game = crate::ScriptGame::new(dir.0.join("main.luau"));
        let mut world = World::new();
        game.start(&mut world);
        game.run(&mut world, |lua| lua.load("before = scene.snapshot(); old = assert(find('Local override'))").exec());
        let id = world.scene.find("Local override").and_then(|o| world.node_id_of(o)).unwrap().clone();
        let handle = world.find_node(&id).unwrap();

        write("part.prefab", &PART.replace("'part'", "'rejected-node'"));
        game.run(&mut world, reload_prefabs);
        assert_eq!(world.find_node(&id), Some(handle));
        game.run(&mut world, |lua| {
            lua.load(
                r#"
            assert(scene.snapshot() == before, 'the snapshot must use the accepted baseline')
            assert(#scene.save('saved.scene') == 0)
            local fresh = spawn('outer.prefab')
            assert(fresh:children()[1]:children()[1].name == 'Inherited')
            local loaded = scene.load('level.scene')[1]
            assert(loaded:children()[1]:children()[1].name == 'Local override')
        "#,
            )
            .exec()
        });
        assert!(game.error().is_none(), "{:?}", game.error());
        let saved = std::fs::read_to_string(dir.0.join("saved.scene")).unwrap();
        assert!(saved.contains("inner/part/node.name") && !saved.contains("rejected-node"), "{saved}");

        write("part.prefab", &format!("{PART}\n[node.transform]\nposition = [0, 4, 0]\n"));
        game.run(&mut world, reload_prefabs);
        let next = world.find_node(&id).expect("persistent ID");
        assert_ne!(handle, next);
        assert!(!world.scene.contains(handle));
        assert_eq!(world.scene[next].name, "Local override");
        assert_eq!(world.scene[next].transform.position.y, 4.0);
        game.run(&mut world, |lua| {
            lua.load(
                r#"
            assert(not pcall(function() return old.name end), 'stale handles must be rejected')
            assert(find('Local override').position.y == 4)
            local reloaded = scene.restore(before)[1]
            assert(reloaded:children()[1]:children()[1].position.y == 4)
        "#,
            )
            .exec()
        });
        assert!(game.error().is_none(), "{:?}", game.error());
    }
}

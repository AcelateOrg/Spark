//! The API registry (`docs/spark.d.luau`, parsed by `spark-api`) and the running engine must describe the same API.
//!
//! The test builds a Luau script from the registry, runs it in a real game VM and fails with the full list of
//! differences: functions that are documented but missing, and globals / table members that exist but are not documented.

pub(crate) mod common {

    use std::path::Path;

    use serde_json::{Value, json};

    /// Bind-pose joint positions (model space) of the test rig; the order is the order of the skin's joints.
    /// root, foot.L, spine, head, hand.R
    const JOINTS: [(&str, [f32; 3]); 5] = [
        ("root", [0.0, 0.0, 0.0]),
        ("foot.L", [0.2, 0.0, 0.0]),
        ("spine", [0.0, 1.0, 0.0]),
        ("head", [0.0, 2.1, 0.0]),
        ("hand.R", [-0.4, 1.8, 0.0]),
    ];
    /// Parent of each joint (index into JOINTS).
    const PARENT: [Option<usize>; 5] = [None, Some(0), Some(0), Some(2), Some(2)];

    #[derive(Default)]
    struct Builder {
        bin: Vec<u8>,
        views: Vec<Value>,
        accessors: Vec<Value>,
    }

    impl Builder {
        fn add(&mut self, bytes: &[u8], component: u32, kind: &str, count: usize, bounds: Option<(Vec<f32>, Vec<f32>)>) -> usize {
            while !self.bin.len().is_multiple_of(4) {
                self.bin.push(0);
            }
            self.views.push(json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len() }));
            self.bin.extend_from_slice(bytes);
            let mut a = json!({ "bufferView": self.views.len() - 1, "componentType": component, "count": count, "type": kind });
            if let Some((min, max)) = bounds {
                a["min"] = json!(min);
                a["max"] = json!(max);
            }
            self.accessors.push(a);
            self.accessors.len() - 1
        }

        fn floats(&mut self, v: &[f32], kind: &str, count: usize, bounds: Option<(Vec<f32>, Vec<f32>)>) -> usize {
            let bytes: Vec<u8> = v.iter().flat_map(|f| f.to_le_bytes()).collect();
            self.add(&bytes, 5126, kind, count, bounds)
        }
    }

    /// Axis-aligned box as 24 vertices (flat normals), skinned 100% to `joint`.
    fn push_box(min: [f32; 3], max: [f32; 3], joint: u16, pos: &mut Vec<f32>, nrm: &mut Vec<f32>, jnt: &mut Vec<u16>, idx: &mut Vec<u16>) {
        // (normal, four corners counter-clockwise seen from outside)
        let (x0, y0, z0, x1, y1, z1) = (min[0], min[1], min[2], max[0], max[1], max[2]);
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            ([0.0, 0.0, 1.0], [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]]),
            ([0.0, 0.0, -1.0], [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]]),
            ([1.0, 0.0, 0.0], [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]]),
            ([-1.0, 0.0, 0.0], [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]]),
            ([0.0, 1.0, 0.0], [[x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0]]),
            ([0.0, -1.0, 0.0], [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]]),
        ];
        for (n, corners) in faces {
            let base = (pos.len() / 3) as u16;
            for c in corners {
                pos.extend_from_slice(&c);
                nrm.extend_from_slice(&n);
                jnt.extend_from_slice(&[joint, 0, 0, 0]);
            }
            idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    fn quat_x(angle: f32) -> [f32; 4] {
        [(angle / 2.0).sin(), 0.0, 0.0, (angle / 2.0).cos()]
    }

    /// Writes a small skinned humanoid as a binary glTF (GLB): one skinned mesh node `body` (torso, head, right arm, left
    /// foot as boxes), five joints (`root`, `foot.L`, `spine`, `head`, `hand.R`), inverse bind matrices and three clips:
    /// `idle` (2 s, the spine bobs), `walk` (1.2 s, the left foot swings), `reach` (1 s, the right hand moves 1 unit forward, -Z).
    /// The model is about 2.4 units tall; the head joint sits at y = 2.1.
    pub(crate) fn write_test_rig(path: &Path) {
        let mut b = Builder::default();
        let (mut pos, mut nrm, mut jnt, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        push_box([-0.3, 0.9, -0.15], [0.3, 1.9, 0.15], 2, &mut pos, &mut nrm, &mut jnt, &mut idx); // torso -> spine
        push_box([-0.2, 1.9, -0.2], [0.2, 2.4, 0.2], 3, &mut pos, &mut nrm, &mut jnt, &mut idx); // head
        push_box([-0.7, 1.6, -0.1], [-0.3, 1.9, 0.1], 4, &mut pos, &mut nrm, &mut jnt, &mut idx); // right arm -> hand.R
        push_box([0.1, 0.0, -0.1], [0.3, 0.9, 0.1], 1, &mut pos, &mut nrm, &mut jnt, &mut idx); // left leg -> foot.L
        let count = pos.len() / 3;
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in pos.as_chunks::<3>().0 {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let a_pos = b.floats(&pos, "VEC3", count, Some((lo.to_vec(), hi.to_vec())));
        let a_nrm = b.floats(&nrm, "VEC3", count, None);
        let jbytes: Vec<u8> = jnt.iter().flat_map(|j| j.to_le_bytes()).collect();
        let a_jnt = b.add(&jbytes, 5123, "VEC4", count, None);
        let weights: Vec<f32> = (0..count).flat_map(|_| [1.0, 0.0, 0.0, 0.0]).collect();
        let a_wgt = b.floats(&weights, "VEC4", count, None);
        let ibytes: Vec<u8> = idx.iter().flat_map(|i| i.to_le_bytes()).collect();
        let a_idx = b.add(&ibytes, 5123, "SCALAR", idx.len(), None);
        let ibm: Vec<f32> = JOINTS
            .iter()
            .flat_map(|(_, p)| {
                // inverse of a translation, column-major
                [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -p[0], -p[1], -p[2], 1.0]
            })
            .collect();
        let a_ibm = b.floats(&ibm, "MAT4", JOINTS.len(), None);

        // Nodes 0..5 are the joints, node 5 is the skinned mesh holder.
        let mut nodes: Vec<Value> = Vec::new();
        for (i, (name, p)) in JOINTS.iter().enumerate() {
            let local = match PARENT[i] {
                Some(par) => [p[0] - JOINTS[par].1[0], p[1] - JOINTS[par].1[1], p[2] - JOINTS[par].1[2]],
                None => *p,
            };
            let children: Vec<usize> = (0..JOINTS.len()).filter(|&c| PARENT[c] == Some(i)).collect();
            let mut n = json!({ "name": name, "translation": local });
            if !children.is_empty() {
                n["children"] = json!(children);
            }
            nodes.push(n);
        }
        nodes.push(json!({ "name": "body", "mesh": 0, "skin": 0 }));

        // Animations: (name, [(node, path, times, values)]).
        type Chan = (usize, &'static str, Vec<f32>, Vec<f32>);
        let clips: Vec<(&str, Vec<Chan>)> = vec![
            ("idle", vec![(2, "translation", vec![0.0, 1.0, 2.0], vec![0.0, 1.0, 0.0, 0.0, 1.02, 0.0, 0.0, 1.0, 0.0])]),
            (
                "walk",
                vec![
                    (1, "rotation", vec![0.0, 0.3, 0.6, 0.9, 1.2], [0.0, 0.5, 0.0, -0.5, 0.0].iter().flat_map(|a| quat_x(*a)).collect()),
                    (2, "translation", vec![0.0, 0.6, 1.2], vec![0.0, 1.0, 0.0, 0.0, 1.05, 0.0, 0.0, 1.0, 0.0]),
                ],
            ),
            ("reach", vec![(4, "translation", vec![0.0, 1.0], vec![-0.4, 0.8, 0.0, -0.4, 0.8, -1.0])]),
        ];
        let mut animations = Vec::new();
        for (name, chans) in &clips {
            // Sampler / channel indices are local to the animation.
            let (mut samplers, mut channels) = (Vec::new(), Vec::new());
            for (node, path, times, values) in chans {
                let kind = if *path == "rotation" { "VEC4" } else { "VEC3" };
                let n = times.len();
                let input = b.floats(times, "SCALAR", n, Some((vec![times[0]], vec![*times.last().unwrap()])));
                let output = b.floats(values, kind, n, None);
                channels.push(json!({ "sampler": samplers.len(), "target": { "node": node, "path": path } }));
                samplers.push(json!({ "input": input, "output": output, "interpolation": "LINEAR" }));
            }
            animations.push(json!({ "name": name, "samplers": samplers, "channels": channels }));
        }
        let doc = json!({
            "asset": { "version": "2.0", "generator": "Spark test rig (self-made, CC0-1.0)" },
            "scene": 0,
            "scenes": [{ "nodes": [0, 5] }],
            "nodes": nodes,
            "meshes": [{ "name": "body", "primitives": [{
                "attributes": { "POSITION": a_pos, "NORMAL": a_nrm, "JOINTS_0": a_jnt, "WEIGHTS_0": a_wgt },
                "indices": a_idx,
                "material": 0,
            }] }],
            "materials": [{ "pbrMetallicRoughness": { "baseColorFactor": [0.8, 0.8, 0.8, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.8 } }],
            "skins": [{ "joints": [0, 1, 2, 3, 4], "inverseBindMatrices": a_ibm, "skeleton": 0 }],
            "animations": animations,
            "buffers": [{ "byteLength": b.bin.len() }],
            "bufferViews": b.views,
            "accessors": b.accessors,
        });

        let mut json_bytes = serde_json::to_vec(&doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut bin = b.bin;
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json_bytes);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, out).unwrap();
    }
}

use std::fmt::Write;
use std::path::Path;

use crate::ScriptGame;
use spark_api::{Api, Member};
use spark_core::{Game, World, run_frame};

/// Luau's own globals (not part of Spark's API).
const STDLIB: &[&str] = &[
    "_G",
    "_VERSION",
    "assert",
    "bit32",
    "buffer",
    "collectgarbage",
    "coroutine",
    "error",
    "gcinfo",
    "getfenv",
    "getmetatable",
    "ipairs",
    "loadstring",
    "math",
    "newproxy",
    "next",
    "os",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "require",
    "select",
    "setfenv",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "typeof",
    "unpack",
    "utf8",
    "vector",
    "xpcall",
    // added by the mlua Luau build, not by Spark
    "integer",
];

/// Tables that exist only in some contexts.
const SKIP_TABLES: &[&str] = &["test"];

/// How to get one instance of each class (empty = the class cannot be created without external files / audio).
fn instance(class: &str) -> Option<&'static str> {
    Some(match class {
        "Color" => "Color.rgb(1, 0, 0)",
        "Mesh" => "Mesh.cube()",
        "Texture" => "Texture.solid(\"red\")",
        "Tilemap" => "Tilemap.new({ texture = Texture.solid(\"white\"), tile = 1, columns = 1, data = {0} })",
        "Video" => "Video.load(\"assets/clip.spv\")",
        "Material" => "Material.pbr(\"red\", 0.1, 0.5)",
        "Model" => "Model.load(\"assets/rig.glb\")",
        "Timer" => "after(100, function() end)",
        "Task" => "task(function() wait(100) end)",
        "Listener" => "on(\"drift_check\", function() end)",
        "Object" => "spawn(Mesh.cube(), \"red\")",
        "Camera" => "camera",
        "ReflectionProbe" => "reflection_probe({ position = vec3(0, 0, 0) })",
        "Vehicle" => {
            "(function() local o = spawn(Mesh.cube()) o:add_body() return vehicle.attach(o, { wheels = { { position = vec3(0.8, 0, -1.4) } } }) end)()"
        }
        "Cloth" => "(function() local o = spawn(Mesh.plane(1, 1)) return cloth.attach(o, { pin = \"top\" }) end)()",
        "Character" => {
            "(function() local o = spawn(Mesh.cube()) o:add_body({ type = \"kinematic\", shape = \"capsule\", radius = 0.35, height = 1.8 }) return physics.character(o) end)()"
        }
        "Water" => "physics.water({ min = vec3(-4, -2, -4), max = vec3(4, 2, 4), level = 0 })",
        "Terrain" => {
            "(function() return terrain.create({ size = vec3(8, 0, 8), resolution = 9, max_height = 5, layers = { { texture = Texture.solid(\"green\") } } }) end)()"
        }
        "Trail" => "(function() local o = spawn(Mesh.cube()) return o:trail({}) end)()",
        "Line" => "line.create({ vec3(0, 0, 0), vec3(1, 0, 0) })",
        "Spline" => "Spline.new({ vec3(0, 0, 0), vec3(1, 0, 0) })",
        "PathFollow" => {
            "(function() local o = spawn(Mesh.cube()) return path.follow(o, Spline.new({ vec3(0, 0, 0), vec3(1, 0, 0) })) end)()"
        }
        _ => return None,
    })
}

fn lua_str(s: &str) -> String {
    format!("{s:?}")
}

/// A real `.spv` clip, so `Video.load` in the drift script opens a file instead of failing on a missing asset.
fn write_test_clip(path: &Path) {
    let mut encoder = spark_video::Encoder::new(8, 8, 10, 1).expect("a clip");
    encoder.add_frame(&[40, 90, 200, 255].repeat(64)).expect("a frame");
    std::fs::write(path, encoder.finish().expect("a clip")).expect("write the clip");
}

fn script(api: &Api, only_test_table: bool) -> String {
    let mut s = String::from("local problems = {}\nlocal function bad(m) problems[#problems + 1] = m end\n");
    s.push_str("local function get(t, k) local ok, v = pcall(function() return t[k] end) return ok, v end\n");
    // known stdlib + registry globals
    let _ = write!(s, "local known = {{");
    for n in STDLIB {
        let _ = write!(s, "[{}] = true, ", lua_str(n));
    }
    for n in api.global_names() {
        let _ = write!(s, "[{}] = true, ", lua_str(n));
    }
    if only_test_table {
        s.push_str("[\"start\"] = true, "); // the game's own start() is visible to the test
    }
    s.push_str("}\nfor k in pairs(_G) do if not known[k] then bad('global `' .. tostring(k) .. '` exists but is not in docs/spark.d.luau') end end\n");

    for f in api.functions.iter().filter(|_| !only_test_table) {
        let _ = writeln!(
            s,
            "if type(_G[{n}]) ~= 'function' then bad('global function `{raw}` is documented but missing') end",
            n = lua_str(&f.name),
            raw = f.name
        );
    }
    for v in api.values.iter().filter(|_| !only_test_table) {
        let _ = writeln!(
            s,
            "if _G[{n}] == nil then bad('global value `{raw}` is documented but missing') end",
            n = lua_str(&v.name),
            raw = v.name
        );
    }
    for ns in api.namespaces.iter().filter(|n| if only_test_table { n.name == "test" } else { !SKIP_TABLES.contains(&n.name.as_str()) }) {
        let n = &ns.name;
        let _ = writeln!(s, "do local t = _G[{q}] if t == nil then bad('table `{n}` is documented but missing') else", q = lua_str(n));
        let mut names = String::new();
        for m in &ns.members {
            let _ = write!(names, "[{}] = true, ", lua_str(m.name()));
            match m {
                Member::Function(f) => {
                    let _ = writeln!(
                        s,
                        "do local ok, v = get(t, {q}) if not ok or type(v) ~= 'function' then bad('`{n}.{raw}` is documented as a function but is ' .. (ok and type(v) or 'unreadable')) end end",
                        q = lua_str(&f.name),
                        raw = f.name
                    );
                }
                Member::Field(f) => {
                    if !f.optional() {
                        let _ = writeln!(
                            s,
                            "do local ok, v = get(t, {q}) if not ok or v == nil then bad('`{n}.{raw}` is documented but missing') end end",
                            q = lua_str(&f.name),
                            raw = f.name
                        );
                    }
                }
            }
        }
        // Reverse direction only for plain tables (userdata namespaces cannot be enumerated).
        let _ = writeln!(
            s,
            "if type(t) == 'table' then local doc = {{{names}}} for k in pairs(t) do if not doc[k] then bad('`{n}.' .. tostring(k) .. '` exists but is not documented') end end end end end"
        );
    }
    for c in api.classes.iter().filter(|_| !only_test_table) {
        let Some(make) = instance(&c.name) else {
            let _ = writeln!(s, "-- class {} has no instance in this test", c.name);
            continue;
        };
        let _ = writeln!(
            s,
            "do local ok, inst = pcall(function() return {make} end) if not ok or inst == nil then bad('could not create a {} for the drift check: ' .. tostring(inst)) else",
            c.name
        );
        for m in &c.methods {
            let _ = writeln!(
                s,
                "do local ok, v = get(inst, {q}) if not ok or type(v) ~= 'function' then bad('`{c}:{raw}` is documented but is ' .. (ok and type(v) or tostring(v))) end end",
                q = lua_str(&m.name),
                c = c.name,
                raw = m.name
            );
        }
        for f in c.fields.iter().filter(|f| f.name != "[string]") {
            let _ = writeln!(
                s,
                "do local ok, v = get(inst, {q}) if not ok then bad('`{c}.{raw}` is documented but reading it fails: ' .. tostring(v)) end end",
                q = lua_str(&f.name),
                c = c.name,
                raw = f.name
            );
        }
        s.push_str("end end\n");
    }
    s.push_str("function start()\n  if #problems > 0 then table.sort(problems) error('API drift (' .. #problems .. '):\\n  ' .. table.concat(problems, '\\n  ')) end\n  quit()\nend\n");
    s
}

#[test]
fn registry_matches_the_running_engine() {
    let api = spark_api::api();
    let dir = std::env::temp_dir().join(format!("spark-api-drift-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    common::write_test_rig(&dir.join("assets/rig.glb"));
    write_test_clip(&dir.join("assets/clip.spv"));
    let main = dir.join("main.luau");
    std::fs::write(&main, script(&api, false)).unwrap();

    let mut game = ScriptGame::new(main.clone()).hot_reload(false);
    let mut world = World::new();
    world.physics_mut().set_backend(Box::new(spark_physics::RapierBackend::new()));
    game.start(&mut world);
    for _ in 0..5 {
        if world.quit_requested() || game.error().is_some() {
            break;
        }
        run_frame(&mut game, &mut world, 1.0 / 60.0);
    }
    let err = game.error().map(str::to_string);
    let quit = world.quit_requested();
    let _ = std::fs::remove_dir_all(&dir);
    if let Some(e) = err {
        panic!(
            "{e}\n\nFix docs/spark.d.luau (and docs/SPARK_API.md) or the engine so they agree, then run `SPARK_BLESS=1 cargo test -p spark-api`."
        );
    }
    assert!(quit, "the drift script did not finish");
}

#[test]
fn test_table_matches_the_registry() {
    use crate::TaskStatus;
    let api = spark_api::api();
    let dir = std::env::temp_dir().join(format!("spark-api-drift-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    write_test_clip(&dir.join("assets/clip.spv"));
    std::fs::write(dir.join("main.luau"), "function start() end").unwrap();
    // The test script is the drift script with the body in start replaced by a plain run.
    let body = script(&api, true).replace("function start()", "local function run()") + "\nrun()\n";
    let test = dir.join("drift.luau");
    std::fs::write(&test, body).unwrap();
    let mut game = ScriptGame::new(dir.join("main.luau")).hot_reload(false).test(test, "tests/drift.luau");
    let mut world = World::new();
    game.start(&mut world);
    for _ in 0..30 {
        run_frame(&mut game, &mut world, 1.0 / 60.0);
        if game.error().is_some() || matches!(game.test_status(), Some(TaskStatus::Done | TaskStatus::Failed)) {
            break;
        }
    }
    let err = game.error().map(str::to_string);
    let status = game.test_status();
    let _ = std::fs::remove_dir_all(&dir);
    if let Some(e) = err {
        panic!("{e}");
    }
    assert!(matches!(status, Some(TaskStatus::Done)), "test script did not finish: {status:?}");
}

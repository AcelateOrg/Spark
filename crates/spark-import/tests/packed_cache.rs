//! Mounts last for the life of a process. Keep this regression in its own test binary.
#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;
use std::{env, fs};

use spark_import::{model_import, texture_import};
use spark_types::{ImageData, vfs};

// A triangle with UVs, no authored tangent. Offline import bakes one; a raw load leaves it empty.
const TRIANGLE: &[u8] = br#"{
    "asset":{"version":"2.0"},
    "buffers":[{"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAIA/","byteLength":60}],
    "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24}],
    "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                 {"bufferView":1,"componentType":5126,"count":3,"type":"VEC2"}],
    "meshes":[{"primitives":[{"attributes":{"POSITION":0,"TEXCOORD_0":1}}]}],
    "nodes":[{"mesh":0}],"scene":0,"scenes":[{"nodes":[0]}]
}"#;

fn check(root: &Path, name: &str, cached: bool) {
    let png = root.join(format!("{name}.png"));
    let (image, mips) = texture_import::load(root, &png, &vfs::read(&png).unwrap()).unwrap();
    assert_eq!(image.pixel(0, 0), [30, 80, 120, 255]);
    let path = root.join(format!("{name}.gltf"));
    let source = vfs::read(&path).unwrap();
    let model = model_import::load(root, path, None, &source, &|| false).unwrap();
    let baked = model.meshes[0].0.vertices[0].tangent[3] != 0.0;
    assert_eq!((mips.is_some(), baked), (cached, cached), "{}: {name}", root.display());
}

#[test]
fn packed_sources_use_only_their_own_imports() {
    let dir = env::temp_dir().join(format!("spark-import-layers-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let game = dir.join("game");
    let host = dir.join("host");
    let texture = |red| {
        let image = ImageData::new(4, 4, [red, 80, 120, 255].repeat(16));
        let png = image.encode_png().unwrap();
        let cache = texture_import::compile(&png, image, texture_import::Format::None, None);
        (png, cache)
    };
    let (png, mips) = texture(30);
    let bake = |bytes: &[u8]| model_import::compile(Path::new("triangle.gltf"), bytes, None).unwrap();
    let baked = bake(TRIANGLE);
    let mut pack = vfs::PackWriter::new();
    for name in ["missing", "stale", "included"] {
        pack.add(&format!("{name}.png"), &png).unwrap();
        pack.add(&format!("{name}.gltf"), TRIANGLE).unwrap();
    }
    pack.add("included.bin", b"packed").unwrap();
    pack.add("spark-import/included.png.sptex", &mips).unwrap();
    pack.add("spark-import/included.gltf.spmdl", &baked).unwrap();
    pack.add("spark-import/stale.png.sptex", &texture(50).1).unwrap();
    pack.add("spark-import/stale.gltf.spmdl", &bake(&[TRIANGLE, b"\n"].concat())).unwrap();

    // Valid caches of the same files from another build, next to the game and in the host's cwd.
    // The loose mod and its own imports must continue to work under a mounted game.
    for root in [&game, &host] {
        let cache = root.join("spark-import");
        fs::create_dir_all(&cache).unwrap();
        fs::write(root.join("mod.png"), &png).unwrap();
        fs::write(root.join("mod.gltf"), TRIANGLE).unwrap();
        fs::write(root.join("loose.bin"), b"loose").unwrap();
        for name in ["missing", "stale", "mod"] {
            fs::write(cache.join(format!("{name}.png.sptex")), &mips).unwrap();
            fs::write(cache.join(format!("{name}.gltf.spmdl")), &baked).unwrap();
        }
    }
    let file = game.join("game.pack");
    fs::write(&file, pack.finish(b"player")).unwrap();
    vfs::mount(&game, vfs::Pack::open(&file).unwrap().unwrap());
    let cwd = env::current_dir().unwrap();
    env::set_current_dir(&host).unwrap();
    for root in [game.as_path(), Path::new("")] {
        check(root, "mod", true);
        check(root, "included", true);
        check(root, "stale", false);
        check(root, "missing", false);
        let packed = root.join("included.gltf");
        let loose = root.join("mod.gltf");
        assert_eq!(vfs::read_companion(&packed, "included.bin").unwrap(), b"packed");
        assert_eq!(vfs::read_companion(&loose, "loose.bin").unwrap(), b"loose");
        assert!(vfs::read_companion(&packed, "loose.bin").is_err());
        assert!(vfs::read_companion(&loose, "included.bin").is_err());
    }
    env::set_current_dir(cwd).unwrap();
    let _ = fs::remove_dir_all(dir);
}

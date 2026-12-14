//! Mixed sources: a dense normalized base, sparse updates from another view,
//! and a float channel with a zero base and inline indices.
use super::*;
use gltf::json::{
    Value,
    deserialize::{from_slice, from_str},
    serialize::to_vec,
};
use std::fs;

fn mixed() -> (Value, Vec<u8>, Vec<u8>) {
    let glb = gltf::Glb::from_slice(include_bytes!("../../../../tests/fixtures/games/graphics/material-import/assets/velvet.glb")).unwrap();
    let mut doc: Value = from_slice(&glb.json).unwrap();
    let mesh = glb.bin.unwrap().into_owned();
    let count = doc["accessors"][3]["count"].as_u64().unwrap() as usize;
    let mut uv = Vec::new();
    for x in [0.25f32, 0.75, 0.5, -0.5] {
        uv.extend(x.to_le_bytes());
    }
    uv.extend([1, 0, 0, 0, 0, 128, 255, 255]);
    for _ in 0..count {
        uv.extend([5, 0, 8, 0]);
    }
    doc["buffers"][0]["uri"] = "mesh.bin".into();
    for name in ["maps/channel%20data.bin", "maps/%63hannel%20data.bin"] {
        let mut buffer = Value::Null;
        buffer["uri"] = name.into();
        buffer["byteLength"] = uv.len().into();
        doc["buffers"].as_array_mut().unwrap().push(buffer);
    }
    doc["buffers"].as_array_mut().unwrap().push(from_str(r#"{"uri":"data:application/octet-stream;base64,AAI=","byteLength":2}"#).unwrap());
    for view in [
        r#"{"buffer":3,"byteLength":2}"#,
        r#"{"buffer":1,"byteLength":16}"#,
        r#"{"buffer":2,"byteOffset":16,"byteLength":2}"#,
        r#"{"buffer":2,"byteOffset":20,"byteLength":4}"#,
        r#"{"buffer":2,"byteOffset":24,"byteStride":4}"#,
    ] {
        doc["bufferViews"].as_array_mut().unwrap().push(from_str(view).unwrap());
    }
    doc["bufferViews"][8]["byteLength"] = (4 * count).into();
    for data in [
        r#"{"type":"VEC2","componentType":5126,"sparse":{"count":2,"indices":{"bufferView":4,"componentType":5121},"values":{"bufferView":5}}}"#,
        r#"{"type":"VEC2","componentType":5123,"normalized":true,"bufferView":8,"sparse":{"count":1,"indices":{"bufferView":6,"componentType":5123},"values":{"bufferView":7}}}"#,
    ] {
        let mut accessor: Value = from_str(data).unwrap();
        accessor["count"] = count.into();
        doc["accessors"].as_array_mut().unwrap().push(accessor);
    }
    let attr = &mut doc["meshes"][1]["primitives"][0]["attributes"];
    attr["TEXCOORD_1"] = 4.into();
    attr["TEXCOORD_2"] = 5.into();
    let sheen = &mut doc["materials"][1]["extensions"]["KHR_materials_sheen"];
    sheen["sheenColorTexture"]["texCoord"] = 1.into();
    sheen["sheenRoughnessTexture"]["texCoord"] = 2.into();
    (doc, mesh, uv)
}

#[test]
fn sparse_channels_share_verified_external_files_and_respect_staging() {
    let (doc, mesh, uv) = mixed();
    let src = to_vec(&doc).unwrap();
    let dir = std::env::temp_dir().join(format!("spark-sheen-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("maps")).unwrap();
    let path = dir.join("cloth.gltf");
    let channel = dir.join("maps/channel data.bin");
    fs::write(dir.join("mesh.bin"), &mesh).unwrap();
    fs::write(&channel, &uv).unwrap();
    let cold = PreparedModelWithStreams::from_bytes(path.clone(), None, &src).unwrap();
    assert!(cold.mesh_sheen_uvs(MeshId(0)).is_none());
    let stream = cold.mesh_sheen_uvs(MeshId(1)).unwrap();
    assert_eq!(stream.len(), doc["accessors"][3]["count"].as_u64().unwrap() as usize);
    assert_eq!(&stream[0][..2], &[0.25, 0.75]);
    assert_eq!(&stream[1][..2], &[0., 0.]);
    assert_eq!(&stream[2][..2], &[0.5, -0.5]);
    assert!((stream[1][2] - 32768.0 / 65535.0).abs() <= f32::EPSILON);
    assert_eq!(stream[1][3], 1.);
    assert!((stream[2][2] - 5.0 / 65535.0).abs() <= f32::EPSILON);
    let cache = compile(&path, &src, None).unwrap();
    assert_eq!(&cache[..8], b"SPKMDL04");
    let warm = decode_with_streams(&path, None, &src, &cache).unwrap();
    assert_eq!(warm.mesh_sheen_uvs(MeshId(1)), Some(stream));
    assert_eq!(encode(warm.prepared(), &src, false).unwrap(), cache);
    let (mut incomplete, _) = warm.into_parts();
    incomplete.model.dependencies.remove("maps/channel data.bin").unwrap();
    assert!(!is_current(&path, &src, &encode(&incomplete, &src, false).unwrap(), false));
    assert!(!is_current_with(&path, &src, &cache, false, |p| (p != channel).then(|| mesh.clone())));
    let mut changed = uv.clone();
    changed[0] ^= 1;
    fs::write(&channel, &changed).unwrap();
    assert!(!is_current(&path, &src, &cache, false));
    let mut seen = BTreeSet::new();
    assert!(is_current_with(&path, &src, &cache, false, |p| {
        assert!(seen.insert(p.to_owned()), "a staged dependency was fetched twice");
        if p == channel {
            Some(uv.clone())
        } else if p == dir.join("mesh.bin") {
            Some(mesh.clone())
        } else {
            None
        }
    }));
    assert_eq!(seen.len(), 2);

    // Non-increasing overrides or truncated values must not silently become zero UVs.
    let reject = |bad: &Value| assert!(compile(&path, &to_vec(bad).unwrap(), None).unwrap_err().contains("TEXCOORD_"));
    for data in ["AAA=", "AgA="] {
        let mut bad = doc.clone();
        bad["buffers"][3]["uri"] = format!("data:application/octet-stream;base64,{data}").into();
        reject(&bad);
    }
    let mut bad = doc.clone();
    bad["bufferViews"][5]["byteLength"] = 15.into();
    reject(&bad);
    changed[16..18].copy_from_slice(&u16::MAX.to_le_bytes());
    fs::write(&channel, changed).unwrap();
    reject(&doc);
    fs::remove_dir_all(dir).unwrap();
}

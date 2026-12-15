//! Test-only maintainer utility, compiled with the OFFICIAL bincode 2.0.1
//! exposed as bincode_legacy (std + serde, no derive). Never ship it with Spark.
//! The live import library checks the resulting legacy bytes before they are saved.
use spark_import::{PreparedModel, model_import};
use std::io::Write;
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = env::args_os().skip(1).map(Into::into).collect();
    if args.len() != 2 {
        return Err("usage: generate_probe_cache SOURCE.glb OUTPUT.spmdl".into());
    }
    let source = fs::read(&args[0])?;
    let fixture_path = PathBuf::from("relocated/rig.glb");
    let prepared = PreparedModel::from_bytes(fixture_path.clone(), None, &source)?;
    let legacy_meshes: Vec<_> = prepared
        .meshes
        .iter()
        .map(|(mesh, bounds)| {
            let vertices: Vec<_> = mesh.vertices.iter().map(|v| (v.position, v.normal, v.uv, v.tangent)).collect();
            ((vertices, &mesh.indices, mesh.shape), bounds)
        })
        .collect();
    let raw =
        bincode_legacy::serde::encode_to_vec((&prepared.model, legacy_meshes, &prepared.textures), bincode_legacy::config::standard())?;
    let mut sha = spark_codecs::sha256::Sha256::new();
    sha.update(&source);
    let mut bytes = b"SPKMDL02".to_vec();
    bytes.extend_from_slice(&sha.finalize());
    bytes.push(0); // No offline LOD.
    bytes.extend(miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6));
    let upgraded = model_import::decode(&fixture_path, None, &source, &bytes).ok_or("current importer rejected legacy cache")?;
    let summary = upgraded.import_info();
    assert_eq!((summary.nodes, summary.clips, summary.base_triangles, upgraded.model.skins.len()), (6, 3, 40, 1));
    assert_eq!(upgraded.meshes, prepared.meshes);
    assert!(upgraded.meshes.iter().flat_map(|(mesh, _)| &mesh.vertices).all(|v| v.color == [1.0; 4]));
    assert!(model_import::is_current(&fixture_path, &source, &bytes, false));
    assert!(!model_import::is_current(&fixture_path, &source, &bytes, true));
    let fresh = model_import::compile(&fixture_path, &source, None)?;
    assert!(model_import::is_current(&fixture_path, &source, &fresh, false));
    fs::OpenOptions::new().create_new(true).write(true).open(&args[1])?.write_all(&bytes)?;
    println!(
        "bincode 2.0.1 legacy payload: {} bytes, {} nodes, {} clips, {} triangles, {} output bytes",
        raw.len(),
        summary.nodes,
        summary.clips,
        summary.base_triangles,
        bytes.len()
    );
    Ok(())
}

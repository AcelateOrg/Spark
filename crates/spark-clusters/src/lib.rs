//! Turns a mesh into virtual geometry: a hierarchy of clusters (`spark_types::virtual_mesh`) and a small ordinary mesh
//! that stands in where clusters cannot be drawn.
//!
//! The work is done by meshoptimizer, a C++ library. A web build has no C++ compiler at hand, so [`AVAILABLE`] is false
//! there and [`build`] says so; meshes prepared by `spark import` bring their clusters and stand-ins along.
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod build;
#[cfg(not(target_arch = "wasm32"))]
mod deviation;
#[cfg(not(target_arch = "wasm32"))]
mod pages;

use spark_types::mesh::MeshData;
use spark_types::virtual_mesh::VirtualMesh;

/// Whether this build of the engine can make clusters.
pub const AVAILABLE: bool = cfg!(not(target_arch = "wasm32"));

/// Meshes below this are drawn whole: their clusters would save nothing.
pub const MIN_TRIANGLES: usize = 1024;

/// Coordinates some meshes have beside their vertices.
#[derive(Clone, Copy, Default)]
pub struct Streams<'a> {
    pub uv2: Option<&'a [[f32; 2]]>,
    pub sheen: Option<&'a [[f32; 4]]>,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Triangles of the stand-in at most.
    pub fallback: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self { fallback: 32 * 1024 }
    }
}

pub struct Built {
    pub mesh: VirtualMesh,
    /// The coarse ordinary mesh.
    pub fallback: MeshData,
    /// The vertex of the original every vertex of the stand-in was: its other streams follow it.
    pub kept: Vec<u32>,
}

/// What the import and the runtime both refuse, with the reason.
pub fn check(mesh: &MeshData) -> Result<(), String> {
    if !AVAILABLE {
        return Err("this build of Spark cannot make virtual geometry; import the model with virtual = true".into());
    }
    if mesh.triangle_count() < MIN_TRIANGLES {
        return Err(format!(
            "a mesh needs at least {MIN_TRIANGLES} triangles for virtual geometry, this one has {}",
            mesh.triangle_count()
        ));
    }
    if !mesh.indices.len().is_multiple_of(3) || mesh.indices.iter().any(|&i| i as usize >= mesh.vertices.len()) {
        return Err("the triangles of the mesh are damaged".into());
    }
    let numbers = bytemuck::cast_slice::<_, f32>(&mesh.vertices);
    if numbers.iter().any(|v| !v.is_finite() || v.abs() > 1e12) {
        return Err("a vertex of the mesh is not a finite number".into());
    }
    if mesh.vertices.iter().any(|v| v.color.iter().any(|c| !(-0.001..=1.001).contains(c))) {
        return Err("virtual geometry stores vertex colors between 0 and 1, and this mesh has brighter ones".into());
    }
    Ok(())
}

/// Builds the clusters. Slow (seconds for millions of triangles) and spread over all cores: call it from a task.
/// `cancel` is asked between the levels.
#[cfg(not(target_arch = "wasm32"))]
pub fn build(mesh: &MeshData, streams: Streams<'_>, options: Options, cancel: &dyn Fn() -> bool) -> Result<Built, String> {
    check(mesh)?;
    build::build(mesh, streams, options, cancel)
}

#[cfg(target_arch = "wasm32")]
pub fn build(mesh: &MeshData, _: Streams<'_>, _: Options, _: &dyn Fn() -> bool) -> Result<Built, String> {
    check(mesh)?;
    Err("this build of Spark cannot make virtual geometry".into())
}

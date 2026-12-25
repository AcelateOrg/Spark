//! Virtual geometry: a mesh as a hierarchy of small clusters, coarse to fine, in pages that are loaded on demand.
//!
//! Clusters are simplified in groups whose outer border is locked, so neighbouring groups may be drawn at different
//! levels without a crack. A group knows the error of its simplified version (`error`): the renderer draws a cluster when
//! the version made *from* its group is too rough and the cluster itself is good enough. Errors and spheres only grow
//! towards the coarse end, so every cluster can decide alone and the choices always fit together
//! (docs/dev/adr/0019-virtual-geometry.md).
//!
//! Everything the GPU reads is made of 16-byte records:
//!
//! - node (3 records): sphere of the errors, sphere of the geometry, `[error, first child, children, group]`; no children
//!   makes it a leaf that stands for one group;
//! - cluster (4 records): sphere of the geometry, sphere of the error, `[error, cone, first vertex, first triangle]`,
//!   `[vertices | triangles << 8 | level << 16, group it was made from, first extra record, 0]`; places count from the
//!   start of the page;
//! - vertex (2 records): position and normal, UV, tangent and color; extra (2 records): second UV set, sheen UVs;
//! - triangle: one word with three 7-bit corners.

use std::path::PathBuf;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{Vec2, Vec3};

use crate::mesh::{Aabb, Vertex};

pub type Record = [u32; 4];

/// Triangles and vertices of one cluster at most: three 7-bit corners in one word.
pub const MAX_TRIANGLES: usize = 128;
pub const MAX_VERTICES: usize = 128;
/// Clusters of one group at most.
pub const MAX_GROUP: usize = 32;
/// Children of one node at most.
pub const FANOUT: usize = 8;
pub const CLUSTER_RECORDS: usize = 4;
/// What a page is filled up to. One group never splits, so a page can be larger.
pub const PAGE_RECORDS: usize = 128 * 1024 / 16;
/// The largest page a file may announce.
pub const MAX_PAGE_RECORDS: usize = MAX_GROUP * (CLUSTER_RECORDS + MAX_VERTICES * 4 + MAX_TRIANGLES / 4);
/// The error of a group without a simplified version: always too rough, but still a finite number for the shaders.
pub const NO_PARENT: f32 = 1e30;
pub const NONE: u32 = u32::MAX;

/// One node of the hierarchy over the groups, as the GPU reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable, serde::Serialize, serde::Deserialize)]
pub struct Node {
    /// Holds the error spheres of everything below.
    pub lod: [f32; 4],
    /// Holds the geometry of everything below.
    pub bounds: [f32; 4],
    /// Largest error below.
    pub error: f32,
    pub first: u32,
    /// 0 = a leaf.
    pub count: u32,
    /// The group of a leaf.
    pub group: u32,
}

/// Clusters that were simplified together. They share a page and lie side by side in it.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Group {
    pub page: u32,
    /// Record of the first cluster in the page.
    pub first: u32,
    pub clusters: u32,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Page {
    pub records: u32,
    /// Where it lies in the file, compressed. Unused for pages in memory.
    pub offset: u64,
    pub stored: u32,
    /// Holds groups without a coarser version: they are always there.
    pub pinned: bool,
    /// Pages with the coarser versions of what is in here. They have to be there first.
    pub parents: Vec<u32>,
}

/// Everything but the clusters themselves. Always in memory.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct VirtualTable {
    pub nodes: Vec<Node>,
    pub root: u32,
    /// Nodes from the root to the deepest leaf.
    pub depth: u32,
    pub groups: Vec<Group>,
    pub pages: Vec<Page>,
    pub bounds: Aabb,
    /// Triangles of the original mesh.
    pub triangles: u64,
    /// Clusters of all levels.
    pub clusters: u32,
    pub levels: u32,
    /// How far the coarse stand-in is from the original at most (m).
    pub stand_in_error: f32,
    /// Vertices have the extra records.
    pub extra: bool,
    /// A vertex color can cut holes.
    pub alpha: bool,
}

#[derive(Clone, Debug)]
pub enum PageSource {
    Memory(Vec<Vec<Record>>),
    File { path: PathBuf, base: u64 },
}

#[derive(Clone, Debug)]
pub struct VirtualMesh {
    pub table: Arc<VirtualTable>,
    pub source: PageSource,
}

impl VirtualMesh {
    /// Reads one page. The only slow call: never on the frame thread for files.
    pub fn page(&self, index: usize) -> Result<Vec<Record>, String> {
        let page = self.table.pages.get(index).ok_or("no such page of clusters")?;
        match &self.source {
            PageSource::Memory(pages) => pages.get(index).cloned().ok_or_else(|| "no such page of clusters".into()),
            PageSource::File { path, base } => {
                let bytes = crate::vfs::read_range(path, base + page.offset, page.stored as usize)?;
                let size = page.records as usize * size_of::<Record>();
                let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bytes, size)
                    .ok()
                    .filter(|raw| raw.len() == size)
                    .ok_or_else(|| format!("'{}' is damaged: run spark import again", path.display()))?;
                let records: Vec<Record> = bytemuck::pod_collect_to_vec(&raw);
                self.table.check_page(index, &records).map_err(|e| format!("'{}': {e}", path.display()))?;
                Ok(records)
            }
        }
    }

    /// Bytes it keeps in main memory.
    pub fn bytes(&self) -> u64 {
        let table = &self.table;
        let pages = match &self.source {
            PageSource::Memory(pages) => pages.iter().map(|p| size_of_val(p.as_slice())).sum(),
            PageSource::File { .. } => 0,
        };
        (size_of_val(table.nodes.as_slice()) + size_of_val(table.groups.as_slice()) + pages) as u64
    }
}

impl VirtualTable {
    /// Whether every place in the table leads somewhere: a file can be damaged, and the GPU does not check.
    pub fn check(&self) -> Result<(), String> {
        let bad = |what: &str| Err(format!("damaged cluster table ({what})"));
        let finite = |v: &[f32]| v.iter().all(|x| x.is_finite());
        if self.root as usize >= self.nodes.len() || self.depth == 0 || self.depth > 32 {
            return bad("root");
        }
        for (i, node) in self.nodes.iter().enumerate() {
            // Children come before their parent, so no walk can go in circles.
            let children = node.first as usize + node.count as usize;
            if node.count as usize > FANOUT
                || (node.count > 0 && children > i)
                || (node.count == 0 && node.group as usize >= self.groups.len())
            {
                return bad("nodes");
            }
            if !finite(&node.lod) || !finite(&node.bounds) || !node.error.is_finite() {
                return bad("spheres");
            }
        }
        for group in &self.groups {
            let Some(page) = self.pages.get(group.page as usize) else { return bad("groups") };
            let end = group.first as usize + group.clusters as usize * CLUSTER_RECORDS;
            if group.clusters as usize > MAX_GROUP || end > page.records as usize {
                return bad("groups");
            }
        }
        for (i, page) in self.pages.iter().enumerate() {
            if page.records as usize > MAX_PAGE_RECORDS {
                return bad("pages");
            }
            // Coarse pages come first.
            if page.parents.iter().any(|&p| p as usize >= i) {
                return bad("order");
            }
        }
        Ok(())
    }

    /// The same for the clusters of a page that came from a file.
    fn check_page(&self, index: usize, records: &[Record]) -> Result<(), String> {
        for group in self.groups.iter().filter(|g| g.page as usize == index) {
            for c in 0..group.clusters as usize {
                let at = group.first as usize + c * CLUSTER_RECORDS;
                let ([_, _, vertices, triangles], [counts, child, extra, _]) = (records[at + 2], records[at + 3]);
                let (v, t) = ((counts & 0xff) as usize, (counts >> 8 & 0xff) as usize);
                let ends =
                    [vertices as usize + v * 2, triangles as usize + t.div_ceil(4), if extra == 0 { 0 } else { extra as usize + v * 2 }];
                if v > MAX_VERTICES
                    || t > MAX_TRIANGLES
                    || (child != NONE && child as usize >= self.groups.len())
                    || ends.iter().any(|&e| e > records.len())
                {
                    return Err("damaged page of clusters".into());
                }
            }
        }
        Ok(())
    }
}

fn snorm16(v: f32) -> u32 {
    u32::from((v.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16)
}

fn octahedral(n: Vec3) -> Vec2 {
    let n = n / (n.x.abs() + n.y.abs() + n.z.abs()).max(1e-20);
    if n.z >= 0.0 {
        return Vec2::new(n.x, n.y);
    }
    let sign = |v: f32| if v >= 0.0 { 1.0 } else { -1.0 };
    Vec2::new((1.0 - n.y.abs()) * sign(n.x), (1.0 - n.x.abs()) * sign(n.y))
}

/// A vertex in two records. The shader half is in crates/spark-render/src/shaders/virtual_fetch.wgsl.
pub fn pack_vertex(v: &Vertex) -> [Record; 2] {
    let normal = octahedral(Vec3::from_array(v.normal).normalize_or(Vec3::Y));
    let [tx, ty, tz, tw] = v.tangent;
    // Zero stands for "no tangent": x is never zero in a real one.
    let tangent = if tw == 0.0 {
        0
    } else {
        let t = octahedral(Vec3::new(tx, ty, tz).normalize_or(Vec3::X)) * 0.5 + 0.5;
        (1 + (t.x * 65534.0).round() as u32) | ((t.y * 32767.0).round() as u32) << 16 | u32::from(tw < 0.0) << 31
    };
    // Square roots spread the 8 bits better over linear colors.
    let [r, g, b, a] = v.color.map(|c| c.clamp(0.0, 1.0));
    let color = u32::from_le_bytes([r.sqrt(), g.sqrt(), b.sqrt(), a].map(|c| (c * 255.0).round() as u8));
    let [x, y, z] = v.position.map(f32::to_bits);
    [[x, y, z, snorm16(normal.x) | snorm16(normal.y) << 16], [v.uv[0].to_bits(), v.uv[1].to_bits(), tangent, color]]
}

/// The vertex of [`pack_vertex`] again, without its tangent.
pub fn unpack_vertex([a, b]: [Record; 2]) -> Vertex {
    let side = |bits: u32| f32::from(bits as u16 as i16) / 32767.0;
    let (x, y) = (side(a[3]), side(a[3] >> 16));
    let z = 1.0 - x.abs() - y.abs();
    let fold = (-z).max(0.0);
    let normal = Vec3::new(x - fold.copysign(x), y - fold.copysign(y), z).normalize_or(Vec3::Y);
    let [r, g, blue, alpha] = b[3].to_le_bytes().map(|c| f32::from(c) / 255.0);
    Vertex {
        position: [a[0], a[1], a[2]].map(f32::from_bits),
        normal: normal.to_array(),
        uv: [b[0], b[1]].map(f32::from_bits),
        color: [r * r, g * g, blue * blue, alpha],
        ..Vertex::zeroed()
    }
}

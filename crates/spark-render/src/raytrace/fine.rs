//! Virtual geometry for rays. They cannot pick clusters while they fly, so every such mesh gets one cut through its levels
//! ([`spark_core::virtual_mesh`]), as fine as its nearest copy needs, read from its pages on another thread. Until it is
//! there, and for far copies, rays meet the stand-in mesh.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use spark_core::Vertex;
use spark_core::virtual_mesh::{CLUSTER_RECORDS, NO_PARENT, Record, VirtualMesh, unpack_vertex};

/// Triangles of one mesh and of all of them.
const MOST_TRIANGLES: usize = 600_000;
const ALL_TRIANGLES: usize = 3_000_000;
/// Triangles of a full cluster, less what is usual to be missing.
const USUAL: usize = 110;
/// Meshes read at once.
const MOST_LOADS: usize = 2;
/// Error in pixels of the nearest copy. Reflections and shadows show less than the picture itself.
const PIXELS: f32 = 1.5;
/// Another cut is only worth it when it is this much finer or coarser.
const FINER: f32 = 0.6;
const COARSER: f32 = 6.0;

/// A cut as an ordinary mesh.
pub(super) struct Cut {
    pub(super) vertices: Vec<Vertex>,
    pub(super) indices: Vec<u32>,
    /// How far it is from the full mesh at most (m, in the space of the mesh).
    pub(super) error: f32,
}

struct Loaded {
    mesh: usize,
    uid: u64,
    cut: Result<Cut, String>,
}

#[derive(Default)]
struct Entry {
    uid: u64,
    /// Error of the cut the rays have now.
    has: Option<(f32, usize)>,
    /// A cut that waits to be taken.
    ready: Option<Cut>,
    loading: bool,
    /// Its pages could not be read.
    failed: bool,
    used: u64,
}

pub(super) struct Fine {
    meshes: HashMap<usize, Entry>,
    sender: Sender<Loaded>,
    receiver: Mutex<Receiver<Loaded>>,
    loading: usize,
}

impl Default for Fine {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Self { meshes: HashMap::new(), sender, receiver: Mutex::new(receiver), loading: 0 }
    }
}

impl Fine {
    /// Asks for a cut of `mesh` where its nearest copy may be `allowed` off (m, in the space of the mesh). With `now` it is
    /// there when this returns.
    pub(super) fn want(&mut self, mesh: usize, uid: u64, source: &Arc<VirtualMesh>, allowed: f32, frame: u64, now: bool) {
        let taken: usize = self.meshes.iter().filter(|(i, _)| **i != mesh).filter_map(|(_, e)| e.has.map(|h| h.1)).sum();
        let entry = self.meshes.entry(mesh).or_default();
        if entry.uid != uid {
            *entry = Entry { uid, ..Entry::default() };
        }
        entry.used = frame;
        if entry.loading || entry.failed || entry.ready.is_some() || !allowed.is_finite() {
            return;
        }
        let room = MOST_TRIANGLES.min(ALL_TRIANGLES.saturating_sub(taken));
        let error = allowed.max(finest(source, room));
        let held = entry.has.map_or(source.table.stand_in_error, |h| h.0);
        let least = source.table.bounds.size().max_element() * 1e-5;
        let coarser = entry.has.is_some() && error > held.max(least) * COARSER;
        if error >= held * FINER && !coarser {
            return;
        }
        if error >= source.table.stand_in_error {
            // The stand-in will do again.
            entry.ready = Some(Cut { vertices: Vec::new(), indices: Vec::new(), error: source.table.stand_in_error });
            return;
        }
        if self.loading >= MOST_LOADS && !now {
            return;
        }
        entry.loading = true;
        self.loading += 1;
        let (sender, source) = (self.sender.clone(), Arc::clone(source));
        let work = move || {
            let cut = read(&source, error, room);
            // The renderer may be gone.
            let _ = sender.send(Loaded { mesh, uid, cut });
        };
        if now {
            work();
        } else {
            spark_core::tasks::spawn(work);
        }
        self.receive();
    }

    /// Takes in what was read. Meshes nobody asked for lately are forgotten.
    pub(super) fn receive(&mut self) {
        while let Some(done) = self.receiver.get_mut().ok().and_then(|r| r.try_recv().ok()) {
            self.loading = self.loading.saturating_sub(1);
            let Some(entry) = self.meshes.get_mut(&done.mesh).filter(|e| e.uid == done.uid) else { continue };
            entry.loading = false;
            match done.cut {
                Ok(cut) => entry.ready = Some(cut),
                Err(e) => {
                    log::error!("virtual geometry for rays: {e}");
                    entry.failed = true;
                }
            }
        }
    }

    pub(super) fn forget_unused(&mut self, frame: u64, kept: u64) {
        self.meshes.retain(|_, e| e.used + kept >= frame);
    }

    pub(super) fn is_ready(&self, mesh: usize) -> bool {
        self.meshes.get(&mesh).is_some_and(|e| e.ready.is_some())
    }

    /// Hands out a cut that came in; an empty one stands for the stand-in.
    pub(super) fn take(&mut self, mesh: usize) -> Option<Cut> {
        let entry = self.meshes.get_mut(&mesh)?;
        let cut = entry.ready.take()?;
        entry.has = (!cut.indices.is_empty()).then_some((cut.error, cut.indices.len() / 3));
        Some(cut)
    }

    /// The shape is gone, and the cut with it.
    pub(super) fn lost(&mut self, mesh: usize) {
        if let Some(entry) = self.meshes.get_mut(&mesh) {
            entry.has = None;
        }
    }

    /// There is no room for a cut: rays keep the stand-in.
    pub(super) fn refuse(&mut self, mesh: usize) {
        if let Some(entry) = self.meshes.get_mut(&mesh) {
            (entry.has, entry.failed) = (None, true);
        }
    }

    /// How far what rays meet is from the mesh, if it is a cut.
    pub(super) fn error(&self, mesh: usize) -> Option<f32> {
        self.meshes.get(&mesh)?.has.map(|h| h.0)
    }
}

/// The error a copy may have for rays: a few pixels at its distance. `texel` = size of a pixel at 1 m.
pub(super) fn allowed(distance: f32, texel: f32, scale: f32) -> f32 {
    distance.max(0.05) * texel * PIXELS / scale.max(1e-9)
}

/// The smallest error that keeps a cut below `room` triangles, about.
fn finest(source: &VirtualMesh, room: usize) -> f32 {
    let table = &source.table;
    // A leaf tells the error of a group. Every level has half the triangles of the one below, so all groups that are too
    // rough hold about twice the cut.
    let mut leaves: Vec<(f32, usize)> =
        table.nodes.iter().filter(|n| n.count == 0).map(|n| (n.error, table.groups[n.group as usize].clusters as usize)).collect();
    leaves.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut triangles = 0;
    for (error, clusters) in leaves {
        triangles += clusters * USUAL;
        if triangles / 2 > room {
            return if error < NO_PARENT { error } else { table.stand_in_error };
        }
    }
    0.0
}

/// The clusters whose own error stays below `error` and whose group is rougher.
fn read(source: &VirtualMesh, error: f32, room: usize) -> Result<Cut, String> {
    let table = &source.table;
    let mut rough = vec![0.0f32; table.groups.len()];
    for node in table.nodes.iter().filter(|n| n.count == 0) {
        rough[node.group as usize] = node.error;
    }
    let mut by_page: Vec<Vec<usize>> = vec![Vec::new(); table.pages.len()];
    for (g, group) in table.groups.iter().enumerate().filter(|(g, _)| rough[*g] > error) {
        by_page[group.page as usize].push(g);
    }
    let mut cut = Cut { vertices: Vec::new(), indices: Vec::new(), error };
    for (page, groups) in by_page.iter().enumerate().filter(|(_, g)| !g.is_empty()) {
        let records = source.page(page)?;
        for &g in groups {
            let group = table.groups[g];
            for c in 0..group.clusters as usize {
                add(&records, group.first as usize + c * CLUSTER_RECORDS, error, &mut cut);
            }
        }
        // The guess of `finest` was far off.
        if cut.indices.len() / 3 > room * 2 {
            return Err("a mesh has more small clusters than rays can hold; they keep its stand-in".into());
        }
    }
    Ok(cut)
}

fn add(records: &[Record], at: usize, error: f32, cut: &mut Cut) {
    let ([own, _, vertices, triangles], [counts, ..]) = (records[at + 2], records[at + 3]);
    if f32::from_bits(own) > error {
        return;
    }
    let first = cut.vertices.len() as u32;
    for v in 0..(counts & 0xff) as usize {
        let at = vertices as usize + v * 2;
        cut.vertices.push(unpack_vertex([records[at], records[at + 1]]));
    }
    for t in 0..(counts >> 8 & 0xff) as usize {
        let word = records[triangles as usize + t / 4][t % 4];
        cut.indices.extend([word & 127, word >> 7 & 127, word >> 14 & 127].map(|c| first + c));
    }
}

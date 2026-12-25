//! What of the clusters is on the GPU: the tables of every mesh, always, and as many pages as the budget allows.
//!
//! The GPU says which groups of clusters it wanted and how badly (the error on screen without them). The most wanted
//! pages come first, always after the pages with their coarser versions, and push out the least wanted ones. A cluster
//! whose finer version is missing is simply drawn itself, so nothing waits for a page.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use spark_core::Assets;
use spark_core::virtual_mesh::{CLUSTER_RECORDS, MAX_PAGE_RECORDS, NONE, PAGE_RECORDS, PageSource, Record, VirtualMesh};

use crate::instancing::{give, take};

/// Frames a page keeps its rank after the GPU last asked for it.
const FRESH: u64 = 12;
/// Pages under way at once, and pages put on the GPU in one frame.
const MOST_LOADS: usize = 64;
/// The same where the frame thread has to unpack them itself (the browser).
const MOST_LOADS_ALONE: usize = 6;
/// A page only gives way to one that is wanted this much more, or two of them would push each other out for ever.
const HYSTERESIS: f32 = 1.2;
/// Room is given out in steps of this many records, so that what one page leaves suits the next.
const STEP: u32 = PAGE_RECORDS as u32 / 8;
const RECORD: u64 = size_of::<Record>() as u64;
/// Records the page buffer starts with (32 MB).
const START: u32 = 2 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Absent,
    Loading,
    Resident,
    /// Could not be read. Said once; the coarser version stays.
    Failed,
}

struct Slot {
    state: State,
    /// Place in the page buffer while loading or resident.
    first: u32,
    len: u32,
    /// Error on screen without it as a multiple of the allowed one.
    rank: f32,
    used: u64,
    /// Resident or loading pages that need this one.
    dependents: u32,
    /// Was here before.
    seen: bool,
}

pub(super) struct Mesh {
    uid: u64,
    pub(super) source: Arc<VirtualMesh>,
    /// First record of its nodes and of its groups.
    pub(super) nodes: u32,
    pub(super) groups: u32,
    records: u32,
    /// Number of its first page among all pages.
    first_page: u32,
    pages: Vec<Slot>,
    groups_of: Vec<Vec<u32>>,
    /// Pinned pages still missing.
    missing: u32,
    /// Pages that arrived for the first time so far: a cached shadow drawn before is coarser than one drawn now. A page
    /// that comes back does not count, or with a small budget shadows and picture would fetch in turns for ever.
    pub(super) arrived: u64,
}

impl Mesh {
    pub(super) fn ready(&self) -> bool {
        self.missing == 0
    }
}

struct Loaded {
    mesh: usize,
    uid: u64,
    page: usize,
    records: Result<Vec<Record>, String>,
}

/// Counters for the statistics.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Residency {
    pub(super) meshes: u32,
    pub(super) pages: u32,
    pub(super) resident: u32,
    pub(super) wanted: u32,
    pub(super) missing: u32,
    pub(super) used_bytes: u64,
    pub(super) uploaded: u64,
}

pub(super) struct Pool {
    pub(super) meshes: HashMap<usize, Mesh>,
    pub(super) tables: wgpu::Buffer,
    table_mirror: Vec<Record>,
    table_free: Vec<(u32, u32)>,
    pub(super) pages: wgpu::Buffer,
    capacity: u32,
    free: Vec<(u32, u32)>,
    pub(super) wanted: wgpu::Buffer,
    /// Places in the numbering of all pages.
    numbers: u32,
    number_free: Vec<(u32, u32)>,
    /// Changes with the numbering: an answer of the GPU to an older one means nothing.
    pub(super) epoch: u64,
    sender: Sender<Loaded>,
    /// Behind a lock only because the renderer is shared with the workers that gather the scene.
    receiver: Mutex<Receiver<Loaded>>,
    loading: usize,
    max_bytes: u64,
    budget: u64,
    /// The budget cannot even hold the coarse ends; said once.
    warned: bool,
    pub(super) stats: Residency,
}

fn storage(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.max(256),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

impl Pool {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let limits = device.limits();
        let (sender, receiver) = channel();
        Self {
            meshes: HashMap::new(),
            tables: storage(device, "spark virtual tables", 0),
            table_mirror: Vec::new(),
            table_free: Vec::new(),
            pages: storage(device, "spark virtual pages", 0),
            capacity: 0,
            free: Vec::new(),
            wanted: storage(device, "spark virtual wanted", 0),
            numbers: 0,
            number_free: Vec::new(),
            epoch: 0,
            sender,
            receiver: Mutex::new(receiver),
            loading: 0,
            max_bytes: limits.max_buffer_size.min(limits.max_storage_buffer_binding_size),
            budget: 0,
            warned: false,
            stats: Residency::default(),
        }
    }

    pub(super) fn bytes(&self) -> u64 {
        self.tables.size() + self.pages.size() + self.wanted.size()
    }

    /// Pages of all meshes, resident or not.
    pub(super) fn count(&self) -> usize {
        self.numbers as usize
    }

    /// Follows the loaded meshes: new ones get their tables, freed or changed ones leave.
    pub(super) fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, assets: &Assets, budget: u64) {
        let gone: Vec<usize> = self
            .meshes
            .iter()
            .filter(|(i, m)| {
                let id = spark_core::MeshId(**i as u32);
                assets.mesh_uid(id) != m.uid || !assets.mesh_clusters(id).is_some_and(|c| Arc::ptr_eq(c, &m.source))
            })
            .map(|(&i, _)| i)
            .collect();
        for i in gone {
            self.remove(i);
        }
        let budget = budget.min(self.max_bytes);
        if budget != self.budget {
            // A smaller budget starts over; a larger one just grows.
            if u64::from(self.capacity) * RECORD > budget {
                self.forget_pages(queue);
                self.pages = storage(device, "spark virtual pages", 0);
                (self.capacity, self.free) = (0, Vec::new());
            }
            (self.budget, self.warned) = (budget, false);
        }
        let mut tables_changed = false;
        for i in 0..assets.mesh_count() {
            let id = spark_core::MeshId(i as u32);
            if let Some(source) = assets.mesh_clusters(id).filter(|_| !self.meshes.contains_key(&i)) {
                self.add(i, assets.mesh_uid(id), source);
                tables_changed = true;
            }
        }
        if tables_changed {
            let bytes = self.table_mirror.len() as u64 * RECORD;
            if self.tables.size() < bytes {
                self.tables = storage(device, "spark virtual tables", bytes.next_power_of_two().min(self.max_bytes));
            }
            queue.write_buffer(&self.tables, 0, bytemuck::cast_slice(&self.table_mirror));
            let bytes = u64::from(self.numbers) * 4;
            if self.wanted.size() < bytes {
                self.wanted = storage(device, "spark virtual wanted", bytes.next_power_of_two());
            }
        }
    }

    fn add(&mut self, index: usize, uid: u64, source: &Arc<VirtualMesh>) {
        let table = &source.table;
        let records = (table.nodes.len() * 3 + table.groups.len() * 2) as u32;
        let first = take(&mut self.table_free, records).unwrap_or(self.table_mirror.len() as u32);
        let end = (first + records) as usize;
        if self.table_mirror.len() < end {
            self.table_mirror.resize(end, [0; 4]);
        }
        let pages = table.pages.len() as u32;
        let first_page = take(&mut self.number_free, pages).unwrap_or(self.numbers);
        self.numbers = self.numbers.max(first_page + pages);
        self.epoch += 1;
        let groups = first + table.nodes.len() as u32 * 3;
        for (i, node) in table.nodes.iter().enumerate() {
            let at = first as usize + i * 3;
            self.table_mirror[at..at + 3].copy_from_slice(bytemuck::cast_slice(std::slice::from_ref(node)));
            if node.count == 0 {
                let group = table.groups[node.group as usize];
                let at = groups as usize + node.group as usize * 2;
                self.table_mirror[at] = node.lod.map(f32::to_bits);
                self.table_mirror[at + 1] = [node.error.to_bits(), NONE, group.clusters, first_page + group.page];
            }
        }
        let mut groups_of = vec![Vec::new(); table.pages.len()];
        for (g, group) in table.groups.iter().enumerate() {
            groups_of[group.page as usize].push(g as u32);
        }
        let slot = || Slot { state: State::Absent, first: 0, len: 0, rank: 0.0, used: 0, dependents: 0, seen: false };
        let mesh = Mesh {
            uid,
            source: Arc::clone(source),
            nodes: first,
            groups,
            records,
            first_page,
            pages: table.pages.iter().map(|_| slot()).collect(),
            groups_of,
            missing: table.pages.iter().filter(|p| p.pinned).count() as u32,
            arrived: 0,
        };
        self.meshes.insert(index, mesh);
    }

    fn remove(&mut self, index: usize) {
        let Some(mesh) = self.meshes.remove(&index) else { return };
        for slot in mesh.pages.iter().filter(|s| matches!(s.state, State::Loading | State::Resident)) {
            give(&mut self.free, slot.first, slot.len);
        }
        give(&mut self.table_free, mesh.nodes, mesh.records);
        if !mesh.pages.is_empty() {
            give(&mut self.number_free, mesh.first_page, mesh.pages.len() as u32);
        }
        self.epoch += 1;
    }

    /// Every page leaves the GPU; the tables stay.
    fn forget_pages(&mut self, queue: &wgpu::Queue) {
        for mesh in self.meshes.values_mut() {
            mesh.missing = mesh.source.table.pages.iter().filter(|p| p.pinned).count() as u32;
            for slot in mesh.pages.iter_mut().filter(|s| s.state != State::Failed) {
                (slot.state, slot.dependents) = (State::Absent, 0);
            }
            let groups = mesh.groups as usize;
            for at in (0..mesh.source.table.groups.len()).map(|g| groups + g * 2 + 1) {
                self.table_mirror[at][1] = NONE;
            }
        }
        // Reads under way belong to places that are gone.
        let (sender, receiver) = channel();
        (self.sender, self.receiver) = (sender, Mutex::new(receiver));
        self.loading = 0;
        if !self.table_mirror.is_empty() {
            queue.write_buffer(&self.tables, 0, bytemuck::cast_slice(&self.table_mirror));
        }
    }

    /// Takes in which pages the GPU wanted.
    pub(super) fn wants(&mut self, words: &[u32], epoch: u64, frame: u64) {
        if epoch != self.epoch {
            return;
        }
        for mesh in self.meshes.values_mut() {
            let first = mesh.first_page as usize;
            for (slot, &word) in mesh.pages.iter_mut().zip(words.get(first..).unwrap_or_default()) {
                if word == 0 {
                    continue;
                }
                let rank = f32::from_bits(word);
                // Several cameras answer for one frame: the most demanding counts.
                slot.rank = if slot.used == frame { slot.rank.max(rank) } else { rank };
                slot.used = frame;
            }
            // The coarser version can be out of sight where the finer one is not. It has to come first all the same.
            let absent = |s: &Slot| s.state == State::Absent && s.used == frame;
            let mut open: Vec<usize> = mesh.pages.iter().enumerate().filter(|(_, s)| absent(s)).map(|(i, _)| i).collect();
            while let Some(page) = open.pop() {
                let rank = mesh.pages[page].rank;
                for &parent in &mesh.source.table.pages[page].parents {
                    let slot = &mut mesh.pages[parent as usize];
                    if slot.state == State::Absent && (slot.used != frame || slot.rank < rank) {
                        (slot.rank, slot.used) = (rank, frame);
                        open.push(parent as usize);
                    }
                }
            }
        }
    }

    /// Finds room for a page, growing the buffer or dropping less wanted pages.
    fn room(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, records: u32, rank: f32, frame: u64) -> Option<u32> {
        let len = records.next_multiple_of(STEP);
        loop {
            if let Some(first) = take(&mut self.free, len) {
                return Some(first);
            }
            let most = (self.budget / RECORD) as u32 / STEP * STEP;
            if self.capacity < most {
                let wanted = (self.capacity * 2).max(START).max(self.capacity + len).min(most);
                self.grow(device, queue, wanted);
                continue;
            }
            let (mesh, page) = self.least_wanted(rank, frame)?;
            self.evict(queue, mesh, page);
        }
    }

    fn grow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, records: u32) {
        let next = storage(device, "spark virtual pages", u64::from(records) * RECORD);
        if self.capacity > 0 {
            // Submitted on its own: later writes of this frame must land after the copy.
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark virtual pages") });
            encoder.copy_buffer_to_buffer(&self.pages, 0, &next, 0, u64::from(self.capacity) * RECORD);
            queue.submit([encoder.finish()]);
        }
        self.pages = next;
        give(&mut self.free, self.capacity, records - self.capacity);
        self.capacity = records;
    }

    /// The page to give up for one of `rank`, if there is any.
    fn least_wanted(&self, rank: f32, frame: u64) -> Option<(usize, usize)> {
        let mut least: Option<((f32, u64), usize, usize)> = None;
        for (&i, mesh) in &self.meshes {
            for (p, slot) in mesh.pages.iter().enumerate() {
                if slot.state != State::Resident || slot.dependents > 0 || mesh.source.table.pages[p].pinned {
                    continue;
                }
                let own = if frame.saturating_sub(slot.used) > FRESH { 0.0 } else { slot.rank };
                let key = (own, slot.used);
                if own * HYSTERESIS < rank && least.is_none_or(|(k, _, _)| key.0 < k.0 || (key.0 == k.0 && key.1 < k.1)) {
                    least = Some((key, i, p));
                }
            }
        }
        least.map(|(_, mesh, page)| (mesh, page))
    }

    fn evict(&mut self, queue: &wgpu::Queue, index: usize, page: usize) {
        let Some(mesh) = self.meshes.get_mut(&index) else { return };
        let slot = &mut mesh.pages[page];
        slot.state = State::Absent;
        give(&mut self.free, slot.first, slot.len);
        for &parent in &mesh.source.table.pages[page].parents {
            mesh.pages[parent as usize].dependents -= 1;
        }
        self.point(queue, index, page, None);
    }

    /// Tells the GPU where the groups of a page are.
    fn point(&mut self, queue: &wgpu::Queue, index: usize, page: usize, first: Option<u32>) {
        let mesh = &self.meshes[&index];
        for &g in &mesh.groups_of[page] {
            let at = mesh.groups as usize + g as usize * 2 + 1;
            self.table_mirror[at][1] = first.map_or(NONE, |f| f + mesh.source.table.groups[g as usize].first);
            queue.write_buffer(&self.tables, at as u64 * RECORD, bytemuck::cast_slice(&self.table_mirror[at]));
        }
    }

    /// Puts pages that were read on the GPU, then asks for the most wanted ones. With `still` the work is done when
    /// this returns; otherwise it is spread over frames.
    pub(super) fn stream(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: u64, still: bool) {
        self.stats.uploaded = 0;
        self.receive(queue);
        loop {
            let requests = self.requests(frame);
            let started = self.start(device, queue, &requests, frame, still);
            self.receive(queue);
            if !still || started == 0 {
                break;
            }
        }
        self.count_pages(frame);
    }

    fn receive(&mut self, queue: &wgpu::Queue) {
        loop {
            let next = self.receiver.get_mut().ok().and_then(|r| r.try_recv().ok());
            let Some(loaded) = next else { break };
            self.loading = self.loading.saturating_sub(1);
            self.put(queue, loaded);
        }
    }

    /// Pages to read now, the most wanted first: absent ones whose coarser versions are there or under way.
    fn requests(&self, frame: u64) -> Vec<(f32, usize, usize)> {
        let mut out = Vec::new();
        for (&i, mesh) in &self.meshes {
            for (p, (slot, page)) in mesh.pages.iter().zip(&mesh.source.table.pages).enumerate() {
                let fresh = slot.used > 0 && frame.saturating_sub(slot.used) <= FRESH;
                if slot.state != State::Absent || !(page.pinned || fresh) {
                    continue;
                }
                if page.parents.iter().all(|&p| matches!(mesh.pages[p as usize].state, State::Resident | State::Loading)) {
                    out.push((if page.pinned { f32::MAX } else { slot.rank }, i, p));
                }
            }
        }
        out.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
        out
    }

    fn start(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, requests: &[(f32, usize, usize)], frame: u64, still: bool) -> usize {
        let mut started = 0;
        let most = if spark_core::tasks::threads() == 1 { MOST_LOADS_ALONE } else { MOST_LOADS };
        for &(rank, index, page) in requests {
            if !still && (self.loading >= most || started >= most) {
                break;
            }
            let Some(mesh) = self.meshes.get(&index) else { continue };
            let source = Arc::clone(&mesh.source);
            let uid = mesh.uid;
            let about = &source.table.pages[page];
            // A page that makes room may have been the parent of this one.
            let parents = about.parents.iter().all(|&p| matches!(mesh.pages[p as usize].state, State::Resident | State::Loading));
            if !parents || about.records as usize > MAX_PAGE_RECORDS {
                continue;
            }
            for &parent in &about.parents {
                self.depend(index, parent, 1);
            }
            let Some(first) = self.room(device, queue, about.records, rank, frame) else {
                for &parent in &about.parents {
                    self.depend(index, parent, -1);
                }
                if about.pinned && !std::mem::replace(&mut self.warned, true) {
                    log::warn!(
                        "virtual geometry: graphics.virtual_memory cannot hold even the coarsest level of every mesh; \
                         some are drawn as their stand-in"
                    );
                }
                // What comes after is wanted less.
                break;
            };
            if let Some(slot) = self.meshes.get_mut(&index).map(|m| &mut m.pages[page]) {
                (slot.state, slot.first, slot.len) = (State::Loading, first, about.records.next_multiple_of(STEP));
            }
            started += 1;
            let sender = self.sender.clone();
            let read = move || {
                let records = source.page(page);
                // The renderer may be gone.
                let _ = sender.send(Loaded { mesh: index, uid, page, records });
            };
            self.loading += 1;
            if still || matches!(self.meshes[&index].source.source, PageSource::Memory(_)) {
                read();
            } else {
                spark_core::tasks::spawn(read);
            }
        }
        started
    }

    fn depend(&mut self, index: usize, page: u32, by: i32) {
        if let Some(mesh) = self.meshes.get_mut(&index) {
            let slot = &mut mesh.pages[page as usize];
            slot.dependents = slot.dependents.saturating_add_signed(by);
        }
    }

    fn put(&mut self, queue: &wgpu::Queue, loaded: Loaded) {
        let Loaded { mesh: index, uid, page, records } = loaded;
        let Some(mesh) = self.meshes.get_mut(&index).filter(|m| m.uid == uid) else { return };
        let slot = &mut mesh.pages[page];
        if slot.state != State::Loading {
            return;
        }
        let first = slot.first;
        let table = Arc::clone(&mesh.source);
        let mut records = match records {
            Ok(records) => records,
            Err(e) => {
                log::error!("virtual geometry: {e}");
                slot.state = State::Failed;
                give(&mut self.free, slot.first, slot.len);
                for &parent in &table.table.pages[page].parents {
                    self.depend(index, parent, -1);
                }
                return;
            }
        };
        // Places inside of the page become places in the buffer.
        for &g in &mesh.groups_of[page] {
            let group = table.table.groups[g as usize];
            let clusters: Range<usize> = group.first as usize..group.first as usize + group.clusters as usize * CLUSTER_RECORDS;
            for cluster in records[clusters].as_chunks_mut::<CLUSTER_RECORDS>().0 {
                cluster[2][2] += first;
                cluster[2][3] += first;
                if cluster[3][2] != 0 {
                    cluster[3][2] += first;
                }
            }
        }
        slot.state = State::Resident;
        mesh.arrived += u64::from(!std::mem::replace(&mut slot.seen, true));
        if table.table.pages[page].pinned {
            mesh.missing -= 1;
        }
        self.stats.uploaded += records.len() as u64 * RECORD;
        queue.write_buffer(&self.pages, u64::from(first) * RECORD, bytemuck::cast_slice(&records));
        self.point(queue, index, page, Some(first));
    }

    fn count_pages(&mut self, frame: u64) {
        let mut s = Residency { meshes: self.meshes.len() as u32, uploaded: self.stats.uploaded, ..Default::default() };
        for slot in self.meshes.values().flat_map(|m| &m.pages) {
            s.pages += 1;
            let resident = slot.state == State::Resident;
            let wanted = slot.used > 0 && frame.saturating_sub(slot.used) <= FRESH;
            s.resident += u32::from(resident);
            s.wanted += u32::from(wanted);
            s.missing += u32::from(wanted && !resident);
            s.used_bytes += if resident { u64::from(slot.len) * RECORD } else { 0 };
        }
        self.stats = s;
    }
}

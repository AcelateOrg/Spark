//! Background admission of per-room .sparkgi caches. The worker owns no world, GPU state or
//! scene geometry. Dropping a resident drops its only receiver and cancels any queued read.

use std::sync::{
    Arc, OnceLock, Weak,
    mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
};

use spark_core::gi_bake::{CELL_BYTES, Cell, GiBake, GiStream, GiStreamStatus as Status, SceneKey};

use crate::DiffuseGi;

use super::{BOXES, DirtyPages, PAGE_CELLS, Probe, Resident, VoxelObject, bake_key, texel_offset, unpack_probe};

type Reply = Result<Arrival, Status>;

struct Arrival {
    probes: Vec<Probe>,
    upload: Upload,
}

/// Transpose the existing half-floats on the worker, not by converting every room back to
/// half on the frame thread. The destination offset can change while this request is in flight.
#[derive(Debug, PartialEq)]
pub(super) struct Upload {
    // A large room can take several frames to apply. Slicing must not duplicate its planes.
    planes: Arc<Vec<u8>>,
    cells: std::ops::Range<usize>,
}

impl Arrival {
    fn decode(cells: &[Cell]) -> Self {
        let mut probes = Vec::with_capacity(cells.len());
        let mut planes = vec![0; cells.len() * CELL_BYTES];
        for (i, cell) in cells.iter().enumerate() {
            let probe = unpack_probe(cell);
            probes.push(probe);
            if probe.valid {
                for (plane, texel) in cell.as_chunks::<8>().0.iter().enumerate() {
                    let at = (plane * cells.len() + i) * 8;
                    planes[at..at + 8].copy_from_slice(texel);
                }
            }
        }
        Self { probes, upload: Upload { planes: Arc::new(planes), cells: 0..cells.len() } }
    }
}

impl Upload {
    /// Only aligned spans of the changed room, including zeroes for invalid probes. The first
    /// and last page may also contain a neighbour whose live samples must remain untouched.
    pub(super) fn apply(self, bytes: &mut [u8], offset: usize, dirty: &mut DirtyPages) {
        let count = self.planes.len() / CELL_BYTES;
        for (plane, source) in self.planes.chunks_exact(count * 8).enumerate() {
            let mut done = self.cells.start;
            while done < self.cells.end {
                let dst = offset + done;
                let n = (self.cells.end - done).min(PAGE_CELLS - dst % PAGE_CELLS);
                let at = texel_offset(dst, plane);
                let span = &source[done * 8..(done + n) * 8];
                if bytes[at..at + n * 8] != *span {
                    bytes[at..at + n * 8].copy_from_slice(span);
                    dirty.mark(dst);
                }
                done += n;
            }
        }
    }
}

/// Only paths used by multiple slots retain a validated file. This caps retention at two
/// v1 files (four authored slots); normal per-room files are released immediately after decode.
/// A replacement assignment owns fresh cells, even when every filename stays the same.
type SharedFile = Arc<OnceLock<Result<GiBake, Status>>>;

struct Job {
    shared: Option<SharedFile>,
    plan: GiStream,
    slot: usize,
    key: SceneKey,
    count: usize,
    live: Weak<()>,
    reply: SyncSender<Reply>,
}

impl Job {
    fn read(&self) -> Reply {
        let read = || GiBake::load(self.plan.root(), &self.plan.paths()[self.slot]).map_err(|_| Status::Invalid)?.ok_or(Status::Missing);
        // File I/O, decompression, validation and the OnceLock all stay on the worker.
        // Match each room independently: one stale region must not poison its neighbours.
        let owned;
        let bake = if let Some(file) = &self.shared {
            file.get_or_init(read).as_ref().map_err(|&status| status)?
        } else {
            owned = read()?;
            &owned
        };
        let cells = bake.lookup(&self.key, self.count).ok_or(Status::Stale)?;
        if self.live.strong_count() == 0 {
            return Err(Status::Stale);
        }
        Ok(Arrival::decode(cells))
    }

    fn run(self) {
        // Never hold a strong reference across I/O. If the scene changed during the read, the
        // old one-shot receiver has gone away; a later generation cannot observe this reply.
        if self.live.strong_count() != 0 {
            let _ = self.reply.try_send(self.read());
        }
    }
}

fn start() -> Option<SyncSender<Job>> {
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    let (send, receive) = mpsc::sync_channel::<Job>(BOXES);
    std::thread::Builder::new()
        .name("spark-gi-stream".into())
        .spawn(move || {
            while let Ok(job) = receive.recv() {
                job.run();
            }
        })
        .ok()?;
    Some(send)
}

/// One lazy reader per renderer, one bounded input queue. Dropping the sender stops the
/// worker when it finishes its current file; unloading a level never joins a disk thread.
#[derive(Default)]
pub(super) struct Worker {
    plan: Option<GiStream>,
    shared: [Option<SharedFile>; BOXES],
    sender: Option<SyncSender<Job>>,
    frame: Option<u64>,
    attempts: usize,
    streamed: usize,
}

impl Worker {
    /// A second camera, screenshot or explicit path reload does not renew either budget.
    pub(super) fn begin_frame(&mut self, frame: u64) -> (usize, usize) {
        if self.frame != Some(frame) {
            self.frame = Some(frame);
            self.attempts = 0;
            self.streamed = 0;
        }
        (self.attempts, self.streamed)
    }

    pub(super) fn level_changed(&mut self) {
        self.frame = None;
    }

    pub(super) fn record(&self, before: (usize, usize), stats: &mut DiffuseGi) {
        stats.stream_attempts = (self.attempts - before.0) as u32;
        stats.streamed = (self.streamed - before.1) as u32;
    }

    /// A cancelled read is a FIFO fence: the worker drops its sender without any I/O. Tests
    /// can wait for prior replies without polling timing, sleeping or changing the frame count.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn drain_for_test(&self) {
        let (reply, result) = mpsc::sync_channel(1);
        let fence = Job { shared: None, plan: self.plan.clone().unwrap(), slot: 0, key: [0; 32], count: 0, live: Weak::new(), reply };
        assert!(self.sender.as_ref().unwrap().try_send(fence).is_ok());
        assert!(matches!(result.recv_timeout(std::time::Duration::from_secs(5)), Err(mpsc::RecvTimeoutError::Disconnected)));
    }

    pub(super) fn bind(&mut self, plan: Option<&GiStream>, residents: &mut [Option<Resident>; BOXES]) {
        if self.plan.as_ref() == plan {
            return;
        }
        if let Some(old) = self.plan.take() {
            old.publish([Status::Idle; BOXES]);
        }
        for resident in residents.iter_mut().flatten() {
            resident.request = None;
        }
        self.shared = Default::default();
        if let Some(plan) = plan {
            for (slot, path) in plan.paths().iter().enumerate() {
                if let Some(first) = plan.paths()[..slot].iter().position(|p| p == path) {
                    self.shared[slot] = Some(self.shared[first].get_or_insert_default().clone());
                }
            }
        }
        self.plan = plan.cloned();
    }

    /// None means this slot should use the existing synchronous cache or live tracing.
    pub(super) fn poll(&mut self, slot: usize, resident: &mut Resident, objects: &[VoxelObject]) -> Option<(Status, Option<Upload>)> {
        let plan = self.plan.as_ref().filter(|plan| slot < plan.paths().len())?;
        resident.checked_bake = None;
        if resident.request.as_ref().is_some_and(|request| request.slot != slot) {
            resident.request = None;
        }
        if resident.request.as_ref().is_none_or(|request| request.status == Status::Queued) {
            // Reserve before allocating channels or hashing the room. A full input queue
            // may consume this attempt, but cannot make the frame hash every remaining slot.
            if self.attempts == DiffuseGi::REQUEST_BUDGET {
                return Some((Status::Queued, None));
            }
            self.attempts += 1;
            resident.request.get_or_insert_with(|| {
                let key = bake_key(&resident.volume, objects, resident.sunlight);
                Request::new(plan, slot, key, resident.volume.probes.len(), self.shared[slot].clone())
            });
        }
        let request = resident.request.as_mut().expect("assigned GI stream");
        let upload = request.poll(&mut self.sender, &mut resident.volume.probes, &mut self.streamed);
        if request.status == Status::Ready && upload.is_some() {
            resident.remaining = 0;
            resident.next = 0;
        }
        Some((request.status, upload))
    }
}

struct Pending {
    queued: Option<Job>,
    result: Receiver<Reply>,
    arrival: Option<Arrival>,
    _live: Arc<()>,
}

/// At most one request per fixed resident. The result can contain only that grid's cells, so
/// even if every room completes at once their combined payload is bounded by the atlas.
pub(super) struct Request {
    slot: usize,
    status: Status,
    pending: Option<Box<Pending>>,
}

impl Request {
    fn new(plan: &GiStream, slot: usize, key: SceneKey, count: usize, shared: Option<SharedFile>) -> Self {
        let (reply, result) = mpsc::sync_channel(1);
        let live = Arc::new(());
        let job = Job { shared, plan: plan.clone(), slot, key, count, live: Arc::downgrade(&live), reply };
        let pending = Pending { queued: Some(job), result, arrival: None, _live: live };
        Self { slot, status: Status::Queued, pending: Some(Box::new(pending)) }
    }

    pub(super) fn invalidate(&mut self) {
        if self.pending.is_some() || self.status == Status::Ready {
            self.finish(Status::Stale);
        }
    }

    fn finish(&mut self, status: Status) {
        self.pending = None;
        self.status = status;
    }

    /// Once the file is validated, every probe in this room is already computed. Preserve
    /// the live cursor in case of cancellation, but do not retrace a partially applied room.
    pub(super) fn applying(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.arrival.is_some())
    }

    fn poll(&mut self, sender: &mut Option<SyncSender<Job>>, probes: &mut Vec<Probe>, streamed: &mut usize) -> Option<Upload> {
        let pending = self.pending.as_mut()?;
        if let Some(job) = pending.queued.take() {
            if sender.is_none() {
                *sender = start();
            }
            match sender.as_ref().map(|queue| queue.try_send(job)) {
                Some(Ok(())) => self.status = Status::Loading,
                // Retry the same job next frame, without reallocating channels or rehashing.
                Some(Err(TrySendError::Full(job))) => pending.queued = Some(job),
                None | Some(Err(TrySendError::Disconnected(_))) => {
                    *sender = None;
                    self.finish(Status::Unavailable);
                }
            }
            return None;
        }
        if pending.arrival.is_none() {
            match pending.result.try_recv() {
                Ok(Ok(arrival)) => pending.arrival = Some(arrival),
                Ok(Err(reason)) => {
                    self.finish(reason);
                    return None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.finish(Status::Unavailable);
                    return None;
                }
                Err(TryRecvError::Empty) => return None,
            }
        }
        let arrival = pending.arrival.as_mut()?;
        let cells = &mut arrival.upload.cells;
        let n = cells.len().min(DiffuseGi::STREAM_BUDGET - *streamed);
        if n == 0 {
            return None;
        }
        *streamed += n;
        if n == cells.len() {
            let ready = pending.arrival.take().expect("validated room");
            *probes = ready.probes;
            self.finish(Status::Ready);
            return Some(ready.upload);
        }
        // Keep both the CPU mirror and the atlas current: removing an earlier room may
        // change our offset before the next slice, so a repack must include this prefix.
        let range = cells.start..cells.start + n;
        probes[range.clone()].copy_from_slice(&arrival.probes[range.clone()]);
        cells.start += n;
        Some(Upload { planes: Arc::clone(&arrival.upload.planes), cells: range })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::Vec3;

    #[test]
    fn gi_stream_crosses_atlas_pages_without_touching_a_neighbour() {
        use super::super::{pack_probe, page_bytes, write_probe};
        let offset = PAGE_CELLS - 3;
        let count = PAGE_CELLS + 7;
        let mut atlas = vec![0xab; page_bytes(offset + count)];
        let mut expected = atlas.clone();
        let mut cells = Vec::new();
        for i in 0..count {
            let probe = Probe { c: [[i as f32, 1.0, 0.5]; 4], mean: [1., 2., 3., 4., 5., 6.], valid: i != 3, gathered: true };
            cells.push(pack_probe(&probe));
            let sample = if probe.valid { probe } else { Probe::default() };
            write_probe(&mut expected, offset + i, &sample);
        }
        let mut dirty = DirtyPages::default();
        Arrival::decode(&cells).upload.apply(&mut atlas, offset, &mut dirty);
        assert!(dirty.runs().eq(std::iter::once(0..3)));
        assert_eq!(atlas, expected);
    }

    #[test]
    fn gi_stream_shared_file_has_one_snapshot_but_independent_regions_and_explicit_reload() {
        use super::super::{Grid, pack_probe};
        use std::{
            fs,
            time::{SystemTime, UNIX_EPOCH},
        };

        let id = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("spark-gi-shared-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = "level.sparkgi";
        let paths = [path, path, path, "other.sparkgi"].map(String::from);
        let plan = GiStream::new(&root, &paths).unwrap();
        let sun = (Vec3::NEG_Y, [1.0; 3]);
        let mut rooms = std::array::from_fn(|i| {
            let at = Vec3::X * (i as f32 * 4.0);
            Some(Resident::new(Grid::new(at, at + Vec3::ONE, 1.0), &[], sun))
        });
        let entries = [0, 1].map(|i| {
            let volume = &rooms[i].as_ref().unwrap().volume;
            let probe = Probe { c: [[(i + 1) as f32; 3]; 4], valid: true, ..Default::default() };
            (bake_key(volume, &[], sun), vec![pack_probe(&probe); volume.grid.total()])
        });
        fs::write(root.join(path), GiBake::encode(path, &entries).unwrap().bytes()).unwrap();

        // Drive the real reader one job at a time: the second lookup must work even
        // after deletion, but a fresh assignment must observe the missing file.
        let (sender, jobs) = mpsc::sync_channel(1);
        let mut worker = Worker { sender: Some(sender), ..Default::default() };
        worker.bind(Some(&plan), &mut rooms);
        assert!(worker.shared[3].is_none(), "individual files must not stay cached");
        let load = |worker: &mut Worker, slot, room: &mut Resident| {
            assert_eq!(worker.poll(slot, room, &[]), Some((Status::Loading, None)));
            jobs.try_recv().unwrap().run();
            worker.poll(slot, room, &[]).unwrap().0
        };
        worker.begin_frame(1);
        for i in [0, 1] {
            let room = rooms[i].as_mut().unwrap();
            assert_eq!(load(&mut worker, i, room), Status::Ready);
            assert_eq!(room.volume.probes[0].c[0][0], (i + 1) as f32);
            if i == 0 {
                fs::remove_file(root.join(path)).unwrap();
            }
        }
        worker.begin_frame(2);
        assert_eq!(load(&mut worker, 2, rooms[2].as_mut().unwrap()), Status::Stale);
        worker.bind(Some(&GiStream::new(&root, &paths).unwrap()), &mut rooms);
        assert_eq!(load(&mut worker, 0, rooms[0].as_mut().unwrap()), Status::Missing);
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn gi_stream_full_queue_retries_and_scene_changes_cancel_before_publication() {
        let path = "left.sparkgi".to_string();
        let root = std::path::Path::new(".");
        let plan = GiStream::new(root, &[path, "right.sparkgi".into()]).unwrap();
        let (sender, jobs) = mpsc::sync_channel(1);
        let mut worker = Worker { sender: Some(sender), ..Default::default() };
        let grid = super::super::Grid::new(Vec3::ZERO, Vec3::ONE, 1.0);
        let sun = (Vec3::NEG_Y, [1.0; 3]);
        let mut rooms = std::array::from_fn(|i| (i < 2).then(|| Resident::new(grid, &[], sun)));
        worker.bind(Some(&plan), &mut rooms);
        assert_eq!(worker.poll(0, rooms[0].as_mut().unwrap(), &[]), Some((Status::Loading, None)));
        assert_eq!(worker.poll(1, rooms[1].as_mut().unwrap(), &[]), Some((Status::Queued, None)));
        let first = jobs.try_recv().unwrap();
        assert_eq!(worker.poll(1, rooms[1].as_mut().unwrap(), &[]), Some((Status::Queued, None)), "attempt budget already spent");
        worker.begin_frame(2);
        assert_eq!(worker.poll(1, rooms[1].as_mut().unwrap(), &[]), Some((Status::Loading, None)));
        let second = jobs.try_recv().unwrap();
        // A reply already buffered just before a change in sunlight is as stale as a slow read.
        assert!(first.reply.try_send(Ok(Arrival::decode(&vec![[0; CELL_BYTES]; grid.total()]))).is_ok());
        let left = rooms[0].as_mut().unwrap();
        left.refresh(&[], (Vec3::NEG_Y, [0.0; 3]));
        assert_eq!(worker.poll(0, left, &[]), Some((Status::Stale, None)));
        assert_eq!(left.remaining, grid.total());
        assert_eq!(first.live.strong_count(), 0);

        // Same filenames, new assignment. The queued generation cannot deliver to its successor.
        let next = GiStream::new(root, plan.paths()).unwrap();
        assert_ne!(plan, next);
        worker.bind(Some(&next), &mut rooms);
        assert_eq!(second.live.strong_count(), 0);
        assert!(second.reply.try_send(Err(Status::Invalid)).is_err());
        let right = rooms[1].as_mut().unwrap();
        assert_eq!(worker.poll(1, right, &[]), Some((Status::Loading, None)));
        let replacement = jobs.try_recv().unwrap();
        worker.begin_frame(3);
        assert_eq!(worker.poll(0, right, &[]), Some((Status::Loading, None)));
        assert_eq!(replacement.live.strong_count(), 0, "a slot reorder must detach the old request");
        let reordered = jobs.try_recv().unwrap();
        worker.bind(None, &mut rooms);
        assert_eq!(reordered.live.strong_count(), 0);
    }
}

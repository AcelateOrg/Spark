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

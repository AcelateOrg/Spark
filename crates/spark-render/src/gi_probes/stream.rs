//! Background admission of per-room .sparkgi caches. The worker owns no world, GPU state or
//! scene geometry. Dropping a resident drops its only receiver and cancels any queued read.

use std::sync::{
    Arc, Weak,
    mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
};

use spark_core::gi_bake::{CELL_BYTES, Cell, GiBake, GiStream, GiStreamStatus as Status, SceneKey};

use super::{BOXES, PAGE_CELLS, Probe, Resident, VoxelObject, bake_key, texel_offset, unpack_probe};

type Reply = Result<Arrival, Status>;

struct Arrival {
    probes: Vec<Probe>,
    upload: Upload,
}

/// Transpose the existing half-floats on the worker, not by converting every room back to
/// half on the frame thread. The destination offset can change while this request is in flight.
#[derive(Debug, PartialEq)]
pub(super) struct Upload(Vec<u8>);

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
        Self { probes, upload: Upload(planes) }
    }
}

impl Upload {
    /// Only aligned spans of the changed room, including zeroes for invalid probes. The first
    /// and last page may also contain a neighbour whose live samples must remain untouched.
    pub(super) fn apply(self, bytes: &mut [u8], offset: usize) {
        let count = self.0.len() / CELL_BYTES;
        for (plane, source) in self.0.chunks_exact(count * 8).enumerate() {
            let mut done = 0;
            while done < count {
                let dst = offset + done;
                let n = (count - done).min(PAGE_CELLS - dst % PAGE_CELLS);
                let at = texel_offset(dst, plane);
                bytes[at..at + n * 8].copy_from_slice(&source[done * 8..(done + n) * 8]);
                done += n;
            }
        }
    }
}

struct Job {
    plan: GiStream,
    slot: usize,
    key: SceneKey,
    count: usize,
    live: Weak<()>,
    reply: SyncSender<Reply>,
}

impl Job {
    fn read(&self) -> Reply {
        let bake = GiBake::load(self.plan.root(), &self.plan.paths()[self.slot]).map_err(|_| Status::Invalid)?.ok_or(Status::Missing)?;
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
    sender: Option<SyncSender<Job>>,
}

impl Worker {
    /// A cancelled read is a FIFO fence: the worker drops its sender without any I/O. Tests
    /// can wait for prior replies without polling timing, sleeping or changing the frame count.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn drain_for_test(&self) {
        let (reply, result) = mpsc::sync_channel(1);
        let fence = Job { plan: self.plan.clone().unwrap(), slot: 0, key: [0; 32], count: 0, live: Weak::new(), reply };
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
        self.plan = plan.cloned();
    }

    /// None means this slot should use the existing synchronous cache or live tracing.
    pub(super) fn poll(&mut self, slot: usize, resident: &mut Resident, objects: &[VoxelObject]) -> Option<(Status, Option<Upload>)> {
        let plan = self.plan.as_ref().filter(|plan| slot < plan.paths().len())?;
        if resident.request.as_ref().is_none_or(|request| request.slot != slot) {
            let key = bake_key(&resident.volume, objects, resident.sunlight);
            resident.request = Some(Request::new(plan, slot, key, resident.volume.probes.len()));
        }
        resident.checked_bake = None;
        let request = resident.request.as_mut().expect("assigned GI stream");
        let Some(arrival) = request.poll(&mut self.sender) else { return Some((request.status, None)) };
        resident.volume.probes = arrival.probes;
        resident.remaining = 0;
        resident.next = 0;
        Some((Status::Ready, Some(arrival.upload)))
    }
}

struct Pending {
    queued: Option<Job>,
    result: Receiver<Reply>,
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
    fn new(plan: &GiStream, slot: usize, key: SceneKey, count: usize) -> Self {
        let (reply, result) = mpsc::sync_channel(1);
        let live = Arc::new(());
        let job = Job { plan: plan.clone(), slot, key, count, live: Arc::downgrade(&live), reply };
        let pending = Pending { queued: Some(job), result, _live: live };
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

    fn poll(&mut self, sender: &mut Option<SyncSender<Job>>) -> Option<Arrival> {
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
        match pending.result.try_recv() {
            Ok(Ok(arrival)) => {
                self.finish(Status::Ready);
                return Some(arrival);
            }
            Ok(Err(reason)) => self.finish(reason),
            Err(TryRecvError::Disconnected) => self.finish(Status::Unavailable),
            Err(TryRecvError::Empty) => {}
        }
        None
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
        Arrival::decode(&cells).upload.apply(&mut atlas, offset);
        assert_eq!(atlas, expected);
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
        assert_eq!(worker.poll(0, right, &[]), Some((Status::Loading, None)));
        assert_eq!(replacement.live.strong_count(), 0, "a slot reorder must detach the old request");
        let reordered = jobs.try_recv().unwrap();
        worker.bind(None, &mut rooms);
        assert_eq!(reordered.live.strong_count(), 0);
    }
}

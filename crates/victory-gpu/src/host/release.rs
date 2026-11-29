//! Destruction of resources whose GPU work has finished on the relay path.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, SyncSender};

// Bound both landing count and retained memory sitting in the release worker
// so background destruction cannot lag unboundedly behind heavy frames.
const QUEUED_BATCHES: usize = 8;
const NORMAL_QUEUED_BYTES: usize = 768 << 20;
const LIMITED_RAM_QUEUED_BYTES: usize = 384 << 20;
const PRESSURED_QUEUED_BYTES: usize = 256 << 20;
static WORKER: OnceLock<Option<SyncSender<Batch>>> = OnceLock::new();
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static QUEUED_BYTES: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
pub(crate) struct Batch {
    items: Vec<Box<dyn Send>>,
    bytes: usize,
}

impl Batch {
    pub(crate) fn push<T: Send + 'static>(&mut self, value: T) {
        self.items.push(Box::new(value));
    }

    pub(crate) fn push_bytes<T: Send + 'static>(&mut self, value: T, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.items.push(Box::new(value));
    }

    /// Call after publishing a completed landing and releasing its locks.
    pub(crate) fn dispatch(self) {
        if self.items.is_empty() {
            return;
        }
        let cap = if crate::residency::critical_commit() {
            0
        } else if crate::residency::pressured() {
            PRESSURED_QUEUED_BYTES
        } else if crate::residency::limited_host_ram() {
            LIMITED_RAM_QUEUED_BYTES
        } else {
            NORMAL_QUEUED_BYTES
        };
        self.dispatch_to(WORKER.get_or_init(start).as_ref(), cap, &QUEUED_BYTES);
    }

    fn dispatch_to(self, worker: Option<&SyncSender<Batch>>, cap: usize, queued_bytes: &AtomicUsize) {
        let bytes = self.bytes;
        let inline = match worker {
            Some(worker) if bytes == 0 => match worker.try_send(self) {
                Ok(()) => return,
                Err(mpsc::TrySendError::Full(batch) | mpsc::TrySendError::Disconnected(batch)) => batch,
            },
            Some(worker) if cap > 0 => {
                // Always hand off at least one batch when the worker is idle and
                // commit is not critical so wakeup latency never eats VirtualFree.
                let prev = queued_bytes.fetch_add(bytes, Relaxed);
                if prev == 0 || prev.saturating_add(bytes) <= cap {
                    match worker.try_send(self) {
                        Ok(()) => return,
                        Err(mpsc::TrySendError::Full(batch) | mpsc::TrySendError::Disconnected(batch)) => {
                            queued_bytes.fetch_sub(bytes, Relaxed);
                            batch
                        }
                    }
                } else {
                    queued_bytes.fetch_sub(bytes, Relaxed);
                    self
                }
            }
            _ => self,
        };
        STATS[2].fetch_add(1, Relaxed);
        let start = std::time::Instant::now();
        drop(inline);
        STATS[3].fetch_add(start.elapsed().as_micros() as u64, Relaxed);
    }
}

fn start() -> Option<SyncSender<Batch>> {
    let (send, receive) = mpsc::sync_channel::<Batch>(QUEUED_BATCHES);
    let launched = std::thread::Builder::new().name("victory-release".into()).spawn(move || {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        // SAFETY: the priority change applies only to this thread.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
        for mut batch in receive {
            let start = std::time::Instant::now();
            let bytes = batch.bytes;
            let items = std::mem::take(&mut batch.items);
            drop(items);
            if bytes > 0 {
                QUEUED_BYTES.fetch_sub(bytes, Relaxed);
            }
            STATS[0].fetch_add(1, Relaxed);
            STATS[1].fetch_add(start.elapsed().as_micros() as u64, Relaxed);
        }
    });
    if let Err(error) = launched {
        tracing::warn!(%error, "could not start the resource release worker");
        return None;
    }
    Some(send)
}

#[allow(dead_code)]
pub(super) fn log(frames: f64) {
    let [jobs, worker_us, full, inline_us] = STATS.each_ref().map(|n| n.swap(0, Relaxed) as f64 / frames);
    if jobs + full > 0.0 {
        tracing::info!(
            "completed resources released per frame: {jobs:.1} background batches in {:.2} ms, {full:.1} inline fallbacks in {:.2} ms",
            worker_us / 1000.0,
            inline_us / 1000.0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SendThread(mpsc::Sender<std::thread::ThreadId>);

    impl Drop for SendThread {
        fn drop(&mut self) {
            let _ = self.0.send(std::thread::current().id());
        }
    }

    #[test]
    fn dispatch_destroys_resources_on_a_worker() {
        let (send, receive) = mpsc::channel();
        let mut batch = Batch::default();
        batch.push(SendThread(send));
        batch.dispatch();
        let thread = receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_ne!(thread, std::thread::current().id());
    }

    #[test]
    fn a_full_queue_falls_back_to_inline_destruction() {
        let (worker, _queue) = mpsc::sync_channel(1);
        assert!(worker.try_send(Batch::default()).is_ok());
        let (send, receive) = mpsc::channel();
        let mut batch = Batch::default();
        batch.push(SendThread(send));

        let queued = AtomicUsize::new(0);
        batch.dispatch_to(Some(&worker), 1 << 30, &queued);
        assert_eq!(receive.try_recv().unwrap(), std::thread::current().id());
        assert_eq!(queued.load(Relaxed), 0);
    }

    #[test]
    fn byte_cap_gates_non_empty_queue_and_allows_idle_handoff() {
        let (worker, receive) = mpsc::sync_channel(2);
        let queued = AtomicUsize::new(0);

        // Idle worker (`prev == 0`) still takes a batch larger than the soft cap.
        let (s1, r1) = mpsc::channel();
        let mut first = Batch::default();
        first.push_bytes(SendThread(s1), 300 << 20);
        first.dispatch_to(Some(&worker), 128 << 20, &queued);
        assert_eq!(queued.load(Relaxed), 300 << 20);
        assert!(r1.try_recv().is_err());

        // Non-empty queue exceeding the cap falls back inline without changing queued bytes.
        let (s2, r2) = mpsc::channel();
        let mut second = Batch::default();
        second.push_bytes(SendThread(s2), 32 << 20);
        second.dispatch_to(Some(&worker), 128 << 20, &queued);
        assert_eq!(r2.try_recv().unwrap(), std::thread::current().id());
        assert_eq!(queued.load(Relaxed), 300 << 20);

        // Zero cap (critical commit) always falls back inline even when idle and leaves queued == 0.
        let (s3, r3) = mpsc::channel();
        let mut third = Batch::default();
        third.push_bytes(SendThread(s3), 16 << 20);
        let zero_queued = AtomicUsize::new(0);
        third.dispatch_to(Some(&worker), 0, &zero_queued);
        assert_eq!(r3.try_recv().unwrap(), std::thread::current().id());
        assert_eq!(zero_queued.load(Relaxed), 0);

        drop(receive);
    }
}

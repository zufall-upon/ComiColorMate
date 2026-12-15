//! Long-lived workers for the per-frame row splits of the motion renderer.
//!
//! v0.4.0 spawned new threads for every character and pass of every frame
//! (`std::thread::scope`). With several characters that cost more than the
//! pixel work itself; these workers stay parked between frames instead.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

struct Job {
    /// Valid until `run` returns; `run` waits for every claimed index first.
    work: *const (dyn Fn(usize) + Sync),
    count: usize,
    next: AtomicUsize,
    done: Mutex<usize>,
    finished: Condvar,
}
// The pointer is only dereferenced for indices below `count`, all of which
// complete before `run` returns and the closure goes out of scope.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// Claims and runs indices until none are left.
    fn help(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if i >= self.count {
                return;
            }
            let work = unsafe { &*self.work };
            // A panic would leave `run` waiting forever; abort like the release build does.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(i))).is_err() {
                std::process::abort();
            }
            let mut done = self.done.lock().unwrap();
            *done += 1;
            if *done == self.count {
                self.finished.notify_all();
            }
        }
    }
}

struct Pool {
    workers: Vec<Mutex<Sender<Arc<Job>>>>,
}

fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        // The calling thread helps too, so one fewer worker than the limit.
        let limit = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 16);
        let workers = (1..limit)
            .filter_map(|n| {
                let (tx, rx) = channel::<Arc<Job>>();
                std::thread::Builder::new()
                    .name(format!("ccm-frame-{n}"))
                    .spawn(move || {
                        while let Ok(job) = rx.recv() {
                            job.help();
                        }
                    })
                    .ok()
                    .map(|_| Mutex::new(tx))
            })
            .collect();
        Pool { workers }
    })
}

/// Calls `work(i)` for every `i` in `0..count` on the pool and the calling
/// thread, and returns when all calls have finished.
pub fn run(count: usize, work: &(dyn Fn(usize) + Sync)) {
    if count == 0 {
        return;
    }
    let pool = pool();
    if count == 1 || pool.workers.is_empty() {
        (0..count).for_each(work);
        return;
    }
    // Erase the borrow's lifetime; see `Job::work`.
    let work: *const (dyn Fn(usize) + Sync + '_) = work;
    let work: *const (dyn Fn(usize) + Sync) = unsafe { std::mem::transmute(work) };
    let job = Arc::new(Job {
        work,
        count,
        next: AtomicUsize::new(0),
        done: Mutex::new(0),
        finished: Condvar::new(),
    });
    for sender in pool.workers.iter().take(count - 1) {
        let _ = sender.lock().unwrap().send(job.clone());
    }
    job.help();
    let mut done = job.done.lock().unwrap();
    while *done < count {
        done = job.finished.wait(done).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_index_runs_once_and_borrows_stay_valid() {
        for count in [0, 1, 2, 7, 64, 513] {
            let hits: Vec<AtomicUsize> = (0..count).map(|_| AtomicUsize::new(0)).collect();
            run(count, &|i| {
                hits[i].fetch_add(1, Ordering::Relaxed);
            });
            assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 1), "count {count}");
        }
    }

    #[test]
    fn concurrent_callers_do_not_mix_jobs() {
        std::thread::scope(|s| {
            for t in 0..4usize {
                s.spawn(move || {
                    for _ in 0..50 {
                        let sum = AtomicUsize::new(0);
                        run(32, &|i| {
                            sum.fetch_add(i * (t + 1), Ordering::Relaxed);
                        });
                        assert_eq!(sum.load(Ordering::Relaxed), 496 * (t + 1));
                    }
                });
            }
        });
    }

    #[test]
    fn mutable_rows_through_mutexes() {
        let mut buf = vec![0u32; 40 * 10];
        let chunks: Vec<Mutex<&mut [u32]>> = buf.chunks_mut(40 * 3).map(Mutex::new).collect();
        run(chunks.len(), &|k| {
            for v in chunks[k].lock().unwrap().iter_mut() {
                *v = k as u32 + 1;
            }
        });
        drop(chunks);
        assert_eq!(buf[0], 1);
        assert_eq!(buf[40 * 9], 4);
    }
}

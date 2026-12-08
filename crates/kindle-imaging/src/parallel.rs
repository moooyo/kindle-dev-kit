//! Zero-dependency multi-core stripe parallelism helpers for full-page E-ink
//! imaging workloads (`>= 512x512` pixels).
//!
//! Small thumbnails, single-row cancellation tests, and single-core hosts stay
//! strictly single-threaded with zero thread-spawn overhead. Multi-threaded
//! calls reuse a lightweight persistent worker pool (up to `MAX_STRIPE_WORKERS
//! - 1` lazily spawned threads) so repeated page turns avoid per-call OS thread
//! creation and teardown.

use std::any::Any;
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

/// Minimum total pixel count before spawning stripe workers. Real Kindle pages
/// are 1264x1680 (2.1M) or 1860x2480 (4.6M) pixels; thumbnails and unit tests
/// remain below this threshold.
pub(crate) const PARALLEL_PIXEL_THRESHOLD: usize = 512 * 512;

/// Minimum row count before splitting horizontally across stripe workers so
/// narrow/single-row wide-image cancellation tests keep exact sequential cadence.
pub(crate) const PARALLEL_MIN_ROWS: usize = 64;

/// Maximum worker stripes per imaging call (caps memory bandwidth contention
/// and per-worker scratch buffers on embedded multi-core ARMv7 SoCs).
const MAX_STRIPE_WORKERS: usize = 4;

/// Maximum persistent background worker threads (calling thread runs stripe 0).
const MAX_POOL_THREADS: usize = MAX_STRIPE_WORKERS - 1;

static AVAILABLE_WORKERS: OnceLock<usize> = OnceLock::new();
static WORKER_POOL: OnceLock<WorkerPool> = OnceLock::new();

thread_local! {
    /// Set on persistent pool worker threads and on the calling thread during
    /// active pool dispatch so recursive/nested imaging calls execute inline
    /// without ever deadlocking.
    static IN_POOL_DISPATCH: Cell<bool> = const { Cell::new(false) };
}

#[inline]
pub(crate) fn stripe_workers(total_pixels: usize, rows: usize) -> usize {
    if total_pixels < PARALLEL_PIXEL_THRESHOLD || rows < PARALLEL_MIN_ROWS {
        return 1;
    }
    *AVAILABLE_WORKERS.get_or_init(|| {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .clamp(1, MAX_STRIPE_WORKERS)
    })
}

#[derive(Clone, Copy)]
struct JobDesc {
    run: unsafe fn(*const (), *mut (), usize),
    task_ptr: *const (),
    items_ptr: *mut (),
    len: usize,
}

// SAFETY: `JobDesc` is only accessed by worker threads while the dispatching
// thread's `CompletionGuard` blocks return/unwind until all workers finish, and
// `run_stripes` enforces `T: Send` and `F: Sync`.
unsafe impl Send for JobDesc {}

struct PoolState {
    spawned_threads: usize,
    busy: bool,
    generation: u64,
    workers_to_wake: usize,
    active_workers: usize,
    job: Option<JobDesc>,
    worker_panic: Option<Box<dyn Any + Send + 'static>>,
}

struct WorkerPool {
    state: Mutex<PoolState>,
    work_cv: Condvar,
    done_cv: Condvar,
    next_idx: AtomicUsize,
}

impl WorkerPool {
    fn new() -> Self {
        Self {
            state: Mutex::new(PoolState {
                spawned_threads: 0,
                busy: false,
                generation: 0,
                workers_to_wake: 0,
                active_workers: 0,
                job: None,
                worker_panic: None,
            }),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
            next_idx: AtomicUsize::new(0),
        }
    }

    fn worker_loop(&'static self, initial_gen: u64) {
        IN_POOL_DISPATCH.with(|flag| flag.set(true));
        let mut last_gen = initial_gen;
        loop {
            let job = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                while state.generation == last_gen || state.workers_to_wake == 0 {
                    state = self.work_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                last_gen = state.generation;
                state.workers_to_wake -= 1;
                state
                    .job
                    .expect("worker pool job must be populated while workers_to_wake > 0")
            };

            let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                loop {
                    let idx = self.next_idx.fetch_add(1, Ordering::AcqRel);
                    if idx >= job.len {
                        break;
                    }
                    // SAFETY: `idx < job.len` is uniquely claimed by this worker via
                    // atomic `fetch_add`, and `CompletionGuard` keeps the caller's
                    // borrowed stack data alive until `active_workers` reaches 0.
                    unsafe {
                        (job.run)(job.task_ptr, job.items_ptr, idx);
                    }
                }
            }));

            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(payload) = panic_res
                && state.worker_panic.is_none()
            {
                state.worker_panic = Some(payload);
            }
            state.active_workers -= 1;
            if state.active_workers == 0 {
                self.done_cv.notify_one();
            }
        }
    }
}

struct CompletionGuard {
    pool: &'static WorkerPool,
    finished: bool,
}

impl CompletionGuard {
    fn new(pool: &'static WorkerPool) -> Self {
        IN_POOL_DISPATCH.with(|flag| flag.set(true));
        Self {
            pool,
            finished: false,
        }
    }

    fn wait_and_release(&mut self) -> Option<Box<dyn Any + Send + 'static>> {
        if self.finished {
            return None;
        }
        self.finished = true;
        let mut state = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.active_workers > 0 {
            state = self
                .pool
                .done_cv
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
        state.job = None;
        state.busy = false;
        let worker_panic = state.worker_panic.take();
        drop(state);
        IN_POOL_DISPATCH.with(|flag| flag.set(false));
        worker_panic
    }
}

impl Drop for CompletionGuard {
    fn drop(&mut self) {
        let _ = self.wait_and_release();
    }
}

unsafe fn run_item<T, F: Fn(usize, &mut T) + Sync>(
    task_ptr: *const (),
    items_ptr: *mut (),
    idx: usize,
) {
    // SAFETY: `task_ptr` points to `F` alive for the duration of `run_stripes`;
    // `items_ptr.add(idx)` points to a disjoint element of `worker_items`
    // exclusively claimed by this worker.
    let task = unsafe { &*(task_ptr as *const F) };
    let item = unsafe { &mut *(items_ptr as *mut T).add(idx) };
    task(idx, item);
}

/// Execute `main_task` on the calling thread while running `worker_task(idx, item)`
/// for each element in `worker_items` concurrently on the persistent worker pool.
///
/// Reentrant calls (from inside a worker or `main_task`) and calls arriving while
/// another thread owns the pool execute inline without blocking or deadlocking.
/// Any panic in `main_task` or a worker thread is propagated after all dispatched
/// workers have finished touching borrowed data.
pub(crate) fn run_stripes<T: Send, FMain, FWorker>(
    worker_items: &mut [T],
    main_task: FMain,
    worker_task: FWorker,
) where
    FMain: FnOnce(),
    FWorker: Fn(usize, &mut T) + Sync,
{
    if worker_items.is_empty() {
        main_task();
        return;
    }
    if IN_POOL_DISPATCH.with(Cell::get) {
        for (idx, item) in worker_items.iter_mut().enumerate() {
            worker_task(idx, item);
        }
        main_task();
        return;
    }

    let pool = WORKER_POOL.get_or_init(WorkerPool::new);
    let dispatched = {
        let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.busy {
            false
        } else {
            let needed = worker_items.len().min(MAX_POOL_THREADS);
            let initial_gen = state.generation;
            while state.spawned_threads < needed {
                let id = state.spawned_threads;
                let spawned = std::thread::Builder::new()
                    .name(format!("kindle-img-{id}"))
                    .spawn(move || pool.worker_loop(initial_gen));
                if spawned.is_ok() {
                    state.spawned_threads += 1;
                } else {
                    break;
                }
            }
            if state.spawned_threads == 0 {
                false
            } else {
                let active = worker_items.len().min(state.spawned_threads);
                pool.next_idx.store(0, Ordering::Relaxed);
                state.busy = true;
                state.generation += 1;
                state.workers_to_wake = active;
                state.active_workers = active;
                state.worker_panic = None;
                state.job = Some(JobDesc {
                    run: run_item::<T, FWorker>,
                    task_ptr: (&worker_task as *const FWorker).cast(),
                    items_ptr: worker_items.as_mut_ptr().cast(),
                    len: worker_items.len(),
                });
                true
            }
        }
    };

    if !dispatched {
        for (idx, item) in worker_items.iter_mut().enumerate() {
            worker_task(idx, item);
        }
        main_task();
        return;
    }

    pool.work_cv.notify_all();
    let mut guard = CompletionGuard::new(pool);
    let main_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(main_task));
    let worker_panic = guard.wait_and_release();

    if let Err(payload) = main_res {
        std::panic::resume_unwind(payload);
    }
    if let Some(payload) = worker_panic {
        std::panic::resume_unwind(payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn persistent_pool_processes_stripes_reuses_threads_and_handles_reentrancy() {
        let mut seen_threads = HashSet::new();
        for iter in 0..24usize {
            let mut items = vec![0usize; 6];
            let mut main_ran = false;
            let tids = Mutex::new(Vec::new());
            run_stripes(
                &mut items,
                || {
                    main_ran = true;
                    // Nested reentrant call from main_task must execute inline without deadlock.
                    let mut nested = vec![1usize, 2, 3];
                    let mut nested_main = false;
                    run_stripes(
                        &mut nested,
                        || nested_main = true,
                        |idx, v| *v += idx + 10,
                    );
                    assert!(nested_main);
                    assert_eq!(nested, vec![11, 13, 15]);
                },
                |idx, slot| {
                    *slot = iter * 100 + idx + 1;
                    tids.lock().unwrap().push(std::thread::current().id());
                    // Nested reentrant call from worker_task must execute inline without deadlock.
                    let mut inner = vec![5usize, 6];
                    let mut inner_main = false;
                    run_stripes(
                        &mut inner,
                        || inner_main = true,
                        |i, v| *v += i + 1,
                    );
                    assert!(inner_main);
                    assert_eq!(inner, vec![6, 8]);
                },
            );
            assert!(main_ran);
            for (idx, &val) in items.iter().enumerate() {
                assert_eq!(val, iter * 100 + idx + 1);
            }
            for tid in tids.into_inner().unwrap() {
                seen_threads.insert(tid);
            }
        }
        // Calling thread + at most MAX_POOL_THREADS persistent background threads.
        assert!(seen_threads.len() <= MAX_STRIPE_WORKERS);
    }

    #[test]
    fn persistent_pool_handles_concurrent_callers_and_panics_cleanly() {
        // Concurrent external callers must never deadlock.
        let mut handles = Vec::new();
        for t in 0..4usize {
            handles.push(std::thread::spawn(move || {
                for iter in 0..16usize {
                    let mut items = vec![0usize; 3];
                    let mut main_val = 0usize;
                    run_stripes(
                        &mut items,
                        || main_val = t + iter + 1,
                        |idx, slot| *slot = t * 1000 + iter * 10 + idx,
                    );
                    assert_eq!(main_val, t + iter + 1);
                    for (idx, &v) in items.iter().enumerate() {
                        assert_eq!(v, t * 1000 + iter * 10 + idx);
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        // Panic in worker propagates cleanly and leaves pool usable.
        let worker_panic = std::panic::catch_unwind(|| {
            let mut items = vec![0usize; 3];
            run_stripes(
                &mut items,
                || {},
                |idx, slot| {
                    if idx == 1 {
                        panic!("worker boom");
                    }
                    *slot = idx + 1;
                },
            );
        });
        assert!(worker_panic.is_err());

        // Panic in main_task waits for workers, propagates cleanly, and leaves pool usable.
        let main_panic = std::panic::catch_unwind(|| {
            let mut items = vec![0usize; 3];
            run_stripes(
                &mut items,
                || panic!("main boom"),
                |idx, slot| *slot = idx + 7,
            );
        });
        assert!(main_panic.is_err());

        // Subsequent job succeeds normally.
        let mut items = vec![0usize; 3];
        let mut ok = false;
        run_stripes(&mut items, || ok = true, |idx, slot| *slot = idx + 42);
        assert!(ok);
        assert_eq!(items, vec![42, 43, 44]);
    }
}
